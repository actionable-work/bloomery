mod pruning;

use bloomery_check_catalog::catalog::{
    EvalBaseline, EvalSamples, NixBackend, Projection, SystemCatalog, TREEFMT_CHECK_ATTRIBUTE,
    nix_check_id,
};
use bloomery_check_storage::decisions::EvaluationCache;
use bloomery_check_storage::store::write_artifact;
use bloomery_check_support::interrupt::CancellationToken;
use bloomery_check_support::model::{
    BudgetDecision, FailureDraft, Notice, budget_decision, evaluation_finding,
};
use bloomery_policy_model::slow_tests::EvalPolicy;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use pruning::{EvalBatchContext, prune_groups};

pub struct Review<'a> {
    pub cache: &'a Path,
    pub single_projection: bool,
    pub jobs: usize,
    pub tracker: &'a bloomery_check_scheduler::scheduler::WorkerTracker,
    pub root: &'a Path,
    pub directory: &'a Path,
    pub backend: &'a dyn NixBackend,
    pub policy: &'a EvalPolicy,
    pub force: bool,
    pub cancellation: &'a CancellationToken,
}

#[derive(Default)]
pub struct ReviewResult {
    pub findings: Vec<FailureDraft>,
    pub incomplete: Option<String>,
}

pub fn reduce(
    review: Result<ReviewResult, String>,
    mode: bloomery_cli_types::EvalCosts,
    notices: &mut Vec<Notice>,
) -> Result<Vec<FailureDraft>, String> {
    let warnings_only = mode == bloomery_cli_types::EvalCosts::Report;
    let review = review.unwrap_or_else(|error| ReviewResult {
        incomplete: Some(error),
        ..Default::default()
    });
    if let Some(error) = review.incomplete {
        if !mode.background() {
            return Err(format!("Unable to check evaluation costs: {error}"));
        }
        notices.push(Notice {
            code: "EvalCostIncomplete".into(),
            message: format!(
                "{}evaluation profiling incomplete ({error}). Remaining samples skipped.",
                if warnings_only { "warning: " } else { "note: " }
            ),
        });
    }
    if !warnings_only {
        return Ok(review.findings);
    }
    notices.extend(review.findings.into_iter().map(|finding| Notice {
        code: finding.code,
        message: format!("warning: {}", finding.message),
    }));
    Ok(Vec::new())
}

struct SystemSamples {
    incomplete: Option<String>,
    total: Option<Value>,
    checks: Vec<(String, Value)>,
}

impl Review<'_> {
    fn run_eval_batch(
        &self,
        system: &str,
        cache: &EvaluationCache<'_>,
        samples: &mut EvalSamples,
        stats_seq: &mut usize,
        requests: Vec<(String, Projection, Vec<String>, EvalBaseline)>,
    ) -> Result<(), String> {
        let start_seq = *stats_seq;
        *stats_seq += requests.len();
        let samples = std::sync::Mutex::new(samples);
        bloomery_check_scheduler::scheduler::try_map(
            &requests,
            self.jobs,
            self.tracker,
            self.cancellation,
            |index, (key, kind, attrs, baseline), pool| {
                if pool.is_canceled() {
                    return Err("evaluation profiling interrupted".to_string());
                }
                let stats = self
                    .directory
                    .join(format!("eval-stats-{}.json", start_seq + index));
                let cost = self
                    .backend
                    .eval_cost(self.root, system, attrs, *baseline, &stats, pool)?;
                samples
                    .lock()
                    .unwrap()
                    .record(key, kind, cost, |key, cost| cache.publish(key, cost))
            },
        )
        .map(|_| ())
    }

    fn system_samples(
        &self,
        system: &str,
        catalog: &SystemCatalog,
        names: &[String],
        inputs: &str,
        decisions: &Value,
        remaining: &mut usize,
    ) -> Result<SystemSamples, String> {
        let cache = EvaluationCache {
            directory: self.cache,
            force: self.force,
        };
        let (project, baseline) = catalog.evaluation_targets(names)?;
        let key = |kind: &str, attrs: &[String]| {
            let bytes = serde_json::to_vec(&(inputs, system, kind, attrs)).unwrap();
            format!("{:x}", Sha256::digest(bytes))
        };
        let mut samples = EvalSamples::default();
        let plan_key = key("plan", names);
        let plan_cached = cache.read(&plan_key)?;
        if let Some(row) = plan_cached {
            samples.rows.insert(plan_key.clone(), row);
        }
        let anchor = match baseline {
            EvalBaseline::Workspace => "workspace",
            EvalBaseline::Discovery => "discovery",
        };
        let anchor_key = key(anchor, &[]);
        let mut checks = Vec::new();
        let mut misses: Vec<&String> = Vec::new();
        for name in project {
            let attrs = std::slice::from_ref(name);
            let check_key = key(anchor, attrs);
            if let Some(row) = cache.read(&check_key)? {
                samples.rows.insert(check_key.clone(), row);
            } else {
                misses.push(name);
            }
            checks.push((nix_check_id(system, name), check_key));
        }
        samples.anchor = cache.read(&anchor_key)?;
        let mut stats_seq = 0usize;
        let mut incomplete;
        let mut error = None;

        if !self.force && misses.len() >= 3 {
            let mut setup = Vec::new();
            if plan_cached.is_none() {
                setup.push((
                    plan_key.clone(),
                    Projection::Plan,
                    names.to_vec(),
                    EvalBaseline::Discovery,
                ));
            }
            if samples.anchor.is_none() {
                setup.push((anchor_key, Projection::Anchor, Vec::new(), baseline));
            }
            incomplete = setup.len() > *remaining;
            setup.truncate(*remaining);
            *remaining -= setup.len();
            if !setup.is_empty() {
                error = self
                    .run_eval_batch(system, &cache, &mut samples, &mut stats_seq, setup)
                    .err();
            }
            let mut leaves = Vec::new();
            if error.is_none()
                && let Some(anchor_cost) = samples.anchor
            {
                let ctx = EvalBatchContext {
                    system,
                    baseline,
                    inputs,
                    anchor,
                    names,
                    decisions,
                    cache: &cache,
                    policy: self.policy,
                };
                let plan_cost = samples.rows.get(&plan_key).copied();
                let (found, more, err) = prune_groups(
                    self,
                    &ctx,
                    anchor_cost,
                    plan_cost,
                    misses,
                    remaining,
                    &mut stats_seq,
                )?;
                leaves = found;
                incomplete |= more;
                error = err;
            }
            if error.is_none() && !leaves.is_empty() {
                let mut requests: Vec<_> = leaves
                    .into_iter()
                    .map(|name| {
                        let attrs = vec![name.clone()];
                        (key(anchor, &attrs), Projection::Check, attrs, baseline)
                    })
                    .collect();
                incomplete |= requests.len() > *remaining;
                requests.truncate(*remaining);
                *remaining -= requests.len();
                if !requests.is_empty() {
                    error = self
                        .run_eval_batch(system, &cache, &mut samples, &mut stats_seq, requests)
                        .err();
                }
            }
        } else {
            let mut requests = Vec::new();
            if plan_cached.is_none() {
                requests.push((
                    plan_key.clone(),
                    Projection::Plan,
                    names.to_vec(),
                    EvalBaseline::Discovery,
                ));
            }
            if samples.anchor.is_none() && !misses.is_empty() {
                requests.push((anchor_key, Projection::Anchor, Vec::new(), baseline));
            }
            for name in misses {
                let attrs = vec![name.clone()];
                requests.push((key(anchor, &attrs), Projection::Check, attrs, baseline));
            }
            incomplete = requests.len() > *remaining;
            requests.truncate(*remaining);
            *remaining -= requests.len();
            error = self
                .run_eval_batch(system, &cache, &mut samples, &mut stats_seq, requests)
                .err();
        }

        // Cancellation can leave complete marginals alongside pending ones.
        let mut rows = samples.rows;
        Ok(SystemSamples {
            incomplete: error.or_else(|| {
                incomplete.then(|| "additional projections remain for the next run".into())
            }),
            total: rows.remove(&plan_key).map(|cost| cost.metrics()),
            checks: checks
                .into_iter()
                .filter_map(|(id, key)| rows.remove(&key).map(|cost| (id, cost.metrics())))
                .collect(),
        })
    }

    fn input_digest(&self) -> Result<String, String> {
        let mut hash = Sha256::new();
        hash.update(self.backend.nix_version(self.root, self.cancellation)?);
        hash.update([0]);
        hash.update(b"fixed-evaluation-baseline-v2\0");
        bloomery_check_support::model::visit_evaluation_inputs(self.root, &mut |path| {
            if self.cancellation.is_canceled() {
                return Err(std::io::Error::other("evaluation profiling canceled"));
            }
            let relative = path.strip_prefix(self.root).unwrap();
            hash.update(relative.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(Sha256::digest(fs::read(path)?));
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        Ok(format!("{:x}", hash.finalize()))
    }

    pub fn run(
        &self,
        catalogs: &BTreeMap<String, SystemCatalog>,
        selected: &BTreeSet<String>,
        decisions: &mut Value,
    ) -> Result<ReviewResult, String> {
        let inputs = self.input_digest()?;
        let mut remaining = if self.single_projection {
            1
        } else {
            usize::MAX
        };
        let mut review = ReviewResult::default();
        let mut rows = Vec::new();
        let mut totals = Vec::new();
        for (system, catalog) in catalogs {
            let prefix = format!("nix:{system}:");
            let names = selected
                .iter()
                .filter_map(|id| id.strip_prefix(&prefix))
                .filter(|name| *name != TREEFMT_CHECK_ATTRIBUTE)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if names.is_empty() {
                continue;
            }
            let samples =
                self.system_samples(system, catalog, &names, &inputs, decisions, &mut remaining)?;
            if let Some(error) = samples.incomplete {
                review.incomplete.get_or_insert(error);
                remaining = 0;
            }
            if let Some(total) = samples.total {
                totals.push(json!({"system":system,"cost":total}));
            }
            for (id, mut row) in samples.checks {
                row["accepted"] = decisions["checks"][&id]
                    .get("accepted")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if let Some(failure) = self.compare(&id, &mut row)? {
                    review.findings.push(failure);
                }
                let accepted = row.as_object_mut().unwrap().remove("accepted").unwrap();
                if accepted != json!({}) {
                    decisions["checks"][&id] = json!({"accepted":accepted});
                }
                rows.push(json!({"check":id,"cost":row}));
            }
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row["cost"]["allocated_bytes"].as_u64()));
        write_artifact(
            &self.directory.join("evaluation.toml"),
            &json!({"plans":totals,"checks":rows}),
        )?;
        Ok(review)
    }

    fn compare(&self, id: &str, row: &mut Value) -> Result<Option<FailureDraft>, String> {
        let mut exceeded = false;
        let mut comparisons = Vec::new();
        let cpu = row["cpu_ms"].as_u64().ok_or("invalid evaluation CPU")?;
        for (key, limit) in [
            ("thunks", self.policy.thunks),
            ("allocated_bytes", self.policy.bytes),
        ] {
            let value = row[key].as_u64().ok_or("invalid evaluation sample")?;
            let accepted = row["accepted"]
                .as_object_mut()
                .ok_or("invalid evaluation baseline")?;
            let baseline = accepted
                .get(key)
                .map(|v| v.as_u64().ok_or("invalid evaluation allowance"))
                .transpose()?;
            comparisons.push(format!(
                "{value} {key} (limit {limit}, baseline {})",
                baseline.map_or_else(|| "none".into(), |n| n.to_string())
            ));
            let percent = if baseline.is_some_and(|base| base > limit) {
                self.policy.percent
            } else {
                0
            };
            match budget_decision(
                value,
                limit,
                baseline,
                self.force && baseline.is_none(),
                percent,
                0,
            ) {
                BudgetDecision::WithinLimit => {}
                BudgetDecision::Adopt => {
                    accepted.insert(key.into(), json!(value));
                }
                BudgetDecision::Exceeded(_) => exceeded = true,
                BudgetDecision::WithinMargin => {}
            }
        }
        if !exceeded {
            return Ok(None);
        }
        Ok(evaluation_finding(
            id,
            &comparisons,
            cpu,
            self.policy.percent,
        ))
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-014"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-015"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-013"))]
fn only_initialization_adopts_and_recovery_preserves() {
    let mut review = Review {
        tracker: &Default::default(),
        cache: Path::new("."),
        single_projection: false,
        jobs: 1,
        root: Path::new("."),
        directory: Path::new("."),
        backend: &bloomery_check_catalog::catalog::NixCli::default(),
        cancellation: &CancellationToken::new(Default::default()),
        force: false,
        policy: &EvalPolicy {
            thunks: 100,
            bytes: 1000,
            percent: 10,
        },
    };

    let mut row = json!({"thunks":200,"allocated_bytes":900,"cpu_ms":20,"accepted":{}});
    assert!(review.compare("demo", &mut row.clone()).unwrap().is_some());
    review.force = true;
    assert!(review.compare("demo", &mut row).unwrap().is_none());
    assert_eq!(row["accepted"], json!({"thunks":200}));
    review.force = false;
    for (thunks, bytes, fails) in [
        (220, 1000, false),
        (221, 1000, true),
        (220, 1001, true),
        (100, 999, false),
        (101, 999, false),
    ] {
        row["thunks"] = json!(thunks);
        row["allocated_bytes"] = json!(bytes);
        assert_eq!(review.compare("demo", &mut row).unwrap().is_some(), fails);
    }
    assert_eq!(row["accepted"], json!({"thunks":200}));
}
