use crate::health_report::{
    HEALTH_ALGORITHM_VERSION, HEALTH_REPORT_SCHEMA_VERSION, HEALTH_SUMMARY_SCHEMA_VERSION,
    HealthInputDigest, HealthPolicy, HealthPolicyError, health_policy_value, load_health_policy,
};
use bloomery_check_catalog::catalog::{NixBackend, SystemCatalog};
use bloomery_check_output::context::HealthContext;
use bloomery_check_output::output::{compact_json, display_score, health_page, health_page_text};
use bloomery_check_output::render::{report_error, write_page};
use bloomery_check_storage::decisions::{encode, retain_close_floors};
use bloomery_check_storage::store::{RunStore, load_run};
use bloomery_check_storage::store::{atomic_replace, validate_destination};
use bloomery_check_support::context::CheckError;
use bloomery_check_support::interrupt::CancellationToken;
use bloomery_check_support::model::{Outcome, RunMode, RunRecord, RunStatus};
use bloomery_cli_output::{ColorMode, Status, error_envelope, success_envelope};
use bloomery_cli_types::{HealthArgs, HealthUpdateArgs};
use bloomery_policy_model::health::HealthConfig;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Health retrieval context over the Nix check catalog backend.
pub type CheckContext<'a> = HealthContext<'a, dyn NixBackend + 'a>;

pub type PreparedHealthSources = (
    Option<Result<Vec<bloomery_health_metrics::HealthSourceCrate>, String>>,
    Option<String>,
);

pub fn prepare_health_sources(
    root: &Path,
    backend: &dyn NixBackend,
    host_catalog: Option<&(String, SystemCatalog)>,
    selected: &BTreeSet<String>,
) -> Result<PreparedHealthSources, CheckError> {
    if !selected.contains("static:code-health") {
        return Ok((None, None));
    }
    let HealthPolicy {
        config,
        raw: raw_json,
    } = load_health_policy(root).map_err(|error| CheckError::operational(error.into_message()))?;
    let (system, host) = host_catalog.expect("code health selection reads the host catalog");
    let projection =
        bloomery_check_catalog::catalog::catalog_health_sources(root, backend, system, host);
    if let Ok(sources) = &projection {
        let manifests = sources
            .iter()
            .map(|source| source.manifest_path.clone())
            .collect::<Vec<_>>();
        config
            .validate_crate_exception_manifests(&manifests)
            .map_err(|diagnostic| CheckError::operational(diagnostic.message))?;
        crate::health_report::validate_health_source_overlap(root, &config, &raw_json, sources)
            .map_err(CheckError::operational)?;
    }
    Ok((Some(projection), Some(config.baseline)))
}

pub fn run_retrieve(
    context: &CheckContext<'_>,
    args: HealthArgs,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let loaded = match load_run(context.root, context.cache_base, args.run.as_deref()) {
        Ok(loaded) => loaded,
        Err(error) => {
            return report_error(
                context.json_mode,
                &error,
                args.run.as_deref(),
                stdout,
                stderr,
            );
        }
    };
    let report = match read_health_report(&loaded.1) {
        Ok(report) => report,
        Err(message) => {
            return report_error(
                context.json_mode,
                &CheckError::retrieval(message),
                Some(&loaded.0.id),
                stdout,
                stderr,
            );
        }
    };
    let page = match health_page(&report, &loaded.0.id, args.offset, args.limit) {
        Ok(page) => page,
        Err(message) => {
            return report_error(
                context.json_mode,
                &CheckError::retrieval(message),
                Some(&loaded.0.id),
                stdout,
                stderr,
            );
        }
    };
    let bytes = if context.json_mode {
        page.bytes
    } else {
        health_page_text(&page.value, args.offset).into_bytes()
    };
    write_page(context.json_mode, context.color, bytes, stdout, stderr)
}

pub fn run_update(
    context: &CheckContext<'_>,
    args: HealthUpdateArgs,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let prepared = match prepare_health_update(context, args.run.as_deref()) {
        Ok(prepared) => prepared,
        Err(failure) => return render_update_failure(context, failure, stdout, stderr),
    };
    if prepared.changed
        && let Err(message) = atomic_replace(&prepared.destination, &prepared.bytes)
    {
        return render_update_failure(
            context,
            UpdateFailure::Rejected {
                code: "HealthExportFailed",
                message,
                run: prepared.record.id.clone(),
            },
            stdout,
            stderr,
        );
    }
    render_update_success(context, prepared, stdout, stderr)
}

struct PreparedHealthUpdate {
    record: RunRecord,
    report: Value,
    destination: PathBuf,
    changed: bool,
    bytes: Vec<u8>,
}

enum UpdateFailure {
    Operational(String),
    Retrieval {
        message: String,
        run: Option<String>,
    },
    Rejected {
        code: &'static str,
        message: String,
        run: String,
    },
}

fn prepare_health_update(
    context: &CheckContext<'_>,
    selected_run: Option<&str>,
) -> Result<PreparedHealthUpdate, UpdateFailure> {
    let store =
        RunStore::open(context.root, context.cache_base).map_err(UpdateFailure::Operational)?;
    let (record, directory) =
        store
            .load_or_latest(selected_run)
            .map_err(|message| UpdateFailure::Retrieval {
                message,
                run: selected_run.map(str::to_owned),
            })?;
    require_exportable_run(&record)?;
    let report = read_health_report(&directory).map_err(|message| UpdateFailure::Rejected {
        code: "HealthExportUnavailable",
        message,
        run: record.id.clone(),
    })?;
    let (policy, effective_policy) = current_health_policy(context.root, &record.id)?;
    validate_report_freshness(context, &record.id, &report, &effective_policy)?;
    let destination =
        validate_destination(context.root, &policy.baseline, &report, &effective_policy).map_err(
            |message| UpdateFailure::Rejected {
                code: "HealthBaselinePathRejected",
                message,
                run: record.id.clone(),
            },
        )?;
    let mut summary = health_summary(&report).map_err(|error| UpdateFailure::Rejected {
        code: "HealthExportFailed",
        message: error.to_string(),
        run: record.id.clone(),
    })?;
    let prior = bloomery_check_storage::store::read_summary(&destination)
        .map_err(UpdateFailure::Operational)?;
    if let Some(value) = &prior {
        retain_close_floors(&mut summary, value, policy.max_regression)
            .map_err(UpdateFailure::Operational)?;
    }
    let changed = prior.as_ref() != Some(&summary);
    let bytes = encode(&summary).map_err(|message| UpdateFailure::Rejected {
        code: "HealthExportFailed",
        message,
        run: record.id.clone(),
    })?;
    Ok(PreparedHealthUpdate {
        changed,
        record,
        report,
        destination,
        bytes,
    })
}

fn require_exportable_run(record: &RunRecord) -> Result<(), UpdateFailure> {
    let formatter_passed = match record.mode {
        RunMode::Write => record
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "format:workspace")
            .is_some_and(|outcome| outcome.outcome == Outcome::Passed),
        RunMode::NoWrite => {
            !record.selection.systems.is_empty()
                && record.selection.systems.iter().all(|system| {
                    record.outcomes.iter().any(|outcome| {
                        outcome.id
                            == bloomery_check_catalog::catalog::nix_check_id(
                                system,
                                bloomery_check_catalog::catalog::TREEFMT_CHECK_ATTRIBUTE,
                            )
                            && outcome.outcome == Outcome::Passed
                    })
                })
        }
    };
    if matches!(record.status, RunStatus::Passed | RunStatus::Failed) && formatter_passed {
        return Ok(());
    }
    Err(UpdateFailure::Rejected {
        code: "HealthExportUnavailable",
        message: "baseline export requires a finalized uninterrupted run with a passed formatter"
            .to_owned(),
        run: record.id.clone(),
    })
}

pub fn refresh_baseline(root: &Path, report: &Value) -> Result<(), String> {
    let HealthPolicy {
        config: policy,
        raw: raw_json,
    } = load_health_policy(root).map_err(HealthPolicyError::into_message)?;
    let effective_policy = health_policy_value(&policy, &raw_json);
    let destination = validate_destination(root, &policy.baseline, report, &effective_policy)?;
    let bytes = encode(&health_summary(report).map_err(|e| e.to_string())?)?;
    bloomery_check_storage::decisions::require_migrated(&destination)?;
    if destination.try_exists().map_err(|e| e.to_string())? {
        return Err("health baseline already exists".into());
    }
    atomic_replace(&destination, &bytes)
}

fn current_health_policy(root: &Path, run: &str) -> Result<(HealthConfig, Value), UpdateFailure> {
    let HealthPolicy {
        config: policy,
        raw: raw_json,
    } = load_health_policy(root).map_err(|error| match error {
        HealthPolicyError::Config(diagnostic) => stale_export(run, diagnostic.message),
        HealthPolicyError::Raw(error) => stale_export(run, error.to_string()),
    })?;
    let effective_policy = health_policy_value(&policy, &raw_json);
    Ok((policy, effective_policy))
}

fn validate_report_freshness(
    context: &CheckContext<'_>,
    run: &str,
    report: &Value,
    effective_policy: &Value,
) -> Result<(), UpdateFailure> {
    if report.get("policy") != Some(effective_policy) {
        return Err(stale_export(
            run,
            "health configuration changed since the retained measurement",
        ));
    }
    let sources = current_health_sources(context, run)?;
    let current_digest = current_input_digest(context.root, report, &sources, effective_policy)
        .map_err(|message| stale_export(run, message))?;
    if report.get("input_digest").and_then(Value::as_str) == Some(&current_digest) {
        return Ok(());
    }
    Err(stale_export(
        run,
        "source bytes, discovery inputs, inventory, or health configuration changed since the retained measurement",
    ))
}

fn current_health_sources(
    context: &CheckContext<'_>,
    run: &str,
) -> Result<Vec<bloomery_health_metrics::HealthSourceCrate>, UpdateFailure> {
    let system = context
        .backend
        .host_system(context.root)
        .map_err(|message| stale_export(run, message))?;
    let cancellation = CancellationToken::new(context.interrupt.clone());
    let catalog = context
        .backend
        .catalog(context.root, &system, cancellation)
        .map_err(|message| stale_export(run, message))?;
    bloomery_check_catalog::catalog::catalog_health_sources(
        context.root,
        context.backend,
        &system,
        &catalog,
    )
    .map_err(|message| stale_export(run, message))
}

fn stale_export(run: &str, message: impl Into<String>) -> UpdateFailure {
    UpdateFailure::Rejected {
        code: "HealthExportStale",
        message: message.into(),
        run: run.to_owned(),
    }
}

fn render_update_failure(
    context: &CheckContext<'_>,
    failure: UpdateFailure,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    match failure {
        UpdateFailure::Operational(message) => report_error(
            context.json_mode,
            &CheckError::operational(message),
            None,
            stdout,
            stderr,
        ),
        UpdateFailure::Retrieval { message, run } => report_error(
            context.json_mode,
            &CheckError::retrieval(message),
            run.as_deref(),
            stdout,
            stderr,
        ),
        UpdateFailure::Rejected { code, message, run } => update_error(
            context.json_mode,
            code,
            &message,
            Some(&run),
            ExitCode::from(1),
            stdout,
            stderr,
        ),
    }
}

fn render_update_success(
    context: &CheckContext<'_>,
    prepared: PreparedHealthUpdate,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let relative = prepared
        .destination
        .strip_prefix(context.root)
        .unwrap_or(&prepared.destination)
        .to_string_lossy();
    let response = json!({
        "run": prepared.record.id,
        "path": relative,"changed":prepared.changed,
        "crates": prepared.report.get("crates").and_then(Value::as_array).map_or(0, Vec::len),
        "workspace_score_hundredths": prepared.report.pointer("/workspace/score_hundredths"),
    });
    let bytes = if context.json_mode {
        compact_json(&success_envelope(
            "check",
            Some("health_update"),
            Status::Succeeded,
            response,
            Vec::new(),
        ))
        .unwrap_or_default()
    } else {
        format!(
            "{} {} from run {} · workspace score {}\n",
            if prepared.changed {
                "updated"
            } else {
                "unchanged"
            },
            relative,
            prepared.record.id,
            display_score(prepared.report.pointer("/workspace/score_hundredths")),
        )
        .into_bytes()
    };
    write_page(context.json_mode, context.color, bytes, stdout, stderr)
}

fn read_health_report(directory: &Path) -> Result<Value, String> {
    let report = bloomery_check_storage::store::read_retained_health_report(directory)?;
    if report.get("schema_version").and_then(Value::as_u64) != Some(HEALTH_REPORT_SCHEMA_VERSION)
        || report.get("algorithm_version").and_then(Value::as_u64) != Some(HEALTH_ALGORITHM_VERSION)
    {
        return Err(
            "retained health report uses an unsupported schema or algorithm version".to_owned(),
        );
    }
    Ok(report)
}

fn current_input_digest(
    root: &Path,
    report: &Value,
    sources: &[bloomery_health_metrics::HealthSourceCrate],
    policy: &Value,
) -> Result<String, String> {
    let mut digest = HealthInputDigest::discovery(policy, sources, |path| {
        fs::read(root.join(path))
            .map_err(|error| format!("unable to recheck discovery input {path}: {error}"))
    })?;
    let source_paths = report
        .get("crates")
        .and_then(Value::as_array)
        .ok_or_else(|| "retained report has no crate source inventory".to_owned())?
        .iter()
        .flat_map(|crate_record| {
            crate_record
                .get("sources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
        })
        .collect::<BTreeSet<_>>();
    for path in source_paths {
        let bytes = fs::read(root.join(&path))
            .map_err(|error| format!("unable to recheck analyzed Rust source {path}: {error}"))?;
        digest.source(&path, &bytes);
    }
    digest.finish(policy)
}

fn health_summary(report: &Value) -> std::io::Result<Value> {
    let crates = report["crates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            Ok((
                c["manifest_path"]
                    .as_str()
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "health report crate is missing manifest_path",
                        )
                    })?
                    .to_owned(),
                c["score_hundredths"].clone(),
            ))
        })
        .collect::<std::io::Result<serde_json::Map<_, _>>>()?;
    Ok(
        json!({"schema_version":HEALTH_SUMMARY_SCHEMA_VERSION,"algorithm_version":report["algorithm_version"],"policy":{"scoring":report["policy"]["scoring"],"selection":report["policy"]["selection"]},"workspace":report["workspace"]["score_hundredths"],"crates":crates}),
    )
}

fn update_error(
    json_mode: bool,
    code: &str,
    message: &str,
    run: Option<&str>,
    status: ExitCode,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let envelope = error_envelope(
        Some("check"),
        Some("health_update"),
        Status::Failed,
        code,
        "check",
        message,
        run.map(|run| json!({"run": run})),
    );
    let bytes = if json_mode {
        compact_json(&envelope).unwrap_or_default()
    } else {
        format!("bloomery: {message}\n").into_bytes()
    };
    let _ = write_page(json_mode, ColorMode::Never, bytes, stdout, stderr);
    status
}
