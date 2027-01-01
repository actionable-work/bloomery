use crate::Review;
use bloomery_check_catalog::catalog::{EvalBaseline, nix_check_id};
use bloomery_check_storage::decisions::EvaluationCache;
use bloomery_check_support::model::EvalCost;
use bloomery_policy_model::slow_tests::EvalPolicy;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) fn metric_ceiling(limit: u64, baseline: Option<u64>, percent: u64) -> u64 {
    if let Some(base) = baseline
        && base > limit
    {
        let margin = u128::from(base) * u128::from(percent) / 100;
        (u128::from(base) + margin).min(u128::from(u64::MAX)) as u64
    } else {
        limit
    }
}

pub(crate) fn within_group_ceiling(
    marginal: EvalCost,
    group: &[&String],
    system: &str,
    decisions: &Value,
    policy: &EvalPolicy,
) -> bool {
    let mut min_thunks = u64::MAX;
    let mut min_bytes = u64::MAX;
    for name in group {
        let id = nix_check_id(system, name);
        let accepted = decisions["checks"][&id].get("accepted");
        let thunks_base = accepted
            .and_then(|a| a.get("thunks"))
            .and_then(Value::as_u64);
        let bytes_base = accepted
            .and_then(|a| a.get("allocated_bytes"))
            .and_then(Value::as_u64);
        min_thunks = min_thunks.min(metric_ceiling(policy.thunks, thunks_base, policy.percent));
        min_bytes = min_bytes.min(metric_ceiling(policy.bytes, bytes_base, policy.percent));
    }
    marginal.thunks <= min_thunks && marginal.bytes <= min_bytes
}

pub(crate) struct EvalBatchContext<'a> {
    pub(crate) system: &'a str,
    pub(crate) baseline: EvalBaseline,
    pub(crate) inputs: &'a str,
    pub(crate) anchor: &'a str,
    pub(crate) names: &'a [String],
    pub(crate) decisions: &'a Value,
    pub(crate) cache: &'a EvaluationCache<'a>,
    pub(crate) policy: &'a EvalPolicy,
}

impl EvalBatchContext<'_> {
    fn group_key(&self, attrs: &[String]) -> String {
        let label = format!("{}-group", self.anchor);
        let bytes = serde_json::to_vec(&(self.inputs, self.system, label, attrs)).unwrap();
        format!("{:x}", Sha256::digest(bytes))
    }

    fn resolve<'b>(
        &self,
        marginal: EvalCost,
        group: Vec<&'b String>,
        pending: &mut Vec<Vec<&'b String>>,
        leaves: &mut Vec<&'b String>,
    ) {
        if within_group_ceiling(marginal, &group, self.system, self.decisions, self.policy) {
            return;
        }
        let (left, right) = group.split_at(group.len() / 2);
        for half in [left, right] {
            if half.len() >= 3 {
                pending.push(half.to_vec());
            } else {
                leaves.extend_from_slice(half);
            }
        }
    }
}

pub(crate) fn prune_groups<'a>(
    review: &Review<'_>,
    ctx: &EvalBatchContext<'_>,
    anchor_cost: EvalCost,
    plan_cost: Option<EvalCost>,
    misses: Vec<&'a String>,
    remaining: &mut usize,
    stats_seq: &mut usize,
) -> Result<(Vec<&'a String>, bool, Option<String>), String> {
    let mut pending = vec![misses];
    let mut leaves = Vec::new();
    let mut first = true;
    let mut incomplete = false;
    let mut error = None;
    while !pending.is_empty() && error.is_none() {
        let mut to_probe = Vec::new();
        for group in std::mem::take(&mut pending) {
            let attrs: Vec<String> = group.iter().map(|s| (*s).clone()).collect();
            let reused = if first && ctx.baseline == EvalBaseline::Discovery && attrs == ctx.names {
                plan_cost
            } else {
                None
            };
            first = false;
            if let Some(cost) = reused {
                ctx.resolve(cost.marginal(anchor_cost), group, &mut pending, &mut leaves);
                continue;
            }
            let key = ctx.group_key(&attrs);
            if let Some(marginal) = ctx.cache.read(&key)? {
                ctx.resolve(marginal, group, &mut pending, &mut leaves);
            } else {
                to_probe.push((key, group, attrs));
            }
        }
        if to_probe.is_empty() {
            continue;
        }
        incomplete |= to_probe.len() > *remaining;
        to_probe.truncate(*remaining);
        *remaining -= to_probe.len();
        if to_probe.is_empty() {
            break;
        }
        let (next_leaves, batch_err) =
            probe_group_batch(review, ctx, anchor_cost, to_probe, stats_seq, &mut pending);
        leaves.extend(next_leaves);
        error = batch_err;
    }
    Ok((leaves, incomplete, error))
}

fn probe_group_batch<'a>(
    review: &Review<'_>,
    ctx: &EvalBatchContext<'_>,
    anchor_cost: EvalCost,
    to_probe: Vec<(String, Vec<&'a String>, Vec<String>)>,
    stats_seq: &mut usize,
    pending: &mut Vec<Vec<&'a String>>,
) -> (Vec<&'a String>, Option<String>) {
    let start_seq = *stats_seq;
    *stats_seq += to_probe.len();
    let results = std::sync::Mutex::new(Vec::new());
    let err = bloomery_check_scheduler::scheduler::try_map(
        &to_probe,
        review.jobs,
        review.tracker,
        review.cancellation,
        |index, (group_key, group, attrs), pool| {
            if pool.is_canceled() {
                return Err("evaluation profiling interrupted".to_string());
            }
            let stats = review
                .directory
                .join(format!("eval-stats-{}.json", start_seq + index));
            let raw = review.backend.eval_cost(
                review.root,
                ctx.system,
                attrs,
                ctx.baseline,
                &stats,
                pool,
            )?;
            let marginal = raw.marginal(anchor_cost);
            ctx.cache.publish(group_key, marginal)?;
            results.lock().unwrap().push((group.clone(), marginal));
            Ok(())
        },
    )
    .err();
    let mut leaves = Vec::new();
    for (group, marginal) in results.into_inner().unwrap() {
        ctx.resolve(marginal, group, pending, &mut leaves);
    }
    (leaves, err)
}

#[test]
fn group_ceiling_uses_minimum_effective_allowance() {
    let policy = EvalPolicy {
        thunks: 100,
        bytes: 1000,
        percent: 10,
    };
    let decisions = serde_json::json!({
        "checks": {
            "nix:x86_64-linux:a": { "accepted": { "thunks": 200 } },
            "nix:x86_64-linux:b": { "accepted": { "thunks": 300, "allocated_bytes": 2000 } }
        }
    });
    let a = "a".to_string();
    let b = "b".to_string();
    let c = "c".to_string();
    let group_ab = [&a, &b];
    assert!(within_group_ceiling(
        EvalCost {
            thunks: 220,
            bytes: 1000,
            cpu_ms: 0
        },
        &group_ab,
        "x86_64-linux",
        &decisions,
        &policy
    ));
    assert!(!within_group_ceiling(
        EvalCost {
            thunks: 221,
            bytes: 1000,
            cpu_ms: 0
        },
        &group_ab,
        "x86_64-linux",
        &decisions,
        &policy
    ));
    assert!(!within_group_ceiling(
        EvalCost {
            thunks: 220,
            bytes: 1001,
            cpu_ms: 0
        },
        &group_ab,
        "x86_64-linux",
        &decisions,
        &policy
    ));
    // Unlisted check c brings the group ceiling back down to the global limit.
    let group_abc = [&a, &b, &c];
    assert!(!within_group_ceiling(
        EvalCost {
            thunks: 101,
            bytes: 1000,
            cpu_ms: 0
        },
        &group_abc,
        "x86_64-linux",
        &decisions,
        &policy
    ));
    assert!(within_group_ceiling(
        EvalCost {
            thunks: 100,
            bytes: 1000,
            cpu_ms: 0
        },
        &group_abc,
        "x86_64-linux",
        &decisions,
        &policy
    ));
}
