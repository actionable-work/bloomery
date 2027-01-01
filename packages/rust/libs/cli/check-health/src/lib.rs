use bloomery_check_storage::store::{matching_replay, replay_rows, validate_destination};
pub mod health;
pub mod health_report;

use bloomery_check::slow_tests::{TestScan, slow_tag};
use bloomery_check_support::model::{CheckRecord, FailureDraft, FailureLocation, Notice, Outcome};
use bloomery_check_support::model::{DurationMeasurement, DurationReview, finding};
use bloomery_policy_model::slow_tests::DurationPolicy;
use bloomery_test_model::DurationSources;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub type Confirm<'a> = dyn FnMut(&str, &str) -> Result<Vec<Value>, String> + 'a;

/// One source scan per formatted run, including any scan failure.
#[derive(Default)]
pub struct DurationInventory(std::sync::OnceLock<Result<DurationSources, String>>);

impl DurationInventory {
    pub fn prepare(&self, scan: Result<TestScan, String>, policy: &DurationPolicy) {
        self.0
            .get_or_init(|| scan?.durations(&policy.exceptions, &policy.roots));
    }

    pub fn load(&self, root: &Path, policy: &DurationPolicy) -> Result<&DurationSources, String> {
        self.0
            .get_or_init(|| TestScan::load(root)?.durations(&policy.exceptions, &policy.roots))
            .as_ref()
            .map_err(Clone::clone)
    }
}

pub struct DurationRun<'a> {
    pub inventory: &'a DurationInventory,
    pub complete: bool,
    pub catalog: Option<&'a [String]>,
    pub adopt: bool,
    pub confirm: &'a mut Confirm<'a>,
}

fn has_slow_test(rows: &[Value], policy: &DurationPolicy) -> bool {
    rows.iter().any(|row| {
        row["binary"].is_string()
            && row["test"].is_string()
            && row["duration_ms"]
                .as_f64()
                .is_some_and(|ms| ms > policy.rust_test as f64)
    })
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
    let sources = if run.catalog.is_some() || report.is_some() || has_slow_test(rows, policy) {
        run.inventory.load(root, policy)?
    } else {
        &DurationSources::default()
    };
    let mut budget = Budgets {
        policy,
        sources,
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
            let key = (drv.clone(), kind.into(), name.into());
            groups.entry(key).or_default().push(row);
        }
    }
    let mut remaining = policy.max_replays;
    let mut confirmations = Vec::new();
    for group in groups.into_values() {
        confirmations.extend(budget.review(&group, &mut run, &mut remaining, &mut failures)?);
    }
    if run.complete {
        prune_durations(&mut budget, rows, &run, outcomes, &mut failures);
    }
    rows.extend(confirmations);
    check_cap(report, &budget, run.catalog, &mut failures)?;
    if run.adopt && previous.accepted != budget.accepted && failures.is_empty() {
        bloomery_check_storage::decisions::write(
            &destination,
            &json!({"schema_version":1,"accepted_ms":budget.accepted}),
        )?;
    }
    Ok(failures)
}

fn prune_durations(
    budget: &mut Budgets<'_>,
    rows: &[Value],
    run: &DurationRun<'_>,
    outcomes: &BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
) {
    let mut live = BTreeMap::<&str, std::collections::BTreeSet<String>>::new();
    for row in rows {
        let Some(id) = row["check"].as_str() else {
            continue;
        };
        if outcomes
            .get(id)
            .is_none_or(|r| r.outcome != Outcome::Passed)
        {
            continue;
        }
        if let Some(sample) = test_sample(row, budget.policy, budget.sources) {
            let subjects = live.entry(id).or_default();
            if row["cpu_time_ms"].is_u64() {
                subjects.insert(format!("{} cpu", sample.subject));
            }
            subjects.insert(sample.subject);
        }
    }
    bloomery_check_selection::generated::prune_durations(
        &mut budget.accepted,
        &live,
        run.catalog,
        run.adopt,
        &budget.policy.baseline,
        failures,
    );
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
    let Some(rest) = subject.strip_prefix("playwright ") else {
        return attr.split_once(':').map_or(attr, |(package, _)| package);
    };
    let mut fields = serde_json::Deserializer::from_str(rest).into_iter::<String>();
    if let Some(Ok(file)) = fields.next()
        && let Some(root) = policy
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
    budget: &Budgets<'_>,
    catalog: Option<&[String]>,
    failures: &mut Vec<FailureDraft>,
) -> Result<(), String> {
    let mut buckets = source_buckets(budget.sources);
    for key in budget.accepted.keys() {
        let (id, subject) = key.split_once(' ').ok_or("invalid duration key")?;
        if !subject.starts_with("playwright ") && !subject.contains("\" test ") {
            continue;
        }
        let attr = id.splitn(3, ':').nth(2).ok_or("missing duration owner")?;
        let name = duration_owner(attr, subject, budget.policy);
        if let Some(ids) = catalog
            && !budget.sources.reasons.contains_key(name)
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
    report_buckets(report, buckets, budget.policy.cap, failures);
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
        &Budgets {
            sources: &DurationSources::default(),
            policy: &policy,
            accepted: entries,
        },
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
