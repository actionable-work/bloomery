use crate::selection::PlannedCatalog;
use bloomery_check_catalog::catalog::{CheckPlan, NixBackend};
use bloomery_check_storage::store::RunStore;
use bloomery_check_support::interrupt::CancellationToken;
use bloomery_check_support::model::{CheckRecord, Notice, Outcome};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Cutoff {
    hits: BTreeSet<String>,
    used: BTreeSet<String>,
    pub warnings: Vec<Notice>,
}

impl Cutoff {
    pub fn batch(
        &self,
        planned: &PlannedCatalog,
    ) -> (Vec<CheckPlan>, BTreeMap<String, Vec<String>>) {
        let mut batch_plans = Vec::new();
        let mut checks = BTreeMap::<String, Vec<String>>::new();
        for (id, plan) in &planned.plans {
            if self.hits.contains(id) {
                continue;
            }
            batch_plans.push(plan.clone());
            if let Some(drv) = &plan.derivation {
                checks.entry(drv.clone()).or_default().push(id.clone());
            }
        }
        (batch_plans, checks)
    }

    pub fn apply(&self, checks: &mut Vec<String>, outcomes: &mut BTreeMap<String, CheckRecord>) {
        for id in &self.hits {
            if let Some(record) = outcomes.get_mut(id) {
                record.outcome = Outcome::CachedByOutput;
            }
        }
        checks.retain(|id| !self.hits.contains(id) || !outcomes.contains_key(id));
    }
    pub fn save(&self, store: &RunStore, notices: &mut Vec<Notice>) {
        if let Err(error) = store.record_cutoff(&self.used) {
            notices.push(warning(format!("cannot save cutoff results ({error})")));
        }
    }

    pub fn emit_hits(&self, sink: &bloomery_check_support::progress::ProgressSink) {
        for id in &self.hits {
            sink.emit(
                bloomery_check_support::progress::ProgressEvent::CheckFinalized {
                    id: id.clone(),
                    outcome: Outcome::CachedByOutput,
                },
            );
        }
    }

    pub fn lookup(
        backend: &dyn NixBackend,
        store: &RunStore,
        planned: &PlannedCatalog,
        selected: &BTreeSet<String>,
        roots: &std::path::Path,
        jobs: usize,
        cancel: &CancellationToken,
    ) -> Self {
        let mut result = Self::default();
        // Only skip plans with a corresponding selected outcome.
        let tasks: Vec<_> = planned
            .plans
            .iter()
            .filter(|(id, p)| selected.contains(*id) && p.cutoff.is_some())
            .collect();
        if tasks.is_empty() {
            return result;
        }
        let keys = match store.cutoff_keys() {
            Ok(keys) => keys.into_iter().collect::<BTreeSet<_>>(),
            Err(e) => {
                result.warnings.push(warning(format!(
                    "cannot read cutoff cache, running checks ({e})"
                )));
                if e.kind() != std::io::ErrorKind::InvalidData {
                    return result;
                }
                BTreeSet::new()
            }
        };
        if let Err(error) = std::fs::create_dir(roots) {
            result
                .warnings
                .push(warning(format!("cannot root cutoff inputs ({error})")));
            return result;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let workers = jobs.max(1).min(tasks.len());
        std::thread::scope(|scope| {
            for offset in 0..workers {
                let tx = tx.clone();
                let tasks = &tasks;
                scope.spawn(move || {
                    for index in (offset..tasks.len()).step_by(workers) {
                        if cancel.is_canceled() {
                            break;
                        }
                        let (id, plan) = tasks[index];
                        let link = roots.join(format!("input-{index}"));
                        let key = backend.cutoff_key(store.root(), &link, id, plan, cancel);
                        let _ = tx.send((id, key));
                    }
                });
            }
        });
        drop(tx);
        for (id, key) in rx.into_iter().collect::<BTreeMap<_, _>>() {
            match key {
                Ok(key) => {
                    if keys.contains(&key) {
                        result.hits.insert(id.clone());
                    }
                    result.used.insert(key);
                }
                Err(error) => result.warnings.push(warning(format!(
                    "running {id} without output cutoff ({error})"
                ))),
            }
        }
        result
    }
}

fn warning(message: String) -> Notice {
    Notice {
        code: "CutoffUnavailable".into(),
        message: format!("warning: {message}"),
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-021"))]
fn hit_emits_completion_before_build() {
    use bloomery_check_support::progress::{ProgressEvent, ProgressSink};
    let (tx, rx) = std::sync::mpsc::channel();
    let cutoff = Cutoff {
        hits: ["runtime".into()].into(),
        ..Cutoff::default()
    };
    cutoff.emit_hits(&ProgressSink::new(tx, true));
    assert!(
        matches!(rx.try_recv(),Ok(ProgressEvent::CheckFinalized{id,outcome:Outcome::CachedByOutput}) if id=="runtime")
    );
}
