use bloomery_check_support::model::{FailureDraft, FailureLocation};
use bloomery_config_model::Diagnostic;
use bloomery_health_metrics::{
    AnalysisSession, HealthSourceCrate, IndexedHealthCrateMetrics,
    analyze_indexed_code_health as analyze_indexed_health,
};
use bloomery_health_scoring::{policy_gates_for, score_crate_for, workspace_score_for};
use bloomery_policy_model::health::HealthConfig;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Schema version of the retained per-run health report.
pub const HEALTH_REPORT_SCHEMA_VERSION: u64 = 1;
/// Schema version of the committed health baseline summary.
pub const HEALTH_SUMMARY_SCHEMA_VERSION: u64 = 5;
use bloomery_check_storage::decisions::validate_health_baseline;
/// Version of the health scoring algorithm shared by reports and baselines.
pub const HEALTH_ALGORITHM_VERSION: u64 = 2;

/// Health configuration together with the raw configuration as JSON, which
/// carries the source-selection policy.
pub struct HealthPolicy {
    pub config: HealthConfig,
    pub raw: Option<Value>,
}

/// Why the health policy could not be loaded.
pub enum HealthPolicyError {
    /// The configuration is missing, malformed, or has invalid health settings.
    Config(Diagnostic),
    /// The raw configuration could not be represented as JSON.
    Raw(serde_json::Error),
}

impl HealthPolicyError {
    /// Operational message used when a check or baseline refresh cannot load
    /// the policy.
    pub fn into_message(self) -> String {
        match self {
            Self::Config(diagnostic) => diagnostic.message,
            Self::Raw(error) => format!("unable to read health source-selection policy: {error}"),
        }
    }
}

/// Load the workspace health configuration and its raw source-selection policy.
pub fn load_health_policy(root: &Path) -> Result<HealthPolicy, HealthPolicyError> {
    let loaded =
        bloomery_config_model::config::load_with_raw(root).map_err(HealthPolicyError::Config)?;
    let config = HealthConfig::from_raw(loaded.raw.as_ref()).map_err(HealthPolicyError::Config)?;
    let raw = loaded
        .raw
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(HealthPolicyError::Raw)?;
    Ok(HealthPolicy { config, raw })
}

pub struct HealthOutcome {
    pub report: Value,
    pub failures: Vec<FailureDraft>,
}
pub fn collect_health_report(
    root: &Path,
    source_projection: &Result<Vec<HealthSourceCrate>, String>,
    session: &AnalysisSession,
    no_write: bool,
) -> Result<HealthOutcome, Vec<Diagnostic>> {
    let HealthPolicy {
        config,
        raw: raw_json,
    } = load_health_policy(root).map_err(|error| match error {
        HealthPolicyError::Config(diagnostic) => vec![diagnostic],
        HealthPolicyError::Raw(error) => {
            vec![Diagnostic::new("HealthInputError", error.to_string())]
        }
    })?;
    let sources = source_projection
        .as_ref()
        .map_err(|error| vec![Diagnostic::new("HealthDiscoveryError", error)])?;
    let mut crates = analyze_indexed_health(root, sources, config.duplicate_min_tokens, session)?;
    if let Err(message) = validate_health_metrics_overlap(root, &config, &crates) {
        return Err(vec![Diagnostic::new("ConfigurationError", message)]);
    }
    crates.sort_by(|left, right| left.manifest_path.cmp(&right.manifest_path));
    let scores = crates
        .iter()
        .map(|crate_metrics| score_crate_for(crate_metrics, &config))
        .collect::<Vec<_>>();
    let workspace = workspace_score_for(&crates, &scores);
    let mut failures = policy_gates_for(&crates, &scores, workspace, &config)
        .into_iter()
        .map(|gate| {
            let location = gate.path.map(|path| FailureLocation {
                path,
                line: gate.line,
                column: None,
            });
            health_failure(gate.code, gate.message, gate.subject, location)
        })
        .collect::<Vec<_>>();
    let policy = health_policy_value(&config, &raw_json);
    let input_digest = health_input_digest(root, &crates, sources, &policy, session)
        .map_err(|error| vec![Diagnostic::new("HealthInputError", error)])?;
    let mut report = health_snapshot(&crates, &scores, workspace, policy, input_digest);
    failures.extend(compare_health_baseline(
        HealthBaselineInputs {
            root,
            config: &config,
            crates: &crates,
            scores: &scores,
            workspace,
            no_write,
        },
        &mut report,
    ));
    if !failures.is_empty() && report["baseline_status"] == "initialized" {
        report["baseline_status"] = json!("missing");
    }
    failures.sort_by(|left, right| {
        (
            &left.code,
            &left.subject,
            left.location
                .as_ref()
                .map(|location| (&location.path, location.line)),
            &left.message,
        )
            .cmp(&(
                &right.code,
                &right.subject,
                right
                    .location
                    .as_ref()
                    .map(|location| (&location.path, location.line)),
                &right.message,
            ))
    });
    for (index, failure) in failures.iter_mut().enumerate() {
        failure.occurrence = index;
    }
    Ok(HealthOutcome { report, failures })
}

struct HealthBaselineInputs<'a> {
    root: &'a Path,
    config: &'a HealthConfig,
    crates: &'a [IndexedHealthCrateMetrics],
    scores: &'a [bloomery_health_scoring::CrateScore],
    workspace: Option<u16>,
    no_write: bool,
}

fn compare_health_baseline(
    inputs: HealthBaselineInputs<'_>,
    report: &mut Value,
) -> Vec<FailureDraft> {
    let HealthBaselineInputs {
        root,
        config,
        crates,
        scores,
        workspace,
        no_write,
    } = inputs;
    let (status, baseline, mut failures) = read_health_baseline(root, config, workspace, no_write);
    report["baseline_status"] = json!(status);
    report["baseline_workspace_score_hundredths"] = Value::Null;
    report["workspace_delta_hundredths"] = Value::Null;
    report["added_crates"] = json!([]);
    report["removed_crates"] = json!([]);
    let Some(baseline) = baseline else {
        return failures;
    };
    match validate_health_baseline(&baseline, report) {
        Ok(baseline) => compare_compatible_baseline(CompatibleBaselineInputs {
            config,
            crates,
            scores,
            workspace,
            baseline_workspace: baseline.workspace_score_hundredths,
            baseline_crates: &baseline.crates,
            report,
            failures: &mut failures,
        }),
        Err(message) => {
            report["baseline_status"] = json!("incompatible");
            failures.push(health_failure(
                "HealthBaselineIncompatible",
                message,
                Some(config.baseline.clone()),
                None,
            ));
        }
    }
    failures
}

fn read_health_baseline(
    root: &Path,
    config: &HealthConfig,
    workspace: Option<u16>,
    no_write: bool,
) -> (&'static str, Option<Value>, Vec<FailureDraft>) {
    let path = root.join(&config.baseline);
    let result = bloomery_check_storage::decisions::require_migrated(&path)
        .map_err(std::io::Error::other)
        .and_then(|()| std::fs::read(path));
    match result {
        Ok(bytes) => match bloomery_check_storage::decisions::parse(&bytes) {
            Ok(value) => ("loaded", Some(value), Vec::new()),
            Err(error) => (
                "malformed",
                None,
                vec![health_failure(
                    "HealthBaselineInvalid",
                    format!("code health baseline is malformed: {error}"),
                    Some(config.baseline.clone()),
                    None,
                )],
            ),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let applicable = workspace.is_some();
            let failures = (applicable && no_write)
                .then(|| {
                    health_failure(
                        "HealthBaselineMissing",
                        format!(
                            "code health baseline '{}' does not exist; rerun `bloomery check` in write mode or publish a retained measurement with `bloomery check health update`",
                            config.baseline
                        ),
                        Some(config.baseline.clone()),
                        None,
                    )
                })
                .into_iter()
                .collect();
            let status = if applicable && !no_write {
                "initialized"
            } else {
                "missing"
            };
            (status, None, failures)
        }
        Err(error) => (
            "unreadable",
            None,
            vec![health_failure(
                "HealthBaselineInvalid",
                format!("unable to read code health baseline: {error}"),
                Some(config.baseline.clone()),
                None,
            )],
        ),
    }
}

struct CompatibleBaselineInputs<'a> {
    config: &'a HealthConfig,
    crates: &'a [IndexedHealthCrateMetrics],
    scores: &'a [bloomery_health_scoring::CrateScore],
    workspace: Option<u16>,
    baseline_workspace: Option<u16>,
    baseline_crates: &'a BTreeMap<String, Option<u16>>,
    report: &'a mut Value,
    failures: &'a mut Vec<FailureDraft>,
}

fn compare_compatible_baseline(inputs: CompatibleBaselineInputs<'_>) {
    let CompatibleBaselineInputs {
        config,
        crates,
        scores,
        workspace,
        baseline_workspace,
        baseline_crates,
        report,
        failures,
    } = inputs;
    report["baseline_status"] = json!("compatible");
    report["baseline_workspace_score_hundredths"] =
        baseline_workspace.map_or(Value::Null, |score| json!(score));
    compare_workspace_score(config, workspace, baseline_workspace, report, failures);
    compare_crate_membership(crates, baseline_crates, report);
    report["crate_comparisons"] = Value::Array(compare_crate_scores(
        config,
        crates,
        scores,
        baseline_crates,
        failures,
    ));
}

fn compare_workspace_score(
    config: &HealthConfig,
    current: Option<u16>,
    previous: Option<u16>,
    report: &mut Value,
    failures: &mut Vec<FailureDraft>,
) {
    if let (Some(current), Some(previous)) = (current, previous) {
        let delta = i32::from(current) - i32::from(previous);
        report["workspace_delta_hundredths"] = json!(delta);
        if delta < -i32::from(config.max_regression) {
            failures.push(health_failure(
                "HealthWorkspaceRegression",
                regression_message("workspace", delta, config.max_regression),
                None,
                None,
            ));
        }
    }
}

fn compare_crate_membership(
    crates: &[IndexedHealthCrateMetrics],
    baseline_crates: &BTreeMap<String, Option<u16>>,
    report: &mut Value,
) {
    let current_ids = crates
        .iter()
        .map(|crate_metrics| crate_metrics.manifest_path.as_str())
        .collect::<BTreeSet<_>>();
    let previous_ids = baseline_crates
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    report["added_crates"] = json!(current_ids.difference(&previous_ids).collect::<Vec<_>>());
    report["removed_crates"] = json!(previous_ids.difference(&current_ids).collect::<Vec<_>>());
}

fn compare_crate_scores(
    config: &HealthConfig,
    crates: &[IndexedHealthCrateMetrics],
    scores: &[bloomery_health_scoring::CrateScore],
    baseline_crates: &BTreeMap<String, Option<u16>>,
    failures: &mut Vec<FailureDraft>,
) -> Vec<Value> {
    crates
        .iter()
        .zip(scores)
        .map(|(crate_metrics, score)| {
            let previous = baseline_crates
                .get(&crate_metrics.manifest_path)
                .copied()
                .flatten();
            let delta = score
                .score_hundredths
                .zip(previous)
                .map(|(now, before)| i32::from(now) - i32::from(before));
            if let Some(delta) = delta
                && delta < -i32::from(config.max_regression)
            {
                failures.push(health_failure(
                    "HealthCrateRegression",
                    regression_message("crate", delta, config.max_regression),
                    Some(crate_metrics.manifest_path.clone()),
                    None,
                ));
            }
            json!({
                "manifest_path": crate_metrics.manifest_path,
                "baseline_score_hundredths": previous,
                "score_hundredths": score.score_hundredths,
                "delta_hundredths": delta,
            })
        })
        .collect()
}

fn regression_message(scope: &str, delta: i32, allowance: u16) -> String {
    format!(
        "{scope} score regressed by {:.2} points, exceeding the {:.2} point allowance",
        -delta as f64 / 100.0,
        allowance as f64 / 100.0,
    )
}

fn health_failure(
    code: impl Into<String>,
    message: String,
    subject: Option<String>,
    location: Option<FailureLocation>,
) -> FailureDraft {
    FailureDraft {
        check: "static:code-health".to_owned(),
        code: code.into(),
        subject,
        location,
        message,
        notes: Vec::new(),
        log: None,
        nix_log: None,
        focus_tail: false,
        occurrence: 0,
    }
}

pub fn validate_health_source_overlap(
    root: &Path,
    config: &HealthConfig,
    raw: &Option<Value>,
    sources: &[bloomery_health_metrics::HealthSourceCrate],
) -> Result<(), String> {
    let root = std::fs::canonicalize(root)
        .map_err(|error| format!("unable to resolve repository root: {error}"))?;
    let baseline = Path::new(&config.baseline);
    let candidate = root.join(baseline);
    let selected_manifest = raw
        .as_ref()
        .and_then(|value| value.get("build"))
        .and_then(Value::as_object)
        .and_then(|build| build.get("cargoToml"))
        .and_then(Value::as_str)
        .unwrap_or("Cargo.toml");
    let mut protected = BTreeSet::from([
        root.join(".bloomery/config.toml"),
        root.join(".bloomery/specs"),
        root.join("Cargo.lock"),
        root.join("flake.lock"),
        root.join(selected_manifest),
    ]);
    for crate_source in sources {
        protected.insert(root.join(&crate_source.manifest_path));
        let crate_directory = root
            .join(&crate_source.manifest_path)
            .parent()
            .unwrap_or(&root)
            .to_path_buf();
        for target in &crate_source.targets {
            protected.insert(crate_directory.join(&target.path));
        }
    }
    if protected
        .iter()
        .any(|path| candidate.starts_with(path) || path.starts_with(&candidate))
    {
        return Err("checks.codeHealth.baseline overlaps a manifest, source entrypoint, configuration, lockfile, or specification".to_owned());
    }
    Ok(())
}

fn validate_health_metrics_overlap(
    root: &Path,
    config: &HealthConfig,
    crates: &[IndexedHealthCrateMetrics],
) -> Result<(), String> {
    let root = std::fs::canonicalize(root)
        .map_err(|error| format!("unable to resolve repository root: {error}"))?;
    let candidate = root.join(&config.baseline);
    if crates.iter().any(|crate_metrics| {
        crate_metrics.sources.iter().any(|source| {
            candidate == root.join(source) || root.join(source).starts_with(&candidate)
        })
    }) {
        return Err("checks.codeHealth.baseline overlaps a resolved Rust source file".to_owned());
    }
    Ok(())
}

pub fn health_policy_value(config: &HealthConfig, raw: &Option<Value>) -> Value {
    let build = raw
        .as_ref()
        .and_then(|value| value.get("build"))
        .and_then(Value::as_object);
    let selected_manifest = build
        .and_then(|build| build.get("cargoToml"))
        .and_then(Value::as_str)
        .unwrap_or("Cargo.toml");
    let members = build
        .and_then(|build| build.get("members"))
        .and_then(Value::as_array)
        .map(|members| {
            let mut members = members.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            members.sort();
            json!(members)
        })
        .unwrap_or(Value::Null);
    let crate_exceptions = config
        .crate_exceptions
        .keys()
        .map(|manifest| {
            let limits = config.hard_limits_for_crate(manifest);
            (
                manifest.clone(),
                json!({
                    "maxCyclomatic": limits.max_cyclomatic,
                    "maxFunctionTokens": limits.max_function_tokens,
                    "maxNesting": limits.max_nesting,
                    "maxCrateSloc": limits.max_crate_sloc,
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({
        "scoring": {
            "cyclomaticLimit": config.cyclomatic_limit,
            "functionTokensLimit": config.function_tokens_limit,
            "nestingLimit": config.nesting_limit,
            "crateSlocLimit": config.crate_sloc_limit,
            "duplicationFreeRatio": config.duplication_free_ratio,
            "duplicateMinTokens": config.duplicate_min_tokens,
            "weights": {
                "complexity": f64::from(config.weights.complexity) / 100.0,
                "size": f64::from(config.weights.size) / 100.0,
                "nesting": f64::from(config.weights.nesting) / 100.0,
                "duplication": f64::from(config.weights.duplication) / 100.0,
                "crateSize": f64::from(config.weights.crate_size) / 100.0,
            },
        },
        "selection": {
            "manifest": selected_manifest,
            "members": members,
        },
        "effective": {
            "enable": config.enabled,
            "baseline": config.baseline,
            "minCrateScore": config.min_crate_score,
            "minWorkspaceScore": config.min_workspace_score,
            "maxRegression": config.max_regression,
            "maxCyclomatic": config.max_cyclomatic,
            "maxFunctionTokens": config.max_function_tokens,
            "maxNesting": config.max_nesting,
            "maxCrateSloc": config.max_crate_sloc,
            "crateExceptions": crate_exceptions,
        },
    })
}

/// Length-prefixed SHA-256 over every input that determines a health report:
/// discovery manifests and configuration, source discovery, analyzed Rust
/// sources, and the effective policy. Report generation and baseline updates
/// both build it here so their digests always agree.
pub struct HealthInputDigest {
    hasher: Sha256,
}

impl HealthInputDigest {
    /// Start a digest over the discovery inputs and the discovered sources.
    pub fn discovery(
        policy: &Value,
        sources: &[HealthSourceCrate],
        mut read_input: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Self, String> {
        let selected_manifest = policy
            .pointer("/selection/manifest")
            .and_then(Value::as_str)
            .unwrap_or("Cargo.toml");
        let mut inputs = BTreeSet::from([
            selected_manifest.to_owned(),
            ".bloomery/config.toml".to_owned(),
        ]);
        for crate_source in sources {
            inputs.insert(crate_source.manifest_path.clone());
        }
        let mut digest = Self {
            hasher: Sha256::new(),
        };
        for path in inputs {
            let bytes = read_input(&path)?;
            digest.file(&path, &bytes);
        }
        let discovery = health_discovery_value(sources);
        let discovery_bytes = serde_json::to_vec(&discovery)
            .map_err(|error| format!("unable to serialize health source discovery: {error}"))?;
        digest.field(&discovery_bytes);
        Ok(digest)
    }

    /// Add one analyzed Rust source file.
    pub fn source(&mut self, path: &str, bytes: &[u8]) {
        self.file(path, bytes);
    }

    /// Add the effective policy and return the hexadecimal digest.
    pub fn finish(mut self, policy: &Value) -> Result<String, String> {
        let policy_bytes = serde_json::to_vec(policy)
            .map_err(|error| format!("unable to serialize effective health policy: {error}"))?;
        self.field(&policy_bytes);
        Ok(format!("{:x}", self.hasher.finalize()))
    }

    fn file(&mut self, path: &str, bytes: &[u8]) {
        self.field(path.as_bytes());
        self.field(bytes);
    }

    fn field(&mut self, bytes: &[u8]) {
        self.hasher.update((bytes.len() as u64).to_be_bytes());
        self.hasher.update(bytes);
    }
}

fn health_input_digest(
    root: &Path,
    crates: &[IndexedHealthCrateMetrics],
    sources: &[HealthSourceCrate],
    policy: &Value,
    session: &AnalysisSession,
) -> Result<String, String> {
    let source_paths = crates
        .iter()
        .flat_map(|crate_metrics| crate_metrics.sources.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mut digest = HealthInputDigest::discovery(policy, sources, |path| {
        std::fs::read(root.join(path))
            .map_err(|error| format!("unable to read health discovery input {path}: {error}"))
    })?;
    for (path, source) in session.source_texts(root, source_paths) {
        let source = source
            .map_err(|error| format!("unable to retrieve cached Rust source {path}: {error}"))?;
        digest.source(&path, source.as_bytes());
    }
    session.release::<std::sync::Arc<str>>();
    digest.finish(policy)
}

pub fn health_discovery_value(sources: &[HealthSourceCrate]) -> Value {
    let mut crates = sources
        .iter()
        .map(|crate_source| {
            let mut targets = crate_source
                .targets
                .iter()
                .map(|target| json!({"kind": target.kind, "path": target.path}))
                .collect::<Vec<_>>();
            targets.sort_by(|left, right| {
                left.get("path")
                    .and_then(Value::as_str)
                    .cmp(&right.get("path").and_then(Value::as_str))
                    .then(
                        left.get("kind")
                            .and_then(Value::as_str)
                            .cmp(&right.get("kind").and_then(Value::as_str)),
                    )
            });
            let mut row = json!({
                "name": crate_source.name,
                "manifest_path": crate_source.manifest_path,
            });
            row["targets"] = Value::Array(targets);
            row
        })
        .collect::<Vec<_>>();
    crates.sort_by(|left, right| {
        left.get("manifest_path")
            .and_then(Value::as_str)
            .cmp(&right.get("manifest_path").and_then(Value::as_str))
    });
    Value::Array(crates)
}

fn health_snapshot(
    crates: &[IndexedHealthCrateMetrics],
    scores: &[bloomery_health_scoring::CrateScore],
    workspace: Option<u16>,
    policy: Value,
    input_digest: String,
) -> Value {
    let crate_records = crates
        .iter()
        .zip(scores)
        .map(|(crate_metrics, score)| {
            let callables = crate_metrics
                .callables
                .iter()
                .map(|callable| {
                    json!({
                        "identity": callable.identity,
                        "path": callable.path,
                        "start": {"line": callable.start_line, "column": callable.start_column},
                        "end": {"line": callable.end_line, "column": callable.end_column},
                        "cyclomatic": callable.cyclomatic,
                        "nesting": callable.nesting,
                        "body_tokens": callable.body_tokens.len(),
                    })
                })
                .collect::<Vec<_>>();
            let ranges = crate_metrics
                .callables
                .iter()
                .filter(|callable| callable.duplicate_token_count > 0)
                .map(|callable| {
                    json!({
                        "path": callable.path,
                        "start_line": callable.start_line,
                        "end_line": callable.end_line,
                        "covered_tokens": callable.duplicate_token_count,
                    })
                })
                .collect::<Vec<_>>();
            let mut row = json!({
                "manifest_path": crate_metrics.manifest_path,
                "name": crate_metrics.name,
                "sources": crate_metrics.sources,
                "sloc": crate_metrics.sloc,
                "duplication": {
                    "covered_tokens": crate_metrics.duplicate_tokens,
                    "total_tokens": crate_metrics.callable_tokens,
                    "fraction": score.duplication_fraction,
                },
                "penalties": {
                    "complexity": score.penalties.complexity,
                    "size": score.penalties.size,
                    "nesting": score.penalties.nesting,
                    "duplication": score.penalties.duplication,
                    "crateSize": score.penalties.crate_size,
                },
                "score_hundredths": score.score_hundredths,
                "applicability": if score.score_hundredths.is_some() { "applicable" } else { "not_applicable" },
            });
            row["callables"] = Value::Array(callables);
            row["duplication"]["ranges"] = Value::Array(ranges);
            row["opaque_sources"] = Value::Array(crate_metrics.opaque_sources.iter().map(|item| json!({
                    "path": item.path,
                    "line": item.line,
                    "description": item.description,
                })).collect());
            row
        })
        .collect::<Vec<_>>();
    let mut report = json!({
        "schema_version": HEALTH_REPORT_SCHEMA_VERSION,
        "algorithm_version": HEALTH_ALGORITHM_VERSION,
        "workspace": {
            "total_sloc": crates.iter().map(|crate_metrics| crate_metrics.sloc).sum::<usize>(),
            "applicable_crates": scores.iter().filter(|score| score.score_hundredths.is_some()).count(),
            "score_hundredths": workspace,
        }
    });
    report["policy"] = policy;
    report["input_digest"] = Value::String(input_digest);
    report["crates"] = Value::Array(crate_records);
    report
}

#[cfg(test)]
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-056"))]
fn baseline_comparison_retains_the_owned_measurement() {
    let policy = json!({"scoring": {}, "selection": {"members": ["math"]}});
    let members = policy["selection"]["members"].as_array().unwrap().as_ptr();
    let digest = String::from("input digest");
    let bytes = digest.as_ptr();
    let mut report = health_snapshot(&[], &[], None, policy, digest);
    let failures = compare_health_baseline(
        HealthBaselineInputs {
            root: Path::new("absent-health-workspace"),
            config: &HealthConfig::default(),
            crates: &[],
            scores: &[],
            workspace: None,
            no_write: true,
        },
        &mut report,
    );
    assert!(failures.is_empty());
    assert_eq!(report["baseline_status"], "missing");
    assert_eq!(report["input_digest"].as_str().unwrap().as_ptr(), bytes);
    assert_eq!(
        report["policy"]["selection"]["members"]
            .as_array()
            .unwrap()
            .as_ptr(),
        members
    );
}
