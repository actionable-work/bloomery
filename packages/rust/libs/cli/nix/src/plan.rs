//! Decode evaluated checks and validate time-sensitive output metadata.
use crate::evaluated_derivation;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One discovered check attribute and the evaluation result for its derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckPlan {
    pub nested_tests: Vec<String>,
    pub evidence: Vec<String>,
    pub cutoff: Option<Vec<String>>,
    pub attribute: String,
    pub derivation: Option<String>,
    pub eval_error: Option<PlanError>,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanError {
    pub code: String,
    pub message: String,
}

impl CheckPlan {
    pub fn output_error(&self, valid: &BTreeSet<String>) -> Option<PlanError> {
        if self.eval_error.is_some()
            || !self.attribute.ends_with("workspace:yanked")
            || !self.outputs.iter().all(|p| valid.contains(p))
        {
            return self.eval_error.clone();
        }
        check_yank_expiry(&self.outputs)
            .err()
            .map(|message| PlanError {
                code: "YankExceptionExpiry".into(),
                message,
            })
    }
}

fn parse_expiries(text: &str) -> Result<BTreeMap<String, u64>, String> {
    let mut deadlines = BTreeMap::new();
    for line in text.lines() {
        let (end, key) = line.split_once(' ').ok_or("missing yank exception key")?;
        let end = end.parse::<u64>().map_err(|e| e.to_string())?;
        if key.is_empty() || deadlines.insert(key.to_owned(), end).is_some() {
            return Err("invalid yank exception key".into());
        }
    }
    Ok(deadlines)
}

// A cached derivation can outlive its reviewed exceptions.
fn check_yank_expiry(outputs: &[String]) -> Result<(), String> {
    for output in outputs {
        let deadlines = match std::fs::read_to_string(Path::new(output).join("yank-expiries.txt")) {
            Ok(text) => parse_expiries(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Older cached outputs are immutable.
                match std::fs::read(Path::new(output).join("yank-expiries.json")) {
                    Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.to_string()),
                }
            }
            Err(e) => return Err(e.to_string()),
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs();
        for (key, end) in deadlines {
            if now >= end {
                return Err(format!(
                    "{key} yank exception expired. Run `bloomery sync --update`."
                ));
            }
        }
    }
    Ok(())
}

pub fn plan_entry(attribute: &str, entry: &Value) -> CheckPlan {
    let read = |field| {
        entry
            .get(field)
            .map(|ids| serde_json::from_value::<Vec<String>>(ids.clone()))
            .transpose()
    };
    let metadata = read("bloomery").and_then(|ids| {
        Ok((
            ids.unwrap_or_default(),
            read("nestedTests")?.unwrap_or_default(),
        ))
    });
    if entry["invalidEvidence"] == true || metadata.is_err() {
        return CheckPlan {
            attribute: attribute.to_owned(),
            derivation: None,
            cutoff: None,
            outputs: Vec::new(),
            evidence: Vec::new(),
            nested_tests: Vec::new(),
            eval_error: Some(PlanError {
                code: "EvaluationFailed".into(),
                message: format!(
                    "{attribute} has invalid bloomery metadata. Expected a list of strings"
                ),
            }),
        };
    }
    let (evidence, nested_tests) = metadata.unwrap();
    match evaluated_derivation(entry) {
        (true, Some(derivation)) => CheckPlan {
            evidence,
            nested_tests,
            cutoff: entry
                .get("cutoff")
                .map(|v| serde_json::from_value(v.clone()).unwrap_or_default()),
            attribute: attribute.to_owned(),
            derivation: Some(derivation),
            eval_error: None,
            outputs: Vec::new(),
        },
        _ => CheckPlan {
            nested_tests: Vec::new(),
            evidence: Vec::new(),
            cutoff: None,
            attribute: attribute.to_owned(),
            derivation: None,
            eval_error: Some(PlanError {
                code: "EvaluationFailed".to_owned(),
                message: format!("{attribute} did not evaluate to a derivation"),
            }),
            outputs: Vec::new(),
        },
    }
}

/// Parse a `{legacy, plan}` projection into per-attribute plans.
pub fn parse_plan(value: &Value) -> Result<(bool, Vec<CheckPlan>), String> {
    let legacy = value
        .get("legacy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let plan_object = value
        .get("plan")
        .and_then(Value::as_object)
        .ok_or_else(|| "Nix check catalog has no plan map".to_owned())?;
    let plans = plan_object
        .iter()
        .map(|(attribute, entry)| plan_entry(attribute, entry))
        .collect();
    Ok((legacy, plans))
}
#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-025"))]
fn invalid_metadata_names_its_check() {
    for value in [
        serde_json::json!({"invalidEvidence":true}),
        serde_json::json!({"bloomery":[1]}),
        serde_json::json!({"bloomery":"id"}),
    ] {
        let error = plan_entry("service-vm", &value).eval_error.unwrap();
        assert!(error.message.contains("service-vm"));
        assert!(error.message.contains("list of strings"));
    }
}
