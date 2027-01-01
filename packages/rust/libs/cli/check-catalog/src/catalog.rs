mod logged;
mod waves;
use bloomery_check_support::client::PushBudget;
use bloomery_check_support::interrupt::{CancellationToken, InterruptFlag};
use bloomery_check_support::model::{LEGACY_CHECK_ATTRIBUTE, Notice, valid_system_name};
use bloomery_check_support::private_file::private_open_options;
use bloomery_check_support::progress::ProgressSink;
use bloomery_check_support::task_log::open_private_log;
use bloomery_daemon_client::Leases;
use bloomery_daemon_client::protocol::EvalKind;
pub use bloomery_nix::log_messages;
use bloomery_nix::{
    batch_build_args, eval_base_args, format_args, formatter_build_args, group_output_paths,
    metadata_args, nix_start_error, status_text, valid_derivation_path, validity_args,
};
use bloomery_nix_evaluation::snapshot::{Records, Source};
use bloomery_nix_progress::NixProgressCollector;
pub use bloomery_nix_progress::{BuilderOutput, builder_output};
#[cfg(test)]
use logged::drain_progress_stderr;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Output};
use std::thread;

mod cutoff;
mod ifd;
mod input;

/// Flake check attribute of the native treefmt formatting check.
pub const TREEFMT_CHECK_ATTRIBUTE: &str = "core:treefmt-check";

/// Catalog identifier of a Nix check: `nix:<system>:<attribute>`.
pub fn nix_check_id(system: &str, attribute: &str) -> String {
    format!("nix:{system}:{attribute}")
}

pub use bloomery_check_support::model::{legacy_check_notice, normalize_notices, uncached_notice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NixTaskResult<T> {
    Succeeded(T),
    Failed { code: String, message: String },
    Canceled,
    OperationalError(String),
}

pub use bloomery_nix::plan::{CheckPlan, PlanError};
use bloomery_nix::plan::{parse_plan, plan_entry};

/// Maps derivation store paths to their output paths and direct input
/// derivations: `(outputs_by_derivation, dependencies_by_derivation)`.
type PlanMetadata = (BTreeMap<String, Vec<String>>, BTreeMap<String, Vec<String>>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlannedSystem {
    pub legacy: bool,
    pub uncached: bool,
    pub plans: Vec<CheckPlan>,
    /// Output paths for selected derivations; recursive metadata is loaded only
    /// when realization evidence needs dependency identities.
    pub outputs_by_derivation: BTreeMap<String, Vec<String>>,
    pub dependencies: BTreeMap<String, Vec<String>>,
}

/// A formatter recorded in a flake's check catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedFormatter {
    pub derivation: String,
    pub program: String,
}

/// Shared work forced by an evaluation projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvalBaseline {
    #[default]
    Discovery,
    Workspace,
}

/// Catalog facts available only from a flake's `bloomeryCatalog.<system>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedCatalog {
    pub uncached: bool,
    pub evaluation_baseline: EvalBaseline,
    /// Absent on older Bloomery flakes.
    pub project_checks: Option<BTreeSet<String>>,
    /// The evaluated native formatter check, when the catalog has one.
    pub format_check: Option<CheckPlan>,
    pub formatter: Option<RecordedFormatter>,
    pub health_sources: Option<Vec<HealthSourceCrate>>,
}

/// One system's check catalog, read once before formatting or planning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemCatalog {
    /// Check attribute names, including an exact legacy attribute when present.
    pub attributes: Vec<String>,
    /// `None` for flakes without Bloomery catalog outputs.
    pub recorded: Option<RecordedCatalog>,
}

impl SystemCatalog {
    /// Profiling must never force a deselected check. The baseline depends
    /// only on catalog capabilities, even for a project-only selection.
    pub fn evaluation_targets<'a>(
        &self,
        names: &'a [String],
    ) -> Result<(Vec<&'a String>, EvalBaseline), String> {
        let Some(record) = &self.recorded else {
            return Ok((names.iter().collect(), EvalBaseline::Discovery));
        };
        let project = record.project_checks.as_ref().ok_or(
            "Update the Bloomery flake input to expose projectChecks before enabling checks.evalCost",
        )?;
        let checks = names
            .iter()
            .filter(|name| project.contains(*name))
            .collect();
        Ok((checks, record.evaluation_baseline))
    }
}

/// The selected attributes one system's plan must cover.
pub struct PlanRequest<'a> {
    pub catalog: &'a SystemCatalog,
    pub attributes: &'a BTreeSet<String>,
}

impl PlanRequest<'_> {
    /// Whether every catalog check except the native formatter check is selected.
    pub fn complete(&self) -> bool {
        self.catalog
            .attributes
            .iter()
            .filter(|attribute| {
                *attribute != LEGACY_CHECK_ATTRIBUTE && *attribute != TREEFMT_CHECK_ATTRIBUTE
            })
            .all(|attribute| self.attributes.contains(attribute))
    }
}

pub use bloomery_nix::FailureBlock;

/// Result of one batched realization invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchRealization {
    pub reused: BTreeSet<String>,
    pub successful_batches: BTreeMap<String, String>,
    pub notices: Vec<Notice>,
    /// Admission ended internally, without a user interrupt.
    pub stopped: bool,
    pub failures: BTreeMap<String, FailureBlock>,
    pub dependencies: BTreeMap<String, Vec<String>>,
    pub canceled: bool,
    pub operational_error: Option<String>,
}

impl BatchRealization {
    pub fn merge(&mut self, batch: Self) {
        self.reused.extend(batch.reused);
        self.successful_batches.extend(batch.successful_batches);
        self.notices.extend(batch.notices);
        self.failures.extend(batch.failures);
        self.dependencies.extend(batch.dependencies);
        self.canceled |= batch.canceled;
        self.stopped |= batch.stopped;
        self.operational_error = self.operational_error.take().or(batch.operational_error);
    }

    pub fn should_stop(&self, fail_fast: bool) -> bool {
        self.canceled
            || self.stopped
            || (fail_fast && (self.operational_error.is_some() || !self.failures.is_empty()))
    }
}

#[derive(Clone, Copy, Default)]
pub struct BatchOptions {
    pub unbuilt: Option<usize>,
    pub fail_fast: bool,
    pub rebuild: bool,
}

pub use bloomery_nix::{EvalCost, EvalSamples, Projection, cores_per_job, parallelism_args};

pub use bloomery_nix::unbuilt_closure;

#[cfg(test)]
mod closure_tests;

pub use bloomery_check_support::model::HuntVariant;

fn discovery_output(
    command: &mut Command,
    input: Option<String>,
    budget: &PushBudget,
) -> Result<Output, String> {
    let result = bloomery_nix::cancellable_input_output(command, input, || budget.check().is_err());
    budget.check()?;
    result.map_err(|error| nix_start_error("cache output discovery", error))
}

pub type PlanListener = std::sync::Arc<dyn Fn(String, CheckPlan) + Send + Sync>;

pub trait NixBackend: Send + Sync {
    /// Cumulative milliseconds the run waited, by kind: daemon leases
    /// (`lease:<kind>`) and store or cutoff lookups (`lookup`).
    fn wait_ms(&self) -> BTreeMap<String, u64> {
        BTreeMap::new()
    }
    /// Why the workspace no longer matches what evaluation read.
    fn source_edited(&self, _ignored: &[&str]) -> Option<String> {
        None
    }
    /// Why the workspace was evaluated in place instead of from a snapshot.
    fn source_notice(&self) -> Option<String> {
        None
    }
    fn evaluation_policy(&self, _root: &Path) -> Option<&EvaluationPolicy> {
        None
    }

    fn local_check_outputs(
        &self,
        _root: &Path,
        _derivations: &[String],
        _budget: &PushBudget,
    ) -> Result<BTreeSet<String>, String> {
        Err("recursive output discovery unavailable".into())
    }

    fn cutoff_keys(
        &self,
        _root: &Path,
        _links: &Path,
        tasks: &[(&String, &CheckPlan)],
        _cancel: &CancellationToken,
    ) -> Vec<Result<String, String>> {
        vec![Err("cutoff unavailable".into()); tasks.len()]
    }

    /// A run-local planning client. Backends without incremental results can
    /// return the entire plan through the usual plan_checks call.
    fn streaming(
        &self,
        _listener: PlanListener,
        _cancel: CancellationToken,
    ) -> Option<Box<dyn NixBackend>> {
        None
    }

    fn confirm(
        &self,
        _root: &Path,
        _id: &str,
        _selector: &str,
        _nonce: &str,
    ) -> Result<Vec<bloomery_check_support::progress::TestTiming>, String> {
        Err("binary confirmation unavailable".into())
    }
    fn nix_version(&self, _root: &Path, _cancel: &CancellationToken) -> Result<Vec<u8>, String> {
        Err("this backend cannot identify Nix".into())
    }
    fn eval_cost(
        &self,
        _root: &Path,
        _system: &str,
        _names: &[String],
        _baseline: EvalBaseline,
        _stats: &Path,
        _cancel: &CancellationToken,
    ) -> Result<EvalCost, String> {
        Err("this backend cannot measure Nix evaluation".into())
    }
    fn host_system(&self, root: &Path) -> Result<String, String>;
    fn hunt(
        &self,
        _root: &Path,
        _system: &str,
        _attributes: &[&str],
        _first: u64,
        _repeat: u32,
    ) -> Result<Vec<HuntVariant>, String> {
        Err("Nix backend does not support seeded builds".into())
    }
    /// Read one system's check catalog. The catalog evaluation lease is
    /// acquired cancellably: once `cancellation` fires while the acquisition
    /// waits for admission, no Nix invocation starts.
    fn catalog(
        &self,
        root: &Path,
        system: &str,
        cancellation: CancellationToken,
    ) -> Result<SystemCatalog, String>;
    /// Resolve derivation paths and output metadata for the requested
    /// attributes of one system in a single Nix invocation.
    fn plan_checks(
        &self,
        root: &Path,
        system: &str,
        request: &PlanRequest<'_>,
    ) -> Result<PlannedSystem, String>;
    /// Run the flake's default formatter once from the workspace root: the
    /// recorded formatter when the host catalog has one, otherwise `nix fmt`.
    /// The caller supplies a run-local log path that receives all output.
    fn format_workspace(
        &self,
        root: &Path,
        formatter: Option<&RecordedFormatter>,
        log_path: &Path,
        cancellation: CancellationToken,
    ) -> NixTaskResult<()>;
    /// Realize every planned derivation in one `nix build` invocation. The
    /// caller supplies the retained batch log path and the live progress sink.
    fn realize_batch(
        &self,
        root: &Path,
        plans: &[CheckPlan],
        options: BatchOptions,
        log_path: &Path,
        cancellation: CancellationToken,
        progress: &ProgressSink,
    ) -> BatchRealization;
    /// Resolve declared outputs for registered hints before the full plan arrives.
    fn streamed_outputs(
        &self,
        _root: &Path,
        _paths: &[String],
        _cancel: &CancellationToken,
    ) -> Result<BTreeMap<String, Vec<String>>, String> {
        Ok(BTreeMap::new())
    }

    /// Backends without a substituter use local validity alone.
    fn substitute_outputs(&self, _paths: &[String], _cancel: &CancellationToken) {}

    fn poll_outputs(
        &self,
        root: &Path,
        outputs: &[String],
        _cancel: &CancellationToken,
    ) -> Result<BTreeSet<String>, String> {
        self.validate_outputs(root, outputs)
    }
    fn validate_outputs(
        &self,
        root: &Path,
        outputs: &[String],
    ) -> Result<std::collections::BTreeSet<String>, String>;
    fn read_derivation_log(&self, root: &Path, store_path: &str) -> Result<Vec<u8>, String>;
    /// Return the pure Rust production target projection exported by the
    /// workspace flake for the selected host system.
    fn health_sources(
        &self,
        _root: &Path,
        _system: &str,
    ) -> Result<Vec<HealthSourceCrate>, String> {
        Err("this Nix backend does not provide Rust health source discovery".to_owned())
    }
}

#[derive(Clone)]
pub struct NixCli {
    stream: Option<(PlanListener, CancellationToken)>,
    executable: OsString,
    ifd: std::sync::Arc<EvaluationExceptions>,
    cores: std::sync::Arc<std::sync::OnceLock<usize>>,
    store_executable: OsString,
    leases: Leases,
    source: Source,
}

impl Default for NixCli {
    fn default() -> Self {
        Self::with_executables("nix", "nix-store")
    }
}

struct LoggedCommand<'a> {
    /// Program to run instead of the Nix CLI.
    program: Option<&'a OsStr>,
    root: &'a Path,
    args: &'a [OsString],
    log_path: &'a Path,
    cancellation: CancellationToken,
    failure_code: &'a str,
    failure_description: &'a str,
    progress: Option<&'a NixProgressCollector>,
}

impl NixCli {
    fn limits(&self, root: &Path, jobs: Option<u32>) -> Option<(u32, usize)> {
        jobs.map(|k| {
            (
                k,
                *self.cores.get_or_init(|| {
                    bloomery_nix::configured_cores(&self.executable, root).unwrap_or_default()
                }),
            )
        })
    }

    pub fn with_executable(executable: impl Into<OsString>) -> Self {
        Self::with_executables(executable, "/missing/bloomery-nix-store-cli")
    }

    pub fn with_executables(
        executable: impl Into<OsString>,
        store_executable: impl Into<OsString>,
    ) -> Self {
        Self {
            stream: None,
            executable: executable.into(),
            store_executable: store_executable.into(),
            leases: Leases::default(),
            ifd: Default::default(),
            cores: Default::default(),
            source: Default::default(),
        }
    }

    /// Evaluate flake attributes from a snapshot of the workspace, so that
    /// Nix caches records for any directory.
    pub fn with_source_snapshots(mut self) -> Self {
        self.source = Source::in_user_cache();
        self
    }

    /// Apply the import-from-derivation policy and record cache to a flake read.
    fn guard_read<'a>(
        &self,
        command: &'a mut Command,
        root: &Path,
        allowed: bool,
    ) -> &'a mut Command {
        guard_in(
            command,
            allowed || self.ifd.for_root(root).workspace,
            self.source.records(&self.executable, root).as_ref(),
        )
    }

    /// Admit every batched build through `leases`.
    pub fn with_leases(mut self, leases: Leases) -> Self {
        self.leases = leases;
        self
    }

    fn run_catalog_output(
        &self,
        root: &Path,
        args: &[OsString],
        operation: &str,
    ) -> Result<Output, String> {
        let flake = args
            .iter()
            .any(|arg| arg.to_string_lossy().starts_with(".#"));
        let args = self.source.installables(&self.executable, root, args);
        let mut command = input::command(&self.executable, &args)?;
        if flake {
            self.guard_read(&mut command, root, false);
        }
        command
            .current_dir(root)
            .output()
            .map_err(|error| nix_start_error(operation, error))
    }

    fn run_catalog_command(
        &self,
        root: &Path,
        args: &[OsString],
        operation: &str,
    ) -> Result<Vec<u8>, String> {
        let output = self.run_catalog_output(root, args, operation)?;
        if !output.status.success() {
            return Err(catalog_failure(operation, &output));
        }
        Ok(output.stdout)
    }

    fn records<'a>(&'a self, root: &'a Path) -> Records<'a> {
        Records {
            source: &self.source,
            nix: &self.executable,
            root,
            workspace: self.ifd.for_root(root).workspace,
            coordinated: self.leases.coordinated(),
        }
    }

    fn run_recorded_formatter(
        &self,
        root: &Path,
        formatter: &RecordedFormatter,
        log_path: &Path,
        cancellation: CancellationToken,
    ) -> NixTaskResult<()> {
        if !valid_derivation_path(&formatter.derivation)
            || !Path::new(&formatter.program).is_absolute()
        {
            return NixTaskResult::OperationalError(
                "the check catalog recorded an invalid formatter".to_owned(),
            );
        }
        if let Err(message) = self.run_catalog_command(
            root,
            &formatter_build_args(&formatter.derivation),
            "formatter realization",
        ) {
            return NixTaskResult::OperationalError(message);
        }
        self.run_logged_command(LoggedCommand {
            program: Some(OsStr::new(&formatter.program)),
            root,
            args: &[],
            log_path,
            cancellation,
            failure_code: "NixFormatFailed",
            failure_description: "formatter failed",
            progress: None,
        })
    }

    fn read_derivation_log(&self, root: &Path, store_path: &str) -> Result<Vec<u8>, String> {
        if !valid_derivation_path(store_path) {
            return Err("invalid retained Nix derivation path".to_owned());
        }
        let output = Command::new(&self.executable)
            .arg("log")
            .arg(store_path)
            .current_dir(root)
            .output()
            .map_err(|error| nix_start_error("derivation log retrieval", error))?;
        if !output.status.success() {
            let detail = bounded_process_error(&output.stderr);
            return Err(if detail.is_empty() {
                format!("Nix log failed with {}", status_text(output.status))
            } else {
                format!(
                    "Nix log failed with {}: {detail}",
                    status_text(output.status)
                )
            });
        }
        let mut log = output.stdout;
        if !output.stderr.is_empty() {
            log.extend_from_slice(b"\n");
            log.extend_from_slice(&output.stderr);
        }
        Ok(log)
    }
}

pub use bloomery_nix_evaluation::confirmation_expression;
pub use bloomery_nix_evaluation::hunt_expression;
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-059"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-041"))]
fn confirmation_inputs_are_unique() {
    let first = confirmation_expression("demo:test", "integration:one", "r1");
    assert_ne!(
        first,
        confirmation_expression("demo:test", "integration:one", "r2")
    );
    assert!(first.contains("check.replay or check.overrideAttrs"));
    assert!(first.contains("allowSubstitutes = false"));
    assert!(first.contains("integration:one"));
}

struct ProfileStats<'a>(&'a Path);

impl Drop for ProfileStats<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

fn profile_output(command: &mut Command, cancel: &CancellationToken) -> Result<Vec<u8>, String> {
    let output =
        bloomery_nix::cancellable_output(command, || cancel.is_canceled()).map_err(|e| {
            if cancel.is_canceled() {
                "evaluation profiling canceled".to_string()
            } else {
                nix_start_error("evaluation profiling", e)
            }
        })?;
    if !output.status.success() {
        return Err(catalog_failure("evaluation profiling", &output));
    }
    Ok(output.stdout)
}

impl NixBackend for NixCli {
    fn wait_ms(&self) -> BTreeMap<String, u64> {
        self.leases.wait_ms()
    }

    fn source_edited(&self, ignored: &[&str]) -> Option<String> {
        self.source.edited(ignored)
    }

    fn source_notice(&self) -> Option<String> {
        self.source.notice()
    }

    fn evaluation_policy(&self, root: &Path) -> Option<&EvaluationPolicy> {
        Some(self.ifd.for_root(root))
    }

    fn local_check_outputs(
        &self,
        root: &Path,
        derivations: &[String],
        budget: &PushBudget,
    ) -> Result<BTreeSet<String>, String> {
        let (outputs, _) = self.recursive_metadata(root, derivations, Some(budget))?;
        let paths = outputs
            .into_iter()
            .filter(|(drv, _)| !drv.ends_with("-bloomery-test-programs.drv"))
            .flat_map(|(_, paths)| paths)
            .collect::<Vec<_>>();
        budget.check()?;
        if paths.is_empty() {
            return Ok(BTreeSet::new());
        }
        let response = discovery_output(
            Command::new(&self.executable)
                .args(validity_args())
                .current_dir(root),
            Some(paths.join("\n") + "\n"),
            budget,
        )?;
        // Missing outputs can make path-info exit nonzero after a failed batch.
        let info = bloomery_nix::parse_path_info(&response.stdout)?;
        info.push_outputs(paths, || {
            let keys = discovery_output(
                Command::new(&self.executable)
                    .args(["config", "show", "trusted-public-keys"])
                    .current_dir(root),
                None,
                budget,
            )?;
            if !keys.status.success() {
                return Err(catalog_failure("trusted public keys", &keys));
            }
            Ok(keys.stdout)
        })
    }

    fn cutoff_keys(
        &self,
        root: &Path,
        links: &Path,
        tasks: &[(&String, &CheckPlan)],
        cancel: &CancellationToken,
    ) -> Vec<Result<String, String>> {
        let start = std::time::Instant::now();
        let keys = match self.compute_cutoffs(root, links, tasks, cancel) {
            Ok(keys) => keys,
            Err(error) if tasks.len() <= 1 || cancel.is_canceled() => vec![Err(error); tasks.len()],
            Err(_) => tasks
                .iter()
                .enumerate()
                .map(|(index, task)| {
                    if cancel.is_canceled() {
                        return Err("cutoff canceled".into());
                    }
                    let dir = links.join(format!("retry-{index}"));
                    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
                    self.compute_cutoffs(root, &dir, &[*task], cancel)?
                        .pop()
                        .ok_or("missing cutoff result")?
                })
                .collect(),
        };
        self.leases.note_wait("lookup", start.elapsed());
        keys
    }

    fn streaming(
        &self,
        listener: PlanListener,
        cancel: CancellationToken,
    ) -> Option<Box<dyn NixBackend>> {
        let mut client = self.clone();
        client.stream = Some((listener, cancel));
        Some(Box::new(client))
    }

    fn confirm(
        &self,
        root: &Path,
        id: &str,
        selector: &str,
        nonce: &str,
    ) -> Result<Vec<bloomery_check_support::progress::TestTiming>, String> {
        let (system, name) = parse_nix_id(id).ok_or("invalid confirmation check")?;
        let projection = confirmation_expression(name, selector, nonce);
        let mut args = eval_base_args();
        args.extend([
            "--raw".into(),
            format!(".#checks.{system}").into(),
            "--apply".into(),
            projection.into(),
        ]);
        let _projection = input::projection(&mut args)?;
        let drv = String::from_utf8(self.variant_plan(
            root,
            &args,
            "confirmation planning",
            self.ifd.for_root(root).checks.contains(name),
        )?)
        .map_err(|e| e.to_string())?;
        if !valid_derivation_path(&drv) {
            return Err("invalid confirmation derivation".into());
        }
        let (_lease, jobs) = self.leases.hold(std::slice::from_ref(&drv));
        let mut args = batch_build_args(&[drv], true, None, self.limits(root, jobs));
        args.extend(["--log-format".into(), "internal-json".into()]);
        let output = self.run_catalog_output(root, &args, "binary confirmation")?;
        if !output.status.success() {
            return Err(format!("confirmation failed for {id} {selector}"));
        }
        bloomery_nix_progress::replay_timings(&output.stderr)
    }
    fn nix_version(&self, root: &Path, cancel: &CancellationToken) -> Result<Vec<u8>, String> {
        profile_output(
            Command::new(&self.executable)
                .current_dir(root)
                .arg("--version"),
            cancel,
        )
    }

    fn eval_cost(
        &self,
        root: &Path,
        system: &str,
        names: &[String],
        baseline: EvalBaseline,
        stats: &Path,
        cancel: &CancellationToken,
    ) -> Result<EvalCost, String> {
        let canceled = || cancel.is_canceled();
        let _lease = (self.leases.eval(EvalKind::Profiling, &canceled))
            .ok_or("evaluation profiling canceled")?;
        bloomery_nix_evaluation::measure(
            names,
            &self.ifd.for_root(root).checks,
            |names, allowed| {
                let _cleanup = ProfileStats(stats);
                let mut args = projection_args(system, names, baseline);
                let _projection = input::projection(&mut args)?;
                let args = self.source.installables(&self.executable, root, &args);
                let output = profile_output(
                    self.guard_read(
                        Command::new(&self.executable).current_dir(root).args(args),
                        root,
                        allowed,
                    )
                    .arg("--no-eval-cache")
                    .env("NIX_SHOW_STATS", "1")
                    .env("NIX_SHOW_STATS_PATH", stats),
                    cancel,
                )?;
                let plan: Value = serde_json::from_slice(&output).map_err(|e| e.to_string())?;
                for name in names {
                    if plan["plan"][name]["success"] != true {
                        return Err(format!("could not evaluate {system}.{name} for profiling"));
                    }
                }
                EvalCost::read(stats)
            },
        )
    }

    fn hunt(
        &self,
        root: &Path,
        system: &str,
        attributes: &[&str],
        first: u64,
        repeat: u32,
    ) -> Result<Vec<HuntVariant>, String> {
        let plans = self.hunt_plans(root, system, attributes, first, repeat)?;
        let mut variants = Vec::new();
        // Bound argv size while letting Nix schedule the variants concurrently.
        for batch in plans.chunks(512) {
            let paths: Vec<_> = batch.iter().map(|p| p.2.clone()).collect();
            if !paths.iter().all(|path| valid_derivation_path(path)) {
                return Err("invalid hunting derivation".into());
            }
            let (lease, jobs) = self.leases.hold(&paths);
            let args = batch_build_args(&paths, false, None, self.limits(root, jobs));
            let output = self.run_catalog_output(root, &args, "hunt builds")?;
            drop(lease);
            let valid = if output.status.success() {
                None
            } else {
                let outputs: Vec<_> = batch.iter().map(|p| p.3.clone()).collect();
                Some(self.validate_outputs(root, &outputs)?)
            };
            for (name, seed, drv, out) in batch {
                variants.push(HuntVariant {
                    check: nix_check_id(system, name),
                    seed: *seed,
                    derivation: drv.clone(),
                    passed: valid.as_ref().is_none_or(|paths| paths.contains(out)),
                });
            }
        }
        Ok(variants)
    }

    fn host_system(&self, _root: &Path) -> Result<String, String> {
        bloomery_nix::host_nix_system()
    }

    fn catalog(
        &self,
        root: &Path,
        system: &str,
        cancellation: CancellationToken,
    ) -> Result<SystemCatalog, String> {
        if !valid_system_name(system) {
            return Err(format!("invalid Nix system name '{system}'"));
        }
        let canceled = || cancellation.is_canceled();
        let records = self.records(root);
        let lookup = || {
            records
                .cached_catalog(system, canceled)
                .map(|record| parse_recorded_catalog(&record, false))
        };
        let key = || records.catalog_key(system, canceled);
        let evaluate = || {
            if !records.workspace {
                bloomery_nix_evaluation::check_flake_config(
                    &self.executable,
                    root,
                    catalog_failure,
                )?;
            }
            let run =
                |args: &[OsString]| self.run_catalog_output(root, args, CATALOG_RECORD.operation);
            if let Some((record, old)) = records.catalog(system, run, record_failure, canceled)? {
                return parse_recorded_catalog(&record, old);
            }
            let output =
                self.run_catalog_command(root, &discover_args(system), "check discovery")?;
            let value: Value = serde_json::from_slice(&output)
                .map_err(|error| format!("Nix returned invalid check catalog JSON: {error}"))?;
            Ok(SystemCatalog {
                attributes: string_list(&value, "Nix check catalog")?,
                recorded: None,
            })
        };
        self.leases
            .with_record(EvalKind::Catalog, &canceled, lookup, key, evaluate)
            .ok_or("catalog canceled")?
    }

    fn health_sources(&self, root: &Path, system: &str) -> Result<Vec<HealthSourceCrate>, String> {
        if !valid_system_name(system) {
            return Err(format!("invalid Nix system name '{system}'"));
        }
        let output = self.run_catalog_command(
            root,
            &health_sources_args(system),
            "Rust health source discovery",
        )?;
        let value: Value = serde_json::from_slice(&output)
            .map_err(|error| format!("Nix returned invalid Rust health source JSON: {error}"))?;
        parse_health_sources(&value)
    }

    fn read_derivation_log(&self, root: &Path, store_path: &str) -> Result<Vec<u8>, String> {
        NixCli::read_derivation_log(self, root, store_path)
    }

    fn format_workspace(
        &self,
        root: &Path,
        formatter: Option<&RecordedFormatter>,
        log_path: &Path,
        cancellation: CancellationToken,
    ) -> NixTaskResult<()> {
        // Planning reads what the formatter leaves.
        self.source.invalidate();
        match formatter {
            Some(formatter) => self.run_recorded_formatter(root, formatter, log_path, cancellation),
            None => self.run_logged_command(LoggedCommand {
                program: None,
                root,
                args: &format_args(),
                log_path,
                cancellation,
                failure_code: "NixFormatFailed",
                failure_description: "nix fmt failed",
                progress: None,
            }),
        }
    }

    fn plan_checks(
        &self,
        root: &Path,
        system: &str,
        request: &PlanRequest<'_>,
    ) -> Result<PlannedSystem, String> {
        if !valid_system_name(system) {
            return Err(format!("invalid Nix system name '{system}'"));
        }
        let recorded = request.catalog.recorded.as_ref();
        let format_check = recorded
            .and_then(|catalog| catalog.format_check.clone())
            .filter(|_| request.attributes.contains(TREEFMT_CHECK_ATTRIBUTE));
        let policy = self.ifd.for_root(root);
        let evaluate = |args: &[OsString], operation: &str, allowed: bool| {
            let canceled = || {
                self.stream
                    .as_ref()
                    .is_some_and(|(_, cancel)| cancel.is_canceled())
            };
            let records = self.records(root);
            let strict = (operation == PLAN_RECORD.operation && !allowed).then_some(&records);
            let lookup = || strict?.cached_plan(args, canceled).map(Ok);
            let key = || strict?.record_key(args, canceled);
            let run = || {
                let output =
                    self.evaluate_plan(root, system, request.attributes, args, operation, allowed)?;
                if operation == PLAN_RECORD.operation && output.status.success() {
                    records.keep_plan(args, allowed, &output.stdout, canceled);
                }
                Ok(output)
            };
            self.leases
                .with_record(EvalKind::Planner, &canceled, lookup, key, run)
                .ok_or("planning canceled")?
        };
        // The catalog shares the database a stale plan entry is dropped with.
        let forgot = std::cell::Cell::new(false);
        let forget = |allowed: bool, stderr: &[u8]| {
            let allowed = allowed || policy.workspace;
            let dropped = self.source.forget(&self.executable, root, allowed, stderr);
            forgot.set(forgot.get() || dropped);
            dropped
        };
        let mut planned = ifd::plan(
            system,
            request,
            format_check.is_some(),
            policy,
            evaluate,
            forget,
        )?;
        planned.plans.extend(format_check);
        if forgot.get() {
            // Record it again now, so the next run is served from the cache.
            let cancel = self
                .stream
                .as_ref()
                .map(|(_, token)| token.clone())
                .unwrap_or_else(|| CancellationToken::new(InterruptFlag::new()));
            self.catalog(root, system, cancel)?;
        }
        self.with_metadata(root, system, planned)
    }

    fn substitute_outputs(&self, paths: &[String], cancel: &CancellationToken) {
        bloomery_nix::cutoff::substitute(&self.store_executable, paths, || cancel.is_canceled());
    }

    fn validate_outputs(
        &self,
        root: &Path,
        outputs: &[String],
    ) -> Result<BTreeSet<String>, String> {
        self.poll_outputs(root, outputs, &CancellationToken::new(InterruptFlag::new()))
    }

    fn poll_outputs(
        &self,
        root: &Path,
        outputs: &[String],
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<String>, String> {
        let start = std::time::Instant::now();
        let valid = bloomery_nix::valid_paths(
            &self.store_executable,
            root,
            outputs,
            self.leases.jobs(),
            || cancel.is_canceled(),
        );
        self.leases.note_wait("lookup", start.elapsed());
        valid
    }

    fn streamed_outputs(
        &self,
        root: &Path,
        paths: &[String],
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<String, Vec<String>>, String> {
        let mut args = metadata_args();
        args.extend(paths.iter().map(OsString::from));
        let input = bloomery_nix::installable_input(&mut args)?;
        let result = bloomery_nix::cancellable_input_output(
            Command::new(&self.executable).args(args).current_dir(root),
            input,
            || cancel.is_canceled(),
        )
        .map_err(|e| nix_start_error("streamed metadata", e))?;
        if !result.status.success() {
            return Err(catalog_failure("streamed metadata", &result));
        }
        Ok(bloomery_nix::parse_plan_metadata(&result.stdout)?.outputs)
    }

    fn realize_batch(
        &self,
        root: &Path,
        plans: &[CheckPlan],
        options: BatchOptions,
        log_path: &Path,
        cancellation: CancellationToken,
        progress: &ProgressSink,
    ) -> BatchRealization {
        let derivations = plans
            .iter()
            .filter_map(|plan| plan.derivation.clone())
            .collect::<Vec<_>>();
        if derivations.is_empty() {
            return BatchRealization::default();
        }
        let collector = NixProgressCollector::new(progress.clone());
        if progress.is_enabled() {
            let mut metadata = progress.output_metadata();
            for plan in plans {
                let Some(drv) = &plan.derivation else {
                    continue;
                };
                metadata.extend(plan.outputs.iter().map(|out| (out.clone(), drv.clone())));
            }
            collector.set_output_metadata(metadata);
            collector.defer_unmapped_substitutions();
        }
        let mut result = self.run_waves(
            root,
            &derivations,
            options,
            log_path,
            cancellation,
            collector.is_active().then_some(&collector),
        );
        let failed = !result.failures.is_empty() || result.operational_error.is_some();
        let needs_graph = failed || collector.needs_output_metadata();
        result.dependencies =
            self.reconcile_dependency_metadata(root, &derivations, &collector, needs_graph);
        if result.canceled {
            collector.finish_canceled();
        } else if failed {
            collector.finish_failure();
        } else {
            collector.finish_success();
        }
        result
    }
}

impl NixCli {
    fn with_metadata(
        &self,
        root: &Path,
        system: &str,
        mut planned: PlannedSystem,
    ) -> Result<PlannedSystem, String> {
        let plans = &mut planned.plans;
        plans.sort_by(|left, right| left.attribute.cmp(&right.attribute));
        let relevant = plans
            .iter()
            .filter_map(|plan| plan.derivation.clone())
            .collect::<Vec<_>>();
        let metadata = self.source.plan_cache(system).resolve(
            &relevant,
            |paths| self.validate_outputs(root, paths),
            |paths| self.show_derivations(root, paths, false, None),
        )?;
        let (outputs, dependencies) = self.resolved_paths(root, metadata, None);
        for plan in plans {
            if let Some(derivation) = &plan.derivation
                && let Some(paths) = outputs.get(derivation)
            {
                plan.outputs = paths.clone();
            }
        }
        planned.outputs_by_derivation = outputs;
        planned.dependencies = dependencies;
        Ok(planned)
    }

    fn evaluate_plan(
        &self,
        root: &Path,
        system: &str,
        attributes: &BTreeSet<String>,
        args: &[OsString],
        operation: &str,
        allowed: bool,
    ) -> Result<Output, String> {
        let mut command = Command::new(&self.executable);
        let args = self.source.installables(&self.executable, root, args);
        self.guard_read(command.args(args).current_dir(root), root, allowed);
        self.run_plan(&mut command, system, attributes, operation)
    }

    fn run_plan(
        &self,
        command: &mut Command,
        system: &str,
        attributes: &BTreeSet<String>,
        operation: &str,
    ) -> Result<Output, String> {
        let Some((listener, cancel)) = &self.stream else {
            return command.output().map_err(|e| nix_start_error(operation, e));
        };
        let listener = listener.clone();
        let selected = attributes.clone();
        let system = system.to_owned();
        bloomery_nix::plan_output(
            command,
            operation == PLAN_RECORD.operation,
            || cancel.is_canceled(),
            move |name, entry| {
                if selected.contains(name) {
                    let plan = plan_entry(name, entry);
                    if plan.derivation.is_some() {
                        listener(nix_check_id(&system, name), plan);
                    }
                }
            },
        )
        .map_err(|error| nix_start_error(operation, error))
    }

    fn reconcile_dependency_metadata(
        &self,
        root: &Path,
        derivations: &[String],
        collector: &NixProgressCollector,
        needed: bool,
    ) -> BTreeMap<String, Vec<String>> {
        if !needed {
            return BTreeMap::new();
        }
        let Ok((outputs, dependencies)) = self.recursive_metadata(root, derivations, None) else {
            return BTreeMap::new();
        };
        let metadata = outputs
            .into_iter()
            .flat_map(|(drv, paths)| paths.into_iter().map(move |path| (path, drv.clone())))
            .collect();
        collector.set_output_metadata(metadata);
        dependencies
    }

    // Failure attribution, substitution evidence and uploads need the live graph.
    fn recursive_metadata(
        &self,
        root: &Path,
        derivations: &[String],
        budget: Option<&PushBudget>,
    ) -> Result<PlanMetadata, String> {
        let metadata = self.show_derivations(root, derivations, true, budget)?;
        Ok(self.resolved_paths(root, metadata, budget))
    }

    fn resolved_paths(
        &self,
        root: &Path,
        mut metadata: bloomery_nix::DerivationMetadata,
        budget: Option<&PushBudget>,
    ) -> PlanMetadata {
        let mut resolved = BTreeMap::new();
        // Missing explicit paths always need a live query. Only merge them if
        // every batch returned the declared number of outputs.
        for batch in bloomery_nix::store_path_batches(&metadata.unresolved_outputs, |(drv, _)| drv)
        {
            let Ok(paths) = self.query_outputs(root, batch, budget) else {
                return (metadata.outputs, metadata.dependencies);
            };
            resolved.extend(paths);
        }
        metadata.outputs.append(&mut resolved);
        (metadata.outputs, metadata.dependencies)
    }

    fn show_derivations(
        &self,
        root: &Path,
        derivations: &[String],
        recursive: bool,
        budget: Option<&PushBudget>,
    ) -> Result<bloomery_nix::DerivationMetadata, String> {
        if derivations.is_empty() {
            return Ok(bloomery_nix::DerivationMetadata {
                outputs: BTreeMap::new(),
                dependencies: BTreeMap::new(),
                unresolved_outputs: vec![],
            });
        }
        let mut args = metadata_args();
        if recursive {
            args.push(OsString::from("--recursive"));
        }
        args.extend(derivations.iter().map(OsString::from));
        let output = if let Some(budget) = budget {
            let input = bloomery_nix::installable_input(&mut args)?;
            let result = discovery_output(
                Command::new(&self.executable).args(&args).current_dir(root),
                input,
                budget,
            )?;
            if !result.status.success() {
                return Err(catalog_failure("derivation metadata", &result));
            }
            result.stdout
        } else {
            self.run_catalog_command(root, &args, "derivation metadata")?
        };
        bloomery_nix::parse_plan_metadata(&output)
    }

    fn query_outputs(
        &self,
        root: &Path,
        derivations: &[(String, usize)],
        budget: Option<&PushBudget>,
    ) -> Result<BTreeMap<String, Vec<String>>, String> {
        let mut command = Command::new(&self.store_executable);
        command
            .arg("--query")
            .arg("--outputs")
            .args(derivations.iter().map(|(drv, _)| drv))
            .current_dir(root);
        let result = match budget {
            Some(budget) => discovery_output(&mut command, None, budget)?,
            None => command
                .output()
                .map_err(|error| nix_start_error("derivation output paths", error))?,
        };
        if !result.status.success() {
            return Err(format!(
                "Nix could not resolve derivation output paths: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
        let paths = String::from_utf8_lossy(&result.stdout)
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        group_output_paths(derivations, &paths)
    }
}

use bloomery_nix_evaluation::{CATALOG_RECORD, PLAN_RECORD};

fn catalog_failure(operation: &str, output: &Output) -> String {
    record_failure(operation, output, false)
}

fn record_failure(operation: &str, output: &Output, old: bool) -> String {
    if let Some(message) = diagnostic(&output.stderr, old) {
        return message;
    }
    let detail = bounded_process_error(&output.stderr);
    if detail.is_empty() {
        format!("Nix {operation} failed with {}", status_text(output.status))
    } else {
        format!(
            "Nix {operation} failed with {}: {detail}",
            status_text(output.status)
        )
    }
}

use bloomery_nix_evaluation::{
    diagnostic, guard_in, missing_flake_attribute, parse_record, record_output, string_list,
};

fn parse_recorded_catalog(value: &Value, uncached: bool) -> Result<SystemCatalog, String> {
    let mut attributes = string_list(
        value.get("checks").unwrap_or(&Value::Null),
        "Nix check catalog",
    )?;
    if value
        .get("legacy")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        attributes.push(LEGACY_CHECK_ATTRIBUTE.to_owned());
    }
    let format_check = match value.get("formatCheck") {
        None | Some(Value::Null) => None,
        Some(entry) => Some(plan_entry(TREEFMT_CHECK_ATTRIBUTE, entry)),
    };
    let formatter = match value.get("formatter") {
        None | Some(Value::Null) => None,
        Some(entry) => {
            let field = |name: &str| {
                entry
                    .get(name)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("Nix check catalog formatter has no {name}"))
            };
            Some(RecordedFormatter {
                derivation: field("drvPath")?,
                program: field("program")?,
            })
        }
    };
    let health_sources = match value.get("healthSources") {
        None | Some(Value::Null) => None,
        Some(sources) => Some(parse_health_sources(sources)?),
    };
    Ok(SystemCatalog {
        attributes,
        recorded: Some(RecordedCatalog {
            uncached,
            evaluation_baseline: if value["evaluationBaseline"] == true {
                EvalBaseline::Workspace
            } else {
                EvalBaseline::Discovery
            },
            project_checks: value
                .get("projectChecks")
                .map(|v| string_list(v, "project checks").map(|names| names.into_iter().collect()))
                .transpose()?,
            format_check,
            formatter,
            health_sources,
        }),
    })
}

/// Decode the Rust health source projection.
fn parse_health_sources(value: &Value) -> Result<Vec<HealthSourceCrate>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Nix Rust health source projection is not an object".to_owned())?;
    let mut crates = object
        .iter()
        .map(|(name, entry)| health_source(name, entry))
        .collect::<Result<Vec<_>, _>>()?;
    crates.sort_by(|left, right| left.manifest_path.cmp(&right.manifest_path));
    Ok(crates)
}

fn health_source(name: &str, entry: &Value) -> Result<HealthSourceCrate, String> {
    let manifest_path = entry
        .get("manifest_path")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("health crate '{name}' has no manifest_path"))?;
    let targets = entry
        .get("targets")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("health crate '{name}' has no target list"))?
        .iter()
        .map(|target| health_target(name, manifest_path, target))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(HealthSourceCrate {
        name: entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(name)
            .to_owned(),
        manifest_path: manifest_path.to_owned(),
        targets,
    })
}

fn health_target(name: &str, manifest_path: &str, target: &Value) -> Result<HealthTarget, String> {
    let field = |key: &str| {
        target
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("health crate '{name}' has a target without {key}"))
    };
    let (kind, path) = (field("kind")?, field("path")?);
    let absolute = |path: &str| Path::new(path).is_absolute();
    if absolute(path) || absolute(manifest_path) {
        return Err(format!(
            "health crate '{name}' contains an absolute source path"
        ));
    }
    Ok(HealthTarget {
        kind: kind.to_owned(),
        path: path.to_owned(),
    })
}

/// Rust health sources from a recorded catalog, otherwise from the flake's
/// `healthSources.<system>` output.
pub fn catalog_health_sources(
    root: &Path,
    backend: &dyn NixBackend,
    system: &str,
    catalog: &SystemCatalog,
) -> Result<Vec<HealthSourceCrate>, String> {
    match catalog
        .recorded
        .as_ref()
        .and_then(|recorded| recorded.health_sources.clone())
    {
        Some(sources) => Ok(sources),
        None => backend.health_sources(root, system),
    }
}

/// Check IDs, notices, and per-system catalogs for the selected systems.
#[derive(Debug, Clone, Default)]
pub struct DiscoveredCatalog {
    pub ids: Vec<String>,
    pub notices: Vec<Notice>,
    pub catalogs: BTreeMap<String, SystemCatalog>,
}

pub fn discover_catalog(
    root: &Path,
    systems: &[String],
    backend: &dyn NixBackend,
    cancellation: CancellationToken,
) -> Result<DiscoveredCatalog, String> {
    let mut discovered = DiscoveredCatalog::default();
    for system in systems {
        let catalog = backend.catalog(root, system, cancellation.clone())?;
        if catalog.recorded.as_ref().is_some_and(|r| r.uncached) {
            discovered.notices.push(uncached_notice(system, "catalog"));
        }
        for attribute in &catalog.attributes {
            if attribute == LEGACY_CHECK_ATTRIBUTE {
                discovered.notices.push(legacy_check_notice(system));
                continue;
            }
            discovered.ids.push(nix_check_id(system, attribute));
        }
        discovered.catalogs.insert(system.clone(), catalog);
    }
    let policy = backend.evaluation_policy(root);
    if policy.is_some_and(|p| p.workspace) {
        discovered.notices.push(Notice {
            code: "WorkspaceIFD".into(),
            message: "checks.allowWorkspaceIFD turns off the import-from-derivation guard for the entire workspace.".into(),
        });
    }
    for name in policy.into_iter().flat_map(|p| &p.checks) {
        if !discovered
            .catalogs
            .values()
            .any(|catalog| catalog.attributes.contains(name))
        {
            discovered.notices.push(Notice {
                code: "UnknownIFDCheck".into(),
                message: format!(
                    "checks.allowIFD entry {name:?} matches no check on the selected systems"
                ),
            });
        }
    }
    discovered.ids.sort();
    discovered.ids.dedup();
    normalize_notices(&mut discovered.notices);
    Ok(discovered)
}

pub fn parse_nix_id(id: &str) -> Option<(&str, &str)> {
    let value = id.strip_prefix("nix:")?;
    let (system, attribute) = value.split_once(':')?;
    (!system.is_empty() && !attribute.is_empty()).then_some((system, attribute))
}

pub fn nix_log_store_path(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    bloomery_nix::log_hint_path(&bloomery_check_support::details::normalize_display_text(
        &log_messages(&text),
    ))
}

/// Segment retained realization output into one failure block per failed
/// derivation so details can be attributed without relying on the localized text.
pub fn segment_failure_blocks(text: &str) -> Vec<FailureBlock> {
    let extracted = bloomery_nix::log_messages(text);
    bloomery_nix::failure_blocks(&bloomery_check_support::details::normalize_display_text(
        &extracted,
    ))
}

pub const NIX_DISCOVER_EXPRESSION: &str = include_str!("nix/discover.nix");
pub const NIX_PLAN_EXPRESSION: &str = include_str!("nix/plan.nix");

fn discover_args(system: &str) -> Vec<OsString> {
    bloomery_nix_evaluation::discover_args(system, NIX_DISCOVER_EXPRESSION)
}
use bloomery_nix_evaluation::health_sources_args;

fn plan_args(system: &str, attributes: &[String]) -> Vec<OsString> {
    projection_args(system, attributes, EvalBaseline::Discovery)
}

fn projection_args(system: &str, attributes: &[String], baseline: EvalBaseline) -> Vec<OsString> {
    bloomery_nix_evaluation::projection_args(
        system,
        plan_expression(attributes),
        baseline == EvalBaseline::Workspace,
    )
}

pub fn plan_expression(attributes: &[String]) -> String {
    bloomery_nix_evaluation::plan_expression(attributes, NIX_PLAN_EXPRESSION)
}

use bloomery_config_model::config::{EvaluationExceptions, EvaluationPolicy};
#[cfg(test)]
use bloomery_nix::nix_string_literal;
use bloomery_source_model::{HealthSourceCrate, HealthTarget};

use bloomery_check_support::details::bounded_process_error;

#[cfg(test)]
mod tests {
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-057"))]
    fn health_projection_orders_crates_by_manifest_and_keeps_targets() {
        let crates = super::parse_health_sources(&serde_json::json!({
            "alpha": {"manifest_path": "z/Cargo.toml", "targets": []},
            "beta": {"manifest_path": "a/Cargo.toml", "targets": [
                {"kind": "lib", "path": "a/src/lib.rs"}
            ]}
        }))
        .unwrap();
        assert_eq!(crates[0].name, "beta");
        assert_eq!(
            crates[0].targets,
            [bloomery_source_model::HealthTarget {
                kind: "lib".into(),
                path: "a/src/lib.rs".into()
            }]
        );
        assert_eq!(crates[1].name, "alpha");
    }

    use super::{
        DiscoveredCatalog, LEGACY_CHECK_ATTRIBUTE, NixBackend, NixCli, NixTaskResult, PlanRequest,
        PlannedSystem, RecordedCatalog, RecordedFormatter, SystemCatalog, TREEFMT_CHECK_ATTRIBUTE,
        batch_build_args, bounded_process_error, discover_catalog, drain_progress_stderr,
        format_args, group_output_paths, missing_flake_attribute, nix_log_store_path,
        nix_string_literal, parse_nix_id, parse_record, parse_recorded_catalog, plan_args,
        plan_expression, validity_args,
    };
    use bloomery_check_support::interrupt::{CancellationToken, InterruptFlag};
    use bloomery_check_support::model::valid_system_name;
    use bloomery_check_support::progress::ProgressSink;
    use bloomery_nix_progress::NixProgressCollector;
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::fs;
    use std::io::{self, Read, Write};
    use std::path::Path;

    #[test]
    fn bounded_process_error_selects_the_fatal_detail_after_notices() {
        let error = bounded_process_error(
            b"trace: Obsolete option programs.ruff.enable was renamed\nwarning: compatibility notice\nerror: builder for '/nix/store/opt-app-pgo-training.drv' failed with exit code 139\n",
        );

        assert_eq!(
            error,
            "builder for '/nix/store/opt-app-pgo-training.drv' failed with exit code 139"
        );
    }

    #[test]
    fn bounded_process_error_ignores_notice_only_stderr() {
        let error = bounded_process_error(
            b"trace: Obsolete option programs.ruff.enable was renamed\nwarning: compatibility notice\n",
        );

        assert!(error.is_empty());
    }

    #[test]
    fn bounded_process_error_uses_context_when_no_fatal_prefix_exists() {
        let error = bounded_process_error(
            b"trace: Obsolete option programs.ruff.enable was renamed\nevaluation context could not be loaded\n",
        );

        assert_eq!(error, "evaluation context could not be loaded");
    }

    struct CatalogStub {
        names: Vec<String>,
    }

    impl NixBackend for CatalogStub {
        fn host_system(&self, _root: &Path) -> Result<String, String> {
            Ok("x86_64-linux".to_owned())
        }

        fn catalog(
            &self,
            _root: &Path,
            _system: &str,
            _cancellation: CancellationToken,
        ) -> Result<SystemCatalog, String> {
            Ok(SystemCatalog {
                attributes: self.names.clone(),
                recorded: None,
            })
        }

        fn format_workspace(
            &self,
            _root: &Path,
            _formatter: Option<&RecordedFormatter>,
            _log_path: &Path,
            _cancellation: CancellationToken,
        ) -> NixTaskResult<()> {
            unreachable!("catalog test does not format the workspace")
        }

        fn plan_checks(
            &self,
            _root: &Path,
            _system: &str,
            _request: &PlanRequest<'_>,
        ) -> Result<PlannedSystem, String> {
            unreachable!("catalog test does not plan checks")
        }

        fn realize_batch(
            &self,
            _root: &Path,
            _plans: &[super::CheckPlan],
            _options: super::BatchOptions,
            _log_path: &Path,
            _cancellation: CancellationToken,
            _progress: &bloomery_check_support::progress::ProgressSink,
        ) -> super::BatchRealization {
            unreachable!("catalog test does not realize checks")
        }

        fn validate_outputs(
            &self,
            _root: &Path,
            _outputs: &[String],
        ) -> Result<std::collections::BTreeSet<String>, String> {
            unreachable!("catalog test does not validate outputs")
        }

        fn read_derivation_log(&self, _root: &Path, _store_path: &str) -> Result<Vec<u8>, String> {
            unreachable!("catalog test does not retrieve derivation logs")
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-006"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-015"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-019"))]
    fn catalog_discovery_includes_every_attribute_except_legacy_recursive_output() {
        let backend = CatalogStub {
            names: vec![
                "unit-tests".to_owned(),
                "formatter".to_owned(),
                "bloomery:check".to_owned(),
            ],
        };
        let DiscoveredCatalog {
            ids: catalog,
            notices,
            ..
        } = discover_catalog(
            Path::new("."),
            &["x86_64-linux".to_owned()],
            &backend,
            CancellationToken::new(InterruptFlag::new()),
        )
        .expect("catalog");

        assert!(catalog.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(catalog.contains(&"nix:x86_64-linux:unit-tests".to_owned()));
        assert!(catalog.contains(&"nix:x86_64-linux:formatter".to_owned()));
        assert!(!catalog.contains(&"nix:x86_64-linux:bloomery:check".to_owned()));
        assert_eq!(notices.len(), 1);
        assert!(notices[0].message.contains("bloomery:check"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-028"))]
    fn catalog_discovery_includes_elevated_sub_flake_attributes() {
        let backend = CatalogStub {
            names: vec![
                "basic-workspace:workspace:lock".to_owned(),
                "aggregate:checks".to_owned(),
            ],
        };
        let DiscoveredCatalog {
            ids: catalog,
            notices,
            ..
        } = discover_catalog(
            Path::new("."),
            &["x86_64-linux".to_owned()],
            &backend,
            CancellationToken::new(InterruptFlag::new()),
        )
        .expect("catalog");

        assert!(catalog.contains(&"nix:x86_64-linux:basic-workspace:workspace:lock".to_owned()));
        assert!(catalog.contains(&"nix:x86_64-linux:aggregate:checks".to_owned()));
        assert!(notices.is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-033"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-039"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-002"))]
    fn recorded_catalogs_carry_names_formatter_check_formatter_and_health_sources() {
        let drv = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-treefmt-check.drv";
        let formatter = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-treefmt.drv";
        let value = serde_json::json!({
            "checks": ["core:treefmt-check", "unit-tests"],
            "projectChecks":["unit-tests"],
            "legacy": true,
            "formatCheck": {"success": true, "drvPath": drv},
            "formatter": {"drvPath": formatter, "program": "/nix/store/x-treefmt/bin/treefmt"},
            "healthSources": {"demo": {"manifest_path": "Cargo.toml", "targets": [{"kind": "lib", "path": "src/lib.rs"}]}},
        });
        let shown = serde_json::json!({"derivations": {
            "/nix/store/x-bloomery-catalog.drv": {"env": {"catalog": value.to_string()}},
        }});
        let record = parse_record(shown.to_string().as_bytes(), "catalog").expect("record");
        let catalog = parse_recorded_catalog(&record, false).expect("catalog");
        assert_eq!(
            catalog.attributes,
            ["core:treefmt-check", "unit-tests", LEGACY_CHECK_ATTRIBUTE]
        );
        let selected = vec!["generated".to_owned(), "unit-tests".to_owned()];
        let (checks, anchor) = catalog.evaluation_targets(&selected).unwrap();
        assert_eq!(checks, [&selected[1]]);
        assert_eq!(anchor, super::EvalBaseline::Discovery);
        let recorded = catalog.recorded.expect("recorded facts");
        assert_eq!(
            recorded.project_checks,
            Some(["unit-tests".to_owned()].into())
        );
        assert_eq!(
            recorded.format_check.and_then(|plan| plan.derivation),
            Some(drv.to_owned())
        );
        assert_eq!(
            recorded.formatter,
            Some(RecordedFormatter {
                derivation: formatter.to_owned(),
                program: "/nix/store/x-treefmt/bin/treefmt".to_owned(),
            })
        );
        assert_eq!(
            recorded.health_sources.expect("health sources")[0].name,
            "demo"
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-034"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-036"))]
    fn only_missing_attribute_errors_select_the_generic_catalog() {
        assert!(missing_flake_attribute(
            b"error: flake 'path:/w' does not provide attribute 'bloomeryCatalog.x86_64-linux'"
        ));
        assert!(!missing_flake_attribute(
            b"error: syntax error, unexpected '}'"
        ));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-037"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-038"))]
    fn plan_requests_are_complete_only_when_every_non_format_check_is_selected() {
        let catalog = SystemCatalog {
            attributes: vec![
                "a".to_owned(),
                "b".to_owned(),
                TREEFMT_CHECK_ATTRIBUTE.to_owned(),
                LEGACY_CHECK_ATTRIBUTE.to_owned(),
            ],
            recorded: Some(RecordedCatalog::default()),
        };
        let complete = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
        let partial = BTreeSet::from(["a".to_owned(), TREEFMT_CHECK_ATTRIBUTE.to_owned()]);
        assert!(
            PlanRequest {
                catalog: &catalog,
                attributes: &complete
            }
            .complete()
        );
        assert!(
            !PlanRequest {
                catalog: &catalog,
                attributes: &partial
            }
            .complete()
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-016"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-038"))]
    fn restricted_plan_names_are_non_interpolating_nix_literals() {
        assert_eq!(
            nix_string_literal("a\"b\\c${d}\n\t"),
            r#""a\"b\\c\${d}\n\t""#
        );
        let expression = plan_expression(&["x".to_owned(), "y z".to_owned()]);
        assert!(expression.ends_with(r#") ["x" "y z"] checks"#));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-009"))]
    fn nix_ids_preserve_attribute_names_after_the_system_separator() {
        assert_eq!(
            parse_nix_id("nix:x86_64-linux:checks:with:colons"),
            Some(("x86_64-linux", "checks:with:colons"))
        );
        assert_eq!(parse_nix_id("nix:x86_64-linux:"), None);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-019"))]
    fn output_validity_keeps_valid_paths_when_other_outputs_are_missing() {
        let outputs = vec![
            "/nix/store/valid-out".to_owned(),
            "/nix/store/missing-out".to_owned(),
        ];
        let response = br#"{
          "/nix/store/valid-out": {"narHash":"sha256-example"},
          "/nix/store/missing-out": null
        }"#;
        assert_eq!(
            bloomery_nix::parse_valid_outputs(&outputs, response).expect("valid path-info JSON"),
            std::collections::BTreeSet::from(["/nix/store/valid-out".to_owned()])
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-019"))]
    fn resolved_output_paths_stay_grouped_by_derivation() {
        let derivations = vec![("drv-a".to_owned(), 2), ("drv-b".to_owned(), 1)];
        let paths = vec![
            "/nix/store/a-out".to_owned(),
            "/nix/store/a-dev".to_owned(),
            "/nix/store/b-out".to_owned(),
        ];
        assert_eq!(
            group_output_paths(&derivations, &paths).expect("complete output paths"),
            BTreeMap::from([
                (
                    "drv-a".to_owned(),
                    vec!["/nix/store/a-dev".to_owned(), "/nix/store/a-out".to_owned()]
                ),
                ("drv-b".to_owned(), vec!["/nix/store/b-out".to_owned()]),
            ])
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-010"))]
    fn evaluation_projections_force_only_the_requested_baseline() {
        use super::{EvalBaseline, NIX_PLAN_EXPRESSION, projection_args};

        let names = ["project".to_owned()];
        let plan = format!(r#"checks: ({NIX_PLAN_EXPRESSION}) ["project"] checks"#);
        for (baseline, target, expression) in [
            (
                EvalBaseline::Workspace,
                ".#bloomeryCatalog.x86_64-linux.evaluation",
                format!("x: builtins.deepSeq x.baseline (({plan}) x.checks)"),
            ),
            (EvalBaseline::Discovery, ".#checks.x86_64-linux", plan),
        ] {
            let args = strings(&projection_args("x86_64-linux", &names, baseline));
            assert!(args.ends_with(&[target.into(), "--apply".into(), expression]));
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-011"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-013"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-014"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-016"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-017"))]
    fn nix_invocations_are_pure_lock_safe_and_pass_attribute_names_as_literals() {
        let plan = strings(&plan_args("x86_64-linux", &["unit-tests".to_owned()]));
        let derivations = vec![
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-first.drv".to_owned(),
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-second.drv".to_owned(),
        ];
        let build = strings(&batch_build_args(&derivations, false, None, Some((4, 0))));
        let fail_fast_build = strings(&batch_build_args(&derivations, true, None, None));
        let validity = strings(&validity_args());
        let format = strings(&format_args());
        for args in [&plan, &build, &format] {
            assert!(args.iter().any(|arg| arg == "--no-write-lock-file"));
            assert!(args.iter().any(|arg| arg == "--no-update-lock-file"));
            assert!(!args.iter().any(|arg| arg == "--impure"));
            assert!(!args.iter().any(|arg| arg.contains("nix-fast-build")));
        }
        assert!(plan.iter().any(|arg| arg.contains("x86_64-linux")));
        assert!(build.iter().any(|arg| arg == "--no-link"));
        assert!(build.iter().any(|arg| arg == "--keep-going"));
        assert!(!fail_fast_build.iter().any(|arg| arg == "--keep-going"));
        // Only a daemon grant becomes --max-jobs; otherwise nix.conf applies.
        assert!(build.windows(2).any(|pair| pair == ["--max-jobs", "4"]));
        assert!(!fail_fast_build.iter().any(|arg| arg == "--max-jobs"));
        assert!(derivations.iter().all(|derivation| {
            build
                .iter()
                .any(|argument| *argument == format!("{derivation}^*"))
        }));
        assert_eq!(validity.first().map(String::as_str), Some("path-info"));
        assert!(validity.iter().any(|arg| arg == "--stdin"));
        assert_eq!(format.first().map(String::as_str), Some("fmt"));
        assert!(valid_system_name("aarch64-linux"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-012"))]
    fn a_missing_nix_executable_is_an_operational_error() {
        let missing = NixCli::with_executable("/missing/bloomery-nix-cli");
        let error = missing
            .catalog(
                Path::new("."),
                "x86_64-linux",
                CancellationToken::new(InterruptFlag::new()),
            )
            .expect_err("missing executable");
        assert!(error.contains("nix"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-NIX-012"))]
    fn an_unavailable_nix_cli_fails_the_formatter_instead_of_skipping_it() {
        let missing = NixCli::with_executable("/missing/bloomery-nix-cli");
        let log = std::env::temp_dir().join("bloomery-missing-nix-format.log");
        let result = missing.format_workspace(
            Path::new("."),
            None,
            &log,
            CancellationToken::new(InterruptFlag::new()),
        );
        assert!(matches!(result, NixTaskResult::OperationalError(_)));
        let _ = fs::remove_file(log);
    }

    #[test]
    fn retained_stderr_write_failures_are_reported() {
        struct FailingWriter;
        impl Write for FailingWriter {
            fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("log full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let collector = disabled_collector();
        let mut pipe = io::Cursor::new(b"@nix garbage\n".to_vec());
        assert!(drain_progress_stderr(&mut pipe, FailingWriter, &collector).is_err());
    }

    #[test]
    fn retained_stderr_read_failures_are_reported() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("pipe broken"))
            }
        }

        let collector = disabled_collector();
        assert!(drain_progress_stderr(FailingReader, Vec::new(), &collector).is_err());
    }

    fn disabled_collector() -> NixProgressCollector {
        let (sender, _receiver) = std::sync::mpsc::channel();
        NixProgressCollector::new(ProgressSink::new(sender, false))
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-024"))]
    fn nix_log_paths_are_parsed_from_failure_hints_and_store_paths_are_validated() {
        let path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-failed-check.drv";
        let output = format!("error: check failed\nFor full logs, run 'nix log {path}'.\n");

        assert_eq!(nix_log_store_path(output.as_bytes()).as_deref(), Some(path));
        let multiline = format!("For full logs, run:\n  nix log {path}\n");
        assert_eq!(
            nix_log_store_path(multiline.as_bytes()).as_deref(),
            Some(path)
        );
        assert!(nix_log_store_path(b"For full logs, run: nix log /tmp/not-a-store.drv").is_none());
        assert!(
            nix_log_store_path(format!("build output mentions nix log {path}").as_bytes())
                .is_none()
        );
        assert!(
            nix_log_store_path(format!("build output mentions nix log {path}").as_bytes())
                .is_none()
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-028"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-030"))]
    fn cached_success_expires_without_rebuilding() {
        let dir = std::env::temp_dir().join(format!("bloomery-expiry-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("yank-expiries.json");
        let output = dir.display().to_string();
        let plan = super::CheckPlan {
            nested_tests: Default::default(),
            evidence: Default::default(),
            cutoff: None,
            attribute: "workspace:yanked".into(),
            eval_error: None,
            derivation: None,
            outputs: vec![output.clone()],
        };
        let valid = BTreeSet::from([output]);
        fs::write(&path, r#"{"demo@1.0.0":4102444800}"#).unwrap();
        assert!(plan.output_error(&valid).is_none());
        fs::write(&path, r#"{"demo@1.0.0":1}"#).unwrap();
        assert!(plan.output_error(&valid).is_some());
        fs::remove_file(&path).unwrap();
        fs::write(path.with_extension("txt"), "1 demo@1.0.0\n").unwrap();
        let error = plan.output_error(&valid).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(error.message.contains("demo@1.0.0 yank exception expired"));
    }

    fn strings(arguments: &[OsString]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }
}
