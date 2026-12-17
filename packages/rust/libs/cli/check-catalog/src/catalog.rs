use bloomery_check_support::interrupt::{CancellationToken, InterruptFlag};
use bloomery_check_support::model::{Notice, valid_system_name};
use bloomery_check_support::private_file::{private_open_options, restrict_to_owner};
use bloomery_check_support::progress::ProgressSink;
pub use bloomery_nix::reads::{Reads, Sample, broad_inputs};
use bloomery_nix::{
    batch_build_args, eval_base_args, evaluated_derivation, full_store_path, nix_string_literal,
    parse_cannot_build, valid_derivation_path,
};
use bloomery_nix_progress::NixProgressCollector;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::Duration;

mod cutoff;

const LEGACY_CHECK_ATTRIBUTE: &str = "bloomery:check";

/// Flake check attribute of the native treefmt formatting check.
pub const TREEFMT_CHECK_ATTRIBUTE: &str = "core:treefmt-check";

/// Catalog identifier of a Nix check: `nix:<system>:<attribute>`.
pub fn nix_check_id(system: &str, attribute: &str) -> String {
    format!("nix:{system}:{attribute}")
}

/// Notice that a system's legacy recursive check output was excluded.
pub fn legacy_check_notice(system: &str) -> Notice {
    Notice {
        code: "LegacyRecursiveCheckExcluded".to_owned(),
        message: format!(
            "excluded legacy recursive check output for {system}: {LEGACY_CHECK_ATTRIBUTE}"
        ),
    }
}

/// Order notices by message and drop exact repeats.
pub fn normalize_notices(notices: &mut Vec<Notice>) {
    notices.sort_by(|left, right| left.message.cmp(&right.message));
    notices.dedup_by(|left, right| left.code == right.code && left.message == right.message);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NixTaskResult<T> {
    Succeeded(T),
    Failed { code: String, message: String },
    Canceled,
    OperationalError(String),
}

/// One discovered check attribute and the evaluation result for its derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckPlan {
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

/// Maps derivation store paths to their output paths and direct input
/// derivations: `(outputs_by_derivation, dependencies_by_derivation)`.
type PlanMetadata = (BTreeMap<String, Vec<String>>, BTreeMap<String, Vec<String>>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlannedSystem {
    pub legacy: bool,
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

pub use bloomery_nix::{EvalBaseline, SampleRequests};

/// Catalog facts available only from a flake's `bloomeryCatalog.<system>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedCatalog {
    pub evaluation_baseline: EvalBaseline,
    /// Absent on older Bloomery flakes.
    pub project_checks: Option<BTreeSet<String>>,
    /// The evaluated native formatter check, when the catalog has one.
    pub format_check: Option<CheckPlan>,
    pub formatter: Option<RecordedFormatter>,
    pub health_sources: Option<Vec<bloomery_check::HealthSourceCrate>>,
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

/// Retained failure evidence for one failed derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureBlock {
    pub derivation: String,
    pub code: String,
    pub message: String,
    pub log_hint: Option<String>,
    pub excerpt: Vec<String>,
}

/// Result of one batched realization invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchRealization {
    pub observed_valid: BTreeSet<String>,
    pub failures: BTreeMap<String, FailureBlock>,
    pub dependencies: BTreeMap<String, Vec<String>>,
    pub canceled: bool,
    pub operational_error: Option<String>,
}

#[derive(Clone, Copy, Default)]
pub struct BatchOptions {
    pub fail_fast: bool,
    pub rebuild: bool,
}

pub use bloomery_nix::{EvalCost, EvalSamples, Projection};

pub use bloomery_check_support::model::HuntVariant;

pub trait NixBackend: Send + Sync {
    fn cutoff_key(
        &self,
        _root: &Path,
        _link: &Path,
        _id: &str,
        _plan: &CheckPlan,
        _cancel: &CancellationToken,
    ) -> Result<String, String> {
        Err("cutoff unavailable".into())
    }

    fn trace_warning(&self) -> Option<Notice> {
        None
    }

    fn read_cache(&self, _root: &Path, _system: &str) -> Option<Reads> {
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
    ) -> Result<(EvalCost, Option<String>), String> {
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
    /// Read one system's check catalog.
    fn catalog(&self, root: &Path, system: &str) -> Result<SystemCatalog, String>;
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
    /// Resolve which of the supplied output store paths are valid after
    /// realization in one structured query.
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
    ) -> Result<Vec<bloomery_check::HealthSourceCrate>, String> {
        Err("this Nix backend does not provide Rust health source discovery".to_owned())
    }
}

#[derive(Debug, Clone)]
pub struct NixCli {
    executable: OsString,
    store_executable: OsString,
    reads: bloomery_nix::reads::RunReads,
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
    capture_stdout: bool,
    failure_code: Option<&'a str>,
    failure_description: &'a str,
    progress: Option<&'a NixProgressCollector>,
}

impl NixCli {
    pub fn with_executable(executable: impl Into<OsString>) -> Self {
        Self::with_executables(executable, "/missing/bloomery-nix-store-cli")
    }

    pub fn with_executables(
        executable: impl Into<OsString>,
        store_executable: impl Into<OsString>,
    ) -> Self {
        Self {
            executable: executable.into(),
            store_executable: store_executable.into(),
            reads: Default::default(),
        }
    }

    fn run_catalog_output(
        &self,
        root: &Path,
        args: &[OsString],
        operation: &str,
    ) -> Result<Output, String> {
        let mut command = Command::new(&self.executable);
        command.args(args).current_dir(root);
        if args.iter().any(|arg| arg == "--no-eval-cache") {
            command.args(self.reads.debug_flag());
        }
        let output = command
            .output()
            .map_err(|error| nix_start_error(operation, error))?;
        self.reads.observe(&output);
        Ok(output)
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

    /// Read one catalog record from the flake. `None` means the flake does not
    /// provide the record attribute.
    fn read_record(
        &self,
        root: &Path,
        system: &str,
        record: &CatalogRecord,
        trace: bool,
    ) -> Result<Option<Value>, String> {
        let mut args = record_args(record.output, system);
        if trace {
            args.push("--no-eval-cache".into());
        }
        let output = self.run_catalog_output(root, &args, record.operation)?;
        if !output.status.success() {
            if missing_flake_attribute(&output.stderr) {
                return Ok(None);
            }
            return Err(catalog_failure(record.operation, &output));
        }
        parse_record(&output.stdout, record.field).map(Some)
    }

    fn run_recorded_formatter(
        &self,
        root: &Path,
        formatter: &RecordedFormatter,
        log_path: &Path,
        cancellation: CancellationToken,
    ) -> NixTaskResult<Vec<u8>> {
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
            capture_stdout: false,
            failure_code: Some("NixFormatFailed"),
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

    fn run_logged_command(&self, command: LoggedCommand<'_>) -> NixTaskResult<Vec<u8>> {
        let LoggedCommand {
            program,
            root,
            args,
            log_path,
            cancellation,
            capture_stdout,
            failure_code,
            failure_description,
            progress,
        } = command;
        let mut log = match open_private_log(log_path) {
            Ok(file) => file,
            Err(error) => {
                return NixTaskResult::OperationalError(format!(
                    "unable to open retained task log: {error}"
                ));
            }
        };
        let collector = progress.cloned().filter(NixProgressCollector::is_active);

        let mut command = Command::new(program.unwrap_or(&self.executable));
        command.args(args).current_dir(root);
        if collector.is_some() {
            command.stderr(Stdio::piped());
        } else {
            let stderr = match log.try_clone() {
                Ok(file) => file,
                Err(error) => {
                    return NixTaskResult::OperationalError(format!(
                        "unable to prepare retained task log: {error}"
                    ));
                }
            };
            command.stderr(Stdio::from(stderr));
        }
        if capture_stdout {
            command.stdout(Stdio::piped());
        } else {
            match log.try_clone() {
                Ok(file) => {
                    command.stdout(Stdio::from(file));
                }
                Err(error) => {
                    return NixTaskResult::OperationalError(format!(
                        "unable to prepare retained task log: {error}"
                    ));
                }
            }
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return NixTaskResult::OperationalError(nix_start_error_message(error));
            }
        };

        let stdout_reader = if capture_stdout {
            child.stdout.take().map(|mut stdout| {
                thread::spawn(move || {
                    let mut bytes = Vec::new();
                    let result = stdout.read_to_end(&mut bytes);
                    (bytes, result)
                })
            })
        } else {
            None
        };

        let stderr_reader = match (collector, child.stderr.take()) {
            (Some(collector), Some(pipe)) => match log.try_clone() {
                Ok(log_for_stderr) => Some(thread::spawn(move || {
                    drain_progress_stderr(pipe, log_for_stderr, &collector)
                })),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return NixTaskResult::OperationalError(format!(
                        "unable to prepare retained task log: {error}"
                    ));
                }
            },
            _ => None,
        };

        let status = loop {
            if cancellation.is_canceled() {
                let _ = child.kill();
                let _ = child.wait();
                let stderr_result = join_progress_stderr(stderr_reader);
                let captured = join_stdout(stdout_reader);
                if let Some(bytes) = captured {
                    let _ = log.write_all(&bytes);
                }
                let _ = log.flush();
                if let Err(error) = stderr_result {
                    return NixTaskResult::OperationalError(format!(
                        "unable to retain Nix task log: {error}"
                    ));
                }
                return NixTaskResult::Canceled;
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = join_progress_stderr(stderr_reader);
                    return NixTaskResult::OperationalError(format!(
                        "unable to wait for Nix task: {error}"
                    ));
                }
            }
        };
        let stderr_result = join_progress_stderr(stderr_reader);

        let stdout = match stdout_reader {
            Some(reader) => match reader.join() {
                Ok((bytes, Ok(_))) => bytes,
                Ok((_bytes, Err(error))) => {
                    return NixTaskResult::OperationalError(format!(
                        "unable to capture Nix output: {error}"
                    ));
                }
                Err(_) => {
                    return NixTaskResult::OperationalError(
                        "Nix output reader terminated unexpectedly".to_owned(),
                    );
                }
            },
            None => Vec::new(),
        };
        if log.write_all(&stdout).is_err() || log.flush().is_err() {
            return NixTaskResult::OperationalError("unable to retain Nix task output".to_owned());
        }
        if let Err(error) = stderr_result {
            return NixTaskResult::OperationalError(format!(
                "unable to retain Nix task log: {error}"
            ));
        }
        if status.success() {
            NixTaskResult::Succeeded(stdout)
        } else if let Some(code) = failure_code {
            NixTaskResult::Failed {
                code: code.to_owned(),
                message: format!("{failure_description} with {}", status_text(status)),
            }
        } else {
            NixTaskResult::OperationalError(format!(
                "{failure_description} with {}",
                status_text(status)
            ))
        }
    }
}

pub fn hunt_expression(attributes: &[&str], first: u64, repeat: u32) -> String {
    let names = attributes
        .iter()
        .map(|name| nix_string_literal(name))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"checks: builtins.concatMap (name:
            let check = builtins.getAttr name checks; in
            if check ? hunt then builtins.genList (i:
                let seed = {first} + i; variant = check.hunt seed; in
                [name seed variant.drvPath variant.outPath]) {repeat}
            else []) [{names}]"#
    )
}

fn confirmation_expression(name: &str, selector: &str, nonce: &str) -> String {
    format!(
        "checks: (checks.{}.overrideAttrs {{ BLOOMERY_REPLAY = {}; BLOOMERY_NONCE = {}; allowSubstitutes = false; }}).drvPath",
        nix_string_literal(name),
        nix_string_literal(selector),
        nix_string_literal(nonce)
    )
}
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-059"))]
fn confirmation_inputs_are_unique() {
    let first = confirmation_expression("demo:test", "integration:one", "r1");
    assert_ne!(
        first,
        confirmation_expression("demo:test", "integration:one", "r2")
    );
    assert!(first.contains("allowSubstitutes = false"));
    assert!(first.contains("integration:one"));
}

struct ProfileStats<'a>(&'a Path);

impl Drop for ProfileStats<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

fn profile_output(command: &mut Command, cancel: &CancellationToken) -> Result<Output, String> {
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
    Ok(output)
}

impl NixBackend for NixCli {
    fn cutoff_key(
        &self,
        root: &Path,
        link: &Path,
        id: &str,
        plan: &CheckPlan,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.compute_cutoff(root, link, id, plan, cancel)
    }

    fn trace_warning(&self) -> Option<Notice> {
        self.reads.warning().map(|reason| Notice {
            code: "EvalTraceUnavailable".into(),
            message: format!("warning: evaluation read tracing unavailable ({reason})"),
        })
    }

    fn read_cache(&self, root: &Path, system: &str) -> Option<Reads> {
        if self.executable != "nix" {
            return None;
        }
        self.reads.open(root, system, NIX_PLAN_EXPRESSION, |bytes| {
            bloomery_check::report::digest(bytes)[7..].to_owned()
        })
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
        let drv =
            String::from_utf8(self.run_catalog_command(root, &args, "confirmation planning")?)
                .map_err(|e| e.to_string())?;
        if !valid_derivation_path(&drv) {
            return Err("invalid confirmation derivation".into());
        }
        let mut args = batch_build_args(&[drv], true, None);
        args.extend(["--log-format".into(), "internal-json".into(), "-L".into()]);
        let output = self.run_catalog_output(root, &args, "binary confirmation")?;
        if !output.status.success() {
            return Err(format!("confirmation failed for {id} {selector}"));
        }
        let mut rows = Vec::new();
        for line in String::from_utf8_lossy(&output.stderr).lines() {
            let Some(json) = line.strip_prefix("@nix ") else {
                continue;
            };
            let Ok(event) = serde_json::from_str::<serde_json::Value>(json) else {
                continue;
            };
            if event["type"] != 101 {
                continue;
            }
            let Some((tag, payload)) = event["fields"][0].as_str().and_then(|s| s.split_once(' '))
            else {
                continue;
            };
            if matches!(tag, "@bloomery-test" | "@bloomery-test-binary") {
                rows.push(
                    bloomery_nix_progress::parse_test(payload, tag.ends_with("-binary"))
                        .ok_or("malformed replay timing")?,
                );
            }
        }
        Ok(rows)
    }
    fn nix_version(&self, root: &Path, cancel: &CancellationToken) -> Result<Vec<u8>, String> {
        profile_output(
            Command::new(&self.executable)
                .current_dir(root)
                .arg("--version"),
            cancel,
        )
        .map(|o| o.stdout)
    }

    fn eval_cost(
        &self,
        root: &Path,
        system: &str,
        names: &[String],
        baseline: EvalBaseline,
        stats: &Path,
        cancel: &CancellationToken,
    ) -> Result<(EvalCost, Option<String>), String> {
        let _cleanup = ProfileStats(stats);
        let output = profile_output(
            Command::new(&self.executable)
                .current_dir(root)
                .args(projection_args(system, names, baseline))
                .arg("--no-eval-cache")
                .args(self.reads.debug_flag())
                .env("NIX_SHOW_STATS", "1")
                .env("NIX_SHOW_STATS_PATH", stats),
            cancel,
        )?;
        self.reads.observe(&output);
        let plan: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        for name in names {
            if plan["plan"][name]["success"] != true {
                return Err(format!("could not evaluate {system}.{name} for profiling"));
            }
        }
        let drv = match names {
            [name] => Some(plan["plan"][name].to_string()),
            _ => None,
        };
        Ok((EvalCost::read(stats)?, drv))
    }

    fn hunt(
        &self,
        root: &Path,
        system: &str,
        attributes: &[&str],
        first: u64,
        repeat: u32,
    ) -> Result<Vec<HuntVariant>, String> {
        let projection = hunt_expression(attributes, first, repeat);
        let mut args = eval_base_args();
        args.extend([
            "--json".into(),
            format!(".#checks.{system}").into(),
            "--apply".into(),
            projection.into(),
        ]);
        let bytes = self.run_catalog_command(root, &args, "hunt planning")?;
        let plans: Vec<(String, u64, String, String)> =
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut variants = Vec::new();
        // Bound argv size while letting Nix schedule the variants concurrently.
        for batch in plans.chunks(512) {
            let paths: Vec<_> = batch.iter().map(|p| p.2.clone()).collect();
            if !paths.iter().all(|path| valid_derivation_path(path)) {
                return Err("invalid hunting derivation".into());
            }
            let output = self.run_catalog_output(
                root,
                &batch_build_args(&paths, false, None),
                "hunt builds",
            )?;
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

    fn catalog(&self, root: &Path, system: &str) -> Result<SystemCatalog, String> {
        if !valid_system_name(system) {
            return Err(format!("invalid Nix system name '{system}'"));
        }
        if let Some(record) = self.read_record(root, system, &CATALOG_RECORD, false)? {
            return parse_recorded_catalog(&record);
        }
        let output = self.run_catalog_command(root, &discover_args(system), "check discovery")?;
        let value: Value = serde_json::from_slice(&output)
            .map_err(|error| format!("Nix returned invalid check catalog JSON: {error}"))?;
        Ok(SystemCatalog {
            attributes: string_list(&value, "Nix check catalog")?,
            recorded: None,
        })
    }

    fn health_sources(
        &self,
        root: &Path,
        system: &str,
    ) -> Result<Vec<bloomery_check::HealthSourceCrate>, String> {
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
        let result = match formatter {
            Some(formatter) => self.run_recorded_formatter(root, formatter, log_path, cancellation),
            None => self.run_logged_command(LoggedCommand {
                program: None,
                root,
                args: &format_args(),
                log_path,
                cancellation,
                capture_stdout: false,
                failure_code: Some("NixFormatFailed"),
                failure_description: "nix fmt failed",
                progress: None,
            }),
        };
        match result {
            NixTaskResult::Succeeded(_) => NixTaskResult::Succeeded(()),
            NixTaskResult::Failed { code, message } => NixTaskResult::Failed { code, message },
            NixTaskResult::Canceled => NixTaskResult::Canceled,
            NixTaskResult::OperationalError(message) => NixTaskResult::OperationalError(message),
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
        let names = request
            .attributes
            .iter()
            .filter(|name| format_check.is_none() || *name != TREEFMT_CHECK_ATTRIBUTE)
            .cloned()
            .collect::<Vec<_>>();
        let record = recorded.is_some() && request.complete();
        let value = bloomery_nix::reads::plan(
            self.read_cache(root, system).as_ref(),
            &names,
            record,
            request
                .catalog
                .attributes
                .iter()
                .any(|n| n == LEGACY_CHECK_ATTRIBUTE),
            |missing, trace| {
                if record && missing.len() == names.len() {
                    return self.read_record(root,system,&PLAN_RECORD,trace)?.ok_or_else(|| {
                        format!("the flake exposes bloomeryCatalog.{system} without bloomeryPlan.{system}")
                    });
                }
                let mut args = plan_args(system, missing);
                if trace {
                    args.push("--no-eval-cache".into());
                }
                let output = self.run_catalog_command(root, &args, "check catalog evaluation")?;
                serde_json::from_slice(&output)
                    .map_err(|error| format!("Nix returned invalid check catalog JSON: {error}"))
            },
        )?;
        let (legacy, mut plans) = parse_plan(&value)?;
        plans.retain(|p| request.attributes.contains(&p.attribute));
        plans.extend(format_check);
        plans.sort_by(|left, right| left.attribute.cmp(&right.attribute));
        let relevant = plans
            .iter()
            .filter_map(|plan| plan.derivation.clone())
            .collect::<Vec<_>>();
        let (outputs, dependencies) = self.load_plan_metadata(root, &relevant, false)?;
        for plan in &mut plans {
            if let Some(derivation) = &plan.derivation
                && let Some(paths) = outputs.get(derivation)
            {
                plan.outputs = paths.clone();
            }
        }
        Ok(PlannedSystem {
            legacy,
            plans,
            outputs_by_derivation: outputs,
            dependencies,
        })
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
        if outputs.is_empty() {
            return Ok(BTreeSet::new());
        }
        let result = bloomery_nix::cancellable_input_output(
            Command::new(&self.executable)
                .args(validity_args())
                .current_dir(root),
            Some(outputs.join("\n") + "\n"),
            || cancel.is_canceled(),
        )
        .map_err(|error| nix_start_error("output validity", error))?;
        parse_valid_outputs(outputs, &result.stdout)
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
        let active = collector.is_active();
        if progress.is_enabled() {
            let mut metadata = progress.output_metadata();
            for plan in plans {
                for output in &plan.outputs {
                    if let Some(derivation) = &plan.derivation {
                        metadata.insert(output.clone(), derivation.clone());
                    }
                }
            }
            collector.set_output_metadata(metadata);
            collector.defer_unmapped_substitutions();
        }
        let mut args = batch_build_args(&derivations, options.fail_fast, None);
        if options.rebuild {
            args.push("--rebuild".into());
        }
        if active {
            args.push(OsString::from("--log-format"));
            args.push(OsString::from("internal-json"));
        }
        let result = self.run_logged_command(LoggedCommand {
            program: None,
            root,
            args: &args,
            log_path,
            cancellation,
            capture_stdout: false,
            failure_code: Some("NixBatchFailed"),
            failure_description: "batched Nix realization failed",
            progress: active.then_some(&collector),
        });
        let needs_graph = matches!(result, NixTaskResult::Failed { .. })
            || (matches!(result, NixTaskResult::Succeeded(_)) && collector.needs_output_metadata());
        let dependencies =
            self.reconcile_dependency_metadata(root, &derivations, &collector, needs_graph);
        let retained = fs::read(log_path).unwrap_or_default();
        match result {
            NixTaskResult::Succeeded(_) => {
                collector.finish_success();
                BatchRealization::default()
            }
            NixTaskResult::Failed { .. } => {
                collector.finish_failure();
                let text = String::from_utf8_lossy(&retained);
                // A failed rebuild can leave every original output valid.
                let operational_error = options.rebuild.then(|| {
                    "Duration initialization rebuild failed. See nix-batch.log".to_owned()
                });
                BatchRealization {
                    failures: segment_failure_blocks(&text)
                        .into_iter()
                        .map(|block| (block.derivation.clone(), block))
                        .collect(),
                    dependencies,
                    canceled: false,
                    operational_error,
                    ..Default::default()
                }
            }
            NixTaskResult::Canceled => {
                collector.finish_canceled();
                BatchRealization {
                    failures: BTreeMap::new(),
                    canceled: true,
                    operational_error: None,
                    ..BatchRealization::default()
                }
            }
            NixTaskResult::OperationalError(message) => {
                collector.finish_failure();
                BatchRealization {
                    failures: BTreeMap::new(),
                    canceled: false,
                    operational_error: Some(message),
                    ..BatchRealization::default()
                }
            }
        }
    }
}

fn parse_valid_outputs(outputs: &[String], response: &[u8]) -> Result<BTreeSet<String>, String> {
    let info = bloomery_nix::parse_path_info(response)?;
    let mut valid = BTreeSet::new();
    for path in outputs {
        if !info.reports(path) {
            return Err(format!("Nix output validity omitted '{path}'"));
        }
        if info.is_valid(path) {
            valid.insert(path.clone());
        }
    }
    Ok(valid)
}

impl NixCli {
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
        let Ok((outputs, dependencies)) = self.load_plan_metadata(root, derivations, true) else {
            return BTreeMap::new();
        };
        let metadata = outputs
            .into_iter()
            .flat_map(|(drv, paths)| paths.into_iter().map(move |path| (path, drv.clone())))
            .collect();
        collector.set_output_metadata(metadata);
        dependencies
    }

    /// Resolve requested output paths and direct inputs. Recursive queries are
    /// reserved for dependency failure or substitution evidence.
    fn load_plan_metadata(
        &self,
        root: &Path,
        derivations: &[String],
        recursive: bool,
    ) -> Result<PlanMetadata, String> {
        if derivations.is_empty() {
            return Ok((BTreeMap::new(), BTreeMap::new()));
        }
        let mut args = metadata_args();
        if recursive {
            args.push(OsString::from("--recursive"));
        }
        args.extend(derivations.iter().map(OsString::from));
        let output = self.run_catalog_command(root, &args, "derivation metadata")?;
        let value: Value = serde_json::from_slice(&output)
            .map_err(|error| format!("Nix derivation metadata is not JSON: {error}"))?;
        let entries = value
            .get("derivations")
            .and_then(Value::as_object)
            .ok_or_else(|| "Nix derivation metadata has no derivations map".to_owned())?;
        let mut outputs = BTreeMap::new();
        let mut dependencies = BTreeMap::new();
        let mut unresolved_outputs = Vec::new();
        for (drv_name, derivation) in entries {
            let drv = full_store_path(drv_name);
            let output_map = derivation.get("outputs").and_then(Value::as_object);
            let mut paths = Vec::new();
            if let Some(output_map) = output_map {
                for output in output_map.values() {
                    if let Some(path) = output.get("path").and_then(Value::as_str) {
                        paths.push(full_store_path(path));
                    }
                }
                if paths.len() != output_map.len() {
                    unresolved_outputs.push((drv.clone(), output_map.len()));
                }
            }
            paths.sort();
            outputs.insert(drv.clone(), paths);
            let input_map = derivation
                .get("inputDrvs")
                .or_else(|| {
                    derivation
                        .get("inputs")
                        .and_then(|inputs| inputs.get("drvs"))
                })
                .and_then(Value::as_object);
            let mut inputs = input_map
                .map(|input_map| {
                    input_map
                        .keys()
                        .map(|key| full_store_path(key))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            inputs.sort();
            dependencies.insert(drv, inputs);
        }
        if let Ok(resolved) = self.resolve_output_paths(root, &unresolved_outputs) {
            outputs.extend(resolved);
        }
        Ok((outputs, dependencies))
    }

    /// Nix omits `path` for fixed-output derivations in `nix derivation show`.
    /// Resolve those paths in one batched store query so cached outputs remain
    /// measurable across large dependency closures.
    fn resolve_output_paths(
        &self,
        root: &Path,
        derivations: &[(String, usize)],
    ) -> Result<BTreeMap<String, Vec<String>>, String> {
        if derivations.is_empty() {
            return Ok(BTreeMap::new());
        }
        let result = Command::new(&self.store_executable)
            .arg("--query")
            .arg("--outputs")
            .args(derivations.iter().map(|(drv, _)| drv))
            .current_dir(root)
            .output()
            .map_err(|error| nix_start_error("derivation output paths", error))?;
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

fn group_output_paths(
    derivations: &[(String, usize)],
    paths: &[String],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let expected = derivations.iter().map(|(_, count)| count).sum::<usize>();
    if paths.len() != expected {
        return Err(format!(
            "Nix resolved {} output paths for {expected} declared outputs",
            paths.len()
        ));
    }
    let mut resolved = BTreeMap::new();
    let mut offset = 0;
    for (drv, count) in derivations {
        let mut outputs = paths[offset..offset + count].to_vec();
        outputs.sort();
        resolved.insert(drv.clone(), outputs);
        offset += count;
    }
    Ok(resolved)
}

/// A catalog record read from a flake attribute with `nix derivation show`.
struct CatalogRecord {
    output: &'static str,
    field: &'static str,
    operation: &'static str,
}

const CATALOG_RECORD: CatalogRecord = CatalogRecord {
    output: "bloomeryCatalog",
    field: "catalog",
    operation: "check catalog read",
};

const PLAN_RECORD: CatalogRecord = CatalogRecord {
    output: "bloomeryPlan",
    field: "plan",
    operation: "check plan read",
};

fn catalog_failure(operation: &str, output: &Output) -> String {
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

/// Nix reports an absent flake attribute with this phrase; any other failure
/// is an operational error.
fn missing_flake_attribute(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr).contains("does not provide attribute")
}

/// Decode the JSON stored in one environment field of a shown record.
fn parse_record(output: &[u8], field: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(output)
        .map_err(|error| format!("Nix returned invalid catalog record JSON: {error}"))?;
    let derivations = value
        .get("derivations")
        .and_then(Value::as_object)
        .or_else(|| value.as_object())
        .ok_or_else(|| "Nix catalog record has no derivation map".to_owned())?;
    let mut entries = derivations.values();
    let (Some(derivation), None) = (entries.next(), entries.next()) else {
        return Err("Nix catalog record must show exactly one derivation".to_owned());
    };
    let text = derivation
        .get("env")
        .and_then(|env| env.get(field))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Nix catalog record has no {field} field"))?;
    serde_json::from_str(text).map_err(|error| format!("Nix catalog {field} is not JSON: {error}"))
}

fn string_list(value: &Value, subject: &str) -> Result<Vec<String>, String> {
    value
        .as_array()
        .ok_or_else(|| format!("{subject} is not an array"))?
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{subject} contains a non-string name"))
        })
        .collect()
}

fn parse_recorded_catalog(value: &Value) -> Result<SystemCatalog, String> {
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

fn plan_entry(attribute: &str, entry: &Value) -> CheckPlan {
    match evaluated_derivation(entry) {
        (true, Some(derivation)) => CheckPlan {
            cutoff: entry
                .get("cutoff")
                .map(|v| serde_json::from_value(v.clone()).unwrap_or_default()),
            attribute: attribute.to_owned(),
            derivation: Some(derivation),
            eval_error: None,
            outputs: Vec::new(),
        },
        _ => CheckPlan {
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
fn parse_plan(value: &Value) -> Result<(bool, Vec<CheckPlan>), String> {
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

fn parse_health_sources(value: &Value) -> Result<Vec<bloomery_check::HealthSourceCrate>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Nix Rust health source projection is not an object".to_owned())?;
    let mut crates = Vec::with_capacity(object.len());
    for (name, entry) in object {
        let manifest_path = entry
            .get("manifest_path")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("health crate '{name}' has no manifest_path"))?;
        let targets =
            entry
                .get("targets")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("health crate '{name}' has no target list"))?
                .iter()
                .map(|target| {
                    let kind = target.get("kind").and_then(Value::as_str).ok_or_else(|| {
                        format!("health crate '{name}' has a target without kind")
                    })?;
                    let path = target.get("path").and_then(Value::as_str).ok_or_else(|| {
                        format!("health crate '{name}' has a target without path")
                    })?;
                    if Path::new(path).is_absolute() || Path::new(manifest_path).is_absolute() {
                        return Err(format!(
                            "health crate '{name}' contains an absolute source path"
                        ));
                    }
                    Ok(bloomery_check::HealthTarget {
                        kind: kind.to_owned(),
                        path: path.to_owned(),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
        crates.push(bloomery_check::HealthSourceCrate {
            name: entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .to_owned(),
            manifest_path: manifest_path.to_owned(),
            targets,
        });
    }
    crates.sort_by(|left, right| left.manifest_path.cmp(&right.manifest_path));
    Ok(crates)
}

/// Rust health sources from a recorded catalog, otherwise from the flake's
/// `healthSources.<system>` output.
pub fn catalog_health_sources(
    root: &Path,
    backend: &dyn NixBackend,
    system: &str,
    catalog: &SystemCatalog,
) -> Result<Vec<bloomery_check::HealthSourceCrate>, String> {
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
) -> Result<DiscoveredCatalog, String> {
    let mut discovered = DiscoveredCatalog::default();
    for system in systems {
        let catalog = backend.catalog(root, system)?;
        for attribute in &catalog.attributes {
            if attribute == LEGACY_CHECK_ATTRIBUTE {
                discovered.notices.push(legacy_check_notice(system));
                continue;
            }
            discovered.ids.push(nix_check_id(system, attribute));
        }
        discovered.catalogs.insert(system.clone(), catalog);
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
    let safe = bloomery_check_support::details::normalize_display_text(&text);
    let mut expects_log_command = false;
    for line in safe.lines() {
        if line.to_ascii_lowercase().contains("for full logs") {
            if let Some(path) = nix_log_path_from_line(line) {
                return Some(path);
            }
            expects_log_command = true;
            continue;
        }
        if expects_log_command {
            if line.trim().is_empty() {
                continue;
            }
            expects_log_command = false;
            if let Some(path) = nix_log_path_from_line(line) {
                return Some(path);
            }
        }
    }
    None
}

fn nix_log_path_from_line(line: &str) -> Option<String> {
    let (_, command) = line.split_once("nix log")?;
    let command = command.trim_start().trim_start_matches(['\'', '"', '`']);
    let candidate = command
        .split_whitespace()
        .next()?
        .trim_end_matches(['\'', '"', '`', '.', ',', ';', ')', ']']);
    valid_derivation_path(candidate).then(|| candidate.to_owned())
}

/// Segment retained realization output into one failure block per failed
/// derivation so details can be attributed without relying on the localized text.
pub fn segment_failure_blocks(text: &str) -> Vec<FailureBlock> {
    let mut extracted = String::new();
    for line in text.lines() {
        if let Some(payload) = line.strip_prefix("@nix ")
            && let Ok(value) = serde_json::from_str::<Value>(payload)
            && let Some(message) = value.get("msg").and_then(Value::as_str)
        {
            extracted.push_str(message);
            extracted.push('\n');
            continue;
        }
        extracted.push_str(line);
        extracted.push('\n');
    }
    let safe = bloomery_check_support::details::normalize_display_text(&extracted);
    let mut blocks: Vec<FailureBlock> = Vec::new();
    for line in safe.lines() {
        let trimmed = line.trim();
        if let Some(derivation) = parse_cannot_build(trimmed) {
            blocks.push(FailureBlock {
                derivation,
                code: "NixCheckFailed".to_owned(),
                message: String::new(),
                log_hint: None,
                excerpt: Vec::new(),
            });
            continue;
        }
        let Some(block) = blocks.last_mut() else {
            continue;
        };
        if block.message.is_empty()
            && let Some(reason) = trimmed.strip_prefix("Reason:")
        {
            block.message = reason.trim().to_owned();
        } else if block.log_hint.is_none()
            && let Some(path) = nix_log_path_from_line(trimmed)
        {
            block.log_hint = Some(path);
        } else if let Some(excerpt) = trimmed.strip_prefix('>') {
            block.excerpt.push(excerpt.trim().to_owned());
        }
    }
    blocks
}

pub const NIX_DISCOVER_EXPRESSION: &str = include_str!("nix/discover.nix");
pub const NIX_PLAN_EXPRESSION: &str = include_str!("nix/plan.nix");

fn discover_args(system: &str) -> Vec<OsString> {
    let mut args = eval_base_args();
    args.extend([
        OsString::from("--json"),
        OsString::from(format!(".#checks.{system}")),
        OsString::from("--apply"),
        OsString::from(NIX_DISCOVER_EXPRESSION),
    ]);
    args
}

fn health_sources_args(system: &str) -> Vec<OsString> {
    let mut args = eval_base_args();
    args.extend([
        OsString::from("--json"),
        OsString::from(format!(".#healthSources.{system}")),
    ]);
    args
}

fn plan_args(system: &str, attributes: &[String]) -> Vec<OsString> {
    projection_args(system, attributes, EvalBaseline::Discovery)
}

fn projection_args(system: &str, attributes: &[String], baseline: EvalBaseline) -> Vec<OsString> {
    let plan = plan_expression(attributes);
    let (target, expression) = match baseline {
        EvalBaseline::Discovery => (format!(".#checks.{system}"), plan),
        EvalBaseline::Workspace => (
            format!(".#bloomeryCatalog.{system}.evaluation"),
            format!("x: builtins.deepSeq x.baseline (({plan}) x.checks)"),
        ),
    };
    let mut args = eval_base_args();
    args.extend([
        OsString::from("--json"),
        target.into(),
        OsString::from("--apply"),
        expression.into(),
    ]);
    args
}

/// The plan projection applied to the selected attribute names.
pub fn plan_expression(attributes: &[String]) -> String {
    let names = attributes
        .iter()
        .map(|attribute| nix_string_literal(attribute))
        .collect::<Vec<_>>()
        .join(" ");
    format!("checks: ({NIX_PLAN_EXPRESSION}) [{names}] checks")
}

/// `nix derivation show` of one catalog record attribute.
fn record_args(output: &str, system: &str) -> Vec<OsString> {
    vec![
        OsString::from("derivation"),
        OsString::from("show"),
        OsString::from("--no-write-lock-file"),
        OsString::from("--no-update-lock-file"),
        OsString::from(format!(".#{output}.{system}")),
    ]
}

/// Realize a recorded formatter from its derivation without flake evaluation.
fn formatter_build_args(derivation: &str) -> Vec<OsString> {
    vec![
        OsString::from("build"),
        OsString::from("--no-link"),
        OsString::from(format!("{derivation}^out")),
    ]
}

fn metadata_args() -> Vec<OsString> {
    ["derivation", "show"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

fn validity_args() -> Vec<OsString> {
    ["path-info", "--json", "--stdin", "--offline"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

fn format_args() -> Vec<OsString> {
    ["fmt", "--no-write-lock-file", "--no-update-lock-file"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

fn open_private_log(path: &Path) -> io::Result<File> {
    let file = private_open_options()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)?;
    restrict_to_owner(path)?;
    Ok(file)
}

fn join_stdout(
    reader: Option<thread::JoinHandle<(Vec<u8>, io::Result<usize>)>>,
) -> Option<Vec<u8>> {
    reader.and_then(|reader| reader.join().ok().map(|(bytes, _)| bytes))
}

/// Continuously drain a Nix progress pipe into the retained log and parser.
/// The first read, write, or flush failure is returned so retention failures
/// become operational errors; parser errors stay best-effort inside the
/// collector and cannot change the returned result.
fn drain_progress_stderr<R: Read, W: Write>(
    mut pipe: R,
    mut log: W,
    collector: &NixProgressCollector,
) -> io::Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                log.write_all(&buffer[..count])?;
                collector.consume(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    log.flush()
}

fn join_progress_stderr(reader: Option<thread::JoinHandle<io::Result<()>>>) -> io::Result<()> {
    match reader {
        None => Ok(()),
        Some(reader) => reader.join().unwrap_or_else(|_| {
            Err(io::Error::other(
                "Nix stderr reader terminated unexpectedly",
            ))
        }),
    }
}

fn nix_start_error(operation: &str, error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        "Nix execution is selected but the 'nix' CLI is unavailable".to_owned()
    } else {
        format!("unable to start Nix for {operation}: {error}")
    }
}

fn nix_start_error_message(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        "Nix execution is selected but the 'nix' CLI is unavailable".to_owned()
    } else {
        format!("unable to start Nix task: {error}")
    }
}

fn status_text(status: ExitStatus) -> String {
    status
        .code()
        .map(|code| format!("exit code {code}"))
        .unwrap_or_else(|| "termination by signal".to_owned())
}

fn bounded_process_error(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let safe = bloomery_check_support::details::normalize_display_text(&text);
    let lines = safe
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let fatal = lines.iter().enumerate().find_map(|(index, line)| {
        let remainder = line.strip_prefix("error:")?.trim();
        if remainder.is_empty() {
            lines
                .iter()
                .skip(index + 1)
                .copied()
                .find(|line| !is_nix_notice(line))
        } else {
            Some(remainder)
        }
    });
    let cause = fatal.unwrap_or_else(|| {
        lines
            .iter()
            .copied()
            .find(|line| !is_nix_notice(line))
            .unwrap_or("")
    });
    let builder_detail = lines.iter().copied().find_map(|line| {
        let detail = line.strip_prefix("error:").unwrap_or(line).trim();
        let lower = detail.to_ascii_lowercase();
        (lower.contains("builder for ") && lower.contains("failed")).then_some(detail)
    });
    let message = match builder_detail {
        Some(detail) if !cause.contains(detail) => format!("{cause}; {detail}"),
        _ => cause.to_owned(),
    };
    bloomery_check_support::model::truncate_utf8(&message, 512).0
}

fn is_nix_notice(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.starts_with("trace:") || line.starts_with("warning:")
}

#[cfg(test)]
mod tests {
    use super::{
        DiscoveredCatalog, LEGACY_CHECK_ATTRIBUTE, NixBackend, NixCli, NixTaskResult, PlanRequest,
        PlannedSystem, RecordedCatalog, RecordedFormatter, SystemCatalog, TREEFMT_CHECK_ATTRIBUTE,
        batch_build_args, bounded_process_error, discover_catalog, drain_progress_stderr,
        format_args, group_output_paths, missing_flake_attribute, nix_log_store_path,
        nix_string_literal, parse_nix_id, parse_record, parse_recorded_catalog,
        parse_valid_outputs, plan_args, plan_expression, validity_args,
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

        fn catalog(&self, _root: &Path, _system: &str) -> Result<SystemCatalog, String> {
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
        } = discover_catalog(Path::new("."), &["x86_64-linux".to_owned()], &backend)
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
        } = discover_catalog(Path::new("."), &["x86_64-linux".to_owned()], &backend)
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
        let catalog = parse_recorded_catalog(&record).expect("catalog");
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
            parse_valid_outputs(&outputs, response).expect("valid path-info JSON"),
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
        let build = strings(&batch_build_args(&derivations, false, None));
        let fail_fast_build = strings(&batch_build_args(&derivations, true, None));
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
            .catalog(Path::new("."), "x86_64-linux")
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
