use bloomery_check_storage::store::{
    matching_replay, read_summary, replay_rows, validate_destination, write_summary,
};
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

pub type Confirm<'a> = dyn FnMut(&str, &str) -> Result<Vec<Value>, String> + 'a;

pub struct DurationRun<'a> {
    pub catalog: Option<&'a [String]>,
    pub adopt: bool,
    pub confirm: &'a mut Confirm<'a>,
}

pub fn duration_findings(
    root: &Path,
    policy: &DurationPolicy,
    outcomes: &BTreeMap<String, CheckRecord>,
    rows: &mut Vec<Value>,
    report: Option<&mut Value>,
    mut run: DurationRun<'_>,
    notices: &mut Vec<Notice>,
) -> Result<Vec<FailureDraft>, String> {
    let destination = validate_destination(root, &policy.baseline, &Value::Null, &Value::Null)?;
    let previous = bloomery_check_storage::store::read_duration_baseline(&destination)?;
    let sources = if run.catalog.is_some()
        || report.is_some()
        || rows.iter().any(|row| {
            row["binary"].is_string()
                && row["test"].is_string()
                && row["duration_ms"]
                    .as_f64()
                    .is_some_and(|ms| ms > policy.rust_test as f64)
        }) {
        duration_sources(root, &policy.exceptions, &policy.roots)?
    } else {
        DurationSources::default()
    };
    let mut budget = Budgets {
        policy,
        sources: &sources,
        accepted: previous.accepted.clone(),
    };
    let mut failures = Vec::new();
    let mut groups = BTreeMap::<(String, String, String), Vec<&Value>>::new();
    for (id, check) in outcomes {
        if check.outcome != Outcome::Passed {
            continue;
        }
        let Some(t) = &check.timing else { continue };
        notices.extend(bloomery_check_support::model::check_duration_warning(
            id,
            t.duration_ms,
            policy.check,
            policy.percent,
            policy.margin,
        ));
        let drv = t.derivation.as_ref().unwrap_or(id);
        for row in rows.iter().filter(|r| r["check"] == *id) {
            let kind = row["kind"].as_str().unwrap_or_default();
            let name = row["binary"].as_str().unwrap_or_default();
            groups
                .entry((drv.clone(), kind.into(), name.into()))
                .or_default()
                .push(row);
        }
    }
    let mut remaining = policy.max_replays;
    let mut confirmations = Vec::new();
    for group in groups.into_values() {
        confirmations.extend(budget.review(&group, &mut run, &mut remaining, &mut failures)?);
    }
    rows.extend(confirmations);
    check_cap(
        report,
        &sources,
        policy,
        &budget.accepted,
        run.catalog,
        &mut failures,
    )?;
    if run.adopt && previous.accepted != budget.accepted && failures.is_empty() {
        write_summary(
            &destination,
            &json!({"schema_version":1,"accepted_ms":budget.accepted}),
        )?;
    }
    Ok(failures)
}

struct Budgets<'a> {
    policy: &'a DurationPolicy,
    sources: &'a DurationSources,
    accepted: BTreeMap<String, u64>,
}

impl Budgets<'_> {
    fn compare(&mut self, rows: &[&Value], adopt: bool) -> Vec<FailureDraft> {
        let mut failures = Vec::new();
        let mut review = DurationReview {
            margin: self.policy.margin,
            percent: self.policy.percent,
            multiplier: self.policy.multiplier,
            adopt,
            accepted: &mut self.accepted,
            failures: &mut failures,
        };
        for row in rows {
            if matches!(row["status"].as_str(), Some("ignored" | "skipped")) {
                continue;
            }
            let Some(sample) = test_sample(row, self.policy, self.sources) else {
                continue;
            };
            let check = row["check"].as_str().unwrap();
            if let Some(cpu) = row["cpu_time_ms"].as_u64() {
                review.measure(
                    check,
                    DurationMeasurement {
                        subject: format!("{} cpu", sample.subject),
                        ms: cpu,
                        limit: self.policy.binary.saturating_mul(4),
                        location: None,
                        exempt: false,
                    },
                );
            }
            review.measure(check, sample);
        }
        failures
    }

    fn review(
        &mut self,
        group: &[&Value],
        run: &mut DurationRun<'_>,
        remaining: &mut u64,
        failures: &mut Vec<FailureDraft>,
    ) -> Result<Vec<Value>, String> {
        let no_replay = Ok(Vec::new());
        let original = self.compare(group, false);
        if original.is_empty() {
            return no_replay;
        }
        if !eligible(group, &original) {
            failures.extend(self.compare(group, run.adopt));
            return no_replay;
        }
        if *remaining == 0 {
            failures.extend(original);
            return no_replay;
        }
        *remaining -= 1;
        let (id, selector) = replay_target(group[0])?;
        let replay = match (run.confirm)(id, &selector) {
            Ok(samples) => replay_rows(group, &samples)?,
            Err(error) => {
                failures.push(finding(id, "DurationReplayFailed", &selector, error));
                return no_replay;
            }
        };
        let refs = replay.iter().collect::<Vec<_>>();
        if matching_replay(group, &refs) {
            self.review_confirmation(&refs, &original, run.adopt, failures);
        } else {
            failures.push(finding(
                id,
                "DurationReplayFailed",
                &selector,
                "Missing or changed confirmation coverage".into(),
            ));
        }
        Ok(replay)
    }

    fn review_confirmation(
        &mut self,
        refs: &[&Value],
        original: &[FailureDraft],
        adopt: bool,
        failures: &mut Vec<FailureDraft>,
    ) {
        let repeated = self.compare(refs, false);
        for f in repeated {
            if !cpu(&f)
                && !original
                    .iter()
                    .any(|o| o.check == f.check && o.subject == f.subject)
            {
                continue;
            }
            if adopt && !cpu(&f) {
                let Some(row) = refs.iter().find(|r| {
                    r["check"] == f.check
                        && test_sample(r, self.policy, self.sources)
                            .is_some_and(|s| Some(s.subject) == f.subject)
                }) else {
                    failures.push(finding(
                        &f.check,
                        "DurationReplayFailed",
                        f.subject.as_deref().unwrap_or_default(),
                        "Missing confirmation sample".into(),
                    ));
                    continue;
                };
                failures.extend(self.compare(&[row], true));
            } else {
                failures.push(f)
            }
        }
    }
}

fn replay_target(row: &Value) -> Result<(&str, String), String> {
    let check = row["check"].as_str().ok_or("missing replay check")?;
    let kind = row["kind"].as_str().ok_or("missing replay kind")?;
    let binary = row["binary"].as_str().ok_or("missing replay binary")?;
    Ok((check, format!("{kind}:{binary}")))
}

fn cpu(f: &FailureDraft) -> bool {
    f.subject
        .as_deref()
        .is_some_and(|s| s.ends_with(" binary cpu"))
}

fn eligible(group: &[&Value], failures: &[FailureDraft]) -> bool {
    !failures.iter().any(cpu)
        && group
            .iter()
            .all(|r| matches!(r["status"].as_str(), Some("ok" | "ignored")))
        && group
            .iter()
            .any(|r| r["test"].is_null() && r["plain_runner"] == true && r["cpu_time_ms"].is_u64())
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

type Buckets = BTreeMap<String, Vec<String>>;

fn source_buckets(sources: &DurationSources) -> Buckets {
    let mut buckets = Buckets::new();
    for (owner, reasons) in &sources.reasons {
        let entries = buckets.entry(owner.clone()).or_default();
        for reason in reasons {
            let line = reason.line.unwrap_or(0);
            let column = reason.column.unwrap_or(0);
            entries.push(format!("{}:{line}:{column}", reason.path.display()));
        }
    }
    buckets
}

fn duration_owner<'a>(attr: &'a str, subject: &str, policy: &'a DurationPolicy) -> &'a str {
    if !subject.starts_with("playwright ") {
        return attr.split_once(':').map_or(attr, |(package, _)| package);
    }
    if let Some(file) = subject.strip_prefix("playwright ").and_then(|s| {
        serde_json::Deserializer::from_str(s)
            .into_iter::<String>()
            .next()?
            .ok()
    }) && let Some(root) = policy
        .roots
        .iter()
        .filter(|r| Path::new(&file).starts_with(r))
        .max_by_key(|r| r.components().count())
    {
        return root.to_str().unwrap_or(attr);
    }
    attr
}

fn check_cap(
    report: Option<&mut Value>,
    sources: &DurationSources,
    policy: &DurationPolicy,
    accepted: &BTreeMap<String, u64>,
    catalog: Option<&[String]>,
    failures: &mut Vec<FailureDraft>,
) -> Result<(), String> {
    let mut buckets = source_buckets(sources);
    for key in accepted.keys() {
        let (id, subject) = key.split_once(' ').ok_or("invalid duration key")?;
        if subject == "derivation"
            || (!subject.starts_with("playwright ") && !subject.contains("\" test "))
        {
            continue;
        }
        let attr = id.splitn(3, ':').nth(2).ok_or("missing duration owner")?;
        let name = duration_owner(attr, subject, policy);
        if let Some(ids) = catalog
            && !sources.reasons.contains_key(name)
            && !ids.iter().any(|id| id.splitn(3, ':').nth(2) == Some(attr))
        {
            failures.push(finding(
                "static:duration",
                "DurationOwnerMissing",
                key,
                format!("No crate or suite owns {key}"),
            ));
            continue;
        }
        buckets.entry(name.into()).or_default().push(key.clone());
    }
    report_buckets(report, buckets, policy.cap, failures);
    Ok(())
}

fn report_buckets(
    report: Option<&mut Value>,
    buckets: Buckets,
    cap: u64,
    failures: &mut Vec<FailureDraft>,
) {
    let has_health = report.is_some();

    if let Some(report) = report {
        for entry in report["crates"].as_array_mut().into_iter().flatten() {
            let name = entry["name"].as_str().unwrap_or_default();
            entry["slow_exceptions"] = json!(buckets.get(name).map_or(0, Vec::len));
            entry["max_slow_exceptions"] = json!(cap);
        }
    }
    for (owner, mut reasons) in buckets {
        if reasons.len() as u64 > cap {
            reasons.sort();
            let message = format!(
                "{owner} has {} slow test exceptions (limit {cap}): {}",
                reasons.len(),
                reasons.join(", ")
            );
            failures.push(finding(
                if has_health {
                    "static:code-health"
                } else {
                    "static:duration"
                },
                "SlowExceptionLimit",
                &owner,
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
            _notices: &mut Vec<Notice>,
        ) -> Result<Vec<FailureDraft>, String> {
            let path = validate_destination(self.root, SUMMARY, &Value::Null, &Value::Null)?;
            let mut decisions = read_summary(&path)?
                .as_ref()
                .map(bloomery_check_storage::decisions::evaluation)
                .transpose()?
                .unwrap_or_else(|| json!({"schema_version":2,"checks":{}}));
            let original = decisions.clone();
            let (cache, mut next) =
                bloomery_check_storage::decisions::evaluation_cache(self.directory)?;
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

                    let row = &mut next["checks"][&id];
                    if self.force || !bloomery_check_storage::decisions::valid_sample(row, &inputs)
                    {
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
                    }
                    row["accepted"] = decisions["checks"][&id]
                        .get("accepted")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    if let Some(failure) = self.compare(&id, row)? {
                        failures.push(failure);
                    }
                    let accepted = row.as_object_mut().unwrap().remove("accepted").unwrap();
                    if accepted != json!({}) {
                        decisions["checks"][&id] = json!({"accepted":accepted});
                    }
                    rows.push(json!({"check":id,"cost":metrics(row)}));
                }
                // Keep totals separate from marginal samples. A shared dependency
                // may be counted in several samples but only once in this plan.
                let key = format!("{:x}", Sha256::digest(serde_json::to_vec(&names).unwrap()));
                let plans = &mut next["plans"][system];
                if !plans.is_object() {
                    *plans = json!({});
                }
                plans
                    .as_object_mut()
                    .ok_or("invalid evaluation plan cache")?
                    .retain(|_, v| v["inputs"] == inputs);
                if self.force
                    || !bloomery_check_storage::decisions::valid_sample(&plans[&key], &inputs)
                {
                    plans[&key] = sample(measure(&names, EvalBaseline::Discovery)?, &inputs);
                }
                totals.push(json!({"system":system,"cost":metrics(&plans[&key])}));
            }
            rows.sort_by_key(|row| std::cmp::Reverse(row["cost"]["allocated_bytes"].as_u64()));
            write_summary(
                &self.directory.join("evaluation.json"),
                &json!({"plans":totals,"checks":rows}),
            )?;
            write_summary(&cache, &next)?;
            if self.force && !self.no_write {
                decisions["checks"]
                    .as_object_mut()
                    .ok_or("missing checks")?
                    .retain(|id, _| {
                        let Some((system, attr)) =
                            id.strip_prefix("nix:").and_then(|s| s.split_once(':'))
                        else {
                            return false;
                        };
                        catalogs.get(system).is_none_or(|catalog| {
                            catalog.attributes.iter().any(|name| name == attr)
                        })
                    });
            }
            if self.force && !self.no_write && decisions != original {
                write_summary(&path, &decisions)?;
            }
            Ok(failures)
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
                    self.force && !self.no_write && baseline.is_none(),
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

        let mut row = json!({"thunks":200,"allocated_bytes":900,"cpu_ms":20,"accepted":{}});
        assert!(review.compare("demo", &mut row.clone()).unwrap().is_some());
        review.force = true;
        review.no_write = false;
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
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-029"))]
fn rejects_unowned_recorded_cases() {
    let policy = DurationPolicy {
        baseline: String::new(),
        binary: 1,
        rust_test: 1,
        playwright_test: 1,
        check: 1,
        percent: 0,
        margin: 0,
        multiplier: 3,
        max_replays: 3,
        cap: 5,
        exceptions: Default::default(),
        roots: vec![],
    };
    let entries = [("nix:host:gone unit \"a\" test b".into(), 100)].into();
    let mut failures = Vec::new();
    check_cap(
        None,
        &DurationSources::default(),
        &policy,
        &entries,
        Some(&[]),
        &mut failures,
    )
    .unwrap();
    let key = r#"nix:host:gone unit "a" test b"#;
    assert_eq!(
        failures,
        [finding(
            "static:duration",
            "DurationOwnerMissing",
            key,
            format!("No crate or suite owns {key}")
        )]
    );
}
