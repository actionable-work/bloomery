use super::catalog::{
    BatchRealization, CheckPlan, NixBackend, NixTaskResult, RecordedFormatter,
    TREEFMT_CHECK_ATTRIBUTE, nix_check_id,
};
use super::command::{
    Catalog, CheckArgs, CheckContext, CheckError, PlannedCatalog, discover_for_selection,
    plan_selected, report_error,
};
use super::interrupt::{CancellationToken, InterruptFlag};
pub(super) use super::model::FailureDraft;
use super::model::{
    CheckRecord, FailureLocation, FailureRecord, Outcome, RunMode, RunRecord, RunSelection,
    RunStatus,
};
use super::output;
use super::progress::{
    PlainUpdate, ProgressEvent, ProgressReducer, ProgressReporter, ProgressSink,
};
use super::retrieval::DetailLimits;
use super::scheduler::{
    FollowupSchedule, ScheduleReport, ScheduledState, WorkerTracker, run_with_followups,
};
use super::store;
use bloomery_check::RustWorkers;
use bloomery_check_eval::ReviewResult;
use bloomery_check_health::health_report::{self, HealthOutcome};
use bloomery_check_selection::generated::{
    Inventory, LockReview, prune_evaluation_decisions, read_evaluation_decisions,
};
use bloomery_check_selection::selection::{host_catalog, prepare_selection, publish_valid_checks};
use bloomery_cli_types::EvalCosts;
use bloomery_model::{Diagnostic, sort_diagnostics as sort_model_diagnostics};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

/// Implicit, non-selectable outcome for the mandatory formatter gate.
pub(super) const FORMAT_WORKSPACE_ID: &str = "format:workspace";

pub(super) fn run_checks(
    args: CheckArgs,
    context: &CheckContext<'_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let result = if let Some(interval) = context.terminal.plain_progress_interval(context.json_mode)
    {
        bloomery_check_output::plain::run(stderr, interval, |sender| {
            execute(&args, context, &mut std::io::sink(), Some(sender))
        })
    } else {
        execute(&args, context, stderr, None)
    };
    match result {
        Ok(run) => {
            let code =
                write_run_summary(context, &run.record, run.metrics.as_deref(), stdout, stderr);
            if !context.json_mode
                && run.record.status == RunStatus::Failed
                && args
                    .failure_details
                    .unwrap_or_else(|| context.terminal.ci_variable_active())
            {
                let _ = run.limits.write(
                    &run.record,
                    &run.directory,
                    &super::command::health_context(context),
                    stdout,
                );
            }
            if let Some(notice) = bloomery_check_selection::push::after_check(
                context.root,
                &run.directory,
                &run.roots,
                CancellationToken::new(context.interrupt.clone()),
            ) {
                let _ = writeln!(stderr, "{}", notice.message);
            }
            code
        }
        Err((error, run)) => {
            report_error(context.json_mode, &error, run.as_deref(), stdout, stderr)
        }
    }
}

struct CompletedRun {
    record: RunRecord,
    metrics: Option<String>,
    roots: Vec<String>,
    directory: std::path::PathBuf,
    limits: DetailLimits,
}

type CheckResult = Result<CompletedRun, (CheckError, Option<String>)>;

fn execute(
    args: &CheckArgs,
    context: &CheckContext<'_>,
    stderr: &mut impl Write,
    plain: Option<mpsc::Sender<PlainUpdate>>,
) -> CheckResult {
    let prepared = prepare_check_run(args, context).map_err(|error| (error, None))?;
    super::command::warn_missing_check_controls(context.root);
    let execution = execute_check_run(args, context, &prepared, stderr, plain);
    complete_check_run(context, prepared, execution)
}

use bloomery_check_realization::edits::Edits;
use bloomery_check_selection::cutoff::Cutoff;

struct PreparedCheckRun {
    cargo: bloomery_check::CargoDiscovery,
    parsers: std::sync::Mutex<RustWorkers>,
    lock_review: std::sync::OnceLock<Option<LockReview>>,
    duration_inventory: bloomery_check_health::DurationInventory,
    push_roots: std::sync::OnceLock<Vec<String>>,
    cutoff: std::sync::OnceLock<Cutoff>,
    bypass_cutoff: bool,
    catalog: Catalog,
    /// No-write plans; write mode plans after the formatter gate.
    planned: PlannedCatalog,
    formatter: Option<RecordedFormatter>,
    selected: BTreeSet<String>,
    health_sources: Option<Result<Vec<bloomery_check::HealthSourceCrate>, String>>,
    health_baseline_path: Option<String>,
    policies: StaticPolicies,
    selection: RunSelection,
    store: store::RunStore,
    allocation: store::RunAllocation,
    started_at: u64,
    jobs: usize,
}

fn prepare_check_run(
    args: &CheckArgs,
    context: &CheckContext<'_>,
) -> Result<PreparedCheckRun, CheckError> {
    if args.init_eval_costs && context.no_write {
        return Err(CheckError::usage(
            "--init-eval-costs requires write mode. Remove --no-write.",
        ));
    }
    if args.init_durations && context.no_write {
        return Err(CheckError::usage(
            "--init-durations requires write mode. Remove --no-write.",
        ));
    }
    // No-write mode needs the native formatter derivation even for a
    // static-only partial selection, so it always reads system catalogs.
    let discovery_selectors: &[String] = if context.no_write {
        &[]
    } else {
        &args.selectors
    };
    let cancellation = CancellationToken::new(context.interrupt.clone());
    let catalog = discover_for_selection(
        context.root,
        discovery_selectors,
        &args.systems,
        context.backend,
        cancellation.clone(),
    )?;
    if context.no_write {
        let missing = catalog
            .systems
            .iter()
            .filter(|system| {
                !catalog
                    .ids
                    .contains(&nix_check_id(system, TREEFMT_CHECK_ATTRIBUTE))
            })
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(CheckError::operational(format!(
                "selected Nix system catalog is missing core:treefmt-check: {}",
                missing.join(", ")
            )));
        }
    }
    let (mut selected, mut selection) = prepare_selection(args, &catalog)?;
    for system in &catalog.systems {
        let format_check = nix_check_id(system, TREEFMT_CHECK_ATTRIBUTE);
        if context.no_write {
            selected.insert(format_check);
        } else {
            // The write-mode formatter gate supersedes the native check.
            selected.remove(&format_check);
        }
    }
    selection.selected_checks = selected.iter().cloned().collect();
    let needs_host_catalog = (!context.no_write && !catalog.catalogs.is_empty())
        || selected.contains("static:code-health");
    let host_catalog = if needs_host_catalog {
        Some(host_catalog(
            context.root,
            context.backend,
            &catalog,
            cancellation,
        )?)
    } else {
        None
    };
    let planned = if context.no_write {
        plan_selected(context.root, &catalog, &selected, context.backend)?
    } else {
        PlannedCatalog::default()
    };
    let (health_sources, health_baseline_path) =
        bloomery_check_health::health::prepare_health_sources(
            context.root,
            context.backend,
            host_catalog.as_ref(),
            &selected,
        )?;
    let formatter = host_catalog
        .as_ref()
        .and_then(|(_, catalog)| catalog.recorded.as_ref())
        .and_then(|recorded| recorded.formatter.clone());
    let mut policies = StaticPolicies::load(context.root, &selected)?;
    if let Some(limit) = args.failure_details_limit {
        policies.limits.failures = limit.get();
    }
    if let Some(lines) = args.failure_details_lines {
        policies.limits.lines = lines.get();
    }
    if let Some(bytes) = args.failure_details_bytes {
        policies.limits.bytes = bytes.get();
    }
    policies.eval_mode = args.eval_mode(context.terminal.ci.as_deref());
    if policies.eval_mode == EvalCosts::Off {
        policies.eval = None;
    }
    if args.init_eval_costs
        && (policies.eval.is_none() || !selected.iter().any(|id| id.starts_with("nix:")))
    {
        return Err(CheckError::usage(
            "--init-eval-costs requires selected Nix checks and checks.evalCost.enable = true",
        ));
    }
    if args.init_durations {
        if !selected.iter().any(|id| id.starts_with("nix:")) {
            return Err(CheckError::usage(
                "--init-durations requires selected Nix checks",
            ));
        }
        if policies.duration.is_none() {
            return Err(CheckError::usage(
                "Set checks.testDuration.enable = true before using --init-durations",
            ));
        }
        policies.init_durations = true;
    }
    let store =
        store::RunStore::open(context.root, context.cache_base).map_err(CheckError::operational)?;
    let allocation = store.allocate().map_err(CheckError::operational)?;
    let jobs = args.jobs.unwrap_or_else(default_jobs).max(1);
    let plan = policies.analysis_plan(
        context.root,
        &selected,
        selection.partial,
        context.analysis_runtime.clone(),
    );
    let (jobs, parsers) = RustWorkers::planned(jobs, plan);
    Ok(PreparedCheckRun {
        cargo: bloomery_check::CargoDiscovery::new(context.root),
        parsers: parsers.into(),
        lock_review: Default::default(),
        duration_inventory: Default::default(),
        push_roots: Default::default(),
        cutoff: Default::default(),
        bypass_cutoff: args.no_cutoff || args.init_durations,
        catalog,
        planned,
        formatter,
        selected,
        health_sources,
        health_baseline_path,
        policies,
        selection,
        store,
        allocation,
        started_at: store::timestamp_millis(),
        jobs,
    })
}

struct CheckExecution {
    format: Option<FormatGate>,
    source: store::SourceMetadata,
    results: Result<ExecutionResults, String>,
    final_metrics: Option<String>,
}

fn execute_check_run(
    args: &CheckArgs,
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    stderr: &mut impl Write,
    plain: Option<mpsc::Sender<PlainUpdate>>,
) -> CheckExecution {
    let has_nix_checks = prepared.selected.iter().any(|id| id.starts_with("nix:"));
    let eligible = context.terminal.progress_eligible(context.json_mode);
    let mut progress = ProgressReporter::new(
        ProgressReducer::new(
            prepared.selected.len() + usize::from(!context.no_write),
            has_nix_checks,
        ),
        stderr,
        eligible,
        context.terminal.width(),
        context.terminal.progress_styled(),
    )
    .with_plain(plain);
    progress.start();
    let format = if context.no_write {
        None
    } else {
        progress.stage("formatter");
        Some(run_format_gate(
            context.root,
            context.backend,
            prepared.formatter.as_ref(),
            &prepared.allocation,
            &context.interrupt,
            &mut progress,
        ))
    };
    let results = execute_after_formatter(args, context, prepared, format.as_ref(), &mut progress);
    progress.stage("finalization");
    let source = store::source_metadata(prepared.store.root());
    let final_metrics = eligible.then(|| progress.final_metrics());
    progress.finish();
    CheckExecution {
        format,
        source,
        results,
        final_metrics,
    }
}

fn execute_after_formatter(
    args: &CheckArgs,
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    format: Option<&FormatGate>,
    progress: &mut ProgressReporter<impl Write>,
) -> Result<ExecutionResults, String> {
    if let Some(format) = format.filter(|f| f.outcome != Outcome::Passed) {
        for id in &prepared.selected {
            progress.apply(ProgressEvent::CheckFinalized {
                id: id.clone(),
                outcome: Outcome::NotRun,
            });
        }
        return Ok(not_run_results(&prepared.selected, format));
    }
    if !context.no_write {
        progress.stage("planning");
    }
    execute_selected(context, prepared, args, progress)
}

fn not_run_results(selected: &BTreeSet<String>, format: &FormatGate) -> ExecutionResults {
    ExecutionResults {
        budget_notices: Vec::new(),
        test_count: 0,
        incomplete_timings: false,
        outcomes: initial_outcomes(selected),
        failures: Vec::new(),
        operational_error: format.operational_error.clone(),
        health_report: None,
    }
}

fn complete_check_run(
    context: &CheckContext<'_>,
    prepared: PreparedCheckRun,
    execution: CheckExecution,
) -> CheckResult {
    let completed_at = store::timestamp_millis();
    let (mut record, operational_error, final_metrics) =
        assemble_run_record(context, &prepared, execution, completed_at);
    if record.status == RunStatus::Passed
        && !context.interrupt.is_set()
        && let Some(cutoff) = prepared.cutoff.get()
    {
        cutoff.save(&prepared.store, &mut record.notices);
    }
    if let Err(message) = prepared
        .store
        .finalize_with_flakes(&prepared.allocation, &mut record)
    {
        return Err((
            CheckError::operational(format!("unable to finalize retained run: {message}")),
            Some(record.id),
        ));
    }
    if record.status == RunStatus::Error {
        let message = operational_error.unwrap_or_else(|| {
            "check execution failed operationally; completed outcomes were retained".to_owned()
        });
        return Err((CheckError::operational(message), Some(record.id)));
    }
    Ok(CompletedRun {
        record,
        metrics: final_metrics,
        roots: prepared.push_roots.into_inner().unwrap_or_default(),
        directory: prepared.allocation.directory,
        limits: prepared.policies.limits,
    })
}

fn assemble_run_record(
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    execution: CheckExecution,
    completed_at: u64,
) -> (RunRecord, Option<String>, Option<String>) {
    let CheckExecution {
        format,
        source,
        results,
        final_metrics,
    } = execution;
    match results {
        Ok(results) => assemble_completed_record(
            context,
            prepared,
            format,
            source,
            results,
            completed_at,
            final_metrics,
        ),
        Err(message) => {
            let outcomes = operational_outcomes(&prepared.selected, format.as_ref());
            let record = RunRecord {
                id: prepared.allocation.id.clone(),
                root: prepared.store.root().to_string_lossy().into_owned(),
                started_at: prepared.started_at,
                total_ms: prepared.allocation.start.elapsed().as_millis() as u64,
                wait_ms: context.backend.wait_ms(),
                completed_at,
                source_revision: source.revision,
                source_dirty: source.dirty,
                status: RunStatus::Error,
                mode: run_mode(context.no_write),
                health_baseline_path: prepared.health_baseline_path.clone(),
                health_baseline_refreshed: false,
                selection: prepared.selection.clone(),
                outcomes,
                failures: Vec::new(),
                notices: prepared.catalog.notices.clone(),
            };
            (record, Some(message), final_metrics)
        }
    }
}

fn assemble_completed_record(
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    mut format: Option<FormatGate>,
    source: store::SourceMetadata,
    mut results: ExecutionResults,
    completed_at: u64,
    final_metrics: Option<String>,
) -> (RunRecord, Option<String>, Option<String>) {
    if let Some(format) = &mut format {
        if let Some(failure) = format.failure.take() {
            results.failures.push(failure);
        }
        results
            .outcomes
            .insert(FORMAT_WORKSPACE_ID.into(), format.record());
    }
    let mut health_baseline_refreshed = false;
    let health_baseline_path = prepared.health_baseline_path.clone();
    let report_for_baseline = results
        .health_report
        .as_ref()
        .filter(|report| report["baseline_status"] == "initialized")
        .cloned();
    let health_report_available = results.health_report.is_some();
    let mut operational_error = results.operational_error.take();
    let health_report_retained = bloomery_check_selection::reports::retain_health_report(
        &prepared.allocation,
        results.health_report.take(),
        prepared.jobs,
        &mut operational_error,
    );
    if !context.no_write
        && prepared.selected.contains("static:code-health")
        && health_report_retained
        && format
            .as_ref()
            .is_some_and(|format| format.outcome == Outcome::Passed)
        && let Some(report) = report_for_baseline.as_ref()
        && !context.interrupt.is_set()
    {
        match super::health::refresh_baseline(context.root, report) {
            Ok(()) => health_baseline_refreshed = true,
            Err(message) => {
                if let Some(outcome) = results.outcomes.get_mut("static:code-health") {
                    outcome.outcome = Outcome::Failed;
                }
                results.failures.push(FailureDraft {
                    check: "static:code-health".to_owned(),
                    code: "HealthBaselineWriteFailed".to_owned(),
                    subject: health_baseline_path.clone(),
                    location: None,
                    message,
                    notes: Vec::new(),
                    log: None,
                    nix_log: None,
                    focus_tail: false,
                    occurrence: usize::MAX,
                });
            }
        }
    }
    if !prepared.selection.partial && !context.interrupt.is_set() {
        audit_generated(
            context.root,
            prepared,
            &mut results,
            source.revision.as_deref(),
        );
    }
    let status = run_status(
        &context.interrupt,
        operational_error.is_some(),
        !results.failures.is_empty(),
        &results.outcomes,
    );
    let failures = assign_failure_ids(results.failures);
    let mut notices = run_notices(
        prepared,
        health_report_available,
        operational_error.is_none(),
    );
    notices.splice(0..0, results.budget_notices);
    if results.incomplete_timings {
        notices.insert(
            0,
            super::model::Notice {
                code: "TestTimingsIncomplete".to_owned(),
                message: "Some test timings were invalid, oversized or could not be retained."
                    .to_owned(),
            },
        );
    }
    link_blocked_traceability(&mut results.outcomes, &failures);
    notices.extend(bloomery_check_realization::edits::snapshot_notice(
        context.backend,
    ));
    let record = RunRecord {
        id: prepared.allocation.id.clone(),
        root: prepared.store.root().to_string_lossy().into_owned(),
        wait_ms: context.backend.wait_ms(),
        started_at: prepared.started_at,
        total_ms: prepared.allocation.start.elapsed().as_millis() as u64,
        completed_at,
        source_revision: source.revision,
        source_dirty: source.dirty,
        status,
        mode: run_mode(context.no_write),
        health_baseline_path,
        health_baseline_refreshed,
        selection: prepared.selection.clone(),
        outcomes: results.outcomes.into_values().collect(),
        failures,
        notices,
    };
    (record, operational_error, final_metrics)
}

fn audit_generated(
    root: &Path,
    prepared: &PreparedCheckRun,
    results: &mut ExecutionResults,
    revision: Option<&str>,
) {
    let manifests = prepared
        .health_sources
        .as_ref()
        .and_then(|sources| sources.as_ref().ok())
        .map(|sources| {
            sources
                .iter()
                .map(|source| source.manifest_path.as_str())
                .collect()
        });
    let inventory = Inventory {
        checks: &prepared.catalog.ids,
        manifests,
        health_path: &prepared.policies.health_path,
        duration_path: &prepared.policies.duration_path,
        test_count: results.test_count,
    };
    let audit = inventory.audit(
        root,
        revision,
        prepared.lock_review.get().and_then(Option::as_ref),
    );
    audit.report(
        &mut results.budget_notices,
        &mut results.outcomes,
        &mut results.failures,
    );
}

fn operational_outcomes(
    selected: &BTreeSet<String>,
    format: Option<&FormatGate>,
) -> Vec<CheckRecord> {
    let mut outcomes = initial_outcomes(selected);
    if let Some(format) = format {
        outcomes.insert(FORMAT_WORKSPACE_ID.into(), format.record());
    }
    outcomes.into_values().collect()
}

impl FormatGate {
    fn record(&self) -> CheckRecord {
        CheckRecord {
            timing: None,
            id: FORMAT_WORKSPACE_ID.to_owned(),
            outcome: self.outcome,
            blocked_by: None,
            logs: self.log.clone().into_iter().collect(),
        }
    }
}

fn run_mode(no_write: bool) -> RunMode {
    if no_write {
        RunMode::NoWrite
    } else {
        RunMode::Write
    }
}

fn run_status(
    interrupt: &InterruptFlag,
    has_operational_error: bool,
    has_failures: bool,
    outcomes: &BTreeMap<String, CheckRecord>,
) -> RunStatus {
    if interrupt.is_set() {
        RunStatus::Interrupted
    } else if has_operational_error {
        RunStatus::Error
    } else if has_failures || outcomes.values().any(|outcome| !outcome.outcome.passed()) {
        RunStatus::Failed
    } else {
        RunStatus::Passed
    }
}

fn run_notices(
    prepared: &PreparedCheckRun,
    health_report_available: bool,
    operational: bool,
) -> Vec<super::model::Notice> {
    let mut notices = prepared.catalog.notices.clone();
    if health_report_available && operational {
        notices.push(super::model::Notice {
            code: "HealthReportRetained".to_owned(),
            message: format!(
                "retrieve the retained measurement with `bloomery check health --run {}`",
                prepared.allocation.id
            ),
        });
    }
    notices
}

fn link_blocked_traceability(
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &[FailureRecord],
) {
    if let Some(blocked) = outcomes.get_mut("static:traceability")
        && blocked.outcome == Outcome::Blocked
    {
        blocked.blocked_by = failures
            .iter()
            .find(|failure| failure.check == "static:structure")
            .map(|failure| failure.id.clone());
    }
}

fn write_run_summary(
    context: &CheckContext<'_>,
    record: &RunRecord,
    final_metrics: Option<&str>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let exit_code = ExitCode::from(record.status.exit_code());
    let bytes = if context.json_mode {
        output::run_summary_json(record).bytes
    } else {
        bloomery_cli_output::colorize_check(
            &output::run_summary_text(record, final_metrics),
            bloomery_cli_output::color_enabled(
                bloomery_cli_output::Stream::Stdout,
                false,
                context.color,
            ),
        )
        .into_bytes()
    };
    match stdout.write_all(&bytes).and_then(|()| stdout.flush()) {
        Ok(()) => exit_code,
        Err(error) => {
            let _ = writeln!(stderr, "bloomery: unable to write check result: {error}");
            ExitCode::from(2)
        }
    }
}

struct FormatGate {
    outcome: Outcome,
    failure: Option<FailureDraft>,
    operational_error: Option<String>,
    log: Option<String>,
}

/// Run the mandatory `nix fmt` preflight exactly once. The gate shares the
/// run's interruption flag but not the check scheduler's admission or
/// fail-fast behavior: a nonzero formatter exit always stops check work.
fn run_format_gate<W: Write>(
    root: &Path,
    backend: &dyn NixBackend,
    formatter: Option<&RecordedFormatter>,
    allocation: &store::RunAllocation,
    interrupt: &InterruptFlag,
    progress: &mut ProgressReporter<W>,
) -> FormatGate {
    let log_name = "format-workspace.log";
    let log_reference = format!("logs/{log_name}");
    let finalize = |progress: &mut ProgressReporter<W>, outcome: Outcome| {
        progress.apply(ProgressEvent::CheckFinalized {
            id: FORMAT_WORKSPACE_ID.to_owned(),
            outcome,
        });
    };
    let log_path = match allocation.prepare_log(log_name) {
        Ok(path) => path,
        Err(message) => {
            finalize(progress, Outcome::NotRun);
            return FormatGate {
                outcome: Outcome::NotRun,
                failure: None,
                operational_error: Some(message),
                log: None,
            };
        }
    };
    match backend.format_workspace(
        root,
        formatter,
        &log_path,
        CancellationToken::new(interrupt.clone()),
    ) {
        NixTaskResult::Succeeded(()) => {
            finalize(progress, Outcome::Passed);
            FormatGate {
                outcome: Outcome::Passed,
                failure: None,
                operational_error: None,
                log: Some(log_reference),
            }
        }
        NixTaskResult::Failed { code, message } => {
            finalize(progress, Outcome::Failed);
            FormatGate {
                outcome: Outcome::Failed,
                failure: Some(FailureDraft {
                    check: FORMAT_WORKSPACE_ID.to_owned(),
                    code,
                    subject: None,
                    location: None,
                    message,
                    notes: Vec::new(),
                    log: Some(log_reference.clone()),
                    nix_log: None,
                    focus_tail: true,
                    occurrence: 0,
                }),
                operational_error: None,
                log: Some(log_reference),
            }
        }
        NixTaskResult::Canceled => {
            finalize(progress, Outcome::Canceled);
            FormatGate {
                outcome: Outcome::Canceled,
                failure: None,
                operational_error: None,
                log: Some(log_reference),
            }
        }
        NixTaskResult::OperationalError(message) => {
            finalize(progress, Outcome::NotRun);
            FormatGate {
                outcome: Outcome::NotRun,
                failure: None,
                operational_error: Some(message),
                log: Some(log_reference),
            }
        }
    }
}

pub(super) fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .max(1)
}

struct ExecutionResults {
    budget_notices: Vec<super::model::Notice>,
    test_count: usize,
    incomplete_timings: bool,
    outcomes: BTreeMap<String, CheckRecord>,
    failures: Vec<FailureDraft>,
    operational_error: Option<String>,
    health_report: Option<Value>,
}

type InitialWork<'a> = (
    String,
    Box<dyn FnOnce(CancellationToken) -> InitialTask + Send + 'a>,
);

struct InitialTask {
    result: InitialTaskResult,
}

const LOCK_REVIEW: &str = "generated:lock-review";

enum InitialTaskResult {
    LockReview,
    Structure(Result<Option<Box<bloomery_model::Context>>, Vec<Diagnostic>>),
    Traceability(Result<(), Vec<Diagnostic>>),
    Health(Result<HealthOutcome, Vec<Diagnostic>>),
    HealthCanceled,
    /// Outcome of an independently enabled static policy check.
    Policy(Result<(), Vec<Diagnostic>>),
    PolicyCanceled,
    SharedAnalysis {
        traceability: Result<(), Vec<Diagnostic>>,
        health: Result<HealthOutcome, Vec<Diagnostic>>,
    },
    Evaluation(Result<ReviewResult, String>),
    NixBatch(BatchRealization),
}

enum InitialState {
    StaticPassed,
    StaticFailed(Vec<Diagnostic>),
    HealthPassed(HealthOutcome),
    HealthFailed(HealthOutcome),
    HealthDiagnosticFailed(Vec<Diagnostic>),
    HealthCanceled,
    PolicyCanceled,
    Canceled,
    NotRun,
}

fn initial_outcomes(selected: &BTreeSet<String>) -> BTreeMap<String, CheckRecord> {
    let mut outcomes = BTreeMap::new();
    ensure_selected_outcomes(selected, &mut outcomes);
    outcomes
}

const SLOW_TESTS_ID: &str = "static:slow-tests";
const CLIPPY_SUPPRESSIONS_ID: &str = "static:clippy-suppressions";
const UNUSED_DEPENDENCIES_ID: &str = "static:unused-dependencies";

/// Policies of the selected independently enabled static policy checks; a
/// policy is present exactly when its check is selected.
#[derive(Clone)]
struct StaticPolicies {
    limits: DetailLimits,
    duration_path: String,
    health_path: String,
    eval_mode: EvalCosts,
    eval: Option<bloomery_model::slow_tests::EvalPolicy>,
    init_durations: bool,
    duration: Option<bloomery_model::slow_tests::DurationPolicy>,
    slow: Option<(bloomery_model::slow_tests::SlowTests, Vec<String>)>,
    clippy: Option<bloomery_model::clippy::ClippySuppressionConfig>,
    unused_dependencies: Option<bloomery_model::unused_dependencies::UnusedDependencyConfig>,
    graph: bloomery_check_graph::GraphPolicies,
}

impl StaticPolicies {
    fn analysis_plan(
        &self,
        root: &Path,
        selected: &BTreeSet<String>,
        partial: bool,
        runtime: Option<(std::path::PathBuf, u32)>,
    ) -> bloomery_check::AnalysisPlan {
        let mut plan = bloomery_check::AnalysisPlan::coordinated(root, runtime);
        let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
        let health = selected.contains("static:code-health");
        if health {
            bloomery_check::plan_indexed_health(&mut plan, root.clone());
        }
        if selected.contains("static:traceability") {
            bloomery_check::plan_evidence(&mut plan);
        }
        if let Some((policy, _)) = &self.slow {
            bloomery_check::plan_waits(&mut plan, root.clone(), policy.clone());
        }
        if self.duration.is_some() && (health || (!partial && self.slow.is_some())) {
            bloomery_check::plan_tests(&mut plan, root.clone());
        }
        if let Some(policy) = &self.clippy {
            bloomery_check::plan_clippy(&mut plan, root, &policy.allow);
        }
        if self.unused_dependencies.is_some() {
            bloomery_unused_deps::plan_references(&mut plan);
        }
        plan
    }

    fn load(root: &Path, selected: &BTreeSet<String>) -> Result<Self, CheckError> {
        let operational = |diagnostic: Diagnostic| CheckError::operational(diagnostic.message);
        let loaded = bloomery_model::config::load_with_raw(root).map_err(operational)?;
        let raw = loaded.raw.as_ref();
        let limit = |key| {
            raw.and_then(|value| bloomery_model::catalog::raw_at(value, &["checks", key]))
                .and_then(|value| value.as_integer())
                .and_then(|value| usize::try_from(value).ok())
        };
        let baseline = |key| {
            bloomery_model::catalog::effective_value(raw, &["checks", key, "baseline"])
                .and_then(|path| path.as_str().map(str::to_owned))
                .ok_or_else(|| CheckError::operational(format!("invalid checks.{key}.baseline")))
        };
        Ok(Self {
            limits: DetailLimits {
                failures: limit("failureDetailsLimit").unwrap_or(20),
                lines: limit("failureDetailsLines").unwrap_or(400),
                bytes: limit("failureDetailsBytes").unwrap_or(64 * 1024),
            },
            health_path: baseline("codeHealth")?,
            duration_path: baseline("testDuration")?,
            eval_mode: EvalCosts::Off,
            eval: bloomery_model::slow_tests::EvalPolicy::from_raw(raw),
            init_durations: false,
            duration: bloomery_model::slow_tests::DurationPolicy::from_raw(raw),
            slow: selected.contains(SLOW_TESTS_ID).then(|| {
                (
                    bloomery_model::slow_tests::SlowTests::from_raw(raw),
                    loaded.config.scanners.playwright.paths,
                )
            }),
            clippy: selected
                .contains(CLIPPY_SUPPRESSIONS_ID)
                .then(|| bloomery_model::clippy::ClippySuppressionConfig::from_raw(raw))
                .transpose()
                .map_err(operational)?,
            unused_dependencies: selected
                .contains(UNUSED_DEPENDENCIES_ID)
                .then(|| bloomery_model::unused_dependencies::UnusedDependencyConfig::from_raw(raw))
                .transpose()
                .map_err(operational)?,
            graph: bloomery_check_graph::GraphPolicies::load(raw, selected).map_err(operational)?,
        })
    }
}

fn policy_task<'a>(
    id: &str,
    check: impl FnOnce() -> Result<(), Vec<Diagnostic>> + Send + 'a,
) -> InitialWork<'a> {
    (
        id.to_owned(),
        Box::new(move |cancellation: CancellationToken| InitialTask {
            result: if cancellation.is_canceled() {
                InitialTaskResult::PolicyCanceled
            } else {
                InitialTaskResult::Policy(check())
            },
        }) as _,
    )
}

fn static_tasks<'a>(
    root: &'a Path,
    prepared: &'a PreparedCheckRun,
    no_write: bool,
) -> Vec<InitialWork<'a>> {
    let selected = &prepared.selected;
    let policies = prepared.policies.clone();
    let cargo = &prepared.cargo;
    // Only Rust tasks keep the trees alive. Leave one owner for the
    // traceability follow-up until structure completes.
    let mut owner = prepared.parsers.lock().unwrap();
    let mut tasks = Vec::new();
    if let Some((policy, paths)) = policies.slow {
        let parsers = owner.clone();
        tasks.push(policy_task(SLOW_TESTS_ID, move || {
            let scan = bloomery_check::slow_tests::check_with_discovery(
                cargo,
                &policy,
                &paths,
                parsers.session(),
            )?;
            // Health reports need the inventory even without fresh timings.
            if (!prepared.selection.partial || prepared.health_sources.is_some())
                && let Some(duration) = &policies.duration
            {
                prepared.duration_inventory.prepare(Ok(scan), duration);
            }
            Ok(())
        }));
    }
    if let Some(policy) = policies.clippy {
        let parsers = owner.clone();
        tasks.push(policy_task(CLIPPY_SUPPRESSIONS_ID, move || {
            bloomery_check::clippy::check_with_discovery(cargo, &policy.allow, &parsers.session())
        }));
    }
    if let Some(policy) = policies.unused_dependencies {
        let parsers = owner.clone();
        tasks.push(policy_task(UNUSED_DEPENDENCIES_ID, move || {
            bloomery_unused_deps::check_with_discovery(
                cargo,
                &policy.exceptions,
                &parsers.session(),
            )
        }));
    }
    let lock = bloomery_check_graph::WorkspaceLock::new(root);
    let graph = policies
        .graph
        .tasks_with_directories(lock.clone(), || cargo.member_directories());
    for (id, run) in graph {
        tasks.push(policy_task(id, run));
    }
    if selected.contains("static:structure") {
        tasks.push((
            "static:structure".to_owned(),
            Box::new(move |_cancellation: CancellationToken| InitialTask {
                result: InitialTaskResult::Structure(
                    bloomery_workspace::load(root).map(|context| Some(Box::new(context))),
                ),
            }) as _,
        ));
    }
    if selected.contains("static:code-health") && !selected.contains("static:traceability") {
        tasks.push(analysis_task(
            root,
            None,
            prepared,
            no_write,
            std::mem::take(&mut *owner),
        ));
    }
    if !selected.contains("static:traceability") {
        *owner = RustWorkers::default();
    }
    if !prepared.selection.partial && prepared.jobs > 1 {
        tasks.push((
            LOCK_REVIEW.into(),
            Box::new(move |_| {
                prepared
                    .lock_review
                    .get_or_init(|| LockReview::prepare_with_lock(&lock));
                InitialTask {
                    result: InitialTaskResult::LockReview,
                }
            }),
        ));
    }
    tasks
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-026"))]
fn foreground_lock_review_supplies_the_graph_snapshot() {
    use super::test_support::{FakeNix, fixture_without_specs, request};
    use std::fs;
    let (root, cache) = fixture_without_specs(
        true,
        "specs.enable = false\nchecks.enable = false\nchecks.blastRadius.enable = true\n",
    );
    let backend = FakeNix {
        names: vec![TREEFMT_CHECK_ATTRIBUTE.into()],
        ..Default::default()
    };
    let context = CheckContext {
        analysis_runtime: None,
        root: &root,
        json_mode: true,
        color: bloomery_cli_output::ColorMode::Auto,
        no_write: true,
        backend: &backend,
        interrupt: InterruptFlag::new(),
        cache_base: Some(&cache),
        terminal: Default::default(),
    };
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='graph'\nversion='1.0.0'\n",
    )
    .unwrap();
    let mut args = request();
    args.jobs = Some(2);
    let prepared = prepare_check_run(&args, &context).unwrap();
    let mut tasks: std::collections::BTreeMap<_, _> =
        static_tasks(&root, &prepared, true).into_iter().collect();
    let lock = root.join("bloomery.lock");
    fs::write(&lock, "version=7\ncargo-lock-hash='x'\n").unwrap();
    fs::write(root.join("Cargo.lock"), "package=[]\n").unwrap();
    let mut run = |id: &str| {
        let task = tasks
            .remove(id)
            .unwrap_or_else(|| panic!("missing task {id}"));
        task(CancellationToken::new(context.interrupt.clone())).result
    };
    assert!(matches!(run(LOCK_REVIEW), InitialTaskResult::LockReview));
    assert!(prepared.lock_review.get().unwrap().is_some());
    fs::remove_file(lock).unwrap();
    let InitialTaskResult::Policy(Err(errors)) = run("static:blast-radius") else {
        panic!("expected missing baseline");
    };
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(errors[0].code, "BlastRadiusBaselineMissing");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-023"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-024"))]
#[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-015"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-025"))]
fn static_policies_share_one_lazy_cargo_result_per_run() {
    use super::test_support::{FakeNix, fixture_without_specs, request};
    use std::fs;
    let (root, cache) = fixture_without_specs(
        true,
        "specs.enable = false\nchecks.slowTests.enable = true\nchecks.clippySuppressions.enable = true\nchecks.unusedDependencies.enable = true\n",
    );
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    fs::DirBuilder::new().mode(0o700).create(&cache).unwrap();
    let manifest = root.join("Cargo.toml");
    let valid = "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n";
    fs::write(&manifest, valid).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn demo() {}").unwrap();
    let backend = FakeNix {
        names: vec![TREEFMT_CHECK_ATTRIBUTE.into()],
        ..Default::default()
    };
    let context = CheckContext {
        analysis_runtime: Some((cache.clone(), cache.metadata().unwrap().uid())),
        root: &root,
        json_mode: true,
        color: bloomery_cli_output::ColorMode::Auto,
        no_write: true,
        backend: &backend,
        interrupt: InterruptFlag::new(),
        cache_base: Some(&cache),
        terminal: Default::default(),
    };
    let policies = [
        (SLOW_TESTS_ID, "SlowTestSourceError"),
        (CLIPPY_SUPPRESSIONS_ID, "ClippySourceError"),
        (UNUSED_DEPENDENCIES_ID, "UnusedDependencySourceError"),
    ];
    let mut args = request();
    args.selectors = policies.iter().map(|(id, _)| id.to_string()).collect();
    args.jobs = Some(4);
    for (fail, expected_parses) in [(true, 0), (false, 1), (false, 0)] {
        let prepared = prepare_check_run(&args, &context).unwrap();
        let observer = prepared.parsers.lock().unwrap().session();
        let tasks = static_tasks(&root, &prepared, true);
        assert_eq!(tasks.len(), policies.len());
        // A discovery before the first task would miss this failure.
        if fail {
            fs::write(&manifest, "invalid manifest").unwrap();
        }
        for (id, task) in tasks {
            let result = task(CancellationToken::new(context.interrupt.clone())).result;
            let InitialTaskResult::Policy(result) = result else {
                panic!("missing policy")
            };
            if fail {
                let errors = result.unwrap_err();
                let (_, expected) = policies.iter().find(|(key, _)| *key == id).unwrap();
                assert_eq!(errors.len(), 1);
                assert_eq!(errors[0].code, *expected);
            } else {
                result.unwrap();
            }
            // A second query in this run would see the opposite result.
            fs::write(&manifest, if fail { valid } else { "invalid manifest" }).unwrap();
        }
        assert_eq!(observer.parse_count(), expected_parses);
        fs::write(&manifest, valid).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-069"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-070"))]
fn only_health_selections_prepare_partial_duration_sources() {
    use super::test_support::{FakeNix, fixture_without_specs, request};
    use std::fs;
    let health = "static:code-health";
    for (selectors, owner) in [
        (vec![health, SLOW_TESTS_ID], SLOW_TESTS_ID),
        (vec![health], health),
        (vec![SLOW_TESTS_ID], SLOW_TESTS_ID),
    ] {
        let (root, cache) = fixture_without_specs(
            true,
            "specs.enable = false\nchecks.testDuration.enable = true\nchecks.slowTests.enable = true\n[checks.codeHealth]\nenable = true\n",
        );
        let manifest = root.join("Cargo.toml");
        fs::write(
            &manifest,
            "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::create_dir(root.join("src")).unwrap();
        let source = root.join("src/lib.rs");
        fs::write(&source, "#[test] fn case() {}").unwrap();
        let backend = FakeNix {
            names: vec![TREEFMT_CHECK_ATTRIBUTE.into()],
            health_crates: vec![bloomery_check::HealthSourceCrate {
                name: "demo".into(),
                manifest_path: "Cargo.toml".into(),
                targets: vec![bloomery_check::HealthTarget {
                    kind: "library".into(),
                    path: "src/lib.rs".into(),
                }],
            }],
            ..FakeNix::default()
        };
        let mut args = request();
        args.jobs = Some(8);
        args.selectors = selectors.iter().map(|s| s.to_string()).collect();
        let context = CheckContext {
            analysis_runtime: None,
            root: &root,
            json_mode: true,
            color: bloomery_cli_output::ColorMode::Auto,
            no_write: true,
            backend: &backend,
            interrupt: InterruptFlag::new(),
            cache_base: Some(&cache),
            terminal: Default::default(),
        };
        let prepared = prepare_check_run(&args, &context).unwrap();
        assert!(prepared.selection.partial);
        if selectors.contains(&health) {
            // Only the shared session knows the test name.
            prepared
                .parsers
                .lock()
                .unwrap()
                .session()
                .source_text(&source)
                .unwrap();
            fs::write(&source, "broken {").unwrap();
        }
        let (_, task) = static_tasks(&root, &prepared, true)
            .into_iter()
            .find(|(id, _)| id == owner)
            .unwrap();
        task(CancellationToken::new(context.interrupt.clone()));
        fs::write(&manifest, "broken manifest").unwrap();
        let result = prepared
            .duration_inventory
            .load(&root, prepared.policies.duration.as_ref().unwrap());
        if selectors.contains(&health) {
            assert!(result.unwrap().get("demo", "demo", "case", false).is_some());
        } else {
            assert!(result.is_err());
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

fn add_nix_tasks<'a>(
    tasks: &mut Vec<InitialWork<'a>>,
    context: &'a CheckContext<'_>,
    prepared: &'a PreparedCheckRun,
    args: &'a CheckArgs,
    sink: &'a ProgressSink,
    refreshed: &'a mut PlannedCatalog,
    tracker: WorkerTracker,
) {
    if !prepared.selected.iter().any(|id| id.starts_with("nix:")) {
        return;
    }

    let (ready, start) = mpsc::channel();
    if prepared.policies.eval.is_some() {
        let slot = if prepared.policies.eval_mode.background() {
            tasks.len()
        } else {
            usize::from(!tasks.is_empty())
        };
        tasks.insert(
            slot,
            (
                "nix:evaluation".into(),
                Box::new(move |token| {
                    let result = match wait_for_plan(&start, &token) {
                        Some((cancel, selected)) => review_evaluation(
                            &selected,
                            prepared,
                            context.backend,
                            &tracker,
                            args.init_eval_costs,
                            &cancel,
                        ),
                        None if prepared.policies.eval_mode.background() => {
                            Err("skipped before start".into())
                        }
                        None => Ok(ReviewResult::default()),
                    };
                    InitialTask {
                        result: InitialTaskResult::Evaluation(result),
                    }
                }),
            ),
        );
    }
    tasks.insert(
        0,
        (
            "nix:batch".into(),
            Box::new(move |cancellation| {
                plan_and_build(
                    context,
                    prepared,
                    args.fail_fast,
                    sink,
                    refreshed,
                    ready,
                    cancellation,
                )
            }),
        ),
    );
}

fn plan_and_build(
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    fail_fast: bool,
    sink: &ProgressSink,
    refreshed: &mut PlannedCatalog,
    ready: mpsc::Sender<ProfilePlan>,
    cancellation: CancellationToken,
) -> InitialTask {
    let run = bloomery_check_realization::Realization {
        backend: context.backend,
        store: &prepared.store,
        allocation: &prepared.allocation,
        selected: &prepared.selected,
        catalog: &prepared.catalog,
        preflight: context.no_write.then_some(&prepared.planned),
        duration_path: &prepared.policies.duration_path,
        jobs: prepared.jobs,
        push_roots: &prepared.push_roots,
        cutoff: (!prepared.bypass_cutoff).then_some(&prepared.cutoff),
        background: prepared.policies.eval_mode.background(),
        options: super::catalog::BatchOptions {
            unbuilt: None,
            fail_fast,
            rebuild: prepared.policies.init_durations,
        },
    };
    let result = run.execute(sink, refreshed, ready, cancellation);
    InitialTask {
        result: InitialTaskResult::NixBatch(result),
    }
}

fn review_evaluation(
    selected: &BTreeSet<String>,
    prepared: &PreparedCheckRun,
    backend: &dyn NixBackend,
    tracker: &WorkerTracker,
    force: bool,
    cancellation: &CancellationToken,
) -> Result<ReviewResult, String> {
    let cache = prepared.store.evaluation_cache()?;
    let path = store::validate_destination(
        prepared.store.root(),
        super::model::EVALUATION_SUMMARY,
        &Value::Null,
        &Value::Null,
    )?;
    let (mut decisions, repair) = read_evaluation_decisions(&path, force)?;
    let original = decisions.clone();
    let failures = bloomery_check_eval::Review {
        root: prepared.store.root(),
        directory: &prepared.allocation.directory,
        cache: &cache,
        single_projection: prepared.policies.eval_mode.background() && prepared.jobs == 1,
        // A single batch slot can drive many daemon builders. For background review
        // leave room for the batch and at most two concurrent projections.
        jobs: if prepared.policies.eval_mode.background() {
            prepared.jobs.min(3)
        } else {
            prepared.jobs
        },
        tracker,
        backend,
        policy: prepared.policies.eval.as_ref().expect("enabled review"),
        force,
        cancellation,
    }
    .run(&prepared.catalog.catalogs, selected, &mut decisions);
    if cancellation.is_canceled() && !prepared.policies.eval_mode.background() {
        return Ok(ReviewResult::default());
    }
    let failures = failures?;
    if !prepared.policies.eval_mode.background()
        && let Some(error) = failures.incomplete
    {
        return Err(error);
    }
    if force {
        prune_evaluation_decisions(&mut decisions, &prepared.catalog.catalogs)?;
    }
    if force && (repair || decisions != original) {
        bloomery_check_storage::decisions::write(&path, &decisions)?;
    }

    Ok(failures)
}

type ProfilePlan = (CancellationToken, BTreeSet<String>);

fn wait_for_plan(
    start: &mpsc::Receiver<ProfilePlan>,
    token: &CancellationToken,
) -> Option<ProfilePlan> {
    while !token.is_canceled() {
        match start.recv_timeout(Duration::from_millis(20)) {
            Ok(profile) => return (!profile.0.is_canceled()).then_some(profile),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

fn collect_timings(
    sink: &ProgressSink,
    tests: &bloomery_check_support::progress::TestTimings,
    nix_checks: &[String],
    plans: &BTreeMap<String, CheckPlan>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
) -> (Vec<Value>, bool) {
    let mut rows = Vec::new();
    for id in nix_checks {
        if let Some(drv) = plans.get(id).and_then(|plan| plan.derivation.as_deref()) {
            let outcome = outcomes.get_mut(id).expect("selected Nix check");
            outcome.timing = sink.timing(drv).map(|mut timing| {
                timing.build_outcome = outcome.outcome;
                timing
            });
            if outcome.timing.is_some()
                && let Some(measurements) = tests.by_derivation.get(drv)
            {
                rows.extend(
                    measurements
                        .iter()
                        .map(|test| store::test_timing_row(id, test)),
                );
            }
        }
    }

    let incomplete = tests.incomplete
        || nix_checks
            .iter()
            .any(|id| outcomes[id].outcome == Outcome::Passed && outcomes[id].timing.is_none());
    (rows, incomplete)
}
fn execute_selected(
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    args: &CheckArgs,
    progress: &mut ProgressReporter<impl Write>,
) -> Result<ExecutionResults, String> {
    let root = context.root;
    let backend = context.backend;
    let no_write = context.no_write;
    let selected = &prepared.selected;
    let allocation = &prepared.allocation;
    let fail_fast = args.fail_fast;
    let mut outcomes = initial_outcomes(selected);
    let mut nix_checks = selected
        .iter()
        .filter(|id| id.starts_with("nix:"))
        .cloned()
        .collect::<Vec<_>>();
    let (event_sender, event_receiver) = mpsc::channel();
    let sink =
        ProgressSink::new(event_sender, progress.is_enabled()).with_run_start(allocation.start);
    let init_durations = prepared.policies.init_durations;
    let duration = prepared.policies.duration.clone();
    let mut refreshed = PlannedCatalog::default();
    let initial_report = execute_initial_schedule(
        context,
        prepared,
        args,
        &sink,
        &event_receiver,
        progress,
        &mut refreshed,
    );
    let planned = if no_write {
        &prepared.planned
    } else {
        &refreshed
    };
    let PlannedCatalog {
        plans,
        dependencies,
        ..
    } = planned;
    let report = prepared.policies.eval_mode.background();
    let mut reduction = reduce_initial_report(initial_report, report);
    let mut budget_notices = planned.notices.clone();
    if let Some(cutoff) = prepared.cutoff.get() {
        budget_notices.extend(cutoff.warnings.iter().cloned());
        cutoff.apply(&mut nix_checks, &mut outcomes);
    }
    let mut findings = if report && !plans.values().any(|plan| plan.derivation.is_some()) {
        Vec::new()
    } else {
        bloomery_check_eval::reduce(
            reduction.evaluation,
            prepared.policies.eval_mode,
            &mut budget_notices,
        )?
    };
    let mut failures = Vec::new();
    let mut health_report = None;
    reduction.batch.canceled |= reduction.batch_canceled;
    let valid = bloomery_check_realization::Verification {
        backend,
        store: &prepared.store,
        allocation,
        sink: &sink,
        cancel: CancellationToken::new(context.interrupt.clone()),
        options: super::catalog::BatchOptions {
            fail_fast,
            rebuild: init_durations,
            unbuilt: None,
        },
    }
    .verify(
        &nix_checks,
        plans,
        &mut reduction.batch,
        progress,
        &event_receiver,
    );
    reduction.batch_canceled |= reduction.batch.canceled;
    budget_notices.append(&mut reduction.batch.notices);
    let mut operational_error = reduction.batch.operational_error.clone();
    // Judge the edit before Bloomery writes any summary of its own.
    let edits = Edits::since_planning(backend, selected, args.init_eval_costs);
    publish_valid_checks(plans.values(), &valid, &sink);
    apply_initial_states(
        root,
        reduction.states,
        &mut outcomes,
        &mut failures,
        &mut health_report,
    );
    let mut dependencies = dependencies.clone();
    dependencies.extend(reduction.batch.dependencies.clone());
    let nix_inputs = NixOutcomeInputs {
        plans,
        dependencies: &dependencies,
        batch: &reduction.batch,
        batch_log: &allocation
            .directory
            .join("logs/nix-batch.log")
            .is_file()
            .then(|| "logs/nix-batch.log".into()),
        batch_canceled: reduction.batch_canceled,
        valid: &valid,
    };
    apply_nix_outcomes(&nix_checks, &nix_inputs, &mut outcomes, &mut failures);
    findings.retain(|f| outcomes.get(&f.check).is_some_and(|r| r.outcome.passed()));
    let tests = sink.take_test_timings();
    let (mut rows, incomplete) = collect_timings(&sink, &tests, &nix_checks, plans, &mut outcomes);
    if init_durations && incomplete && failures.is_empty() && !reduction.batch_canceled {
        operational_error.get_or_insert_with(|| {
            "Duration initialization did not capture all selected timings".into()
        });
    }
    if let Some(policy) = duration
        && (!init_durations
            || (operational_error.is_none() && !incomplete && !reduction.batch_canceled))
    {
        match bloomery_check_health::duration_findings(
            root,
            &policy,
            &outcomes,
            &mut rows,
            health_report.as_mut(),
            bloomery_check_health::DurationRun {
                inventory: &prepared.duration_inventory,
                complete: !incomplete && !reduction.batch_canceled,
                catalog: (!prepared.selection.partial).then_some(&prepared.catalog.ids),
                adopt: init_durations && failures.is_empty(),
                confirm: &mut |id, selector| {
                    if context.interrupt.is_set()
                        || reduction.batch_canceled
                        || fail_fast && !failures.is_empty()
                    {
                        return Err("confirmation canceled".into());
                    }
                    backend
                        .confirm(root, id, selector, &allocation.id)
                        .map(|samples| {
                            samples
                                .iter()
                                .map(|s| store::test_timing_row(id, s))
                                .collect()
                        })
                },
            },
            &mut budget_notices,
        ) {
            Ok(durations) => findings.extend(durations),
            Err(error) => {
                operational_error.get_or_insert_with(|| {
                    format!(
                        "Unable to check test durations ({}): {error}",
                        policy.baseline
                    )
                });
            }
        }
    }
    fail_findings(findings, &mut outcomes, &mut failures);
    edits.discard(&mut outcomes, &mut operational_error);
    finalize_selected_outcomes(selected, &mut outcomes, &sink, &event_receiver, progress);

    let stored = allocation.retain_test_timings(&rows);
    Ok(ExecutionResults {
        budget_notices,
        test_count: rows.len(),
        incomplete_timings: tests.incomplete || stored.is_err(),
        outcomes,
        failures,
        operational_error,
        health_report,
    })
}

fn fail_findings(
    findings: Vec<FailureDraft>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
) {
    for finding in findings {
        if outcomes.contains_key(&finding.check) {
            set_outcome(outcomes, &finding.check, Outcome::Failed);
        }
        failures.push(finding);
    }
}

fn finalize_selected_outcomes<W: Write>(
    selected: &BTreeSet<String>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    sink: &ProgressSink,
    event_receiver: &mpsc::Receiver<ProgressEvent>,
    progress: &mut ProgressReporter<W>,
) {
    if selected.contains("static:traceability")
        && outcomes
            .get("static:structure")
            .is_some_and(|structure| structure.outcome == Outcome::Failed)
    {
        set_outcome(outcomes, "static:traceability", Outcome::Blocked);
    }
    ensure_selected_outcomes(selected, outcomes);
    for outcome in outcomes.values_mut() {
        outcome.logs.sort();
        outcome.logs.dedup();
    }
    for (id, record) in outcomes.iter() {
        sink.emit(ProgressEvent::CheckFinalized {
            id: id.clone(),
            outcome: record.outcome,
        });
    }
    progress.drain(event_receiver);
}

fn ensure_selected_outcomes(
    selected: &BTreeSet<String>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
) {
    for check in selected {
        outcomes
            .entry(check.clone())
            .or_insert_with(|| CheckRecord {
                timing: None,
                id: check.clone(),
                outcome: Outcome::NotRun,
                blocked_by: None,
                logs: Vec::new(),
            });
    }
}

fn completed_outcome(task: &InitialTask) -> Option<Outcome> {
    match &task.result {
        InitialTaskResult::Structure(Ok(_)) | InitialTaskResult::Traceability(Ok(())) => {
            Some(Outcome::Passed)
        }
        InitialTaskResult::Structure(Err(_)) | InitialTaskResult::Traceability(Err(_)) => {
            Some(Outcome::Failed)
        }
        InitialTaskResult::Health(Ok(health)) => Some(if health.failures.is_empty() {
            Outcome::Passed
        } else {
            Outcome::Failed
        }),
        InitialTaskResult::Health(Err(_)) => Some(Outcome::Failed),
        InitialTaskResult::HealthCanceled => Some(Outcome::Canceled),
        InitialTaskResult::Policy(Ok(())) => Some(Outcome::Passed),
        InitialTaskResult::Policy(Err(_)) => Some(Outcome::Failed),
        InitialTaskResult::PolicyCanceled => Some(Outcome::Canceled),
        InitialTaskResult::LockReview | InitialTaskResult::SharedAnalysis { .. } => None,
        InitialTaskResult::Evaluation(_) | InitialTaskResult::NixBatch(_) => None,
    }
}

fn execute_initial_schedule(
    context: &CheckContext<'_>,
    prepared: &PreparedCheckRun,
    args: &CheckArgs,
    sink: &ProgressSink,
    event_receiver: &mpsc::Receiver<ProgressEvent>,
    progress: &mut ProgressReporter<impl Write>,
    refreshed: &mut PlannedCatalog,
) -> ScheduleReport<InitialTask> {
    let root = context.root;
    let no_write = context.no_write;
    let selected = &prepared.selected;
    let fail_fast = args.fail_fast;
    let mut tasks = static_tasks(root, prepared, no_write);
    let tracker = WorkerTracker::default();
    add_nix_tasks(
        &mut tasks,
        context,
        prepared,
        args,
        sink,
        refreshed,
        tracker.clone(),
    );
    let report = prepared.policies.eval_mode.background() && prepared.policies.eval.is_some();
    run_with_followups(FollowupSchedule {
        background: (report && prepared.jobs > 1).then_some("nix:evaluation"),
        tasks,
        jobs: prepared.jobs,
        tracker,
        interrupt: context.interrupt.clone(),
        should_stop: Box::new(|task: &InitialTask| {
            initial_task_stops_admission(task, fail_fast, report)
        }),
        followups: Box::new(|task: &mut InitialTask| followup_work(root, prepared, no_write, task)),
        on_complete: Box::new(|id: &str, task: &InitialTask| {
            publish_completion_events(id, task, selected, sink)
        }),
        on_stopped: Box::new(|queued: &[String]| publish_not_run_events(queued, sink)),
        on_spawned: Box::new(|tracker| {
            while !tracker.wait_timeout(std::time::Duration::from_millis(5)) {
                progress.drain(event_receiver);
            }
            progress.drain(event_receiver);
        }),
    })
}

fn followup_work<'a>(
    root: &'a Path,
    prepared: &'a PreparedCheckRun,
    no_write: bool,
    task: &mut InitialTask,
) -> Vec<InitialWork<'a>> {
    let InitialTaskResult::Structure(result) = &mut task.result else {
        return Vec::new();
    };
    if !prepared.selected.contains("static:traceability") {
        return Vec::new();
    }
    let parsers = std::mem::take(&mut *prepared.parsers.lock().unwrap());
    match result {
        Ok(context) => context
            .take()
            .map(|context| analysis_task(root, Some(*context), prepared, no_write, parsers))
            .into_iter()
            .collect(),
        Err(_) if prepared.selected.contains("static:code-health") => {
            vec![analysis_task(root, None, prepared, no_write, parsers)]
        }
        _ => Vec::new(),
    }
}

impl PreparedCheckRun {
    fn health_report(
        &self,
        root: &Path,
        analysis: bloomery_check::AnalysisSession,
        no_write: bool,
    ) -> Result<HealthOutcome, Vec<Diagnostic>> {
        let sources = self
            .health_sources
            .as_ref()
            .expect("code health selection prepares sources");
        let report = health_report::collect_health_report(root, sources, &analysis, no_write)?;
        if self.policies.slow.is_none()
            && let Some(policy) = &self.policies.duration
        {
            let scan = bloomery_check::slow_tests::TestScan::with_discovery(&self.cargo, analysis);
            self.duration_inventory.prepare(scan, policy);
        }
        Ok(report)
    }
}

fn analysis_task<'a>(
    root: &'a Path,
    context: Option<bloomery_model::Context>,
    prepared: &'a PreparedCheckRun,
    no_write: bool,
    parsers: RustWorkers,
) -> InitialWork<'a> {
    let id = match (&context, &prepared.health_sources) {
        (None, _) => "static:code-health",
        (_, None) => "static:traceability",
        _ => "static:health-traceability",
    };
    (
        id.to_owned(),
        Box::new(move |cancellation: CancellationToken| {
            let analysis = parsers.session();
            let traceability =
                context.map(|context| bloomery_check::run_with_session(&context, &analysis));
            let result = match traceability {
                None if cancellation.is_canceled() => InitialTaskResult::HealthCanceled,
                None => InitialTaskResult::Health(prepared.health_report(root, analysis, no_write)),
                Some(result) if prepared.health_sources.is_none() => {
                    InitialTaskResult::Traceability(result)
                }
                Some(traceability) => {
                    let health = if cancellation.is_canceled() {
                        Err(vec![Diagnostic::new(
                            "HealthCanceled",
                            "code health analysis was canceled before it started",
                        )])
                    } else {
                        prepared.health_report(root, analysis, no_write)
                    };
                    InitialTaskResult::SharedAnalysis {
                        traceability,
                        health,
                    }
                }
            };
            InitialTask { result }
        }),
    )
}

fn publish_completion_events(
    id: &str,
    task: &InitialTask,
    selected: &BTreeSet<String>,
    sink: &ProgressSink,
) {
    if let Some(outcome) = completed_outcome(task) {
        sink.emit(ProgressEvent::CheckFinalized {
            id: id.to_owned(),
            outcome,
        });
    }
    if let InitialTaskResult::SharedAnalysis {
        traceability,
        health,
    } = &task.result
    {
        publish_shared_outcomes(traceability, health, sink);
    }
    if id == "static:structure"
        && matches!(&task.result, InitialTaskResult::Structure(Err(_)))
        && selected.contains("static:traceability")
    {
        sink.emit(ProgressEvent::CheckFinalized {
            id: "static:traceability".to_owned(),
            outcome: Outcome::Blocked,
        });
    }
}

fn publish_shared_outcomes(
    traceability: &Result<(), Vec<Diagnostic>>,
    health: &Result<HealthOutcome, Vec<Diagnostic>>,
    sink: &ProgressSink,
) {
    let traceability_outcome = if traceability.is_ok() {
        Outcome::Passed
    } else {
        Outcome::Failed
    };
    let health_outcome = match health {
        Ok(health) if health.failures.is_empty() => Outcome::Passed,
        Ok(_) | Err(_) => Outcome::Failed,
    };
    for (id, outcome) in [
        ("static:traceability", traceability_outcome),
        ("static:code-health", health_outcome),
    ] {
        sink.emit(ProgressEvent::CheckFinalized {
            id: id.to_owned(),
            outcome,
        });
    }
}

fn publish_not_run_events(queued: &[String], sink: &ProgressSink) {
    for id in queued {
        if matches!(id.as_str(), "nix:batch" | "nix:evaluation" | LOCK_REVIEW) {
            continue;
        }
        sink.emit(ProgressEvent::CheckFinalized {
            id: id.clone(),
            outcome: Outcome::NotRun,
        });
    }
}

fn initial_task_stops_admission(task: &InitialTask, fail_fast: bool, report: bool) -> bool {
    match &task.result {
        InitialTaskResult::Structure(Err(_))
        | InitialTaskResult::Traceability(Err(_))
        | InitialTaskResult::Health(Err(_))
        | InitialTaskResult::Policy(Err(_)) => fail_fast,
        InitialTaskResult::Health(Ok(health)) => fail_fast && !health.failures.is_empty(),
        // Operational review errors invalidate the run. Stop admission and
        // cancel the batch even without --fail-fast. Budget findings remain
        // ordinary outcomes applied after the build.
        InitialTaskResult::Evaluation(result) => !report && result.is_err(),
        InitialTaskResult::NixBatch(result) => {
            result.operational_error.is_some() || (fail_fast && !result.failures.is_empty())
        }
        InitialTaskResult::LockReview
        | InitialTaskResult::Structure(Ok(_))
        | InitialTaskResult::Traceability(Ok(()))
        | InitialTaskResult::HealthCanceled
        | InitialTaskResult::Policy(Ok(()))
        | InitialTaskResult::PolicyCanceled => false,
        InitialTaskResult::SharedAnalysis {
            traceability,
            health,
        } => {
            fail_fast
                && (traceability.is_err()
                    || health.is_err()
                    || health
                        .as_ref()
                        .is_ok_and(|health| !health.failures.is_empty()))
        }
    }
}

fn static_state(result: Result<(), Vec<Diagnostic>>) -> InitialState {
    match result {
        Ok(()) => InitialState::StaticPassed,
        Err(mut diagnostics) => {
            sort_model_diagnostics(&mut diagnostics);
            InitialState::StaticFailed(diagnostics)
        }
    }
}

fn health_state(result: Result<HealthOutcome, Vec<Diagnostic>>) -> InitialState {
    match result {
        Ok(health) if health.failures.is_empty() => InitialState::HealthPassed(health),
        Ok(health) => InitialState::HealthFailed(health),
        Err(mut diagnostics) => {
            sort_model_diagnostics(&mut diagnostics);
            InitialState::HealthDiagnosticFailed(diagnostics)
        }
    }
}

struct InitialReduction {
    evaluation: Result<ReviewResult, String>,
    states: BTreeMap<String, InitialState>,
    batch: BatchRealization,
    batch_canceled: bool,
}

fn reduce_initial_report(report: ScheduleReport<InitialTask>, reporting: bool) -> InitialReduction {
    let mut reduction = InitialReduction {
        evaluation: Ok(ReviewResult::default()),
        states: BTreeMap::new(),
        batch: BatchRealization::default(),
        batch_canceled: false,
    };
    for result in report.results {
        match result.id.as_str() {
            "nix:evaluation" => {
                if let ScheduledState::Completed(InitialTask {
                    result: InitialTaskResult::Evaluation(review),
                }) = result.state
                {
                    reduction.evaluation = review;
                } else if reporting {
                    reduction.evaluation = Err("skipped before start".into());
                }
            }
            LOCK_REVIEW => {}
            "nix:batch" => reduce_batch_result(result.state, &mut reduction),
            "static:health-traceability" => {
                reduce_shared_result(result.state, &mut reduction.states);
            }
            _ => {
                if let Some(state) = reduce_task_state(result.state) {
                    reduction.states.insert(result.id, state);
                }
            }
        }
    }
    reduction
}

fn reduce_batch_result(state: ScheduledState<InitialTask>, reduction: &mut InitialReduction) {
    match state {
        ScheduledState::Completed(task) => {
            if let InitialTaskResult::NixBatch(result) = task.result {
                reduction.batch = result;
            }
        }
        ScheduledState::Canceled => reduction.batch_canceled = true,
        ScheduledState::NotRun => {}
    }
}

fn reduce_shared_result(
    state: ScheduledState<InitialTask>,
    states: &mut BTreeMap<String, InitialState>,
) {
    match state {
        ScheduledState::Completed(task) => {
            if let InitialTaskResult::SharedAnalysis {
                traceability,
                health,
            } = task.result
            {
                states.insert("static:traceability".to_owned(), static_state(traceability));
                states.insert("static:code-health".to_owned(), health_state(health));
            }
        }
        ScheduledState::Canceled => {
            states.insert("static:traceability".to_owned(), InitialState::Canceled);
            states.insert(
                "static:code-health".to_owned(),
                InitialState::HealthCanceled,
            );
        }
        ScheduledState::NotRun => {
            states.insert("static:traceability".to_owned(), InitialState::NotRun);
            states.insert("static:code-health".to_owned(), InitialState::NotRun);
        }
    }
}

fn reduce_task_state(state: ScheduledState<InitialTask>) -> Option<InitialState> {
    match state {
        ScheduledState::Completed(task) => match task.result {
            InitialTaskResult::Structure(Ok(_)) | InitialTaskResult::Traceability(Ok(())) => {
                Some(InitialState::StaticPassed)
            }
            InitialTaskResult::Structure(Err(diagnostics))
            | InitialTaskResult::Traceability(Err(diagnostics)) => {
                Some(static_state(Err(diagnostics)))
            }
            InitialTaskResult::Health(result) => Some(health_state(result)),
            InitialTaskResult::Policy(Ok(())) => Some(InitialState::StaticPassed),
            InitialTaskResult::Policy(Err(diagnostics)) => Some(static_state(Err(diagnostics))),
            InitialTaskResult::HealthCanceled => Some(InitialState::HealthCanceled),
            InitialTaskResult::PolicyCanceled => Some(InitialState::PolicyCanceled),
            InitialTaskResult::LockReview
            | InitialTaskResult::SharedAnalysis { .. }
            | InitialTaskResult::Evaluation(_)
            | InitialTaskResult::NixBatch(_) => None,
        },
        ScheduledState::Canceled => Some(InitialState::Canceled),
        ScheduledState::NotRun => Some(InitialState::NotRun),
    }
}

fn apply_initial_states(
    root: &Path,
    states: BTreeMap<String, InitialState>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
    health_report: &mut Option<Value>,
) {
    for (id, state) in states {
        match state {
            InitialState::StaticPassed => set_outcome(outcomes, &id, Outcome::Passed),
            InitialState::StaticFailed(diagnostics) => {
                set_outcome(outcomes, &id, Outcome::Failed);
                failures.extend(diagnostic_failures(root, &id, diagnostics, None));
            }
            InitialState::HealthPassed(health) => {
                set_outcome(outcomes, &id, Outcome::Passed);
                *health_report = Some(health.report);
            }
            InitialState::HealthFailed(health) => {
                set_outcome(outcomes, &id, Outcome::Failed);
                *health_report = Some(health.report);
                failures.extend(health.failures);
            }
            InitialState::HealthDiagnosticFailed(diagnostics) => {
                set_outcome(outcomes, &id, Outcome::Failed);
                failures.extend(diagnostic_failures(root, &id, diagnostics, None));
            }
            InitialState::HealthCanceled => set_outcome(outcomes, &id, Outcome::Canceled),
            InitialState::PolicyCanceled => set_outcome(outcomes, &id, Outcome::Canceled),
            InitialState::Canceled => set_outcome(outcomes, &id, Outcome::Canceled),
            InitialState::NotRun => set_outcome(outcomes, &id, Outcome::NotRun),
        }
    }
}

fn set_outcome(outcomes: &mut BTreeMap<String, CheckRecord>, id: &str, outcome: Outcome) {
    outcomes
        .get_mut(id)
        .expect("selected check outcome")
        .outcome = outcome;
}

struct NixOutcomeInputs<'a> {
    plans: &'a BTreeMap<String, CheckPlan>,
    dependencies: &'a BTreeMap<String, Vec<String>>,
    batch: &'a BatchRealization,
    batch_log: &'a Option<String>,
    batch_canceled: bool,
    valid: &'a BTreeSet<String>,
}

fn apply_nix_outcomes(
    nix_checks: &[String],
    inputs: &NixOutcomeInputs<'_>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
) {
    for id in nix_checks {
        let Some(plan) = inputs.plans.get(id) else {
            continue;
        };
        apply_nix_plan(id, plan, inputs, outcomes, failures);
    }
}

fn apply_nix_plan(
    id: &str,
    plan: &CheckPlan,
    inputs: &NixOutcomeInputs<'_>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
) {
    let outcome = outcomes.get_mut(id).expect("selected Nix check");
    if let Some(log) = inputs.batch_log {
        outcome.logs.push(log.clone());
    }
    if let Some(error) = plan.output_error(inputs.valid) {
        outcome.outcome = Outcome::Failed;
        failures.push(nix_plan_failure(id, &error, failures.len()));
        return;
    }
    let Some(derivation) = plan.derivation.as_ref() else {
        outcome.outcome = Outcome::NotRun;
        return;
    };
    let all_valid = !plan.outputs.is_empty()
        && plan
            .outputs
            .iter()
            .all(|output| inputs.valid.contains(output));
    let own_block = inputs.batch.failures.get(derivation);
    let dependency_cause = own_block
        .is_none_or(|block| block.log_hint.is_none())
        .then(|| causal_failure(derivation, &inputs.batch.failures, inputs.dependencies))
        .flatten();
    if let Some(cause) = dependency_cause {
        outcome.outcome = Outcome::Failed;
        failures.push(failure_from_block(
            id,
            &cause,
            inputs.batch_log.clone(),
            derivation,
            failures.len(),
        ));
        return;
    }
    if let Some(block) = own_block {
        outcome.outcome = Outcome::Failed;
        failures.push(failure_from_block(
            id,
            block,
            inputs.batch_log.clone(),
            derivation,
            failures.len(),
        ));
        return;
    }
    outcome.outcome = if all_valid {
        Outcome::Passed
    } else if inputs.batch_canceled {
        Outcome::Canceled
    } else if inputs.batch.stopped {
        Outcome::NotRun
    } else if inputs.batch.failures.is_empty() && inputs.batch.operational_error.is_none() {
        let error = super::catalog::PlanError {
            code: "MissingCheckOutput".into(),
            message: match inputs.batch.successful_batches.get(derivation) {
                Some(name) => format!(
                    "Outputs of {derivation} are missing after {name} returned exit code 0. See logs/nix-batch.log."
                ),
                None => format!(
                    "Outputs of {derivation} are missing. No successful Nix invocation was recorded for this derivation."
                ),
            },
        };
        failures.push(nix_plan_failure(id, &error, failures.len()));
        Outcome::Failed
    } else {
        Outcome::NotRun
    };
}

fn nix_plan_failure(
    id: &str,
    error: &super::catalog::PlanError,
    occurrence: usize,
) -> FailureDraft {
    FailureDraft {
        check: id.to_owned(),
        code: error.code.clone(),
        subject: None,
        location: None,
        message: error.message.clone(),
        notes: Vec::new(),
        log: None,
        nix_log: None,
        focus_tail: false,
        occurrence,
    }
}

fn failure_from_block(
    check: &str,
    block: &super::catalog::FailureBlock,
    log: Option<String>,
    check_derivation: &str,
    occurrence: usize,
) -> FailureDraft {
    let drv = block.log_hint.as_ref().unwrap_or(&block.derivation);
    FailureDraft {
        check: check.to_owned(),
        code: block.code.clone(),
        subject: (drv != check_derivation).then(|| drv.clone()),
        location: None,
        message: if block.message.is_empty() {
            "Nix check failed".to_owned()
        } else {
            block.message.clone()
        },
        notes: block.excerpt.clone(),
        log,
        nix_log: Some(drv.clone()),
        focus_tail: true,
        occurrence,
    }
}

/// Walk a derivation's input closure for the first failed dependency so a
/// dependency-only failure retains a useful derivation log. The starting
/// derivation is excluded so a check's own failure is not mistaken for a cause.
fn causal_failure(
    derivation: &str,
    failures: &BTreeMap<String, super::catalog::FailureBlock>,
    dependencies: &BTreeMap<String, Vec<String>>,
) -> Option<super::catalog::FailureBlock> {
    let mut queue = VecDeque::new();
    if let Some(inputs) = dependencies.get(derivation) {
        queue.extend(inputs.iter().cloned());
    }
    let mut seen = BTreeSet::new();
    while let Some(current) = queue.pop_front() {
        if !seen.insert(current.clone()) {
            continue;
        }
        if let Some(block) = failures.get(&current) {
            return Some(block.clone());
        }
        if let Some(inputs) = dependencies.get(&current) {
            for input in inputs {
                queue.push_back(input.clone());
            }
        }
    }
    None
}

fn diagnostic_failures(
    root: &Path,
    check: &str,
    diagnostics: Vec<Diagnostic>,
    log: Option<String>,
) -> Vec<FailureDraft> {
    let mut diagnostics = diagnostics;
    sort_model_diagnostics(&mut diagnostics);
    diagnostics
        .into_iter()
        .enumerate()
        .map(|(occurrence, diagnostic)| {
            let location = diagnostic
                .location
                .as_ref()
                .map(|location| FailureLocation {
                    path: location.display_slash_path(root),
                    line: location.line,
                    column: location.column,
                });
            let subject = diagnostic_subject(&diagnostic);
            FailureDraft {
                check: check.to_owned(),
                code: diagnostic.code,
                subject,
                location,
                message: diagnostic.message,
                notes: diagnostic.notes,
                log: log.clone(),
                nix_log: None,
                focus_tail: false,
                occurrence,
            }
        })
        .collect()
}

fn diagnostic_subject(diagnostic: &Diagnostic) -> Option<String> {
    let quoted = diagnostic.message.split('\'').nth(1)?;
    (!quoted.is_empty()).then(|| quoted.to_owned())
}

pub(super) fn assign_failure_ids(mut failures: Vec<FailureDraft>) -> Vec<FailureRecord> {
    failures.sort_by(|left, right| {
        left.check
            .cmp(&right.check)
            .then(left.code.cmp(&right.code))
            .then(left.subject.cmp(&right.subject))
            .then_with(|| {
                let left_location = left
                    .location
                    .as_ref()
                    .map(|location| (&location.path, location.line, location.column));
                let right_location = right
                    .location
                    .as_ref()
                    .map(|location| (&location.path, location.line, location.column));
                left_location.cmp(&right_location)
            })
            .then(left.message.cmp(&right.message))
            .then(left.notes.cmp(&right.notes))
            .then(left.occurrence.cmp(&right.occurrence))
    });
    failures
        .into_iter()
        .enumerate()
        .map(|(index, failure)| FailureRecord {
            id: format!("f{}", index + 1),
            check: failure.check,
            code: failure.code,
            subject: failure.subject,
            location: failure.location,
            message: failure.message,
            notes: failure.notes,
            log: failure.log,
            nix_log: failure.nix_log,
            focus_tail: failure.focus_tail,
        })
        .collect()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-023"))]
fn full_parallel_run_prepares_the_lock_before_finalization() {
    use super::test_support::{FakeNix, fixture, request};
    for (jobs, partial) in [(1, false), (2, true), (2, false)] {
        let (root, cache) = fixture(true);
        std::fs::write(root.join("bloomery.lock"), "malformed").unwrap();
        std::fs::write(root.join("Cargo.lock"), "").unwrap();
        let mut args = request();
        args.jobs = Some(jobs);
        if partial {
            args.selectors = vec!["static:structure".into()];
        }
        let context = CheckContext {
            analysis_runtime: None,
            root: &root,
            json_mode: true,
            color: bloomery_cli_output::ColorMode::Auto,
            no_write: false,
            backend: &FakeNix::default(),
            interrupt: InterruptFlag::new(),
            cache_base: Some(&cache),
            terminal: Default::default(),
        };
        let prepared = prepare_check_run(&args, &context).unwrap();
        let run = execute_check_run(&args, &context, &prepared, &mut std::io::sink(), None);
        assert_eq!(
            prepared.lock_review.get().is_some_and(Option::is_some),
            jobs > 1 && !partial
        );
        let results = run.results.unwrap();
        assert!(!results.outcomes.contains_key(LOCK_REVIEW));
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(cache).unwrap();
    }
}
