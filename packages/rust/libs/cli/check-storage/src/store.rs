use crate::artifact;
pub use crate::artifact::encode as encode_artifact;
use bloomery_check_support::context::CheckError;
use bloomery_check_support::model::{
    CheckRecord, FailureLocation, FailureRecord, Notice, Outcome, RunMode, RunRecord, RunSelection,
    RunStatus,
};
use bloomery_check_support::private_file::{
    create_private_dir, private_open_options, prune_sample_files, restrict_to_owner,
    set_private_directory_permissions, write_private_file,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod cutoff;
mod flakes;

static RUN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

const TEST_TIMINGS_FILE: &str = "test-timings.toml";

pub fn atomic_replace(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or_else(|| "baseline destination has no parent".to_owned())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("unable to create baseline directory: {error}"))?;
    let file_name = destination
        .file_name()
        .ok_or_else(|| "baseline destination has no file name".to_owned())?
        .to_string_lossy();
    let temporary = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut created = false;
    let result = (|| {
        let mut file = options
            .open(&temporary)
            .map_err(|error| format!("unable to create temporary baseline: {error}"))?;
        created = true;
        file.lock().map_err(|error| error.to_string())?;
        file.write_all(bytes)
            .map_err(|error| format!("unable to write temporary baseline: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("unable to sync temporary baseline: {error}"))?;
        fs::rename(&temporary, destination)
            .map_err(|error| format!("unable to atomically replace baseline: {error}"))?;
        // The rename is the commit point. Directory fsync is best-effort so a
        // durability warning cannot turn a successful replacement into a
        // reported failure after the previous baseline has already moved.
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn validate_destination(
    root: &Path,
    baseline: &str,
    report: &Value,
    policy: &Value,
) -> Result<PathBuf, String> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("unable to resolve repository root: {error}"))?;
    let relative = Path::new(baseline);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("baseline destination must stay inside the repository".to_owned());
    }
    let destination = root.join(relative);
    let parent = destination
        .parent()
        .ok_or_else(|| "baseline destination has no parent".to_owned())?;
    let mut current = root.clone();
    for component in parent
        .strip_prefix(&root)
        .map_err(|_| "baseline destination escapes the repository".to_owned())?
        .components()
    {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let resolved = fs::canonicalize(&current).map_err(|error| {
                    format!("unable to resolve baseline parent symlink: {error}")
                })?;
                if !resolved.starts_with(&root) {
                    return Err("baseline parent symlink escapes the repository".to_owned());
                }
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err("baseline parent component is not a directory".to_owned());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("unable to inspect baseline parent: {error}")),
        }
    }
    if let Ok(metadata) = fs::symlink_metadata(&destination)
        && (metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err("baseline destination must be a regular repository file".to_owned());
    }
    let mut protected = BTreeSet::from([
        root.join(".bloomery/config.toml"),
        root.join("Cargo.lock"),
        root.join("flake.lock"),
        root.join(".bloomery/specs"),
    ]);
    if let Some(manifest) = policy
        .pointer("/selection/manifest")
        .and_then(Value::as_str)
    {
        protected.insert(root.join(manifest));
    }
    if let Some(crate_records) = report.get("crates").and_then(Value::as_array) {
        for crate_record in crate_records {
            if let Some(manifest) = crate_record.get("manifest_path").and_then(Value::as_str) {
                protected.insert(root.join(manifest));
            }
            if let Some(sources) = crate_record.get("sources").and_then(Value::as_array) {
                for source in sources.iter().filter_map(Value::as_str) {
                    protected.insert(root.join(source));
                }
            }
        }
    }
    if protected
        .iter()
        .any(|path| destination.starts_with(path) || path.starts_with(&destination))
    {
        return Err("baseline destination overlaps a manifest, source, configuration, lockfile, or specification".to_owned());
    }
    Ok(destination)
}

pub fn write_artifact(path: &Path, summary: &Value) -> Result<(), String> {
    let bytes = artifact::encode(summary.clone()).map_err(|e| e.to_string())?;
    atomic_replace(path, &bytes)
}

pub fn read_summary(path: &Path) -> Result<Option<Value>, String> {
    super::decisions::require_migrated(path)?;
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    super::decisions::parse(&bytes).map(Some)
}

#[derive(Clone, Default, PartialEq)]
pub struct DurationBaseline {
    pub accepted: BTreeMap<String, u64>,
}

pub fn read_duration_baseline(path: &Path) -> Result<DurationBaseline, String> {
    let Some(mut value) = read_summary(path)? else {
        return Ok(DurationBaseline::default());
    };
    value = super::decisions::duration(&value)?;
    if value["schema_version"] != 1 {
        return Err("unsupported test duration summary version".into());
    }
    let entries = value
        .get_mut("accepted_ms")
        .ok_or("missing accepted_ms in duration summary")?;
    let accepted: BTreeMap<String, u64> =
        serde_json::from_value(entries.take()).map_err(|e| e.to_string())?;
    Ok(DurationBaseline { accepted })
}

pub fn read_evaluation(directory: &Path) -> Result<Option<Value>, CheckError> {
    match artifact::read(&directory.join("evaluation.toml")) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CheckError::retrieval(format!(
            "unable to read evaluation costs: {error}"
        ))),
    }
}

fn coverage(rows: &[&Value]) -> Vec<String> {
    let mut names = rows
        .iter()
        .map(|r| {
            format!(
                "{} {} {} {}",
                r["kind"], r["binary"], r["test"], r["status"]
            )
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

pub fn matching_replay(group: &[&Value], replay: &[&Value]) -> bool {
    coverage(group) == coverage(replay)
        && replay.iter().all(|row| {
            row["duration_ms"].is_number()
                && (row["test"].is_string() || row["cpu_time_ms"].is_u64())
        })
}

pub fn replay_rows(group: &[&Value], samples: &[Value]) -> Result<Vec<Value>, String> {
    let aliases = group
        .iter()
        .map(|r| r["check"].as_str().ok_or("missing replay alias"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut replay = Vec::new();
    for alias in aliases {
        for mut row in samples.iter().cloned() {
            row["check"] = serde_json::json!(alias);
            row["attempt"] = serde_json::json!(2);
            replay.push(row);
        }
    }
    Ok(replay)
}

pub fn test_timing_row(
    check: &str,
    timing: &bloomery_check_support::progress::TestTiming,
) -> Value {
    let mut row = serde_json::json!({
        "check": check, "kind": timing.kind, "status": timing.status,
        "duration_ms": timing.duration_ms,
    });
    if let Some(cpu) = timing.cpu_time_ms {
        row["plain_runner"] = serde_json::json!(timing.plain_runner);
        row["cpu_time_ms"] = serde_json::json!(cpu);
    }
    let source = match timing.kind.as_str() {
        "playwright" => {
            row["tags"] = serde_json::json!(timing.tags);
            "file"
        }
        "playwright-suite" => "suite",
        _ => "binary",
    };
    row[source] = Value::String(timing.source.clone());
    if let Some(test) = &timing.test {
        row["test"] = Value::String(test.clone());
    }
    row
}

pub fn read_test_timings(directory: &Path) -> Result<Vec<Value>, CheckError> {
    match artifact::rows(&directory.join(TEST_TIMINGS_FILE)) {
        Ok(rows) => Ok(rows),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(CheckError::retrieval(format!(
            "unable to read test timings: {error}"
        ))),
    }
}

/// File name of the complete health measurement retained in a run directory.
const HEALTH_REPORT_FILE: &str = "health-report.toml";

#[derive(Debug, Clone)]
pub struct RunStore {
    root: PathBuf,
    namespace: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RunAllocation {
    pub start: std::time::Instant,
    pub id: String,
    pub directory: PathBuf,
    logs: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMetadata {
    pub revision: Option<String>,
    pub dirty: Option<bool>,
}

fn cache_directory(path: &Path) -> Result<(), String> {
    create_private_dir(path).map_err(|e| format!("cannot create cache {}: {e}", path.display()))
}

const DAY: u64 = 86400;
pub(crate) const SAMPLE_RETENTION: Duration = Duration::from_secs(30 * DAY);

fn since_epoch(time: SystemTime) -> Duration {
    time.duration_since(UNIX_EPOCH).unwrap_or_default()
}

// Reuse a complete sweep only while the directory generation is unchanged.
// A read can refresh a file's mtime, which only moves its deadline later.
fn expire_evaluation_samples(directory: &Path, now: SystemTime) -> io::Result<bool> {
    let marker = directory.with_extension("expiry.toml");
    let modified = fs::metadata(directory)?.modified()?;
    let generation = since_epoch(modified).as_nanos().to_string();
    let current = since_epoch(now).as_secs();
    if fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() <= 512)
        && let Ok(hint) = artifact::read(&marker)
        && hint["generation"] == generation
        && let (Some(start), Some(end)) = (hint["start"].as_u64(), hint["end"].as_u64())
        && start <= current
        && current < end
        && end - start <= DAY
    {
        return Ok(false);
    }
    if let Some(deadline) = prune_sample_files(directory, now, SAMPLE_RETENTION)?
        && fs::metadata(directory)?.modified()? == modified
    {
        let end = since_epoch(deadline)
            .as_secs()
            .min(current.saturating_add(DAY));
        let _ = write_artifact(
            &marker,
            &json!({"generation":generation,"start":current,"end":end}),
        );
    }
    Ok(true)
}

impl RunStore {
    pub fn open(root: &Path, cache_base: Option<&Path>) -> Result<Self, String> {
        let root = fs::canonicalize(root)
            .map_err(|error| format!("unable to resolve workspace root: {error}"))?;
        let cache_base = match cache_base {
            Some(path) => path.to_path_buf(),
            None => user_cache_directory()?,
        };
        let namespace = cache_base
            .join("bloomery")
            .join("check")
            .join(workspace_key(&root));
        cache_directory(&namespace)?;
        cache_directory(&namespace.join("runs"))?;
        Ok(Self { root, namespace })
    }

    pub fn evaluation_cache(&self) -> Result<PathBuf, String> {
        let path = self.namespace.parent().unwrap().join("evaluation/v1");
        cache_directory(&path)?;
        match fs::remove_file(self.namespace.join("runs/evaluation-cache.json")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        expire_evaluation_samples(&path, SystemTime::now())
            .map_err(|e| format!("cannot prune evaluation cache: {e}"))?;
        Ok(path)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn allocate(&self) -> Result<RunAllocation, String> {
        let runs = self.namespace.join("runs");
        for _ in 0..100 {
            let id = new_run_id();
            let directory = runs.join(&id);
            match fs::create_dir(&directory) {
                Ok(()) => {
                    set_private_directory_permissions(&directory).map_err(|error| {
                        format!(
                            "unable to secure run directory {}: {error}",
                            directory.display()
                        )
                    })?;
                    let logs = directory.join("logs");
                    cache_directory(&logs)?;
                    return Ok(RunAllocation {
                        start: std::time::Instant::now(),
                        id,
                        directory,
                        logs,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("unable to allocate a check run: {error}"));
                }
            }
        }
        Err("unable to allocate a unique check run ID".to_owned())
    }

    pub fn finalize(&self, allocation: &RunAllocation, record: &RunRecord) -> Result<(), String> {
        if allocation.id != record.id || record.root != self.root.to_string_lossy() {
            return Err("run manifest identity does not match its cache allocation".to_owned());
        }
        let manifest = allocation.directory.join("manifest.toml");
        if manifest.exists() {
            return Err("completed run manifests are immutable".to_owned());
        }

        let temporary = allocation.directory.join("manifest.toml.tmp");
        let bytes = artifact::encode(record_to_value(record))
            .map_err(|error| format!("unable to serialize run manifest: {error}"))?;
        write_private_file(&temporary, &bytes)
            .map_err(|error| format!("unable to write run manifest: {error}"))?;
        fs::rename(&temporary, &manifest)
            .map_err(|error| format!("unable to publish completed run manifest: {error}"))?;
        File::open(&allocation.directory)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| format!("unable to sync completed run manifest: {error}"))?;
        Ok(())
    }

    pub fn load(&self, id: &str) -> Result<(RunRecord, PathBuf), String> {
        if !valid_run_id(id) {
            return Err(format!("invalid retained run ID '{id}'"));
        }
        let directory = self.namespace.join("runs").join(id);
        let manifest = artifact::existing(directory.join("manifest.toml"));
        let record = read_manifest(&manifest)?;
        self.validate_record(&record, id)?;
        Ok((record, directory))
    }

    /// Load the run named by `id`, or the latest completed run when absent.
    pub fn load_or_latest(&self, id: Option<&str>) -> Result<(RunRecord, PathBuf), String> {
        match id {
            Some(id) => self.load(id),
            None => self.latest(),
        }
    }

    pub fn latest(&self) -> Result<(RunRecord, PathBuf), String> {
        let runs = self.namespace.join("runs");
        let entries = fs::read_dir(&runs)
            .map_err(|error| format!("unable to read retained check runs: {error}"))?;
        let mut completed = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("unable to read retained run entry: {error}"))?;
            if !entry
                .file_type()
                .map_err(|error| format!("unable to inspect retained run entry: {error}"))?
                .is_dir()
            {
                continue;
            }
            let directory = entry.path();
            let manifest = artifact::existing(directory.join("manifest.toml"));
            if !manifest.exists() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            let record = read_manifest(&manifest)?;
            self.validate_record(&record, &id)?;
            completed.push((record, directory));
        }
        completed.sort_by(|(left, _), (right, _)| {
            left.completed_at
                .cmp(&right.completed_at)
                .then(left.id.cmp(&right.id))
        });
        completed
            .pop()
            .ok_or_else(|| "no completed check run is retained for this workspace".to_owned())
    }

    fn validate_record(&self, record: &RunRecord, expected_id: &str) -> Result<(), String> {
        if record.id != expected_id {
            return Err("retained run manifest ID does not match its directory".to_owned());
        }
        if record.root != self.root.to_string_lossy() {
            return Err("retained run belongs to a different workspace".to_owned());
        }
        Ok(())
    }
}

impl RunAllocation {
    pub fn prepare_log(&self, name: &str) -> Result<PathBuf, String> {
        if !valid_log_name(name) {
            return Err("invalid retained log name".to_owned());
        }
        let path = self.logs.join(name);
        let file = private_open_options()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&path)
            .map_err(|error| format!("unable to create task log: {error}"))?;
        restrict_to_owner(&path)
            .map_err(|error| format!("unable to secure task log {}: {error}", path.display()))?;
        drop(file);
        Ok(path)
    }

    pub fn retain_test_timings(&self, rows: &[Value]) -> io::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let temporary = self.directory.join("test-timings.toml.tmp");
        write_private_file(&temporary, &artifact::encode(Value::Array(rows.to_vec()))?)?;
        fs::rename(temporary, self.directory.join(TEST_TIMINGS_FILE))
    }

    /// Retain the complete health measurement before the immutable run
    /// manifest is published. The run directory is private and never reused.
    pub fn retain_health_report(&self, bytes: &[u8]) -> Result<(), String> {
        let path = self.directory.join(HEALTH_REPORT_FILE);
        if path.exists() {
            return Err("health report artifact already exists for this run".to_owned());
        }
        let temporary = self.directory.join(format!("{HEALTH_REPORT_FILE}.tmp"));
        write_private_file(&temporary, bytes)
            .map_err(|error| format!("unable to write retained health report: {error}"))?;
        fs::rename(&temporary, &path)
            .map_err(|error| format!("unable to publish retained health report: {error}"))?;
        File::open(&self.directory)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| format!("unable to sync retained health report: {error}"))
    }
}

/// Freeze a derivation's normalized records on first retrieval. The OS lock is
/// shared by concurrent processes and released automatically if one exits.
/// Aliased failures reference one snapshot without modifying the run manifest.
pub fn retain_derivation_records(
    run_directory: &Path,
    store_path: &str,
    resolve: impl FnOnce() -> Vec<String>,
) -> Result<Vec<String>, String> {
    let directory = run_directory.join("derivation-logs");
    create_private_dir(&directory)
        .map_err(|error| format!("unable to create derivation log cache: {error}"))?;
    let key = cache_key(store_path.as_bytes());
    let lock_path = directory.join(format!("{key}.lock"));
    let lock = private_open_options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| format!("unable to open derivation log cache lock: {error}"))?;
    restrict_to_owner(&lock_path)
        .map_err(|error| format!("unable to secure derivation log cache lock: {error}"))?;
    lock.lock()
        .map_err(|error| format!("unable to lock derivation log cache: {error}"))?;

    let snapshot = directory.join(format!("{key}.toml"));
    match artifact::read(&snapshot) {
        Ok(value) => serde_json::from_value(value)
            .map_err(|error| format!("retained derivation log snapshot is invalid: {error}")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let records = resolve();
            let bytes = artifact::encode(json!(records))
                .map_err(|error| format!("unable to serialize derivation log snapshot: {error}"))?;
            let temporary = directory.join(format!("{key}.toml.tmp"));
            write_private_file(&temporary, &bytes)
                .map_err(|error| format!("unable to retain derivation log snapshot: {error}"))?;
            fs::rename(&temporary, &snapshot)
                .map_err(|error| format!("unable to publish derivation log snapshot: {error}"))?;
            File::open(&directory)
                .and_then(|file| file.sync_all())
                .map_err(|error| format!("unable to sync derivation log snapshot: {error}"))?;
            Ok(records)
        }
        Err(error) => Err(format!("unable to read derivation log snapshot: {error}")),
    }
}

/// Read the health measurement retained in `run_directory`.
pub fn read_retained_health_report(run_directory: &Path) -> Result<Value, String> {
    artifact::read(&run_directory.join(HEALTH_REPORT_FILE))
        .map_err(|error| format!("no complete health report is retained for this run: {error}"))
}

/// Open the workspace run store and load the named or latest run.
///
/// Opening failures are operational errors; a missing or unreadable run is a
/// retrieval error.
pub fn load_run(
    root: &Path,
    cache_base: Option<&Path>,
    run: Option<&str>,
) -> Result<(RunRecord, PathBuf), CheckError> {
    let store = RunStore::open(root, cache_base).map_err(CheckError::operational)?;
    store.load_or_latest(run).map_err(CheckError::retrieval)
}

pub fn source_metadata(root: &Path) -> SourceMetadata {
    source_metadata_from_git(root).unwrap_or(SourceMetadata {
        revision: None,
        dirty: None,
    })
}

fn source_metadata_from_git(root: &Path) -> Option<SourceMetadata> {
    source_metadata_from_git_with(root, OsStr::new("git"))
}

fn source_metadata_from_git_with(root: &Path, executable: &OsStr) -> Option<SourceMetadata> {
    let revision = Command::new(executable)
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|revision| !revision.is_empty())?;
    let dirty = Command::new(executable)
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| !output.stdout.is_empty());
    Some(SourceMetadata {
        revision: Some(revision),
        dirty,
    })
}

pub fn resolve_log_path(run_directory: &Path, reference: &str) -> Result<PathBuf, String> {
    let name = reference
        .strip_prefix("logs/")
        .ok_or_else(|| "retained log reference is invalid".to_owned())?;
    if !valid_log_name(name) {
        return Err("retained log reference is invalid".to_owned());
    }
    Ok(run_directory.join("logs").join(name))
}

pub fn user_cache_directory() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("XDG_CACHE_HOME") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Ok(path);
        }
    }

    #[cfg(target_os = "macos")]
    let suffix = "Library/Caches";
    #[cfg(not(target_os = "macos"))]
    let suffix = ".cache";

    if let Some(home) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(home).join(suffix));
    }
    #[cfg(windows)]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        return Ok(PathBuf::from(local_app_data));
    }
    Err("unable to determine the user's cache directory".to_owned())
}

fn new_run_id() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = RUN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("r{:x}-{:x}-{:x}", std::process::id(), timestamp, sequence)
}

fn valid_run_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_log_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !name.starts_with('.')
}

fn workspace_key(root: &Path) -> String {
    cache_key(root.to_string_lossy().as_bytes())
}

fn cache_key(bytes: &[u8]) -> String {
    let first = stable_hash(bytes, 0xcbf29ce484222325);
    let second = stable_hash(bytes, 0x84222325cbf29ce4);
    format!("{first:016x}{second:016x}")
}

fn stable_hash(bytes: &[u8], seed: u64) -> u64 {
    bytes.iter().fold(seed, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

fn record_to_value(record: &RunRecord) -> Value {
    let outcomes = record
        .outcomes
        .iter()
        .map(|outcome| {
            let mut value = json!({
                "check": outcome.id,
                "outcome": outcome.outcome.as_str(),
                "logs": outcome.logs,
            });
            if outcome.outcome == Outcome::CachedByOutput {
                value["outcome"] = json!("passed");
                value["cached_by_output"] = json!(true);
            }
            value["built"] = Value::Bool(outcome.timing.is_some());
            if let Some(timing) = &outcome.timing {
                value["derivation"] = json!(timing.derivation);
                value["build_outcome"] = json!(timing.build_outcome.as_str());
                value["started_ms"] = json!(timing.started_ms);
                value["duration_ms"] = json!(timing.duration_ms);
            }
            if let Some(cause) = &outcome.blocked_by {
                value["blocked_by"] = Value::String(cause.clone());
            }
            value
        })
        .collect::<Vec<_>>();
    let failures = record
        .failures
        .iter()
        .map(|failure| {
            let mut value = json!({
                "id": failure.id,
                "check": failure.check,
                "code": failure.code,
                "message": failure.message,
                "notes": failure.notes,
                "focus_tail": failure.focus_tail,
            });
            if let Some(subject) = &failure.subject {
                value["subject"] = Value::String(subject.clone());
            }
            if let Some(location) = &failure.location {
                value["location"] = json!({
                    "path": location.path,
                    "line": location.line,
                    "column": location.column,
                });
            }
            if let Some(log) = &failure.log {
                value["log"] = Value::String(log.clone());
            }
            if let Some(nix_log) = &failure.nix_log {
                value["nix_log"] = Value::String(nix_log.clone());
            }
            value
        })
        .collect::<Vec<_>>();
    let notices = record
        .notices
        .iter()
        .map(|notice| json!({"code": notice.code, "message": notice.message}))
        .collect::<Vec<_>>();

    json!({
        "version": 1,
        "id": record.id,
        "root": record.root,
        "started_at": record.started_at,
        "total_ms": record.total_ms,
        "wait_ms": record.wait_ms,
        "completed_at": record.completed_at,
        "source": {
            "revision": record.source_revision,
            "dirty": record.source_dirty,
        },
        "status": record.status.as_str(),
        "mode": record.mode.as_str(),
        "health_baseline": {
            "path": record.health_baseline_path,
            "refreshed": record.health_baseline_refreshed,
        },
        "selection": {
            "selectors": record.selection.selectors,
            "systems": record.selection.systems,
            "selected_checks": record.selection.selected_checks,
            "partial": record.selection.partial,
        },
        "outcomes": outcomes,
        "failures": failures,
        "notices": notices,
    })
}

fn read_manifest(path: &Path) -> Result<RunRecord, String> {
    let value = artifact::read(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("retained check run is unavailable: {}", path.display())
        } else {
            format!("unable to read retained check run: {error}")
        }
    })?;
    record_from_value(&value)
}

fn record_from_value(value: &Value) -> Result<RunRecord, String> {
    if number(value, "version")? != 1 {
        return Err("unsupported retained check manifest version".to_owned());
    }
    let selection = value
        .get("selection")
        .and_then(Value::as_object)
        .ok_or_else(|| "retained check manifest has no selection".to_owned())?;
    let source = match value.get("source") {
        None | Some(Value::Null) => None,
        Some(Value::Object(source)) => Some(source),
        _ => return Err("retained check manifest has invalid source metadata".to_owned()),
    };
    let mode = match value.get("mode").and_then(Value::as_str) {
        Some(value) => RunMode::parse(value)
            .ok_or_else(|| "retained check manifest has an invalid mode".to_owned())?,
        None => RunMode::Write,
    };
    let health_baseline = value.get("health_baseline");
    let health_baseline_path = health_baseline
        .and_then(|value| value.get("path"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let health_baseline_refreshed = health_baseline
        .and_then(|value| value.get("refreshed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let outcomes = value
        .get("outcomes")
        .and_then(Value::as_array)
        .ok_or_else(|| "retained check manifest has no outcomes".to_owned())?
        .iter()
        .map(|entry| {
            let outcome = Outcome::parse(required_string(entry, "outcome")?.as_str())
                .ok_or_else(|| "retained check manifest has an invalid outcome".to_owned())?;
            let outcome = if outcome == Outcome::Passed && entry["cached_by_output"] == true {
                Outcome::CachedByOutput
            } else {
                outcome
            };
            Ok(CheckRecord {
                timing: match entry.get("built") {
                    Some(Value::Bool(true)) => Some(bloomery_check_support::model::BuildTiming {
                        derivation: optional_string(entry, "derivation")?,
                        build_outcome: match optional_string(entry, "build_outcome")? {
                            Some(raw) => Outcome::parse(&raw).ok_or_else(|| {
                                "retained check manifest has an invalid build outcome".to_owned()
                            })?,
                            None => outcome,
                        },
                        started_ms: number(entry, "started_ms")?,
                        duration_ms: number(entry, "duration_ms")?,
                    }),
                    None | Some(Value::Bool(false)) => None,
                    _ => return Err("invalid retained build flag".to_owned()),
                },
                id: required_string(entry, "check")?,
                outcome,
                blocked_by: optional_string(entry, "blocked_by")?,
                logs: string_array(entry, "logs")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let failures = value
        .get("failures")
        .and_then(Value::as_array)
        .ok_or_else(|| "retained check manifest has no failures".to_owned())?
        .iter()
        .map(|entry| {
            let location = match entry.get("location") {
                Some(Value::Object(location)) => Some(FailureLocation {
                    path: required_string(entry.get("location").unwrap(), "path")?,
                    line: optional_number(location.get("line"))?,
                    column: optional_number(location.get("column"))?,
                }),
                Some(Value::Null) | None => None,
                _ => return Err("retained failure has an invalid location".to_owned()),
            };
            Ok(FailureRecord {
                id: required_string(entry, "id")?,
                check: required_string(entry, "check")?,
                code: required_string(entry, "code")?,
                subject: optional_string(entry, "subject")?,
                location,
                message: required_string(entry, "message")?,
                notes: string_array(entry, "notes")?,
                log: optional_string(entry, "log")?,
                nix_log: optional_string(entry, "nix_log")?,
                focus_tail: entry
                    .get("focus_tail")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let notices = value
        .get("notices")
        .and_then(Value::as_array)
        .ok_or_else(|| "retained check manifest has no notices".to_owned())?
        .iter()
        .map(|entry| {
            Ok(Notice {
                code: required_string(entry, "code")?,
                message: required_string(entry, "message")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(RunRecord {
        id: required_string(value, "id")?,
        root: required_string(value, "root")?,
        started_at: number(value, "started_at")?,
        wait_ms: match value.get("wait_ms") {
            None | Some(Value::Null) => Default::default(),
            Some(waits) => serde_json::from_value(waits.clone()).map_err(|e| e.to_string())?,
        },
        total_ms: if value.get("total_ms").is_some() {
            number(value, "total_ms")?
        } else {
            number(value, "completed_at")?.saturating_sub(number(value, "started_at")?)
        },
        completed_at: number(value, "completed_at")?,
        source_revision: source
            .map(|source| optional_string_object(source, "revision"))
            .transpose()?
            .flatten(),
        source_dirty: source
            .map(|source| optional_bool_object(source, "dirty"))
            .transpose()?
            .flatten(),
        status: RunStatus::parse(required_string(value, "status")?.as_str())
            .ok_or_else(|| "retained check manifest has an invalid status".to_owned())?,
        mode,
        health_baseline_path,
        health_baseline_refreshed,
        selection: RunSelection {
            selectors: string_array_object(selection, "selectors")?,
            systems: string_array_object(selection, "systems")?,
            selected_checks: string_array_object(selection, "selected_checks")?,
            partial: selection
                .get("partial")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        outcomes,
        failures,
        notices,
    })
}

fn required_string(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("retained check manifest field '{key}' is missing or invalid"))
}

fn optional_string_object(value: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        _ => Err(format!("retained source metadata field '{key}' is invalid")),
    }
}

fn optional_bool_object(value: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        _ => Err(format!("retained source metadata field '{key}' is invalid")),
    }
}

fn optional_string(value: &Value, key: &str) -> Result<Option<String>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        _ => Err(format!("retained check manifest field '{key}' is invalid")),
    }
}

fn number(value: &Value, key: &str) -> Result<u64, String> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("retained check manifest field '{key}' is missing or invalid"))
}

fn optional_number(value: Option<&Value>) -> Result<Option<usize>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|number| usize::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| "retained check location has an invalid number".to_owned()),
    }
}

fn string_array(value: &Value, key: &str) -> Result<Vec<String>, String> {
    let array = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("retained check manifest field '{key}' is missing or invalid"))?;
    array
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("retained check manifest field '{key}' is invalid"))
        })
        .collect()
}

fn string_array_object(value: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    let array = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("retained check selection field '{key}' is missing or invalid"))?;
    array
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("retained check selection field '{key}' is invalid"))
        })
        .collect()
}

pub fn timestamp_millis() -> u64 {
    since_epoch(SystemTime::now())
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::{RunStore, source_metadata_from_git_with, timestamp_millis};
    use bloomery_check_support::model::{
        CheckRecord, FailureRecord, Outcome, RunMode, RunRecord, RunSelection, RunStatus,
    };
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static FIXTURE: AtomicU64 = AtomicU64::new(0);

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-012"))]
    fn cutoff_prunes_old_keys() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        store
            .record_cutoff(&(0..4096).map(|i| format!("{i:064x}")).collect())
            .unwrap();
        store.record_cutoff(&["f".repeat(64)].into()).unwrap();
        let keys = store.cutoff_keys().unwrap();
        assert_eq!(keys.len(), 4096);
        assert_eq!(keys[0], format!("{:064x}", 1));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-013"))]
    fn cutoff_only_touches_the_user_cache() {
        let (root, cache) = paths();
        let config = root.join(".bloomery/config.toml");
        fs::create_dir(root.join(".bloomery")).unwrap();
        fs::write(&config, "version = 4").unwrap();
        let snapshot = || {
            let mut files = std::collections::BTreeMap::new();
            for dir in [root.clone(), root.join(".bloomery")] {
                files.insert(
                    dir.clone(),
                    (dir.metadata().unwrap().modified().unwrap(), vec![]),
                );
                for path in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                    if !path.is_dir() {
                        files.insert(
                            path.clone(),
                            (
                                path.metadata().unwrap().modified().unwrap(),
                                fs::read(path).unwrap(),
                            ),
                        );
                    }
                }
            }
            files
        };
        let before = snapshot();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let file = cache
            .join("bloomery/check")
            .join(super::workspace_key(&root.canonicalize().unwrap()))
            .join("cutoff-v1");
        assert!(store.cutoff_keys().unwrap().is_empty());
        assert!(!file.exists());
        assert_eq!(snapshot(), before);
        let key = "a".repeat(64);
        store.record_cutoff(&[key.clone()].into()).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), key);
        assert_eq!(snapshot(), before);
        assert_eq!(store.cutoff_keys().unwrap(), [key]);
        assert_eq!(snapshot(), before);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-015"))]
    fn concurrent_cutoff_writers_merge_records() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for i in 0..8 {
                let key = format!("{i:064x}");
                let (store, barrier) = (&store, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    store.record_cutoff(&[key].into()).unwrap();
                });
            }
        });
        let mut keys = store.cutoff_keys().unwrap();
        keys.sort();
        assert_eq!(
            keys,
            (0..8).map(|i| format!("{i:064x}")).collect::<Vec<_>>()
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-020"))]
    fn cutoff_manifest_preserves_pass_for_legacy_readers() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let mut run = sample_record(&store, "r1".into());
        run.outcomes[0].outcome = Outcome::CachedByOutput;
        let mut doc = super::record_to_value(&run);
        assert_eq!(doc["outcomes"][0]["outcome"], "passed");
        assert_eq!(super::record_from_value(&doc).unwrap(), run);
        doc["outcomes"][0]
            .as_object_mut()
            .unwrap()
            .remove("cached_by_output");
        assert_eq!(
            super::record_from_value(&doc).unwrap().outcomes[0].outcome,
            Outcome::Passed
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    fn paths() -> (PathBuf, PathBuf) {
        let id = FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bloomery-check-store-root-{}-{id}",
            std::process::id()
        ));
        let cache = std::env::temp_dir().join(format!(
            "bloomery-check-store-cache-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("workspace root");
        (root, cache)
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-049"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-033"))]
    fn completed_sweeps_skip_enumeration_only_until_the_first_deadline() {
        use std::time::{Duration, SystemTime};
        let (root, cache) = paths();
        let directory = cache.join("v1");
        fs::create_dir_all(&directory).unwrap();
        let day = Duration::from_secs(86400);
        let now = SystemTime::now();
        let old = directory.join("older.json");
        let fresh = directory.join("fresh.toml");
        fs::File::create(&old)
            .unwrap()
            .set_modified(now - day * 30 + Duration::from_secs(20))
            .unwrap();
        fs::File::create(&fresh).unwrap();
        let sweep = |at| super::expire_evaluation_samples(&directory, at).unwrap();
        assert!(sweep(now));
        assert!(!sweep(now + Duration::from_secs(10)));
        assert!(old.exists());
        let later = now + Duration::from_secs(21);
        assert!(sweep(later));
        assert!(!old.exists());
        assert!(fresh.exists());
        // The directory changed when the old file expired.
        assert!(sweep(later));
        assert!(!sweep(later + Duration::from_secs(1)));
        assert!(sweep(later + day));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-050"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-037"))]
    fn expiry_rechecks_changes_clock_rollback_bad_hints_and_active_writers() {
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        let (root, cache) = paths();
        let directory = cache.join("v1");
        fs::create_dir_all(&directory).unwrap();
        let marker = cache.join("v1.expiry.toml");
        let now = SystemTime::now();
        let sweep = |at| super::expire_evaluation_samples(&directory, at).unwrap();
        fs::File::create(directory.join("fresh.toml")).unwrap();
        assert!(sweep(now));
        assert!(!sweep(now));
        assert!(sweep(now - Duration::from_secs(60)));
        fs::write(&marker, "broken").unwrap();
        assert!(sweep(now));
        assert!(!sweep(now));
        let temporary = directory.join(".sample.tmp");
        let writer = fs::File::create(&temporary).unwrap();
        writer.lock().unwrap();
        writer.set_modified(UNIX_EPOCH).unwrap();
        // Exercise a different generation even on coarse timestamp filesystems.
        fs::File::open(&directory)
            .unwrap()
            .set_modified(now - Duration::from_secs(1))
            .unwrap();
        assert!(sweep(now));
        assert!(temporary.exists());
        drop(writer);
        assert!(sweep(now));
        assert!(!temporary.exists());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-037"))]
    fn expiry_skips_locked_and_recent_sample_writes() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let directory = store.evaluation_cache().unwrap();
        let stale = directory.join(".sample.json.1.tmp");
        let active = fs::File::create(&stale).unwrap();
        active.lock().unwrap();
        active.set_modified(std::time::UNIX_EPOCH).unwrap();
        let fresh = directory.join(".sample.json.2.tmp");
        fs::File::create(&fresh).unwrap();
        store.evaluation_cache().unwrap();
        assert!(stale.exists());
        active.unlock().unwrap();
        drop(active);
        store.evaluation_cache().unwrap();
        assert!(!stale.exists());
        assert!(fresh.exists());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-051"))]
    fn a_backdated_sample_is_a_miss_even_after_a_complete_sweep() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let directory = store.evaluation_cache().unwrap();
        let samples = crate::decisions::EvaluationCache {
            directory: &directory,
            force: false,
        };
        samples.publish("key", Default::default()).unwrap();
        let now = std::time::SystemTime::now();
        assert!(super::expire_evaluation_samples(&directory, now).unwrap());
        let file = fs::File::open(directory.join("key.toml")).unwrap();
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
        assert!(!super::expire_evaluation_samples(&directory, now).unwrap());
        assert!(samples.read("key").unwrap().is_none());
        assert_eq!(
            file.metadata().unwrap().modified().unwrap(),
            std::time::UNIX_EPOCH
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-033"))]
    fn old_unused_evaluation_samples_expire() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let directory = store.evaluation_cache().unwrap();
        let samples = crate::decisions::EvaluationCache {
            directory: &directory,
            force: false,
        };
        let day = std::time::Duration::from_secs(86400);
        let old = std::time::SystemTime::now() - day * 29;
        for (key, time) in [("unused", std::time::UNIX_EPOCH), ("recent", old)] {
            samples.publish(key, Default::default()).unwrap();
            fs::File::open(directory.join(format!("{key}.toml")))
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        samples.read("recent").unwrap().unwrap();
        store.evaluation_cache().unwrap();
        assert!(!directory.join("unused.toml").exists());
        let refreshed = fs::metadata(directory.join("recent.toml"))
            .unwrap()
            .modified()
            .unwrap();
        assert!(refreshed > old + day);
        assert!(samples.read("unused").unwrap().is_none());
        assert!(samples.read("recent").unwrap().is_some());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-002"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-001"))]
    fn manifest_round_trips_builds_and_accepts_legacy_runs() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let mut run = sample_record(&store, "r1".to_owned());
        run.completed_at = run.started_at + 120;
        run.outcomes.push(CheckRecord {
            id: "nix:built".to_owned(),
            timing: Some(bloomery_check_support::model::BuildTiming {
                build_outcome: Outcome::Passed,
                derivation: Some("/nix/store/example.drv".into()),
                started_ms: 3,
                duration_ms: 42,
            }),
            ..run.outcomes[0].clone()
        });
        let mut doc = super::record_to_value(&run);
        assert_eq!(doc["outcomes"][0]["built"], false);
        assert!(doc["outcomes"][0].get("duration_ms").is_none());
        assert_eq!(doc["outcomes"][1]["built"], true);
        assert_eq!(super::record_from_value(&doc).unwrap(), run);
        doc["outcomes"][1]
            .as_object_mut()
            .unwrap()
            .remove("derivation");
        assert!(
            super::record_from_value(&doc).unwrap().outcomes[1]
                .timing
                .as_ref()
                .unwrap()
                .derivation
                .is_none()
        );
        doc.as_object_mut().unwrap().remove("total_ms");
        doc["outcomes"][0].as_object_mut().unwrap().remove("built");
        assert_eq!(super::record_from_value(&doc).unwrap().total_ms, 120);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    fn sample_record(store: &RunStore, id: String) -> RunRecord {
        RunRecord {
            id,
            root: store.root().to_string_lossy().into_owned(),
            started_at: timestamp_millis(),
            total_ms: 100,
            wait_ms: Default::default(),
            completed_at: timestamp_millis(),
            source_revision: None,
            source_dirty: None,
            status: RunStatus::Failed,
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
                outcome: Outcome::Failed,
                blocked_by: None,
                logs: Vec::new(),
            }],
            failures: vec![FailureRecord {
                id: "f1".to_owned(),
                check: "static:structure".to_owned(),
                code: "MissingDocument".to_owned(),
                subject: Some("REQ-001".to_owned()),
                location: None,
                message: "full diagnostic message".to_owned(),
                notes: vec!["complete note".to_owned()],
                log: None,
                nix_log: None,
                focus_tail: false,
            }],
            notices: Vec::new(),
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-001"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-002"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-003"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-021"))]
    fn cache_runs_are_isolated_unique_and_atomically_finalized() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).expect("run store");
        let first = store.allocate().expect("first run");
        let second = store.allocate().expect("second run");
        assert_ne!(first.id, second.id);
        assert!(first.directory.starts_with(&cache));

        let mut record = sample_record(&store, first.id.clone());
        record.mode = RunMode::NoWrite;
        record.health_baseline_path = Some(".bloomery/code-health-summary.toml".to_owned());
        record.health_baseline_refreshed = true;
        store.finalize(&first, &record).expect("finalize run");
        assert!(first.directory.join("manifest.toml").is_file());
        assert!(!first.directory.join("manifest.toml.tmp").exists());
        assert!(store.finalize(&first, &record).is_err());

        record.id = second.id.clone();
        store
            .finalize(&second, &record)
            .expect("finalize second run");
        let loaded = store.load(&first.id).expect("load first").0;
        assert_eq!(loaded.id, first.id);
        assert_eq!(loaded.mode, RunMode::NoWrite);
        assert_eq!(
            loaded.health_baseline_path.as_deref(),
            Some(".bloomery/code-health-summary.toml")
        );
        assert!(loaded.health_baseline_refreshed);
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(cache);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-005"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-014"))]
    fn retrieval_selects_explicit_or_latest_completed_runs_without_fallback() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).expect("run store");
        let first = store.allocate().expect("first run");
        let mut old = sample_record(&store, first.id.clone());
        old.completed_at = 10;
        store.finalize(&first, &old).expect("finalize first");
        let second = store.allocate().expect("second run");
        let mut recent = sample_record(&store, second.id.clone());
        recent.completed_at = 20;
        store.finalize(&second, &recent).expect("finalize second");

        assert_eq!(store.latest().expect("latest run").0.id, second.id);
        assert_eq!(store.load(&first.id).expect("explicit run").0.id, first.id);
        assert!(store.load("missing-run").is_err());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(cache);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-022"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-023"))]
    fn available_git_revision_and_dirty_state_are_retained_in_runs() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let (root, cache) = paths();
            let fake_git = root.join("fake-git");
            fs::write(
                &fake_git,
                r#"#!/bin/sh
if [ "$1" = "rev-parse" ]; then
  printf 'revision-fixture'
elif [ "$1" = "status" ]; then
  if [ -f dirty-marker ]; then
    printf 'dirty'
  fi
fi
"#,
            )
            .expect("write fake Git command");
            fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o700))
                .expect("make fake Git executable");

            let clean = source_metadata_from_git_with(&root, fake_git.as_os_str())
                .expect("read available Git metadata");
            assert_eq!(clean.revision.as_deref(), Some("revision-fixture"));
            assert_eq!(clean.dirty, Some(false));

            fs::write(root.join("dirty-marker"), "untracked source change\n")
                .expect("create a dirty worktree marker");
            let dirty = source_metadata_from_git_with(&root, fake_git.as_os_str())
                .expect("read dirty Git metadata");
            assert_eq!(dirty.revision, clean.revision);
            assert_eq!(dirty.dirty, Some(true));

            let store = RunStore::open(&root, Some(&cache)).expect("run store");
            let clean_allocation = store.allocate().expect("clean run allocation");
            let mut clean_record = sample_record(&store, clean_allocation.id.clone());
            clean_record.source_revision = clean.revision.clone();
            clean_record.source_dirty = clean.dirty;
            store
                .finalize(&clean_allocation, &clean_record)
                .expect("finalize clean run");

            let retained_clean = store
                .load(&clean_allocation.id)
                .expect("reload clean run")
                .0;
            assert_eq!(
                retained_clean.source_revision.as_deref(),
                Some("revision-fixture")
            );
            assert_eq!(retained_clean.source_dirty, Some(false));

            let dirty_allocation = store.allocate().expect("dirty run allocation");
            let mut dirty_record = sample_record(&store, dirty_allocation.id.clone());
            dirty_record.source_revision = dirty.revision.clone();
            dirty_record.source_dirty = dirty.dirty;
            store
                .finalize(&dirty_allocation, &dirty_record)
                .expect("finalize dirty run");

            let retained_dirty = store
                .load(&dirty_allocation.id)
                .expect("reload dirty run")
                .0;
            assert_eq!(
                retained_dirty.source_revision.as_deref(),
                Some("revision-fixture")
            );
            assert_eq!(retained_dirty.source_dirty, Some(true));

            let _ = fs::remove_dir_all(root);
            let _ = fs::remove_dir_all(cache);
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-019"))]
    fn cache_directories_files_and_logs_use_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).expect("run store");
        let allocation = store.allocate().expect("run allocation");
        let log = allocation.prepare_log("task-0.log").expect("private log");
        let file_mode = fs::metadata(log)
            .expect("log metadata")
            .permissions()
            .mode()
            & 0o777;
        let directory_mode = fs::metadata(&allocation.directory)
            .expect("directory metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(directory_mode, 0o700);
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(cache);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-014"))]
    fn flake_history_discards_oldest_evidence() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let rows: Vec<_> = (0..1024)
            .map(|seed| serde_json::json!({"seed":seed}))
            .collect();
        store.retain_hunt(&rows).unwrap();
        store
            .retain_hunt(&[serde_json::json!({"seed":1024})])
            .unwrap();
        let history = store.flakes().unwrap();
        assert_eq!(history.len(), 1024);
        assert_eq!(history[0]["seed"], 1);
        assert_eq!(history[1023]["seed"], 1024);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-011"))]
    fn retains_seeds_across_hunts() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        for seed in [1, 2] {
            store
                .retain_hunt(&[serde_json::json!({"test":"race","failed_seeds":[seed]})])
                .unwrap();
        }
        let rows = store.flakes().unwrap();
        assert_eq!(rows[0]["failed_seeds"][0], 1);
        assert_eq!(rows[1]["failed_seeds"][0], 2);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-005"))]
    fn alternating_tests_in_failed_builds_survive_pruning() {
        let (root, cache) = paths();
        let store = RunStore::open(&root, Some(&cache)).unwrap();
        let retain = |drv: &str, status: &str, binary: &str| {
            let allocation = store.allocate().unwrap();
            let mut run = sample_record(&store, allocation.id.clone());
            run.outcomes[0].timing = Some(bloomery_check_support::model::BuildTiming {
                build_outcome: Outcome::Failed,
                derivation: Some(drv.into()),
                started_ms: 0,
                duration_ms: 1,
            });
            allocation.retain_test_timings(&[serde_json::json!({
                "check":run.outcomes[0].id, "kind":"unit","binary":binary,"test":"example","status":status
            })]).unwrap();
            store.finalize_with_flakes(&allocation, &mut run).unwrap();
            allocation
        };
        let pass = retain("/a.drv", "ok", "a");
        retain("/b.drv", "failed", "a");
        retain("/a.drv", "failed", "b");
        retain("/a.drv", "ignored", "a");
        assert!(store.flakes().unwrap().is_empty());
        let fail = retain("/a.drv", "failed", "a");
        retain("/a.drv", "failed", "a");
        fs::remove_dir_all(pass.directory).unwrap();
        fs::remove_dir_all(fail.directory).unwrap();
        let rows = RunStore::open(&root, Some(&cache))
            .unwrap()
            .flakes()
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["test"], "example");
        assert_eq!(rows[0]["passed_run"], pass.id);
        assert_eq!(rows[0]["failed_run"], fail.id);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}
