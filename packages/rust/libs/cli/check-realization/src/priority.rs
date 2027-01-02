use super::{BTreeMap, CheckPlan, Realization, Value, store};
use std::{collections::BTreeSet, fs};

// Milliseconds and evaluator work have different units. Use thunks and
// allocation only to break ties, never as a conversion to elapsed time.
#[derive(Clone, Copy, Default, PartialOrd, Ord, PartialEq, Eq, Debug)]
struct Cost(u64, u64, u64);

impl Cost {
    fn plus(self, other: Self) -> Self {
        Self(
            self.0.saturating_add(other.0),
            self.1.saturating_add(other.1),
            self.2.saturating_add(other.2),
        )
    }
}

pub(super) enum Lane {
    Serial,
    Primary,
    Short,
    ShortPreferred,
}

impl Lane {
    pub(super) fn for_slot(parallel: bool, slot: usize, planning: bool) -> Self {
        match (parallel, slot, planning) {
            (false, _, _) => Self::Serial,
            (_, 0, _) => Self::Primary,
            (_, _, true) => Self::Short,
            (_, _, false) => Self::ShortPreferred,
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    registered: Option<BTreeSet<String>>,
    fallback: Cost,
    estimates: BTreeMap<String, Cost>,
    pending: BTreeMap<String, (Cost, CheckPlan)>,
    admitted: BTreeMap<String, Cost>,
}

impl Queue {
    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) fn load(run: &Realization) -> Self {
        let mut queue = Self {
            registered: Some(BTreeSet::new()),
            ..Self::default()
        };
        let read = |name: &str| {
            let path =
                store::validate_destination(run.store.root(), name, &Value::Null, &Value::Null)
                    .ok()?;
            bloomery_check_storage::decisions::parse(&fs::read(path).ok()?).ok()
        };
        if let Some(data) = read(run.duration_path)
            && let Some(entries) = data["accepted_ms"].as_object()
        {
            for (key, ms) in entries {
                if let Some((id, _)) = key.split_once(' ') {
                    let cost = queue.estimates.entry(id.into()).or_default();
                    cost.0 = cost.0.max(ms.as_u64().unwrap_or_default());
                }
            }
        }
        if let Some(data) = read(bloomery_check_support::model::EVALUATION_SUMMARY)
            && let Some(entries) = data["checks"].as_object()
        {
            for (id, row) in entries {
                let cost = queue.estimates.entry(id.clone()).or_default();
                cost.1 = row["accepted"]["thunks"].as_u64().unwrap_or_default();
                cost.2 = row["accepted"]["allocated_bytes"]
                    .as_u64()
                    .unwrap_or_default();
            }
        }
        // A warm run often has no timings. Bound history reads and keep
        // the newest actual observation for each check.
        if let Some(parent) = run.allocation.directory.parent()
            && let Ok(entries) = fs::read_dir(parent)
        {
            let mut runs: Vec<_> = entries
                .flatten()
                .filter_map(|entry| {
                    let id = entry.file_name().into_string().ok()?;
                    let modified = entry
                        .path()
                        .join("manifest.toml")
                        .metadata()
                        .ok()?
                        .modified()
                        .ok()?;
                    Some((modified, id))
                })
                .collect();
            runs.sort_unstable();
            for (_, id) in runs.iter().skip(runs.len().saturating_sub(8)) {
                // Cached runs have no build timings. Avoid decoding hundreds
                // of outcomes unless a required timing field is present.
                if fs::read_to_string(parent.join(id).join("manifest.toml"))
                    .is_ok_and(|text| !text.contains("duration_ms"))
                {
                    continue;
                }
                if let Ok((record, _)) = run.store.load(id) {
                    for check in record.outcomes {
                        if let Some(timing) = check.timing {
                            queue.estimates.entry(check.id).or_default().0 = timing.duration_ms;
                        }
                    }
                }
            }
        }
        queue.set_median();
        queue
    }

    fn set_median(&mut self) {
        let mut costs: Vec<_> = self.estimates.values().copied().collect();
        costs.sort_unstable();
        if !costs.is_empty() {
            let low = costs[(costs.len() - 1) / 2];
            let high = costs[costs.len() / 2];
            self.fallback = Cost(
                low.0.midpoint(high.0),
                low.1.midpoint(high.1),
                low.2.midpoint(high.2),
            );
        }
    }

    pub(super) fn push(&mut self, id: &str, plan: CheckPlan) {
        let Some(drv) = &plan.derivation else { return };
        if self.admitted.contains_key(drv) {
            return;
        }
        let cost = self.estimates.get(id).copied().unwrap_or(self.fallback);
        self.pending
            .entry(drv.clone())
            .and_modify(|entry| {
                entry.0 = entry.0.max(cost);
                if !plan.outputs.is_empty() {
                    entry.1.outputs.clone_from(&plan.outputs);
                }
            })
            .or_insert((cost, plan));
    }

    // One query covers both lanes. Missing paths keep their original cost.
    pub(super) fn unregistered(&self) -> Vec<String> {
        let Some(valid) = &self.registered else {
            return Vec::new();
        };
        self.pending
            .keys()
            .filter(|drv| !valid.contains(*drv))
            .cloned()
            .collect()
    }

    pub(super) fn register(&mut self, paths: BTreeSet<String>) {
        if let Some(valid) = &mut self.registered {
            valid.extend(paths);
        }
    }

    pub(super) fn remaining_outputs(&self) -> BTreeMap<String, Vec<String>> {
        self.unregistered()
            .into_iter()
            .map(|drv| {
                let paths = self.pending[&drv].1.outputs.clone();
                (drv, paths)
            })
            .collect()
    }

    pub(super) fn reuse(&mut self, hits: BTreeSet<String>, sink: &super::ProgressSink) {
        for drv in hits {
            if self.pending.remove(&drv).is_some() {
                self.admitted.insert(drv.clone(), Cost::default());
                sink.work(super::DerivationEvent::StoreReused { drv });
            }
        }
    }

    pub(super) fn finish_planning(&mut self) {
        self.registered = None;
    }

    // Memoize the longest selected input chain, counting a shared input
    // only once on each path. Guard against malformed cyclic metadata.
    fn rank(
        &self,
        drv: &str,
        graph: &BTreeMap<String, Vec<String>>,
        memo: &mut BTreeMap<String, Cost>,
    ) -> Cost {
        if let Some(cost) = memo.get(drv) {
            return *cost;
        }
        let Some(cost) = self
            .pending
            .get(drv)
            .map(|p| p.0)
            .or_else(|| self.admitted.get(drv).copied())
        else {
            return Cost::default();
        };
        memo.insert(drv.into(), Cost::default());
        let input = graph
            .get(drv)
            .into_iter()
            .flatten()
            .map(|d| self.rank(d, graph, memo))
            .max()
            .unwrap_or_default();
        let total = cost.plus(input);
        memo.insert(drv.into(), total);
        total
    }

    pub(super) fn take(
        &mut self,
        graph: &BTreeMap<String, Vec<String>>,
        lane: Lane,
    ) -> Vec<CheckPlan> {
        if self.registered.as_ref().is_some_and(BTreeSet::is_empty) {
            return Vec::new();
        }
        let mut memo = BTreeMap::new();
        let mut order: Vec<_> = self
            .pending
            .keys()
            .filter(|drv| {
                self.registered
                    .as_ref()
                    .is_none_or(|valid| valid.contains(*drv))
            })
            .map(|drv| (self.rank(drv, graph, &mut memo), drv.clone()))
            .collect();
        const SHORT_BATCH: usize = 8;
        const MAX_BATCH: usize = 512;
        order.sort_by_key(|p| std::cmp::Reverse(p.0));
        let short = order
            .iter()
            .rev()
            .take(SHORT_BATCH)
            .take_while(|(cost, _)| cost.0 <= 1000)
            .count();
        let limit = match lane {
            Lane::Primary if order.first().is_some_and(|(cost, _)| cost.0 > 1000) => {
                // Only reserve chains the short lane can actually admit.
                (order.len() - short).min(MAX_BATCH)
            }
            Lane::Short => {
                order.reverse();
                order
                    .iter()
                    .take(MAX_BATCH)
                    .take_while(|(cost, _)| cost.0 <= 1000)
                    .count()
            }
            Lane::ShortPreferred => {
                // No more arrivals. Let Nix start the remaining long chains
                // without waiting for a separate short batch to finish.
                order.rotate_right(short);
                order[..short].reverse();
                MAX_BATCH
            }
            _ => MAX_BATCH,
        };
        order
            .into_iter()
            .take(limit)
            .map(|(_, drv)| {
                let (cost, plan) = self.pending.remove(&drv).unwrap();
                if let Some(valid) = &mut self.registered {
                    valid.remove(&drv);
                }
                self.admitted.insert(drv, cost);
                plan
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-055"))]
    fn deferred_long_work_does_not_hide_registered_short_work() {
        let mut queue = sample();
        queue.pending.get_mut("solo").unwrap().0 = Cost(2000, 0, 0);
        queue.registered = Some(BTreeSet::from(["quick".into()]));
        let graph = BTreeMap::new();
        assert_eq!(queue.take(&graph, Lane::Primary)[0].attribute, "quick");
        queue.register(BTreeSet::from(["solo".into(), "base".into()]));
        assert_eq!(queue.take(&graph, Lane::Primary)[0].attribute, "solo");
        assert_eq!(queue.take(&graph, Lane::Short)[0].attribute, "base");
        assert_eq!(queue.unregistered(), ["tip"]);
    }

    fn sample() -> Queue {
        let mut queue = Queue::default();
        for (id, ms) in [("base", 60), ("tip", 50), ("solo", 100), ("quick", 1)] {
            queue.estimates.insert(id.into(), Cost(ms, 0, 0));
            queue.push(
                id,
                CheckPlan {
                    nested_tests: Default::default(),
                    runs_ignored: Default::default(),
                    evidence: Default::default(),
                    cutoff: None,
                    attribute: id.into(),
                    derivation: Some(id.into()),
                    eval_error: None,
                    outputs: Vec::new(),
                },
            );
        }
        queue
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-041"))]
    fn longest_chain_precedes_a_longer_individual_check() {
        let graph = BTreeMap::from([("tip".into(), vec!["base".into()])]);
        let plans = sample().take(&graph, Lane::Primary);
        assert_eq!(plans[0].attribute, "tip");
        assert_eq!(plans[1].attribute, "solo");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-042"))]
    fn short_lane_takes_the_shortest_remaining_check() {
        let mut queue = sample();
        queue.pending.get_mut("solo").unwrap().0 = Cost(2000, 0, 0);
        let graph = BTreeMap::new();
        let long = queue.take(&graph, Lane::Primary);
        assert!(!long.iter().any(|p| p.attribute == "quick"));
        assert_eq!(queue.take(&graph, Lane::Short)[0].attribute, "quick");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-046"))]
    fn unknown_cost_is_the_median() {
        let mut queue = sample();
        queue.set_median();
        let mut plan = queue.pending["solo"].1.clone();
        plan.derivation = Some("new".into());
        queue.push("new", plan);
        assert_eq!(queue.pending["new"].0, Cost(55, 0, 0));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-042"))]
    fn long_work_leaves_the_short_slot_free() {
        let mut queue = sample();
        for (cost, _) in queue.pending.values_mut() {
            cost.0 = 1001;
        }
        assert!(queue.take(&BTreeMap::new(), Lane::Short).is_empty());
        assert_eq!(queue.pending.len(), 4);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-049"))]
    fn long_chains_share_one_launch_even_with_different_costs() {
        let mut queue = sample();
        for (cost, _) in queue.pending.values_mut() {
            cost.0 += 1000;
        }
        assert_eq!(queue.take(&BTreeMap::new(), Lane::Primary).len(), 4);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-050"))]
    fn completed_plan_releases_the_short_slot_after_short_work() {
        let mut queue = sample();
        queue.pending.get_mut("solo").unwrap().0 = Cost(2000, 0, 0);
        let graph = BTreeMap::new();
        let batch = queue.take(&graph, Lane::ShortPreferred);
        assert_eq!(batch[0].attribute, "quick");
        assert_eq!(batch[3].attribute, "solo");
        assert!(queue.is_empty());
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-057"))]
fn short_lane_fills_a_batch_from_a_cheap_backlog() {
    let mut queue = Queue::default();
    for i in 0..1024 {
        let id = i.to_string();
        queue.push(
            &id,
            CheckPlan {
                nested_tests: Default::default(),
                runs_ignored: Default::default(),
                evidence: Default::default(),
                cutoff: None,
                attribute: id.clone(),
                derivation: Some(id.clone()),
                eval_error: None,
                outputs: Vec::new(),
            },
        );
    }
    assert_eq!(queue.take(&BTreeMap::new(), Lane::Short).len(), 512);
}
