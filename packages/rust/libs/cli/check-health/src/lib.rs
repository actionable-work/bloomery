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

#[derive(Clone, Default, PartialEq)]
struct Baseline {
    accepted: BTreeMap<String, u64>,
    measured: BTreeSet<String>,
}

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
    let destination =
        health::validate_destination(root, &policy.baseline, &Value::Null, &Value::Null)?;
    let previous = read_baseline(&destination)?;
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
        let mut bytes = serde_json::to_vec_pretty(&summary).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        bloomery_check_storage::store::atomic_replace(&destination, &bytes)?;
    }
    Ok(failures)
}

fn read_baseline(path: &Path) -> Result<Baseline, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Baseline::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if value["schema_version"] != 1 {
        return Err("unsupported test duration summary version".into());
    }
    let entries = value
        .get_mut("accepted_ms")
        .ok_or("missing accepted_ms in duration summary")?;
    let accepted: BTreeMap<String, u64> =
        serde_json::from_value(entries.take()).map_err(|e| e.to_string())?;
    let mut measured: BTreeSet<String> = value
        .get_mut("measured_checks")
        .map(|checks| serde_json::from_value(checks.take()))
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    // Older summaries only identify checks that exceeded a limit.
    measured.extend(
        accepted
            .keys()
            .filter_map(|key| key.split_once(' ').map(|(id, _)| id.to_owned())),
    );
    Ok(Baseline { accepted, measured })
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
