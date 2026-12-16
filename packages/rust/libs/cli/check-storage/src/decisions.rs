use super::store::{atomic_replace, read_summary, validate_destination, write_summary};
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
        Some(4 | 5)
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
    if baseline["schema_version"] == 5 {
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
        return Ok(ValidatedHealthBaseline {
            crates,
            workspace_score_hundredths: score(
                baseline.get("workspace").ok_or("missing workspace")?,
            )?,
        });
    }
    fields(
        baseline,
        &[
            "schema_version",
            "algorithm_version",
            "policy",
            "crates",
            "workspace",
            "input_digest",
        ],
    )?;
    let digest = baseline
        .get("input_digest")
        .and_then(Value::as_str)
        .unwrap_or("");
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("baseline has an invalid input digest".to_owned());
    }
    let crate_records = baseline
        .get("crates")
        .and_then(Value::as_array)
        .ok_or_else(|| "baseline has no crate array".to_owned())?;
    let mut scores = BTreeMap::new();
    let mut total_sloc = 0_u128;
    let mut weighted_score = 0_u128;
    for crate_record in crate_records {
        let manifest = crate_record
            .get("manifest_path")
            .and_then(Value::as_str)
            .filter(|manifest| !manifest.is_empty())
            .ok_or_else(|| "baseline crate is missing manifest_path".to_owned())?;
        let sloc = crate_record
            .get("sloc")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("baseline crate '{manifest}' has no valid SLOC"))?;
        let raw_score = crate_record
            .get("overall_score")
            .ok_or_else(|| format!("baseline crate '{manifest}' has no overall score"))?;
        let score = parse_baseline_score(raw_score)
            .ok_or_else(|| format!("baseline crate '{manifest}' has an invalid overall score"))?;
        if (sloc == 0) != score.is_none() {
            return Err(format!(
                "baseline crate '{manifest}' has inconsistent score applicability"
            ));
        }
        total_sloc += u128::from(sloc);
        if let Some(score) = score {
            weighted_score += u128::from(score) * u128::from(sloc);
        }
        if scores.insert(manifest.to_owned(), score).is_some() {
            return Err(format!(
                "baseline has duplicate crate identity '{manifest}'"
            ));
        }
    }
    let derived_workspace_score = (weighted_score + total_sloc / 2)
        .checked_div(total_sloc)
        .map(|score| score as u16);
    let workspace = baseline
        .get("workspace")
        .ok_or_else(|| "baseline has no workspace summary".to_owned())?;
    if workspace.get("sloc").and_then(Value::as_u64) != u64::try_from(total_sloc).ok() {
        return Err("baseline workspace SLOC is inconsistent with crate rows".to_owned());
    }
    let workspace_score = parse_baseline_score(
        workspace
            .get("overall_score")
            .ok_or_else(|| "baseline workspace has no overall score".to_owned())?,
    )
    .ok_or_else(|| "baseline workspace score is invalid".to_owned())?;
    if workspace_score != derived_workspace_score {
        return Err("baseline workspace score is inconsistent with crate rows".to_owned());
    }
    Ok(ValidatedHealthBaseline {
        crates: scores,
        workspace_score_hundredths: workspace_score,
    })
}

fn parse_baseline_score(value: &Value) -> Option<Option<u16>> {
    if value.is_null() {
        return Some(None);
    }
    let score = value.as_f64()?;
    let hundredths = (score * 100.0).round();
    if !score.is_finite()
        || !(0.0..=100.0).contains(&score)
        || (score * 100.0 - hundredths).abs() > 1e-7
    {
        return None;
    }
    Some(Some(hundredths as u16))
}

#[cfg(test)]
mod health_baseline_tests {
    use super::validate_health_baseline;
    use serde_json::{Value, json};

    fn valid_snapshot() -> Value {
        json!({
            "schema_version": 4,
            "algorithm_version": 2,
            "input_digest": "a".repeat(64),
            "policy": {
                "scoring": {
                    "cyclomaticLimit": 10,
                    "crateSlocLimit": 1500,
                    "weights": {
                        "complexity": 25,
                        "size": 20,
                        "nesting": 10,
                        "duplication": 15,
                        "crateSize": 30
                    }
                },
                "selection": {"include": "production"}
            },
            "crates": [{
                "manifest_path": "crates/demo/Cargo.toml",
                "sloc": 10,
                "overall_score": 100.0
            }],
            "workspace": {
                "sloc": 10,
                "overall_score": 100.0
            }
        })
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-008"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-047"))]
    fn baseline_validation_rejects_duplicate_and_inconsistent_records() {
        let valid = valid_snapshot();
        let baseline = validate_health_baseline(&valid, &valid).expect("valid baseline");
        assert_eq!(
            baseline.crates,
            [("crates/demo/Cargo.toml".into(), Some(10000))].into()
        );
        assert_eq!(baseline.workspace_score_hundredths, Some(10_000));

        let mut duplicate = valid.clone();
        let original = duplicate["crates"][0].clone();
        duplicate["crates"]
            .as_array_mut()
            .expect("crate array")
            .push(original);
        assert_eq!(
            validate_health_baseline(&duplicate, &valid).expect_err("duplicate identity"),
            "baseline has duplicate crate identity 'crates/demo/Cargo.toml'"
        );

        let mut invalid_score = valid.clone();
        invalid_score["crates"][0]["overall_score"] = json!(100.01);
        assert_eq!(
            validate_health_baseline(&invalid_score, &valid).expect_err("out-of-range score"),
            "baseline crate 'crates/demo/Cargo.toml' has an invalid overall score"
        );

        let mut inconsistent_crate = valid.clone();
        inconsistent_crate["crates"][0]["sloc"] = json!(0);
        assert_eq!(
            validate_health_baseline(&inconsistent_crate, &valid)
                .expect_err("inconsistent score applicability"),
            "baseline crate 'crates/demo/Cargo.toml' has inconsistent score applicability"
        );

        let mut inconsistent_workspace = valid.clone();
        inconsistent_workspace["workspace"]["overall_score"] = json!(99.99);
        assert_eq!(
            validate_health_baseline(&inconsistent_workspace, &valid)
                .expect_err("inconsistent workspace score"),
            "baseline workspace score is inconsistent with crate rows"
        );
    }
}

// serde_json::Value alone silently accepts duplicate object keys.
pub fn parse(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    use serde::{
        Deserialize,
        de::{Error, MapAccess, SeqAccess, Visitor},
    };
    struct Unique(Value);
    struct Reader;
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Reader)
        }
    }
    impl<'de> Visitor<'de> for Reader {
        type Value = Unique;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON without duplicate keys")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
            let mut obj = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if obj.contains_key(&key) {
                    return Err(A::Error::custom(format!("duplicate key {key}")));
                }
                obj.insert(key, map.next_value::<Unique>()?.0);
            }
            Ok(Unique(Value::Object(obj)))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element::<Unique>()? {
                items.push(item.0)
            }
            Ok(Unique(Value::Array(items)))
        }
        fn visit_unit<E>(self) -> Result<Unique, E> {
            Ok(Unique(Value::Null))
        }
        fn visit_str<E>(self, v: &str) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_bool<E>(self, v: bool) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
    }
    serde_json::from_slice::<Unique>(bytes).map(|v| v.0)
}

fn fields(value: &Value, allowed: &[&str]) -> Result<(), String> {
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
    Ok(json!({"schema_version":1,"accepted_ms":value["accepted_ms"]}))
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
        write_summary(&self.directory.join(format!("{inputs}.json")), &row)
    }

    pub fn read(&self, inputs: &str) -> Result<Option<EvalCost>, String> {
        if self.force {
            return Ok(None);
        }
        let path = self.directory.join(format!("{inputs}.json"));
        let invalid = |reason: String| {
            format!(
                "invalid evaluation cache entry {}: {reason}. Remove this entry to remeasure.",
                path.display()
            )
        };
        let Some(row) = read_summary(&path).map_err(invalid)? else {
            return Ok(None);
        };
        let cost = EvalCost::cached(&row, inputs)
            .ok_or_else(|| invalid("unexpected key or metrics".into()))?;
        // Refresh recency at most once per day. Eviction racing a read is harmless.
        if let Ok(file) = std::fs::File::open(&path)
            && let Ok(modified) = file.metadata().and_then(|m| m.modified())
            && modified.elapsed().is_ok_and(|age| age.as_secs() >= 86400)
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

fn health(value: &Value) -> Result<Value, String> {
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

/// Only split depth-2 map entries (four spaces in pretty JSON). JSON strings
/// cannot contain literal newlines, so this only matches structural whitespace.
pub fn encode(summary: &Value) -> Result<Vec<u8>, String> {
    let pretty = serde_json::to_string_pretty(summary).map_err(|e| e.to_string())?;
    let mut bytes = pretty.replace(",\n    \"", ",\n\n    \"").into_bytes();
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn write(path: &Path, summary: &Value) -> Result<(), String> {
    atomic_replace(path, &encode(summary)?)
}

pub fn upgrade(
    root: &Path,
    timing: &str,
    floors: &str,
    write: bool,
) -> Result<Vec<String>, String> {
    let mut changes = Vec::new();
    let eval = bloomery_check_support::model::EVALUATION_SUMMARY;
    if timing == floors || timing == eval || floors == eval {
        return Err("decision paths must be distinct".into());
    }
    for (name, project) in [
        (timing, duration as fn(&Value) -> Result<Value, String>),
        (eval, evaluation),
        (floors, health),
    ] {
        let path = validate_destination(root, name, &Value::Null, &Value::Null)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{name}: {e}")),
        };
        let input = parse(&bytes).map_err(|e| format!("{name}: {e}"))?;
        let output = encode(&project(&input).map_err(|e| format!("{name}: {e}"))?)?;
        if output != bytes {
            changes.push((name, path, output))
        }
    }
    if write {
        for (_, path, bytes) in &changes {
            atomic_replace(path, bytes)?
        }
    }
    Ok(changes
        .into_iter()
        .map(|(name, _, _)| name.to_owned())
        .collect())
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-005"))]
fn duration_projection_keeps_other_systems() {
    let value = json!({"schema_version":1,"accepted_ms":{"nix:other:demo derivation":12},"measured_checks":["demo"]});
    assert_eq!(
        duration(&value).unwrap(),
        json!({"schema_version":1,"accepted_ms":value["accepted_ms"]})
    );
    assert_eq!(
        parse(br#"{"accepted_ms":{"x":1,"x":2}}"#)
            .unwrap_err()
            .to_string(),
        "duplicate key x at line 1 column 25"
    );
    assert_eq!(
        duration(&json!({"schema_version":2})),
        Err("unsupported duration summary".into())
    );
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
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-009"))]
fn custom_path_upgrade_is_canonical_and_idempotent() {
    let root = std::env::temp_dir().join(format!("decision-upgrade-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let path = root.join("old.json");
    let initial = r#"{"schema_version":1,"measured_checks":[],"accepted_ms":{}}"#;
    std::fs::write(&path, initial).unwrap();
    let run = |write| upgrade(&root, "old.json", "health.json", write).unwrap();
    assert_eq!(run(false), ["old.json"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
    assert_eq!(run(true), ["old.json"]);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\n  \"accepted_ms\": {},\n  \"schema_version\": 1\n}\n"
    );
    let time = path.metadata().unwrap().modified().unwrap();
    assert_eq!(run(true), Vec::<String>::new());
    assert_eq!(time, path.metadata().unwrap().modified().unwrap());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-013"))]
fn current_schema_layout_upgrades_once() {
    let root = std::env::temp_dir().join(format!("decision-layout-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let path = root.join("duration.json");
    let value = json!({"schema_version":1,"accepted_ms":{"nix:s:a test":10,"nix:s:b test":20}});
    write_summary(&path, &value).unwrap();
    let before = std::fs::read(&path).unwrap();
    let run = |write| upgrade(&root, "duration.json", "health.json", write).unwrap();
    assert_eq!(run(false), ["duration.json"]);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(run(true), ["duration.json"]);
    assert_eq!(read_summary(&path).unwrap(), Some(value));
    assert!(run(true).is_empty());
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
