use bloomery_check_storage::store::{read_summary, validate_destination, write_summary};
pub mod health;
pub mod health_report;

use bloomery_check::slow_tests::{duration_sources, slow_tag};
use bloomery_check_support::model::{CheckRecord, FailureDraft, FailureLocation, Notice, Outcome};
use bloomery_check_support::model::{DurationMeasurement, DurationReview, finding};
use bloomery_model::slow_tests::DurationPolicy;
use bloomery_model::slow_tests::DurationSources;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Evaluate after output validation, while failures can still join the run's numbering.
pub fn duration_findings(
    root: &Path,
    policy: &DurationPolicy,
    outcomes: &BTreeMap<String, CheckRecord>,
    rows: &[Value],
    report: Option<&mut Value>,
    no_write: bool,
    notices: &mut Vec<Notice>,
) -> Result<Vec<FailureDraft>, String> {
    let mut failures = Vec::new();
    let sources = if report.is_some()
        || rows.iter().any(|row| {
            row.get("binary").is_some()
                && row.get("test").is_some()
                && row["duration_ms"]
                    .as_f64()
                    .is_some_and(|ms| ms > policy.rust_test as f64)
        }) {
        duration_sources(root, &policy.exceptions)?
    } else {
        DurationSources::default()
    };
    if let Some(report) = report {
        check_cap(report, &sources, policy.cap, &mut failures);
    }
    let built = outcomes
        .values()
        .filter(|check| check.outcome == Outcome::Passed)
        .filter_map(|check| Some((check.id.as_str(), check.timing.as_ref()?.duration_ms)))
        .collect::<BTreeMap<_, _>>();
    if built.is_empty() {
        return Ok(failures);
    }
    let destination = validate_destination(root, &policy.baseline, &Value::Null, &Value::Null)?;
    let previous = bloomery_check_storage::store::read_duration_baseline(&destination)?;
    let mut next = previous.clone();
    let mut review = DurationReview {
        margin: policy.margin,
        percent: policy.percent,
        measured: &previous.measured,
        notices,
        no_write,
        accepted: &mut next.accepted,
        failures: &mut failures,
    };
    for (check, ms) in &built {
        review.measure(
            check,
            DurationMeasurement {
                subject: "derivation".into(),
                ms: *ms,
                limit: policy.check,
                location: None,
                exempt: false,
            },
        );
    }
    for row in rows {
        let check = row["check"].as_str().expect("timing check");
        if built.contains_key(check)
            && let Some(sample) = test_sample(row, policy, &sources)
        {
            review.measure(check, sample);
        }
    }
    next.measured
        .extend(built.keys().map(|check| check.to_string()));
    if !no_write && previous != next {
        let summary =
            json!({"schema_version":1,"accepted_ms":next.accepted,"measured_checks":next.measured});
        write_summary(&destination, &summary)?;
    }
    Ok(failures)
}

fn test_sample(
    row: &Value,
    policy: &DurationPolicy,
    sources: &DurationSources,
) -> Option<DurationMeasurement> {
    let kind = row["kind"].as_str()?;
    let ms = row["duration_ms"].as_f64()?.ceil() as u64;
    let test = row["test"].as_str();
    if kind == "playwright" {
        let file = row["file"].as_str()?;
        let exempt = policy.exceptions.contains(Path::new(file))
            || row["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(slow_tag);
        return Some(DurationMeasurement {
            subject: format!("playwright {file:?} {}", test?),
            ms,
            limit: policy.playwright_test,
            location: Some(FailureLocation {
                path: file.into(),
                line: None,
                column: None,
            }),
            exempt,
        });
    }
    let binary = row["binary"].as_str()?;
    let package = row["check"].as_str()?.split(':').nth(2)?;
    let source = test.and_then(|name| sources.get(package, binary, name, kind == "integration"));
    Some(DurationMeasurement {
        subject: match test {
            Some(name) => format!("{kind} {binary:?} test {name}"),
            None => format!("{kind} {binary:?} binary"),
        },
        ms,
        limit: if test.is_some() {
            policy.rust_test
        } else {
            policy.binary
        },
        location: source.map(|test| FailureLocation {
            path: test.location.path.to_string_lossy().into_owned(),
            line: test.location.line,
            column: test.location.column,
        }),
        exempt: source.is_some_and(|test| test.exempt),
    })
}

fn check_cap(
    report: &mut Value,
    sources: &DurationSources,
    cap: u64,
    failures: &mut Vec<FailureDraft>,
) {
    for entry in report["crates"].as_array_mut().into_iter().flatten() {
        let name = entry["name"].as_str().unwrap_or_default().to_owned();
        let count = sources.count(&name) as u64;
        entry["slow_exceptions"] = json!(count);
        entry["max_slow_exceptions"] = json!(cap);
        if count > cap {
            let message = format!(
                "{name} has {count} slow test exceptions (limit {cap}). Refactor slow tests and remove exceptions."
            );
            failures.push(finding(
                "static:code-health",
                "SlowExceptionLimit",
                &name,
                message,
            ));
        }
    }
}

pub mod evaluation {
    use super::*;
    use bloomery_check_catalog::catalog::{
        EvalBaseline, EvalCost, NixBackend, SystemCatalog, TREEFMT_CHECK_ATTRIBUTE, nix_check_id,
    };
    use bloomery_check_support::interrupt::InterruptFlag;
    use bloomery_check_support::model::{BudgetDecision, budget_decision};
    use bloomery_model::slow_tests::EvalPolicy;
    use sha2::{Digest, Sha256};
    use std::fs;

    use bloomery_check_support::model::{EVALUATION_SUMMARY as SUMMARY, evaluation_finding};

    pub struct Review<'a> {
        pub root: &'a Path,
        pub directory: &'a Path,
        pub backend: &'a dyn NixBackend,
        pub policy: &'a EvalPolicy,
        pub no_write: bool,
        pub force: bool,
        pub interrupt: &'a InterruptFlag,
    }

    fn hash_sources(root: &Path, dir: &Path, hash: &mut Sha256) -> std::io::Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !matches!(
                    entry.file_name().to_str(),
                    Some(".git" | ".jj" | ".direnv" | "node_modules" | "target")
                ) {
                    hash_sources(root, &path, hash)?;
                }
            } else if (kind.is_file() || kind.is_symlink())
                && (path.extension().is_some_and(|ext| ext == "nix")
                    || entry.file_name() == "flake.lock")
            {
                hash.update(
                    path.strip_prefix(root)
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes(),
                );
                hash.update([0]);
                hash.update(Sha256::digest(fs::read(path)?));
            }
        }
        Ok(())
    }

    fn metrics(row: &Value) -> Value {
        json!({"thunks":row["thunks"],"allocated_bytes":row["allocated_bytes"],"cpu_ms":row["cpu_ms"]})
    }

    fn sample(cost: EvalCost, hash: &str) -> Value {
        json!({"thunks":cost.thunks,"allocated_bytes":cost.bytes,"cpu_ms":cost.cpu_ms,"inputs":hash})
    }

    impl Review<'_> {
        pub fn run(
            &self,
            catalogs: &BTreeMap<String, SystemCatalog>,
            selected: &BTreeSet<String>,
            notices: &mut Vec<Notice>,
        ) -> Result<Vec<FailureDraft>, String> {
            let path = validate_destination(self.root, SUMMARY, &Value::Null, &Value::Null)?;
            let previous = read_summary(&path)?
                .unwrap_or_else(|| json!({"schema_version":1,"checks":{},"plans":{}}));
            if previous["schema_version"] != 1
                || !previous["checks"].is_object()
                || !previous["plans"].is_object()
            {
                return Err(format!("invalid {SUMMARY}"));
            }
            let mut next = previous.clone();
            let mut hash = Sha256::new();
            // Invalidate samples taken with selection-dependent anchors.
            hash.update(b"fixed-evaluation-baseline-v1\0");
            hash_sources(self.root, self.root, &mut hash).map_err(|e| e.to_string())?;
            let inputs = format!("{:x}", hash.finalize());
            let mut failures = Vec::new();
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
                let (project, baseline) = catalog.evaluation_targets(&names)?;
                let measure = |attrs: &[String], baseline| {
                    if self.interrupt.is_set() {
                        return Err("evaluation profiling interrupted".into());
                    }
                    self.backend.eval_cost(
                        self.root,
                        system,
                        attrs,
                        baseline,
                        &self.directory.join("eval-stats.json"),
                    )
                };
                let mut common = None;
                for name in project {
                    let id = nix_check_id(system, name);
                    let old = &previous["checks"][&id];
                    let row = &mut next["checks"][&id];
                    if self.force || old["inputs"] != inputs {
                        let base = match common {
                            Some(cost) => cost,
                            None => {
                                let cost = measure(&[], baseline)?;
                                common = Some(cost);
                                cost
                            }
                        };
                        let cost = measure(std::slice::from_ref(name), baseline)?;
                        *row = sample(cost.marginal(base), &inputs);
                        row["accepted"] = old.get("accepted").cloned().unwrap_or_else(|| json!({}));
                    }
                    if let Some(failure) = self.compare(&id, row, old.is_null(), notices)? {
                        failures.push(failure);
                    }
                    rows.push(json!({"check":id,"cost":metrics(row)}));
                }
                // Keep totals separate from marginal samples. A shared dependency
                // may be counted in several samples but only once in this plan.
                let key = format!("{:x}", Sha256::digest(serde_json::to_vec(&names).unwrap()));
                let plans = &mut next["plans"][system];
                if plans.is_null() {
                    *plans = json!({});
                }
                plans
                    .as_object_mut()
                    .ok_or("invalid evaluation plan cache")?
                    .retain(|_, v| v["inputs"] == inputs);
                if self.force || plans[&key].is_null() {
                    plans[&key] = sample(measure(&names, EvalBaseline::Discovery)?, &inputs);
                }
                totals.push(json!({"system":system,"cost":metrics(&plans[&key])}));
            }
            rows.sort_by_key(|row| std::cmp::Reverse(row["cost"]["allocated_bytes"].as_u64()));
            write_summary(
                &self.directory.join("evaluation.json"),
                &json!({"plans":totals,"checks":rows}),
            )?;
            if !self.no_write && next != previous {
                write_summary(&path, &next)?;
            }
            Ok(failures)
        }

        fn compare(
            &self,
            id: &str,
            row: &mut Value,
            first: bool,
            notices: &mut Vec<Notice>,
        ) -> Result<Option<FailureDraft>, String> {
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
                match budget_decision(value, limit, baseline, first, percent, 0) {
                    BudgetDecision::WithinLimit => {
                        accepted.remove(key);
                    }
                    BudgetDecision::Adopt => {
                        if !self.no_write {
                            accepted.insert(key.into(), json!(value));
                        }
                        exceeded = true;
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
                first,
                self.no_write,
                notices,
            ))
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-005"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-006"))]
    fn grandfathered_limits_are_independent_and_retire_on_recovery() {
        let mut review = Review {
            root: Path::new("."),
            directory: Path::new("."),
            backend: &bloomery_check_catalog::catalog::NixCli::default(),
            interrupt: &InterruptFlag::new(),
            force: false,
            no_write: true,
            policy: &EvalPolicy {
                thunks: 100,
                bytes: 1000,
                percent: 10,
            },
        };
        let mut notices = Vec::new();
        let mut row = json!({"thunks":200,"allocated_bytes":900,"cpu_ms":20,"accepted":{}});
        assert!(
            review
                .compare("demo", &mut row.clone(), true, &mut notices)
                .unwrap()
                .is_none()
        );
        assert_eq!(notices.len(), 1);
        review.no_write = false;
        assert!(
            review
                .compare("demo", &mut row, true, &mut notices)
                .unwrap()
                .is_none()
        );
        assert_eq!(row["accepted"], json!({"thunks":200}));
        for (thunks, bytes, fails) in [
            (220, 1000, false),
            (221, 1000, true),
            (220, 1001, true),
            (100, 999, false),
            (101, 999, true),
        ] {
            row["thunks"] = json!(thunks);
            row["allocated_bytes"] = json!(bytes);
            assert_eq!(
                review
                    .compare("demo", &mut row, false, &mut notices)
                    .unwrap()
                    .is_some(),
                fails
            );
        }
        assert_eq!(row["accepted"], json!({}));
    }
}
