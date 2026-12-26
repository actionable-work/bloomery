use super::store::atomic_replace;
pub use bloomery_check_support::model::EVALUATION_SUMMARY;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
#[derive(Debug)]
pub struct ValidatedHealthBaseline {
    pub crates: BTreeMap<String, Option<u16>>,
    pub workspace_score_hundredths: Option<u16>,
}

pub fn validate_health_baseline(
    baseline: &Value,
    current: &Value,
) -> Result<ValidatedHealthBaseline, String> {
    if !matches!(
        baseline.get("schema_version").and_then(Value::as_u64),
        Some(5)
    ) {
        return Err("baseline has an unsupported schema version".to_owned());
    }
    if baseline.get("algorithm_version").and_then(Value::as_u64) != Some(2) {
        return Err("baseline has an unsupported health algorithm version".to_owned());
    }
    if baseline.pointer("/policy/scoring") != current.pointer("/policy/scoring")
        || baseline.pointer("/policy/selection") != current.pointer("/policy/selection")
    {
        return Err("baseline scoring limits or source-selection policy do not match".to_owned());
    }
    if !baseline["policy"]["scoring"].is_object() || !baseline["policy"]["selection"].is_object() {
        return Err("invalid health policy".into());
    }
    fields(&baseline["policy"], &["selection", "scoring"])?;
    validate_floors(baseline)
}

fn validate_floors(baseline: &Value) -> Result<ValidatedHealthBaseline, String> {
    fields(
        baseline,
        &[
            "schema_version",
            "algorithm_version",
            "policy",
            "crates",
            "workspace",
        ],
    )?;
    let score = |v: &Value| match v {
        Value::Null => Ok(None),
        _ => v
            .as_u64()
            .filter(|n| *n <= 10000)
            .map(|n| Some(n as u16))
            .ok_or("invalid health floor"),
    };
    let mut crates = BTreeMap::new();
    for (path, value) in baseline["crates"].as_object().ok_or("invalid crates")? {
        if path.is_empty() {
            return Err("empty manifest path".into());
        }
        crates.insert(path.clone(), score(value)?);
    }
    Ok(ValidatedHealthBaseline {
        crates,
        workspace_score_hundredths: score(baseline.get("workspace").ok_or("missing workspace")?)?,
    })
}

pub fn fields(value: &Value, allowed: &[&str]) -> Result<(), String> {
    for key in value.as_object().ok_or("expected decision object")?.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown decision field {key}"));
        }
    }
    Ok(())
}

pub fn duration(value: &Value) -> Result<Value, String> {
    fields(value, &["schema_version", "accepted_ms", "measured_checks"])?;
    if value["schema_version"] != 1 {
        return Err("unsupported duration summary".into());
    }
    if let Some(measured) = value.get("measured_checks") {
        serde_json::from_value::<Vec<String>>(measured.clone()).map_err(|e| e.to_string())?;
    }
    for (key, n) in value["accepted_ms"]
        .as_object()
        .ok_or("missing accepted_ms")?
    {
        if !key.starts_with("nix:") || !key.contains(' ') || n.as_u64().unwrap_or_default() == 0 {
            return Err(format!("invalid duration {key}"));
        }
    }
    let mut accepted = value["accepted_ms"].clone();
    accepted
        .as_object_mut()
        .unwrap()
        .retain(|key, _| key.split_once(' ').is_some_and(|(_, s)| s != "derivation"));
    Ok(json!({"schema_version":1,"accepted_ms":accepted}))
}

use bloomery_check_support::model::EvalCost;

pub struct EvaluationCache<'a> {
    pub directory: &'a Path,
    pub force: bool,
}

impl EvaluationCache<'_> {
    pub fn publish(&self, inputs: &str, cost: EvalCost) -> Result<(), String> {
        let mut row = cost.metrics();
        row["inputs"] = json!(inputs);
        super::store::write_artifact(&self.directory.join(format!("{inputs}.toml")), &row)
    }

    pub fn read(&self, inputs: &str) -> Result<Option<EvalCost>, String> {
        if self.force {
            return Ok(None);
        }
        let path = crate::artifact::existing(self.directory.join(format!("{inputs}.toml")));
        let access = bloomery_check_support::private_file::sample_age(&path);
        if access
            .as_ref()
            .is_some_and(|(_, age)| *age > super::store::SAMPLE_RETENTION)
        {
            return Ok(None);
        }
        let invalid = |reason: String| {
            format!(
                "invalid evaluation cache entry {}: {reason}. Remove this entry to remeasure.",
                path.display()
            )
        };
        let row = match crate::artifact::read(&path) {
            Ok(row) => row,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(invalid(e.to_string())),
        };
        let cost = EvalCost::cached(&row, inputs)
            .ok_or_else(|| invalid("unexpected key or metrics".into()))?;
        // Refresh recency at most once per day. Eviction racing a read is harmless.
        if let Some((file, age)) = access
            && age.as_secs() >= 86400
        {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
        Ok(Some(cost))
    }
}

pub fn evaluation(value: &Value) -> Result<Value, String> {
    let legacy = value["schema_version"] == 1;
    if legacy && value["plans"].is_object() {
        fields(value, &["schema_version", "checks", "plans"])?
    } else if value["schema_version"] == 2 {
        fields(value, &["schema_version", "checks"])?
    } else {
        return Err("invalid evaluation schema or plans".into());
    }
    let mut output = json!({"schema_version":2,"checks":{}});
    for (id, row) in value["checks"].as_object().ok_or("missing checks")? {
        if !id.starts_with("nix:") || id.split(':').count() < 3 {
            return Err(format!("invalid evaluation ID {id}"));
        }
        if legacy {
            fields(
                row,
                &["accepted", "thunks", "allocated_bytes", "inputs", "cpu_ms"],
            )?;
        } else {
            fields(row, &["accepted"])?
        }
        let accepted = &row["accepted"];
        fields(accepted, &["thunks", "allocated_bytes"])?;
        let map = accepted.as_object().unwrap();
        if legacy && map.is_empty() {
            continue;
        }
        if map.is_empty() || map.values().any(|n| n.as_u64().unwrap_or_default() == 0) {
            return Err(format!("invalid allowance {id}"));
        }
        output["checks"][id] = json!({"accepted":accepted});
    }
    Ok(output)
}

pub fn health(value: &Value) -> Result<Value, String> {
    let scores = validate_health_baseline(value, value)?;
    Ok(
        json!({"schema_version":5,"algorithm_version":2,"policy":value["policy"],"workspace":scores.workspace_score_hundredths,"crates":scores.crates}),
    )
}

pub fn retain_close_floors(
    summary: &mut Value,
    prior: &Value,
    tolerance: u16,
) -> Result<(), String> {
    let prior = health(prior)?;
    if prior["policy"] != summary["policy"] {
        return Ok(());
    }
    let retain = |score: &mut Value, old: &Value| {
        if let (Some(current), Some(reference)) = (score.as_u64(), old.as_u64())
            && current.abs_diff(reference) <= u64::from(tolerance)
        {
            *score = old.clone();
        }
    };
    retain(&mut summary["workspace"], &prior["workspace"]);
    for (path, score) in summary["crates"].as_object_mut().ok_or("invalid crates")? {
        retain(score, &prior["crates"][path]);
    }
    Ok(())
}

/// TOML has no null. Use explicit markers for inapplicable scores and
/// unrestricted member selection. All other numeric fields keep their types.
pub fn encode(summary: &Value) -> Result<Vec<u8>, String> {
    let mut document = summary.clone();
    document.sort_all_objects();
    if document.get("workspace").is_some_and(Value::is_null) {
        document["workspace"] = "unscored".into();
    }
    if let Some(members) = document.pointer_mut("/policy/selection/members")
        && members.is_null()
    {
        *members = "all".into();
    }
    for (section, field) in [("accepted_ms", "ms"), ("crates", "floor")] {
        if let Some(entries) = document.get_mut(section).and_then(Value::as_object_mut) {
            for (key, value) in std::mem::take(entries) {
                let key = if section == "crates" {
                    key.strip_suffix("/Cargo.toml")
                        .map(|dir| format!("{dir}/"))
                        .unwrap_or(key)
                } else {
                    key
                };
                let scalar = if value.is_null() {
                    "unscored".into()
                } else {
                    value
                };
                entries.insert(key, json!({(field):scalar}));
            }
        }
    }
    if let Some(entries) = document.get_mut("checks").and_then(Value::as_object_mut) {
        for row in entries.values_mut() {
            *row = row["accepted"].take();
        }
    }
    if let Some(map) = document.as_object_mut()
        && let Some(entries) = map.remove("accepted_ms")
    {
        map.insert("ms".into(), entries);
    }
    let mut text = toml::to_string(&document).map_err(|e| e.to_string())?;
    // Keep the separator after the last entry too. Otherwise appending and
    // editing the last value touch the same Git hunk.
    text.push_str("\n# end\n");
    Ok(text.into_bytes())
}

pub fn parse(bytes: &[u8]) -> Result<Value, String> {
    let mut document: Value =
        toml::from_slice(bytes).map_err(|e| format!("invalid TOML summary: {e}"))?;
    if let Some(map) = document.as_object_mut()
        && let Some(entries) = map.remove("ms")
        && map.insert("accepted_ms".into(), entries).is_some()
    {
        return Err("duplicate duration map".into());
    }
    if document["workspace"] == "unscored" {
        document["workspace"] = Value::Null;
    }
    if let Some(members) = document.pointer_mut("/policy/selection/members")
        && *members == "all"
    {
        *members = Value::Null;
    }
    for (section, field) in [("accepted_ms", "ms"), ("crates", "floor")] {
        if let Some(entries) = document.get_mut(section).and_then(Value::as_object_mut) {
            for row in entries.values_mut() {
                fields(row, &[field])?;
                let value = row
                    .get_mut(field)
                    .ok_or_else(|| format!("missing {field}"))?;
                *row = if field == "floor" && *value == "unscored" {
                    Value::Null
                } else {
                    value.take()
                };
            }
        }
    }
    if let Some(entries) = document.get_mut("checks").and_then(Value::as_object_mut) {
        for row in entries.values_mut().filter(|v| v.get("accepted").is_none()) {
            *row = json!({"accepted":row.take()});
        }
    }
    if let Some(entries) = document.get_mut("crates").and_then(Value::as_object_mut) {
        for (mut key, value) in std::mem::take(entries) {
            if key.ends_with('/') {
                key.push_str("Cargo.toml");
            }
            if entries.insert(key, value).is_some() {
                return Err("duplicate manifest".into());
            }
        }
    }
    Ok(document)
}

pub fn legacy_summary(path: &Path) -> std::path::PathBuf {
    if path.extension().is_some_and(|ext| ext == "toml") {
        path.with_extension("json")
    } else {
        path.to_owned()
    }
}

pub fn require_migrated(path: &Path) -> Result<(), String> {
    let legacy = legacy_summary(path);
    if legacy == path {
        return Ok(());
    }
    if legacy.try_exists().map_err(|e| e.to_string())? {
        return Err(format!(
            "legacy summary {} found. Run bloomery config upgrade",
            legacy.display()
        ));
    }
    Ok(())
}

pub fn write(path: &Path, summary: &Value) -> Result<(), String> {
    require_migrated(path)?;
    atomic_replace(path, &encode(summary)?)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-007"))]
fn evaluation_keeps_only_explicit_metrics() {
    let value = json!({"schema_version":1,"plans":{},"checks":{"nix:s:a":{"accepted":{}},"nix:s:b":{"accepted":{"thunks":55},"cpu_ms":99}}});
    assert_eq!(
        evaluation(&value).unwrap(),
        json!({"schema_version":2,"checks":{"nix:s:b":{"accepted":{"thunks":55}}}})
    );
}

#[cfg(test)]
struct Cleanup(std::path::PathBuf);
#[cfg(test)]
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-054"))]
fn health_references_only_move_beyond_tolerance() {
    let prior = json!({"schema_version":5,"algorithm_version":2,"policy":{"selection":{},"scoring":{}},"workspace":9000,"crates":{"a":9000,"b":9000,"c":null}});
    let mut report = prior.clone();
    report["workspace"] = json!(8799);
    report["crates"] = json!({"a":8800,"b":9201,"c":8800});
    retain_close_floors(&mut report, &prior, 200).unwrap();
    assert_eq!(report["workspace"], 8799);
    assert_eq!(report["crates"], json!({"a":9000,"b":9201,"c":8800}));
    report["policy"]["selection"] = json!({"members":["a"]});
    report["crates"]["a"] = json!(8999);
    retain_close_floors(&mut report, &prior, 200).unwrap();
    assert_eq!(report["crates"]["a"], 8999);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-019"))]
fn retained_data_preserves_legacy_nulls_and_marker_strings() {
    let root = std::env::temp_dir().join(format!("retained-format-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let path = root.join("health-report.toml");
    let report = json!({"test":"~","message":"~~text","score":null});
    std::fs::write(path.with_extension("json"), report.to_string()).unwrap();
    assert_eq!(crate::artifact::read(&path).unwrap(), report);
    crate::store::write_artifact(&path, &report).unwrap();
    std::fs::remove_file(path.with_extension("json")).unwrap();
    assert_eq!(crate::artifact::read(&path).unwrap(), report);
}
