use bloomery_check_details::normalize_display_text;
use bloomery_check_model::{
    CheckRecord, FailureRecord, OUTPUT_BYTE_LIMIT, RunRecord, RunStatus, page_window, truncate_utf8,
};
use bloomery_check_presentation::RunStatusExt;
use bloomery_cli_output::Status;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedPage {
    pub value: Value,
    pub bytes: Vec<u8>,
    pub offset: usize,
    pub next: Option<usize>,
}

pub fn error_document(code: &str, message: &str, run: Option<&str>) -> Value {
    let (message, _) = truncate_utf8(message, 2048);
    let details = run.map(|run| json!({ "run": run }));
    bloomery_cli_output::error_envelope(
        Some("check"),
        None,
        Status::Error,
        code,
        "check",
        &message,
        details,
    )
}

fn envelope_bytes(operation: &str, status: Status, payload: &Value) -> Vec<u8> {
    let envelope = bloomery_cli_output::success_envelope(
        "check",
        Some(operation),
        status,
        payload.clone(),
        Vec::new(),
    );
    compact_json(&envelope).unwrap_or_default()
}

pub fn compact_json(value: &Value) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|error| format!("unable to serialize check output: {error}"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Grow a page one entry at a time, up to `desired_count`, while its envelope
/// fits [`OUTPUT_BYTE_LIMIT`]. Returns the largest fitting document, starting
/// from the empty page, and its entry count.
fn largest_fitting_page(
    operation: &str,
    status: Status,
    desired_count: usize,
    mut document: impl FnMut(usize) -> Value,
) -> (Value, usize) {
    let mut count = 0;
    let mut value = document(count);
    while count < desired_count {
        let candidate = document(count + 1);
        if envelope_bytes(operation, status, &candidate).len() > OUTPUT_BYTE_LIMIT {
            break;
        }
        count += 1;
        value = candidate;
    }
    (value, count)
}

/// Record the continuation offset for `count` entries shown from `offset` of
/// `total`, and render the final envelope bytes.
fn finish_page(
    operation: &str,
    status: Status,
    mut value: Value,
    offset: usize,
    count: usize,
    total: usize,
) -> BoundedPage {
    let next = (offset + count < total).then_some(offset + count);
    value["next"] = next.map_or(Value::Null, |offset| json!(offset));
    let bytes = envelope_bytes(operation, status, &value);
    BoundedPage {
        value,
        bytes,
        offset,
        next,
    }
}

pub fn timings(
    record: &RunRecord,
    limit: usize,
    json_mode: bool,
    mut evaluation: Option<Value>,
) -> Vec<u8> {
    // Reserve room for build timings even with unusually long attribute names.
    if let Some(costs) = &mut evaluation {
        let mut remaining = OUTPUT_BYTE_LIMIT / 2;
        for group in ["plans", "checks"] {
            if let Some(rows) = costs[group].as_array_mut() {
                if group == "checks" {
                    rows.truncate(limit);
                }
                let count = rows
                    .iter()
                    .take_while(|row| {
                        let Some(left) = remaining.checked_sub(row.to_string().len() + 1) else {
                            return false;
                        };
                        remaining = left;
                        true
                    })
                    .count();
                rows.truncate(count);
            }
        }
    }
    let mut builds = record
        .outcomes
        .iter()
        .filter_map(|check| check.timing.as_ref().map(|timing| (&check.id, timing)))
        .collect::<Vec<_>>();
    builds.sort_by_key(|(id, timing)| (std::cmp::Reverse(timing.duration_ms), *id));
    let (value, count) = largest_fitting_page(
        "timings",
        Status::Succeeded,
        limit.min(builds.len()),
        |count| {
            let rows = builds[..count]
                .iter()
                .map(|(id, timing)| {
                    json!({
                        "check": id,
                        "started_ms": timing.started_ms,
                        "duration_ms": timing.duration_ms
                    })
                })
                .collect::<Vec<_>>();
            let mut page = json!({"run": record.id, "total_ms": record.total_ms, "timings": rows});
            if !record.wait_ms.is_empty() {
                page["wait_ms"] = json!(record.wait_ms);
            }
            if let Some(costs) = &evaluation {
                page["evaluation"] = costs.clone();
            }
            page
        },
    );
    if json_mode {
        return envelope_bytes("timings", Status::Succeeded, &value);
    }
    let mut text = format!("Run {}  total {} ms\n", record.id, record.total_ms);
    for (kind, ms) in &record.wait_ms {
        text.push_str(&format!("Waited for {kind}  {ms} ms\n"));
    }
    if let Some(costs) = evaluation {
        for (group, key, label) in [
            ("plans", "system", "Plan evaluation"),
            ("checks", "check", "Evaluation"),
        ] {
            for row in costs[group].as_array().into_iter().flatten() {
                let cost = &row["cost"];
                text.push_str(&format!(
                    "{label} {}  {} thunks  {} allocated bytes  {} ms CPU\n",
                    safe_field(row[key].as_str().unwrap_or_default(), 2048),
                    cost["thunks"],
                    cost["allocated_bytes"],
                    cost["cpu_ms"]
                ));
            }
        }
    }
    for (id, timing) in &builds[..count] {
        text.push_str(&format!(
            "{:>8} ms  {}\n",
            timing.duration_ms,
            safe_field(id, 2048)
        ));
    }
    if builds.is_empty() {
        text.push_str("No measured check builds.\n");
    }
    text.into_bytes()
}

pub fn test_timings(
    record: &RunRecord,
    mut rows: Vec<Value>,
    tests: bool,
    limit: usize,
    json_mode: bool,
) -> Vec<u8> {
    let unbuilt = record
        .outcomes
        .iter()
        .filter(|check| check.id.starts_with("nix:") && check.timing.is_none())
        .count();
    rows.retain(|row| {
        row["attempt"] != 2 && row["test"].is_string() == tests && row["duration_ms"].is_number()
    });
    rows.sort_by(|a, b| {
        b["duration_ms"]
            .as_f64()
            .partial_cmp(&a["duration_ms"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| timing_identity(a).cmp(&timing_identity(b)))
    });
    rows.truncate(limit);
    let view = if tests { "tests" } else { "binaries" };
    if json_mode {
        return test_timings_json(record, view, unbuilt, &rows);
    }
    let mut text = format!("Run {}  total {} ms\n", record.id, record.total_ms);
    if unbuilt > 0 {
        text.push_str(&format!(
            "Checks without test records because they were not built: {unbuilt}\n"
        ));
    }
    if rows.is_empty() {
        text.push_str(&format!("No measured {view}.\n"));
    }
    for row in rows {
        let (check, source, name) = timing_identity(&row);
        let line = format!(
            "{:>8} ms{}  {}  {}  {}  {}\n",
            row["duration_ms"].as_f64().unwrap_or_default(),
            row["cpu_time_ms"]
                .as_u64()
                .map(|ms| format!("  CPU {ms} ms"))
                .unwrap_or_default(),
            safe_field(row["status"].as_str().unwrap_or_default(), 128),
            safe_field(check, 2048),
            safe_field(source, 2048),
            safe_field(name, 2048)
        );
        if text.len() + line.len() > OUTPUT_BYTE_LIMIT {
            break;
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text.into_bytes()
}

fn test_timings_json(record: &RunRecord, view: &str, unbuilt: usize, rows: &[Value]) -> Vec<u8> {
    let (mut value, count) =
        largest_fitting_page("timings", Status::Succeeded, rows.len(), |count| {
            json!({
                "run": record.id, "total_ms": record.total_ms, "view": view,
                "unbuilt_checks": unbuilt, "timings": &rows[..count]
            })
        });
    // Keep an unusually long top result identifiable within the output budget.
    if count == 0
        && let Some(Value::Object(first)) = rows.first()
    {
        let mut row = first.clone();
        row.remove("tags");
        for field in row.values_mut() {
            if let Some(text) = field.as_str() {
                *field = Value::String(safe_field(text, 256));
            }
        }
        row.insert("truncated".to_owned(), json!(true));
        value["timings"] = json!([row]);
    }
    envelope_bytes("timings", Status::Succeeded, &value)
}

fn timing_identity(row: &Value) -> (&str, &str, &str) {
    let source = ["binary", "file", "suite"]
        .iter()
        .find_map(|key| row[key].as_str());
    (
        row["check"].as_str().unwrap_or_default(),
        source.unwrap_or_default(),
        row["test"].as_str().unwrap_or_default(),
    )
}

pub fn failure_page(record: &RunRecord, requested_offset: usize, limit: usize) -> BoundedPage {
    let window = page_window(record.failures.len(), requested_offset, limit);
    let (value, count) = largest_fitting_page(
        "failures",
        Status::Succeeded,
        window.end.saturating_sub(window.offset),
        |count| failure_page_document(record, window.offset, count),
    );
    finish_page(
        "failures",
        Status::Succeeded,
        value,
        window.offset,
        count,
        record.failures.len(),
    )
}

pub fn health_page(
    report: &Value,
    run: &str,
    requested_offset: usize,
    limit: usize,
) -> Result<BoundedPage, String> {
    let crates = report
        .get("crates")
        .and_then(Value::as_array)
        .ok_or_else(|| "retained health report has no crate list".to_owned())?;
    let comparisons = report
        .get("crate_comparisons")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let comparison_by_path = comparisons
        .iter()
        .filter_map(|comparison| {
            comparison
                .get("manifest_path")
                .and_then(Value::as_str)
                .map(|path| (path.to_owned(), comparison))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let window = page_window(crates.len(), requested_offset, limit);
    let (value, count) = largest_fitting_page(
        "health",
        Status::Succeeded,
        window.end.saturating_sub(window.offset),
        |count| {
            health_page_document(
                report,
                run,
                crates,
                &comparison_by_path,
                window.offset,
                count,
            )
        },
    );
    if window.offset < crates.len() && count == 0 && window.end > window.offset {
        return Err(format!(
            "health crate at offset {} cannot fit the bounded response",
            window.offset
        ));
    }
    Ok(finish_page(
        "health",
        Status::Succeeded,
        value,
        window.offset,
        count,
        crates.len(),
    ))
}

fn health_page_document(
    report: &Value,
    run: &str,
    crates: &[Value],
    comparisons: &std::collections::BTreeMap<String, &Value>,
    offset: usize,
    count: usize,
) -> Value {
    let end = offset.saturating_add(count).min(crates.len());
    let entries = crates[offset..end]
        .iter()
        .map(|crate_record| {
            let manifest = crate_record
                .get("manifest_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            let comparison = comparisons.get(manifest).copied();
            json!({
                "manifest_path": truncate_utf8(manifest, 512).0,
                "name": crate_record.get("name").and_then(Value::as_str).map(|name| truncate_utf8(name, 256).0),
                "sloc": crate_record.get("sloc"),
                "slow_exceptions": crate_record.get("slow_exceptions"),
                "max_slow_exceptions": crate_record.get("max_slow_exceptions"),
                "score_hundredths": crate_record.get("score_hundredths"),
                "applicability": crate_record.get("applicability"),
                "baseline_score_hundredths": comparison.and_then(|value| value.get("baseline_score_hundredths")),
                "delta_hundredths": comparison.and_then(|value| value.get("delta_hundredths")),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "run": run,
        "workspace_score_hundredths": report.pointer("/workspace/score_hundredths"),
        "baseline_workspace_score_hundredths": report.get("baseline_workspace_score_hundredths"),
        "workspace_delta_hundredths": report.get("workspace_delta_hundredths"),
        "applicability": if report.pointer("/workspace/score_hundredths").is_some_and(Value::is_number) { "applicable" } else { "not_applicable" },
        "total": crates.len(),
        "offset": offset,
        "crates": entries,
        "next": (end < crates.len()).then_some(end),
    })
}

fn failure_page_document(record: &RunRecord, offset: usize, count: usize) -> Value {
    let end = offset.saturating_add(count).min(record.failures.len());
    let failures = record.failures[offset..end]
        .iter()
        .map(failure_summary_json)
        .collect::<Vec<_>>();
    json!({
        "run": record.id,
        "total": record.failures.len(),
        "offset": offset,
        "failures": failures,
        "next": (end < record.failures.len()).then_some(end),
    })
}

pub fn failure_summary_json(failure: &FailureRecord) -> Value {
    let mut value = Map::new();
    value.insert("id".to_owned(), json!(failure.id));
    value.insert(
        "check".to_owned(),
        json!(truncate_utf8(&failure.check, 256).0),
    );
    value.insert(
        "code".to_owned(),
        json!(truncate_utf8(&failure.code, 128).0),
    );
    if matches!(
        failure.code.as_str(),
        "GeneratedFileBudget" | "StaleDuration"
    ) {
        value.insert(
            "message".into(),
            json!(truncate_utf8(&failure.message, 768).0),
        );
    }
    if let Some(subject) = &failure.subject {
        value.insert("subject".to_owned(), json!(truncate_utf8(subject, 256).0));
    }
    if let Some(location) = &failure.location {
        let mut location_value = Map::new();
        location_value.insert(
            "path".to_owned(),
            json!(truncate_utf8(&location.path, 512).0),
        );
        if let Some(line) = location.line {
            location_value.insert("line".to_owned(), json!(line));
        }
        if let Some(column) = location.column {
            location_value.insert("column".to_owned(), json!(column));
        }
        value.insert("location".to_owned(), Value::Object(location_value));
    }
    Value::Object(value)
}

pub fn list_page(
    ids: &[String],
    systems: &[String],
    notices: &[bloomery_check_model::Notice],
    requested_offset: usize,
    limit: usize,
) -> Result<BoundedPage, String> {
    let window = page_window(ids.len(), requested_offset, limit);
    let desired_count = window.end.saturating_sub(window.offset);
    let empty = list_page_document(ids, systems, notices, window.offset, 0);
    if envelope_bytes("list", Status::Succeeded, &empty).len() > OUTPUT_BYTE_LIMIT {
        return Err("catalog metadata exceeds the 8 KiB response ceiling".to_owned());
    }

    // Human listing also preserves complete IDs; reserve room for paging
    // metadata and notices rather than truncating selector identities.
    let fitting_ids = ids[window.offset..window.end]
        .iter()
        .take_while(|id| id.len() <= 4096)
        .count();
    let (value, count) = largest_fitting_page("list", Status::Succeeded, fitting_ids, |count| {
        list_page_document(ids, systems, notices, window.offset, count)
    });

    if desired_count > 0 && count == 0 {
        return Err(format!(
            "catalog check ID at offset {} cannot fit a bounded page (4 KiB ID limit, 8 KiB response ceiling)",
            window.offset,
        ));
    }
    Ok(finish_page(
        "list",
        Status::Succeeded,
        value,
        window.offset,
        count,
        ids.len(),
    ))
}

fn list_page_document(
    ids: &[String],
    systems: &[String],
    notices: &[bloomery_check_model::Notice],
    offset: usize,
    count: usize,
) -> Value {
    let end = offset.saturating_add(count).min(ids.len());
    let notices_omitted = notices.len().saturating_sub(4);
    let systems_omitted = systems.len().saturating_sub(4);
    let notices = notices
        .iter()
        .take(4)
        .map(|notice| {
            json!({
                "code": notice.code,
                "message": truncate_utf8(&notice.message, 512).0,
            })
        })
        .collect::<Vec<_>>();
    let systems = systems
        .iter()
        .take(4)
        .map(|system| truncate_utf8(system, 128).0)
        .collect::<Vec<_>>();
    let mut document = json!({
        "systems": systems,
        "total": ids.len(),
        "offset": offset,
        "checks": &ids[offset..end],
        "next": (end < ids.len()).then_some(end),
        "notices": notices,
    });
    if systems_omitted > 0 {
        document["systems_omitted"] = json!(systems_omitted);
    }
    if notices_omitted > 0 {
        document["notices_omitted"] = json!(notices_omitted);
    }
    document
}

fn evidence_notice(code: &str) -> bool {
    matches!(code, "RequirementNotRun" | "EvidenceUncertain")
}

pub fn evidence_page(record: &RunRecord, offset: usize, limit: usize, json: bool) -> Vec<u8> {
    let rows: Vec<_> = record
        .notices
        .iter()
        .filter(|n| evidence_notice(&n.code) || n.code == "EvidenceNotEvaluated")
        .collect();
    let total = rows.len();
    let window = page_window(total, offset, limit);
    let start = window.offset;
    let entries: Vec<_> = rows[start..window.end]
        .iter()
        .map(|n| {
            let (message, truncated) = truncate_utf8(&n.message, 2048);
            json!({"code":n.code,"message":message,"truncated":truncated})
        })
        .collect();
    let (value, count) = largest_fitting_page(
        "evidence",
        Status::Succeeded,
        entries.len(),
        |count| json!({"run":record.id, "total":total,"offset":start,"next":total,"evidence":&entries[..count]}),
    );
    let page = finish_page("evidence", Status::Succeeded, value, start, count, total);
    if json {
        return page.bytes;
    }
    let mut text = page_range("evidence", start, count, total, offset);
    append_next_offset(&mut text, page.next);
    for row in &entries[..count] {
        text.push('\n');
        text.push_str(&safe_field(
            row["message"].as_str().unwrap_or_default(),
            2048,
        ));
        if row["truncated"] == true {
            text.push_str(" … (truncated)");
        }
    }
    text.push('\n');
    text.into_bytes()
}

fn summary_notices(record: &RunRecord) -> impl Iterator<Item = &bloomery_check_model::Notice> {
    record.notices.iter().filter(|n| !evidence_notice(&n.code))
}

fn evidence_counts(record: &RunRecord) -> (usize, usize) {
    let count = |code| record.notices.iter().filter(|n| n.code == code).count();
    (count("RequirementNotRun"), count("EvidenceUncertain"))
}

pub fn run_summary_json(record: &RunRecord) -> BoundedPage {
    let desired_count = record
        .failures
        .len()
        .min(bloomery_cli_types::DEFAULT_PAGE_LIMIT);
    let status = record.status.envelope_status();
    let (value, count) = largest_fitting_page("run", status, desired_count, |count| {
        run_summary_document(record, count)
    });
    finish_page("run", status, value, 0, count, record.failures.len())
}

fn reused_checks(record: &RunRecord) -> impl Iterator<Item = &str> {
    record
        .outcomes
        .iter()
        .filter(|r| r.outcome == bloomery_check_model::Outcome::CachedByOutput)
        .take(4)
        .map(|r| r.id.as_str())
}

fn run_summary_document(record: &RunRecord, failure_count: usize) -> Value {
    let mut counts = Map::new();
    for (outcome, count) in record.counts() {
        if count > 0 {
            counts.insert(outcome.to_owned(), json!(count));
        }
    }
    let failures = record
        .failures
        .iter()
        .take(failure_count)
        .map(failure_summary_json)
        .collect::<Vec<_>>();
    let mut value = json!({
        "run": record.id,
        "status": record.status.as_str(),
        "mode": record.mode.as_str(),
        "counts": Value::Object(counts),
        "total": record.failures.len(),
        "offset": 0,
        "failures": failures,
        "next": (failure_count < record.failures.len()).then_some(failure_count),
    });
    if record.reused() > 0 {
        value["cached_by_output"] = json!(record.reused());
        if record.reused() > 4 {
            value["reused_checks_omitted"] = json!(record.reused() - 4);
        }
        value["reused_checks"] = json!(
            reused_checks(record)
                .map(|id| truncate_utf8(id, 128).0)
                .collect::<Vec<_>>()
        );
    }
    if record.health_baseline_refreshed {
        value["health_baseline"] = json!({
            "path": record.health_baseline_path,
            "refreshed": true,
        });
    }
    if record.selection.partial {
        let mut scope = Map::new();
        for (key, items, limit) in [
            ("checks", &record.selection.selectors, 256),
            ("systems", &record.selection.systems, 128),
        ] {
            if !items.is_empty() {
                scope.insert(
                    key.into(),
                    json!(
                        items
                            .iter()
                            .take(4)
                            .map(|item| truncate_utf8(item, limit).0)
                            .collect::<Vec<_>>()
                    ),
                );
            }
            if items.len() > 4 {
                scope.insert(format!("{key}_omitted"), json!(items.len() - 4));
            }
        }
        value["scope"] = Value::Object(scope);
    }
    let (missing, uncertain) = evidence_counts(record);
    if missing + uncertain > 0 {
        value["not_run"] = json!(missing);
        value["may_be_ignored"] = json!(uncertain);
        value["evidence_command"] = json!(format!("bloomery check evidence --run {}", record.id));
    }
    let total = summary_notices(record).count();
    if total > 4 {
        value["notices_omitted"] = json!(total - 4);
    }
    if total > 0 {
        value["notices"] = json!(
            summary_notices(record)
                .take(4)
                .map(|notice| {
                    json!({
                        "code": notice.code,
                        "message": truncate_utf8(&notice.message, 512).0,
                    })
                })
                .collect::<Vec<_>>()
        );
    }
    if record
        .notices
        .iter()
        .any(|notice| notice.code == "HealthReportRetained")
    {
        value["health_hint"] = json!({
            "run": record.id,
            "command": format!("bloomery check health --run {}", record.id),
        });
    }
    value
}

pub fn run_summary_text(record: &RunRecord, metrics: Option<&str>) -> String {
    let page = run_summary_json(record);
    let mut shown = page
        .value
        .get("failures")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    loop {
        let mut text = run_summary_text_with_count(record, shown, metrics);
        if human_output_fits(&text) || shown == 0 {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            return text;
        }
        shown -= 1;
    }
}

fn run_summary_text_with_count(record: &RunRecord, shown: usize, metrics: Option<&str>) -> String {
    let counts = record.counts();
    let detail = if record.status == RunStatus::Passed {
        let total = counts.values().sum::<usize>();
        format!("{total} check{}", if total == 1 { "" } else { "s" })
    } else {
        let outcomes = count_summary(&counts);
        if record.failures.is_empty() {
            outcomes
        } else {
            let failure_records = format!(
                "{} failure record{}",
                record.failures.len(),
                if record.failures.len() == 1 { "" } else { "s" }
            );
            if outcomes.is_empty() {
                failure_records
            } else {
                format!("{outcomes} · {failure_records}")
            }
        }
    };
    let mut output = record.status.outcome_status().render(&detail, false);
    if record.reused() > 0 {
        let ids = reused_checks(record)
            .map(|id| safe_field(id, 128))
            .collect::<Vec<_>>()
            .join(", ");
        output.push_str(&format!(" · {} cached by output ({ids})", record.reused()));
        if record.reused() > 4 {
            output.push_str(&format!(" · {} more cached checks", record.reused() - 4));
        }
    }
    if record.mode == bloomery_check_model::RunMode::NoWrite {
        output.push_str(" · no-write");
    }
    if record.selection.partial {
        output.push_str("\npartial selection");
        for (prefix, label, items, limit) in [
            (": ", "selectors", &record.selection.selectors, 160),
            (" · systems ", "systems", &record.selection.systems, 80),
        ] {
            if items.is_empty() {
                continue;
            }
            output.push_str(prefix);
            output.push_str(
                &items
                    .iter()
                    .take(4)
                    .map(|item| safe_field(item, limit))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            if items.len() > 4 {
                output.push_str(&format!(" · {} more {label}", items.len() - 4));
            }
        }
    }
    append_run_notices(record, &mut output);
    if record
        .notices
        .iter()
        .any(|n| n.code == "HealthReportRetained")
    {
        output.push_str(&format!(
            "\nhealth report: bloomery check health --run {}",
            record.id
        ));
    }
    for failure in record.failures.iter().take(shown) {
        output.push('\n');
        output.push_str(&safe_field(&failure.id, 32));
        output.push(' ');
        output.push_str(&safe_field(&failure.check, 256));
        output.push(' ');
        output.push_str(&safe_field(&failure.code, 128));
        if let Some(subject) = &failure.subject {
            output.push(' ');
            output.push_str(&safe_field(subject, 128));
        }
        if matches!(
            failure.code.as_str(),
            "GeneratedFileBudget" | "StaleDuration"
        ) {
            output.push_str("\n  ");
            output.push_str(&safe_field(&failure.message, 768));
        }
        if let Some(location) = &failure.location {
            output.push(' ');
            output.push_str(&safe_field(&location.path, 256));
            if let Some(line) = location.line {
                output.push(':');
                output.push_str(&line.to_string());
            }
        }
    }
    if shown < record.failures.len() {
        output.push_str(&format!(
            "\n{} failures omitted; continue with `bloomery check failures --run {} --offset {shown}`",
            record.failures.len() - shown,
            safe_field(&record.id, 128)
        ));
    }
    let mut has_retrieval_hint = record
        .notices
        .iter()
        .any(|notice| notice.code == "HealthReportRetained")
        || shown < record.failures.len();
    if let Some(failure) = record.failures.first() {
        output.push_str(&format!(
            "\ndetails: `bloomery check details {} --run {}`",
            safe_field(&failure.id, 32),
            safe_field(&record.id, 128)
        ));
        has_retrieval_hint = true;
    }
    if !has_retrieval_hint {
        output.push_str(&format!("\nrun {}", safe_field(&record.id, 128)));
    }
    // The metrics close the completion message as the last line, keeping the
    // final snapshot visually distinct from the live progress line.
    if let Some(metrics) = metrics {
        output.push('\n');
        output.push_str(metrics);
    }
    output
}

fn append_run_notices(record: &RunRecord, output: &mut String) {
    let mut notices = summary_notices(record).filter(|n| n.code != "HealthReportRetained");
    for notice in notices.by_ref().take(4) {
        output.push_str("\nnotice: ");
        output.push_str(&safe_field(&notice.message, 512));
    }
    let more = notices.count();
    if more > 0 {
        output.push_str(&format!("\n{more} more notices"));
    }
    let (missing, uncertain) = evidence_counts(record);
    if missing + uncertain > 0 {
        let noun = if missing == 1 {
            "requirement"
        } else {
            "requirements"
        };
        output.push_str(&format!("\n{missing} {noun} not run"));
        if uncertain > 0 {
            output.push_str(&format!(", {uncertain} may be ignored"));
        }
        output.push_str(&format!(
            " · bloomery check evidence --run {}",
            safe_field(&record.id, 128)
        ));
    }
}

fn count_summary(counts: &std::collections::BTreeMap<&'static str, usize>) -> String {
    ["passed", "failed", "blocked", "canceled", "not_run"]
        .into_iter()
        .filter_map(|name| counts.get(name).map(|count| format!("{count} {name}")))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn human_output_fits(text: &str) -> bool {
    bloomery_cli_output::colorize_check(text, true).len() <= OUTPUT_BYTE_LIMIT
}

pub fn safe_field(value: &str, limit: usize) -> String {
    truncate_utf8(normalize_display_text(value).trim(), limit).0
}

#[derive(Clone, Copy)]
pub struct DetailPage<'a> {
    pub run: &'a RunRecord,
    pub failure: &'a FailureRecord,
    pub outcome: Option<&'a CheckRecord>,
    pub records: &'a [String],
    pub requested_offset: usize,
    pub limit: usize,
}

pub fn details_page(page: DetailPage<'_>) -> BoundedPage {
    let window = page_window(page.records.len(), page.requested_offset, page.limit);
    let (value, count) = largest_fitting_page(
        "details",
        Status::Succeeded,
        window.end.saturating_sub(window.offset),
        |count| details_document(&page, window.offset, count),
    );
    finish_page(
        "details",
        Status::Succeeded,
        value,
        window.offset,
        count,
        page.records.len(),
    )
}

pub fn failure_focused_offset(
    run: &RunRecord,
    failure: &FailureRecord,
    outcome: Option<&CheckRecord>,
    records: &[String],
    limit: usize,
) -> usize {
    let mut lower = 0;
    let mut upper = limit.min(records.len());
    while lower < upper {
        let count = lower + (upper - lower).div_ceil(2);
        let offset = records.len() - count;
        let page = details_page(DetailPage {
            run,
            failure,
            outcome,
            records,
            requested_offset: offset,
            limit: count,
        });
        let shown = page
            .value
            .get("records")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if shown == count && page.next.is_none() {
            lower = count;
        } else {
            upper = count - 1;
        }
    }
    records.len() - lower
}

fn details_document(page: &DetailPage<'_>, offset: usize, count: usize) -> Value {
    let end = offset.saturating_add(count).min(page.records.len());
    let (check, check_truncated) = truncate_utf8(&page.failure.check, 512);
    let (code, code_truncated) = truncate_utf8(&page.failure.code, 128);
    let (message, message_truncated) = truncate_utf8(&page.failure.message, 1024);
    let records = page.records[offset..end]
        .iter()
        .map(|record| record.as_str())
        .collect::<Vec<_>>();
    let mut document = json!({
        "run": page.run.id,
        "failure": page.failure.id,
        "check": check,
        "outcome": page
            .outcome
            .map_or("failed", |outcome| outcome.outcome.as_str()),
        "code": code,
        "message": message,
        "records": records,
        "offset": offset,
        "total": page.records.len(),
        "next": (end < page.records.len()).then_some(end),
        "metadata_truncated": check_truncated || code_truncated || message_truncated,
    });
    if let Some(drv) = &page.failure.nix_log {
        document["derivation"] = json!(safe_field(drv, 512));
        document["dependency"] = json!(page.failure.subject.as_ref() == Some(drv));
    }
    if let Some(location) = &page.failure.location {
        let mut location_value = Map::new();
        location_value.insert(
            "path".to_owned(),
            json!(truncate_utf8(&location.path, 512).0),
        );
        if let Some(line) = location.line {
            location_value.insert("line".to_owned(), json!(line));
        }
        if let Some(column) = location.column {
            location_value.insert("column".to_owned(), json!(column));
        }
        document["location"] = Value::Object(location_value);
    }
    document
}

pub fn details_text(page: &DetailPage<'_>, bounded: &BoundedPage) -> String {
    let available = bounded
        .value
        .get("records")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    for count in (0..=available).rev() {
        let output = render_details(page, bounded.offset, count);
        if human_output_fits(&output) {
            return output;
        }
    }
    String::new()
}

/// Fit a suffix of complete display records, including header and color costs.
pub fn expanded_details(page: &DetailPage<'_>, bytes: usize, color: bool) -> (String, bool) {
    let total = page.records.len();
    let mut high = page.limit.min(total);
    let mut low = 0;
    let mut best = String::new();
    while low <= high {
        let count = low + (high - low).div_ceil(2);
        let plain = render_details(page, total - count, count);
        let text = bloomery_cli_output::colorize_check(&plain, color);
        if text.len() <= bytes {
            if count == total {
                return (text, false);
            }
            best = text;
            low = count + 1;
        } else if count == 0 {
            break;
        } else {
            high = count - 1;
        }
    }
    (best, true)
}

fn render_details(page: &DetailPage<'_>, offset: usize, count: usize) -> String {
    let end = offset.saturating_add(count).min(page.records.len());
    let next = (end < page.records.len()).then_some(end);
    let mut header = format!(
        "run {} · {} · {} {} · {}",
        safe_field(&page.run.id, 128),
        safe_field(&page.failure.id, 32),
        page.outcome
            .map_or("failed", |outcome| outcome.outcome.as_str()),
        safe_field(&page.failure.code, 128),
        page_range(
            "records",
            offset,
            count,
            page.records.len(),
            page.requested_offset,
        ),
    );
    append_next_offset(&mut header, next);
    let mut output = format!(
        "{header}\ncheck: {}\n{}\n",
        safe_field(&page.failure.check, 512),
        safe_field(&page.failure.message, 1024),
    );
    if let Some(drv) = &page.failure.nix_log {
        let label = if page.failure.subject.as_ref() == Some(drv) {
            "Failing dependency"
        } else {
            "Nix derivation log"
        };
        output.push_str(&format!("{label}: {}\n", safe_field(drv, 512)));
    }
    if let Some(location) = &page.failure.location {
        output.push_str("location: ");
        output.push_str(&safe_field(&location.path, 512));
        if let Some(line) = location.line {
            output.push(':');
            output.push_str(&line.to_string());
        }
        output.push('\n');
    }
    for record in &page.records[offset..end] {
        output.push_str(record);
        output.push('\n');
    }
    output
}

pub fn failures_text(record: &RunRecord, requested_offset: usize, page: &BoundedPage) -> String {
    let failures = page
        .value
        .get("failures")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for count in (0..=failures.len()).rev() {
        let end = page.offset.saturating_add(count).min(record.failures.len());
        let next = (end < record.failures.len()).then_some(end);
        let mut header = format!(
            "run {} · {}",
            safe_field(&record.id, 128),
            page_range(
                "failures",
                page.offset,
                count,
                record.failures.len(),
                requested_offset,
            )
        );
        append_next_offset(&mut header, next);
        let mut output = format!("{header}\n");
        for failure in failures.iter().take(count) {
            let id = failure.get("id").and_then(Value::as_str).unwrap_or("");
            let check = failure.get("check").and_then(Value::as_str).unwrap_or("");
            let code = failure.get("code").and_then(Value::as_str).unwrap_or("");
            output.push_str(&format!(
                "{} {} {}\n",
                safe_field(id, 32),
                safe_field(check, 256),
                safe_field(code, 128)
            ));
        }
        if human_output_fits(&output) {
            return output;
        }
    }
    String::new()
}

pub fn list_text(
    ids: &[String],
    systems: &[String],
    requested_offset: usize,
    page: &BoundedPage,
) -> String {
    let checks = page
        .value
        .get("checks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let displayed_systems = systems
        .iter()
        .take(4)
        .map(|system| safe_field(system, 128))
        .collect::<Vec<_>>();
    let systems_omitted = systems.len().saturating_sub(displayed_systems.len());
    let notices = page
        .value
        .get("notices")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    for count in (0..=checks.len()).rev() {
        let end = page.offset.saturating_add(count).min(ids.len());
        let next = (end < ids.len()).then_some(end);
        let mut header = page_range("checks", page.offset, count, ids.len(), requested_offset);
        if !displayed_systems.is_empty() {
            header.push_str(&format!(" · systems {}", displayed_systems.join(", ")));
        }
        append_next_offset(&mut header, next);
        let mut output = format!("{header}\n");
        if systems_omitted > 0 {
            output.push_str(&format!("{} additional systems omitted\n", systems_omitted));
        }
        for notice in &notices {
            if let Some(message) = notice.get("message").and_then(Value::as_str) {
                output.push_str("notice: ");
                output.push_str(&safe_field(message, 512));
                output.push('\n');
            }
        }
        if let Some(more) = page.value.get("notices_omitted") {
            output.push_str(&format!("{more} more notices\n"));
        }
        for check in checks.iter().take(count) {
            if let Some(id) = check.as_str() {
                output.push_str(&safe_field(id, 4096));
                output.push('\n');
            }
        }
        if human_output_fits(&output) {
            return output;
        }
    }
    String::new()
}

/// Human page of per-crate health scores for a retained run.
pub fn health_page_text(page: &Value, requested_offset: usize) -> String {
    let mut text = format!(
        "run {} · workspace score {} · baseline {} · delta {}\n",
        page.get("run").and_then(Value::as_str).unwrap_or(""),
        display_score(page.get("workspace_score_hundredths")),
        display_score(page.get("baseline_workspace_score_hundredths")),
        display_delta(page.get("workspace_delta_hundredths")),
    );
    let offset = page.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let total = page.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
    let count = page["crates"].as_array().map_or(0, Vec::len);
    text.push_str(&page_range(
        "crates",
        offset,
        count,
        total,
        requested_offset,
    ));
    let next = page
        .get("next")
        .and_then(Value::as_u64)
        .map(|next| next as usize);
    append_next_offset(&mut text, next);
    text.push('\n');
    if let Some(crates) = page.get("crates").and_then(Value::as_array) {
        for crate_record in crates {
            text.push_str(&format!(
                "{} · {} · delta {}",
                crate_record
                    .get("manifest_path")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                display_score(crate_record.get("score_hundredths")),
                display_delta(crate_record.get("delta_hundredths")),
            ));
            if let Some(count) = crate_record["slow_exceptions"].as_u64() {
                text.push_str(&format!(
                    " · slow exceptions {count}/{}",
                    crate_record["max_slow_exceptions"]
                ));
            }
            text.push('\n');
        }
    }
    text
}

/// Health score in hundredths rendered as points, or `n/a` when absent.
pub fn display_score(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_u64)
        .map(|score| format!("{:.2}", score as f64 / 100.0))
        .unwrap_or_else(|| "n/a".to_owned())
}

fn display_delta(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_i64)
        .map(|delta| format!("{:+.2}", delta as f64 / 100.0))
        .unwrap_or_else(|| "n/a".to_owned())
}

fn page_range(
    label: &str,
    offset: usize,
    count: usize,
    total: usize,
    requested_offset: usize,
) -> String {
    if count == 0 {
        format!("{label} at offset {requested_offset} of {total}")
    } else {
        format!("{label} {}–{} of {total}", offset + 1, offset + count)
    }
}

fn append_next_offset(header: &mut String, next: Option<usize>) {
    if let Some(next) = next {
        header.push_str(&format!(" · next offset {next}"));
    }
}

pub fn flakes(rows: &[Value], offset: usize, limit: usize, json_mode: bool) -> Vec<u8> {
    let window = page_window(rows.len(), offset, limit);
    let start = window.offset;
    let mut entries = rows[start..window.end].to_vec();
    for row in &mut entries {
        for key in ["check", "source", "test"] {
            if let Some(text) = row[key].as_str()
                && text.len() > 256
            {
                row[key] = json!(truncate_utf8(text, 256).0);
                row["truncated"] = json!(true);
            }
        }
    }
    let (value, count) = largest_fitting_page(
        "flakes",
        Status::Succeeded,
        entries.len(),
        |count| json!({"scope":"local workspace", "total":rows.len(), "offset":start, "next":rows.len(), "flakes": &entries[..count]}),
    );
    let page = finish_page("flakes", Status::Succeeded, value, start, count, rows.len());
    if json_mode {
        return page.bytes;
    }
    let mut text = format!(
        "Flake findings from locally retained workspace runs: {}\n",
        rows.len()
    );
    for row in &entries[..count] {
        let field = |key: &str| safe_field(row[key].as_str().unwrap_or_default(), 512);
        let test = if row.get("test").is_some() {
            format!(" {} {} {}", field("kind"), field("source"), field("test"))
        } else {
            String::new()
        };
        if let Some(seeds) = row.get("failed_seeds") {
            text.push_str(&format!(
                "{}{test} hunt from seed {} passed {} failed {} failed seeds {seeds}\n",
                field("check"),
                row["first_seed"],
                row["passes"],
                row["failures"]
            ));
            continue;
        }
        text.push_str(&format!(
            "{}{test} {} failed in {}, passed in {}\n",
            field("check"),
            field("derivation"),
            field("failed_run"),
            field("passed_run")
        ));
    }
    if let Some(next) = page.next {
        text.push_str(&format!("More: bloomery check flakes --offset {next}\n"));
    }
    text.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::{
        DetailPage, details_page, details_text, failure_page, failure_summary_json, failures_text,
        health_page, health_page_text, list_page, list_text, run_summary_json, run_summary_text,
    };
    use bloomery_check_model::{
        CheckRecord, FailureLocation, FailureRecord, Notice, OUTPUT_BYTE_LIMIT, Outcome, RunMode,
        RunRecord, RunSelection, RunStatus,
    };

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-003"))]
    fn timings_rank_only_measured_builds_and_limit_both_formats() {
        let mut run = record(0);
        for (id, duration_ms) in [("fast", 1), ("b", 8), ("a", 8)] {
            run.outcomes.push(CheckRecord {
                id: id.to_owned(),
                timing: Some(bloomery_check_model::BuildTiming {
                    build_outcome: Outcome::Passed,
                    derivation: None,
                    started_ms: 2,
                    duration_ms,
                }),
                ..run.outcomes[0].clone()
            });
        }
        let doc: serde_json::Value =
            serde_json::from_slice(&super::timings(&run, 2, true, None)).unwrap();
        assert_eq!(doc["operation"], "timings");
        assert_eq!(
            doc["result"],
            serde_json::json!({"run":"r123","total_ms":10,"timings":[
                {"check":"a","started_ms":2,"duration_ms":8},
                {"check":"b","started_ms":2,"duration_ms":8}
            ]})
        );
        let human = String::from_utf8(super::timings(&run, 1, false, None)).unwrap();
        assert_eq!(human, "Run r123  total 10 ms\n       8 ms  a\n");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-007"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-008"))]
    fn rank_individual_and_aggregate_timings_separately() {
        use serde_json::json;
        let mut run = record(0);
        run.outcomes[0].id = "nix:cached".to_owned();
        let rows = vec![
            json!({"check":"a","binary":"fast","test":"quick","duration_ms":1,"status":"ok"}),
            json!({"check":"a","file":"web.ts","test":"slow","duration_ms":3,"status":"passed"}),
            json!({"check":"b","binary":"fast","duration_ms":2,"status":"ok"}),
            json!({"check":"b","suite":"browser","duration_ms":9,"status":"failed"}),
        ];
        for (tests, expected) in [(true, "web.ts  slow"), (false, "browser")] {
            let bytes = super::test_timings(&run, rows.clone(), tests, 1, true);
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(doc["result"]["timings"].as_array().unwrap().len(), 1);
            assert_eq!(doc["result"]["unbuilt_checks"], 1);
            let text = String::from_utf8(super::test_timings(&run, rows.clone(), tests, 1, false))
                .unwrap();
            assert!(text.contains(expected) && !text.contains("fast"));
        }
        let empty = String::from_utf8(super::test_timings(&run, vec![], true, 20, false)).unwrap();
        assert!(empty.contains("No measured tests"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-007"))]
    fn oversized_test_titles_still_show_the_slowest_measurement() {
        let rows = vec![serde_json::json!({
            "check": "browser", "file": "a.ts", "test": "x".repeat(16384),
            "status": "passed", "duration_ms": 42
        })];
        let bytes = super::test_timings(&record(0), rows, true, 1, true);
        assert!(bytes.len() <= super::OUTPUT_BYTE_LIMIT);
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["result"]["timings"][0]["truncated"], true);
        assert_eq!(doc["result"]["timings"][0]["duration_ms"], 42);
    }

    fn record(failure_count: usize) -> RunRecord {
        let failures = (0..failure_count)
            .map(|index| FailureRecord {
                id: format!("f{}", index + 1),
                check: format!("static:traceability:{index}"),
                code: "MissingAutomatedTest".to_owned(),
                subject: Some(format!("CLI-CHECK-RUN-{index:03}")),
                location: Some(FailureLocation {
                    path: ".bloomery/specs/CLI/CHECK/requirements/RUN.toml".to_owned(),
                    line: Some(index + 1),
                    column: None,
                }),
                message: "a detailed diagnostic that is not printed in the summary".to_owned(),
                notes: vec!["full note available from details".to_owned()],
                log: None,
                nix_log: None,
                focus_tail: false,
            })
            .collect();
        RunRecord {
            id: "r123".to_owned(),
            root: "/tmp/workspace".to_owned(),
            started_at: 10,
            total_ms: 10,
            wait_ms: Default::default(),
            completed_at: 20,
            source_revision: None,
            source_dirty: None,
            status: if failure_count == 0 {
                RunStatus::Passed
            } else {
                RunStatus::Failed
            },
            mode: RunMode::Write,
            health_baseline_path: None,
            health_baseline_refreshed: false,
            selection: RunSelection {
                selectors: Vec::new(),
                systems: Vec::new(),
                selected_checks: vec!["static:structure".to_owned()],
                partial: false,
            },
            outcomes: vec![CheckRecord {
                timing: None,
                id: "static:structure".to_owned(),
                outcome: if failure_count == 0 {
                    Outcome::Passed
                } else {
                    Outcome::Failed
                },
                blocked_by: None,
                logs: Vec::new(),
            }],
            failures,
            notices: Vec::new(),
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-027"))]
    fn large_evidence_report_preserves_warnings_and_counts_overflow() {
        let mut run = record(0);
        for i in 0..418 {
            run.notices.push(Notice {
                code: "RequirementNotRun".into(),
                message: format!("ID-{i} not run"),
            });
        }
        for i in 0..7 {
            run.notices.push(Notice {
                code: "Budget".into(),
                message: format!("warning {i}"),
            });
        }
        let text = run_summary_text(&run, None);
        assert!(text.contains("418 requirements not run"));
        assert!(text.contains("bloomery check evidence --run r123"));
        assert!(text.find("warning 0").unwrap() < text.find("418 requirements").unwrap());
        assert!(text.contains("3 more notices"));
        let doc = run_summary_json(&run).value;
        assert_eq!(doc["notices_omitted"], 3);
        assert_eq!(doc["notices"][0]["message"], "warning 0");
        assert_eq!(doc["not_run"], 418);
        for offset in (0..418).step_by(10) {
            let page: serde_json::Value =
                serde_json::from_slice(&super::evidence_page(&run, offset, 10, true)).unwrap();
            let rows = page["result"]["evidence"].as_array().unwrap();
            assert_eq!(rows.len(), 10.min(418 - offset));
            for (i, row) in rows.iter().enumerate() {
                assert_eq!(row["message"], format!("ID-{} not run", i + offset));
            }
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-001"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-002"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-008"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-009"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-010"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-OUTPUT-004"))]
    fn run_summary_is_compact_counts_only_and_omits_logs_and_success_records() {
        let passing = record(0);
        let summary = run_summary_json(&passing);
        assert_eq!(summary.value["status"], "passed");
        assert_eq!(summary.value["mode"], "write");
        assert_eq!(summary.value["counts"]["passed"], 1);
        assert_eq!(summary.value["total"], 0);
        assert!(summary.value.get("checks").is_none());
        assert!(!String::from_utf8_lossy(&summary.bytes).contains("detailed diagnostic"));

        let failed = record(1);
        let summary = run_summary_json(&failed);
        assert_eq!(summary.value["failures"][0]["id"], "f1");
        assert!(summary.value["failures"][0].get("message").is_none());
        assert_eq!(summary.bytes.last(), Some(&b'\n'));
        assert!(!String::from_utf8_lossy(&summary.bytes).contains("\u{001b}"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-013"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-014"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-015"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-016"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-014"))]
    fn human_summaries_omit_redundant_metadata_and_keep_actionable_hints() {
        let passing = record(0);
        let summary = run_summary_text(&passing, None);
        assert!(summary.starts_with("✓ passed · 1 check"), "{summary}");
        assert!(!summary.contains("0 failure record"), "{summary}");
        assert!(!summary.contains("passed · 1 passed"), "{summary}");
        assert!(!summary.contains("mode:"), "{summary}");
        assert!(summary.contains("run r123"), "{summary}");

        let mut no_write = passing.clone();
        no_write.mode = RunMode::NoWrite;
        let summary = run_summary_text(&no_write, None);
        assert!(
            summary.starts_with("✓ passed · 1 check · no-write"),
            "{summary}"
        );

        let mut health = passing;
        health.health_baseline_refreshed = true;
        health.health_baseline_path = Some(".bloomery/code-health-summary.toml".to_owned());
        health.notices.push(Notice {
            code: "HealthReportRetained".to_owned(),
            message: "retrieve the retained measurement with `bloomery check health --run r123`"
                .to_owned(),
        });
        let summary = run_summary_text(&health, None);
        assert_eq!(summary.matches("health report:").count(), 1, "{summary}");
        assert!(
            summary.contains("health report: bloomery check health --run r123"),
            "{summary}"
        );
        assert!(!summary.contains("health baseline refreshed"), "{summary}");
        assert!(!summary.contains("code-health-summary.toml"), "{summary}");
        assert!(!summary.contains("notice:"), "{summary}");
        assert!(!summary.contains("\nrun r123"), "{summary}");

        let failed = run_summary_text(&record(1), None);
        assert!(failed.contains("1 failure record"), "{failed}");
        assert!(
            failed.contains("details: `bloomery check details f1 --run r123`"),
            "{failed}"
        );
        assert!(!failed.contains("\nrun r123"), "{failed}");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-003"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-005"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-006"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-010"))]
    fn initial_summary_page_is_bounded_and_failures_have_run_local_ids() {
        let large = record(80);
        let summary = run_summary_json(&large);
        assert!(summary.value["failures"].as_array().unwrap().len() <= 20);
        assert!(summary.bytes.len() <= OUTPUT_BYTE_LIMIT);
        assert_eq!(
            summary.value["next"],
            summary.value["failures"].as_array().unwrap().len()
        );
        assert_eq!(summary.value["total"], 80);
        assert!(run_summary_text(&large, None).len() <= OUTPUT_BYTE_LIMIT);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-030"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-004"))]
    fn summary_includes_final_metrics_and_stays_within_its_ceiling() {
        let metrics = "built 8 · cached 16 · total 30";
        let with_metrics = run_summary_text(&record(80), Some(metrics));
        assert!(with_metrics.contains(metrics));
        assert_eq!(
            with_metrics.trim_end().lines().last(),
            Some(metrics),
            "the final metrics close the completion message"
        );
        assert!(with_metrics.len() <= OUTPUT_BYTE_LIMIT);

        // Without an eligible terminal the completion output has no metrics line.
        let without_metrics = run_summary_text(&record(80), None);
        assert!(!without_metrics.contains("total"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-017"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-018"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-019"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-029"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-014"))]
    fn catalog_pages_are_sorted_seekable_and_bounded() {
        let ids = (0..500)
            .map(|index| format!("nix:x86_64-linux:check-{index:03}"))
            .collect::<Vec<_>>();
        let page =
            list_page(&ids, &["x86_64-linux".to_owned()], &[], 10, 10).expect("catalog page");
        assert_eq!(page.offset, 10);
        assert_eq!(page.value["total"], 500);
        assert!(page.bytes.len() <= OUTPUT_BYTE_LIMIT);
        assert_eq!(
            page.next,
            page.value["next"].as_u64().map(|value| value as usize)
        );
        assert_eq!(ids[0], "nix:x86_64-linux:check-000");
        let human = list_text(&ids, &["x86_64-linux".to_owned()], 10, &page);
        assert!(human.len() <= OUTPUT_BYTE_LIMIT);
        assert!(human.contains("checks 11–20 of 500 · systems x86_64-linux · next offset 20"));
        assert_eq!(human.matches("of 500").count(), 1);

        let final_page = list_page(&ids, &[], &[], 490, 20).expect("final catalog page");
        let human = list_text(&ids, &[], 490, &final_page);
        assert!(human.contains("checks 491–500 of 500"), "{human}");
        assert!(!human.contains("next offset"), "{human}");

        let empty_page = list_page(&ids, &[], &[], 501, 20).expect("empty catalog page");
        let human = list_text(&ids, &[], 501, &empty_page);
        assert!(human.contains("checks at offset 501 of 500"), "{human}");
        assert!(!human.contains("next offset"), "{human}");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-021"))]
    fn oversized_catalog_entries_are_explicit_errors_without_truncating_ids() {
        let ids = vec!["first".to_owned(), "x".repeat(9000)];
        let first = list_page(&ids, &[], &[], 0, 20).expect("preceding entry fits");
        assert_eq!(first.value["checks"], serde_json::json!(["first"]));
        assert_eq!(first.next, Some(1));
        assert!(list_page(&ids, &[], &[], 1, 20).is_err());
        let end = list_page(&ids, &[], &[], 2, 20).expect("end page");
        assert_eq!(end.next, None);
        // Escaping can make an ID exceed the response ceiling despite fitting
        // the raw ID limit. It must not produce a non-advancing continuation.
        assert!(list_page(&["\u{0001}".repeat(2000)], &[], &[], 0, 20).is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-010"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-011"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-016"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-020"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-029"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-014"))]
    fn detail_pages_are_bounded_seekable_and_make_progress_in_both_formats() {
        let run = record(1);
        let failure = &run.failures[0];
        let outcome = &run.outcomes[0];
        let records = (0..100)
            .map(|index| format!("line {index}: {}", "x".repeat(400)))
            .collect::<Vec<_>>();
        let first = details_page(DetailPage {
            run: &run,
            failure,
            outcome: Some(outcome),
            records: &records,
            requested_offset: 0,
            limit: 100,
        });
        assert!(first.bytes.len() <= OUTPUT_BYTE_LIMIT);
        assert!(!first.value["records"].as_array().unwrap().is_empty());
        assert!(first.next.is_some_and(|next| next > first.offset));

        let middle = details_page(DetailPage {
            run: &run,
            failure,
            outcome: Some(outcome),
            records: &records,
            requested_offset: 20,
            limit: 3,
        });
        assert_eq!(middle.offset, 20);
        assert_eq!(middle.next, Some(23));

        let human = details_text(
            &DetailPage {
                run: &run,
                failure,
                outcome: Some(outcome),
                records: &records,
                requested_offset: 0,
                limit: 100,
            },
            &first,
        );
        assert!(human.len() <= OUTPUT_BYTE_LIMIT);
        assert!(human.contains("records 1–"), "{human}");
        assert!(human.contains("of 100 · next offset"), "{human}");
        assert_eq!(human.matches("of 100").count(), 1);
        assert!(!human.contains("next none"));

        let end = details_page(DetailPage {
            run: &run,
            failure,
            outcome: Some(outcome),
            records: &records,
            requested_offset: records.len() + 1,
            limit: 10,
        });
        assert!(end.value["records"].as_array().unwrap().is_empty());
        assert_eq!(end.next, None);
        let human = details_text(
            &DetailPage {
                run: &run,
                failure,
                outcome: Some(outcome),
                records: &records,
                requested_offset: records.len() + 1,
                limit: 10,
            },
            &end,
        );
        assert!(human.contains("records at offset 101 of 100"), "{human}");
        assert!(!human.contains("next offset"), "{human}");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-006"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-011"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-029"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-014"))]
    fn failure_pages_report_the_actual_offset_and_continuation() {
        let run = record(50);
        let first = failure_page(&run, 10, 5);
        assert_eq!(first.offset, 10);
        assert_eq!(first.value["failures"].as_array().unwrap().len(), 5);
        assert_eq!(first.next, Some(15));
        assert_eq!(first.value["failures"][0]["id"], "f11");
        assert!(first.bytes.len() <= OUTPUT_BYTE_LIMIT);
        let human = failures_text(&run, 10, &first);
        assert!(
            human.contains("failures 11–15 of 50 · next offset 15"),
            "{human}"
        );
        assert_eq!(human.matches("of 50").count(), 1);

        let second = failure_page(&run, 15, 5);
        assert_eq!(second.value["failures"][0]["id"], "f16");

        let final_page = failure_page(&run, 45, 10);
        let human = failures_text(&run, 45, &final_page);
        assert!(human.contains("failures 46–50 of 50"), "{human}");
        assert!(!human.contains("next offset"), "{human}");

        let empty_page = failure_page(&run, 51, 10);
        let human = failures_text(&run, 51, &empty_page);
        assert!(human.contains("failures at offset 51 of 50"), "{human}");
        assert!(!human.contains("next offset"), "{human}");
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-011"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-012"))]
    fn blocked_outcomes_count_without_duplicating_the_causal_failure() {
        let mut run = record(1);
        run.outcomes.push(CheckRecord {
            timing: None,
            id: "static:traceability".to_owned(),
            outcome: Outcome::Blocked,
            blocked_by: Some("f1".to_owned()),
            logs: Vec::new(),
        });
        let summary = run_summary_json(&run);
        assert_eq!(summary.value["counts"]["failed"], 1);
        assert_eq!(summary.value["counts"]["blocked"], 1);
        assert_eq!(summary.value["failures"].as_array().unwrap().len(), 1);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-001"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-011"))]
    fn summary_counts_include_the_implicit_formatter_outcome() {
        let mut passed = record(0);
        passed.outcomes.push(CheckRecord {
            timing: None,
            id: "format:workspace".to_owned(),
            outcome: Outcome::Passed,
            blocked_by: None,
            logs: Vec::new(),
        });
        let summary = run_summary_json(&passed);
        assert_eq!(summary.value["counts"]["passed"], 2);
        assert_eq!(summary.value["total"], 0);

        let mut failed = record(0);
        failed.status = RunStatus::Failed;
        failed.outcomes = vec![CheckRecord {
            timing: None,
            id: "format:workspace".to_owned(),
            outcome: Outcome::Failed,
            blocked_by: None,
            logs: Vec::new(),
        }];
        let summary = run_summary_json(&failed);
        assert_eq!(summary.value["counts"]["failed"], 1);
        assert_eq!(summary.value["counts"].get("passed"), None);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-010"))]
    fn optional_failure_location_fields_are_omitted_when_unavailable() {
        let mut failure = record(1).failures.remove(0);
        failure.location = Some(FailureLocation {
            path: "failure.rs".to_owned(),
            line: None,
            column: None,
        });
        let location = failure_summary_json(&failure)["location"].clone();
        assert_eq!(location["path"], "failure.rs");
        assert!(location.get("line").is_none());
        assert!(location.get("column").is_none());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-019"))]
    fn health_pages_are_seekable_and_stay_within_the_response_ceiling() {
        let report = serde_json::json!({
            "workspace": {"score_hundredths": 9500},
            "baseline_workspace_score_hundredths": 9400,
            "workspace_delta_hundredths": 100,
            "crates": [
                {"manifest_path": "a/Cargo.toml", "name": "a", "sloc": 10, "score_hundredths": 9000, "applicability": "applicable"},
                {"manifest_path": "b/Cargo.toml", "name": "b", "sloc": 20, "score_hundredths": 9750, "applicability": "applicable"}
            ],
            "crate_comparisons": [
                {"manifest_path": "b/Cargo.toml", "baseline_score_hundredths": 9700, "delta_hundredths": 50}
            ]
        });
        let page = health_page(&report, "r123", 1, 1).expect("health page");
        assert_eq!(page.value["offset"], 1);
        assert_eq!(page.value["total"], 2);
        assert_eq!(page.value["crates"][0]["manifest_path"], "b/Cargo.toml");
        assert_eq!(page.value["crates"][0]["delta_hundredths"], 50);
        assert_eq!(page.value["workspace_delta_hundredths"], 100);
        assert_eq!(page.next, None);
        assert!(page.bytes.len() <= OUTPUT_BYTE_LIMIT);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-029"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-014"))]
    fn health_human_pages_show_run_and_one_crate_range() {
        let report = serde_json::json!({
            "workspace": {"score_hundredths": 9500},
            "baseline_workspace_score_hundredths": 9400,
            "workspace_delta_hundredths": 100,
            "crates": [
                {"manifest_path": "a/Cargo.toml", "score_hundredths": 9000, "applicability": "applicable"},
                {"manifest_path": "b/Cargo.toml", "score_hundredths": 9500, "applicability": "applicable"},
                {"manifest_path": "c/Cargo.toml", "score_hundredths": 9750, "applicability": "applicable"}
            ],
            "crate_comparisons": []
        });

        let first = health_page(&report, "r123", 0, 2).expect("first health page");
        let human = health_page_text(&first.value, 0);
        assert!(
            human.starts_with("run r123 · workspace score 95.00 · baseline 94.00 · delta +1.00")
        );
        assert!(human.contains("crates 1–2 of 3 · next offset 2"), "{human}");
        assert_eq!(human.matches("of 3").count(), 1);

        let final_page = health_page(&report, "r123", 2, 2).expect("final health page");
        let human = health_page_text(&final_page.value, 2);
        assert!(human.contains("crates 3–3 of 3"), "{human}");
        assert!(!human.contains("next offset"), "{human}");

        let empty_page = health_page(&report, "r123", 4, 2).expect("empty health page");
        let human = health_page_text(&empty_page.value, 4);
        assert!(human.contains("crates at offset 4 of 3"), "{human}");
        assert!(!human.contains("next offset"), "{human}");
    }
}
