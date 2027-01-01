//! Nix CLI conventions shared by the commands that drive Nix.

pub mod cutoff;
mod failures;
mod path_info;
pub mod plan;
mod store;
mod system;

pub use bloomery_system_name::{deduplicate_systems, valid_system_name};
pub use failures::{FailureBlock, build_errors, failure_blocks, log_hint_path, log_messages};
pub use path_info::{PathEntry, PathInfo, parse_path_info, parse_valid_outputs};
pub use store::{
    INLINE_BYTES, batch_build_args, configured_cores, cores_per_job, eval_base_args,
    evaluated_derivation, format_args, formatter_build_args, full_store_path, installable_input,
    is_store_path, metadata_args, parallelism_args, parse_cannot_build, record_args,
    store_path_batches, valid_derivation_path, valid_paths, validity_args,
};
pub use system::host_nix_system;

use std::{fs, path::Path};

use std::collections::{BTreeMap, BTreeSet};

/// Estimate local work only if every missing input has planner metadata.
/// Stop at realized outputs, even when their build inputs have been collected.
pub fn unbuilt_closure<'a>(
    roots: impl Iterator<Item = &'a String>,
    graph: &'a BTreeMap<String, Vec<String>>,
    outputs: &BTreeMap<String, Vec<String>>,
) -> Option<usize> {
    let mut stack: Vec<_> = roots.collect();
    let mut seen = BTreeSet::new();
    let mut count = 0;
    while let Some(drv) = stack.pop() {
        if !seen.insert(drv) {
            continue;
        }
        let paths = outputs.get(drv)?;
        if paths.is_empty() {
            return None;
        }
        if !paths.iter().all(|path| Path::new(path).exists()) {
            count += 1;
            stack.extend(graph.get(drv)?);
        }
    }
    Some(count)
}

/// Quote a value as a Nix string literal that never interpolates.
pub fn nix_string_literal(value: &str) -> String {
    let mut literal = String::with_capacity(value.len() + 2);
    literal.push('"');
    for character in value.chars() {
        match character {
            '"' => literal.push_str("\\\""),
            '\\' => literal.push_str("\\\\"),
            '$' => literal.push_str("\\$"),
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            other => literal.push(other),
        }
    }
    literal.push('"');
    literal
}

pub fn visit_evaluation_inputs(
    dir: &Path,
    visit: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let name = entry.file_name();
            let ignored = name.to_str().is_some_and(|name| {
                matches!(
                    name,
                    ".git"
                        | ".jj"
                        | ".direnv"
                        | ".cache"
                        | ".venv"
                        | "__pycache__"
                        | ".next"
                        | ".turbo"
                        | "node_modules"
                        | "target"
                        | "result"
                ) || name.starts_with("result-")
            });
            if !ignored {
                visit_evaluation_inputs(&path, visit)?;
            }
        } else if (kind.is_file() || kind.is_symlink())
            && (path.extension().is_some_and(|ext| ext == "nix")
                || matches!(
                    entry.file_name().to_str(),
                    Some("flake.lock" | "Cargo.toml" | "Cargo.lock" | "bloomery.lock")
                )
                || path.ends_with(".bloomery/config.toml"))
        {
            visit(&path)?;
        }
    }
    Ok(())
}

pub fn nix_start_error(operation: &str, error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        "Nix execution is selected but the 'nix' CLI is unavailable".to_owned()
    } else {
        format!("unable to start Nix for {operation}: {error}")
    }
}

pub fn status_text(status: std::process::ExitStatus) -> String {
    status
        .code()
        .map(|code| format!("exit code {code}"))
        .unwrap_or_else(|| "termination by signal".to_owned())
}

/// Keep the group leader waitable until all inherited pipes close. This
/// prevents PID reuse while cancellation can still target the group.
pub struct OwnedCommand {
    child: std::process::Child,
    reaped: bool,
}

impl OwnedCommand {
    pub fn spawn(command: &mut std::process::Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
            #[cfg(target_os = "linux")]
            {
                let parent = std::process::id();
                // SAFETY: only raw system calls run between fork and exec.
                unsafe {
                    command.pre_exec(move || {
                        unsafe extern "C" {
                            fn prctl(option: i32, ...) -> i32;
                            fn getppid() -> i32;
                        }
                        const PR_SET_PDEATHSIG: i32 = 1;
                        if prctl(PR_SET_PDEATHSIG, 15usize, 0usize, 0usize, 0usize) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        // Death before prctl would otherwise miss the signal.
                        if getppid() as u32 != parent {
                            return Err(std::io::ErrorKind::Interrupted.into());
                        }
                        Ok(())
                    });
                }
            }
        }
        Ok(Self {
            child: command.spawn()?,
            reaped: false,
        })
    }

    pub fn stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.stdout.take()
    }

    pub fn stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.stderr.take()
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let status = self.child.try_wait()?;
        self.reaped = status.is_some();
        Ok(status)
    }

    pub fn terminate(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            let group = -(self.child.id() as i32);
            // SAFETY: the unreaped leader owns this private group. Allow Nix
            // to stop builders in separate sessions before forcing exit.
            unsafe {
                kill(group, 15);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            unsafe {
                kill(group, 9);
            }
        }
        let _ = self.child.kill();
        self.reaped = self.child.wait().is_ok();
    }
}

impl Drop for OwnedCommand {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Drain both pipes while monitoring an owned Nix process for cancellation.
pub fn cancellable_output(
    command: &mut std::process::Command,
    canceled: impl Fn() -> bool,
) -> std::io::Result<std::process::Output> {
    cancellable_input_output(command, None, canceled)
}

pub fn cancellable_input_output(
    command: &mut std::process::Command,
    input: Option<String>,
    canceled: impl Fn() -> bool,
) -> std::io::Result<std::process::Output> {
    streaming_output(command, input, canceled, |_| {})
}

/// Deliver path hints from the outer plan while retaining the complete
/// command output for authoritative metadata and errors.
pub fn plan_output(
    command: &mut std::process::Command,
    recorded: bool,
    canceled: impl Fn() -> bool,
    mut entry: impl FnMut(&str, &serde_json::Value) + Send + 'static,
) -> std::io::Result<std::process::Output> {
    // Recorded plans must stay quiet for ordinary flake consumers.
    if recorded {
        let mut config = command
            .get_envs()
            .find(|(key, _)| *key == "NIX_CONFIG")
            .and_then(|(_, value)| value.map(ToOwned::to_owned))
            .or_else(|| std::env::var_os("NIX_CONFIG"))
            .unwrap_or_default();
        config.push("\ntrace-verbose = true");
        command.env("NIX_CONFIG", config);
    }
    let mut depth = 0;
    streaming_output(command, None, canceled, move |line| {
        if let Some(bytes) = plan_message(line, recorded, &mut depth)
            && let Ok(row) = serde_json::from_slice::<serde_json::Value>(bytes)
            && let Some(name) = row["name"].as_str()
        {
            entry(name, &row["entry"]);
        }
    })
}

fn plan_message<'a>(line: &'a [u8], recorded_plan: bool, depth: &mut usize) -> Option<&'a [u8]> {
    // A selected derivation may force another flake's plan.
    // Only forward entries belonging to the outer projection.
    if recorded_plan {
        match line.trim_ascii() {
            b"trace: bloomery-plan-begin" => *depth += 1,
            b"trace: bloomery-plan-end" => *depth = depth.saturating_sub(1),
            _ => {}
        }
        if *depth != 1 {
            return None;
        }
        line.strip_prefix(b"trace: bloomery-plan ")
    } else {
        line.strip_prefix(b"trace: bloomery-selected ")
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-040"))]
fn nested_plan_entries_stay_out_of_the_outer_queue() {
    let mut depth = 0;
    let mut message = |line| plan_message(line, true, &mut depth);
    assert_eq!(message(b"trace: bloomery-plan-begin"), None);
    assert_eq!(message(b"trace: bloomery-plan-begin"), None);
    assert_eq!(message(b"trace: bloomery-plan nested"), None);
    assert_eq!(message(b"trace: bloomery-plan-end"), None);
    assert_eq!(message(b"trace: bloomery-plan outer"), Some(&b"outer"[..]));
}

fn streaming_output(
    command: &mut std::process::Command,
    input: Option<String>,
    canceled: impl Fn() -> bool,
    mut line: impl FnMut(&[u8]) + Send + 'static,
) -> std::io::Result<std::process::Output> {
    use std::{
        io::{self, BufRead, BufReader, Read, Write},
        process::{Output, Stdio},
        thread,
        time::Duration,
    };
    fn drain(mut pipe: impl Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    if canceled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = OwnedCommand::spawn(
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    // Descendants may keep descriptors open even after the child exits.
    // Owned threads detach on cancellation, including a blocked stdin writer.
    let stdout = child.stdout().unwrap();
    let stderr = child.stderr().unwrap();
    let stdin = child.child.stdin.take();
    let out = thread::spawn(move || drain(stdout));
    let err = thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut reader = BufReader::new(stderr);
        let mut bytes = Vec::new();
        loop {
            let start = bytes.len();
            if reader.read_until(b'\n', &mut bytes)? == 0 {
                return Ok(bytes);
            }
            line(&bytes[start..]);
        }
    });
    let writer = input.map(|data| thread::spawn(move || stdin.unwrap().write_all(data.as_bytes())));
    loop {
        // Keep the group leader waitable until all inherited pipes close,
        // preventing PID reuse between leader exit and cancellation.
        let drained = out.is_finished()
            && err.is_finished()
            && writer.as_ref().is_none_or(|w| w.is_finished());
        match if drained { child.try_wait() } else { Ok(None) } {
            Ok(Some(status)) => {
                if let Some(writer) = writer {
                    writer.join().unwrap()?;
                }
                return Ok(Output {
                    status,
                    stdout: out.join().unwrap()?,
                    stderr: err.join().unwrap()?,
                });
            }
            Ok(_) if !canceled() => thread::sleep(Duration::from_millis(10)),
            result => {
                child.terminate();
                result?;
                return Err(io::ErrorKind::Interrupted.into());
            }
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct EvalCost {
    pub thunks: u64,
    pub bytes: u64,
    pub cpu_ms: u64,
}

impl EvalCost {
    pub fn read(stats: &Path) -> Result<Self, String> {
        let bytes = fs::read(stats).map_err(|e| format!("cannot read NIX_SHOW_STATS_PATH: {e}"))?;
        let data: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        Ok(EvalCost {
            thunks: data["nrThunks"].as_u64().ok_or("missing Nix nrThunks")?,
            bytes: data["gc"]["totalBytes"]
                .as_u64()
                .ok_or("missing Nix gc.totalBytes")?,
            cpu_ms: (data["cpuTime"]
                .as_f64()
                .or_else(|| data["time"]["cpu"].as_f64())
                .ok_or("missing Nix CPU time")?
                * 1000.0)
                .round() as u64,
        })
    }

    pub fn marginal(self, common: Self) -> Self {
        Self {
            thunks: self.thunks.saturating_sub(common.thunks),
            bytes: self.bytes.saturating_sub(common.bytes),
            cpu_ms: self.cpu_ms.saturating_sub(common.cpu_ms),
        }
    }
}

impl EvalCost {
    pub fn metrics(self) -> serde_json::Value {
        serde_json::json!({"thunks":self.thunks,"allocated_bytes":self.bytes,"cpu_ms":self.cpu_ms})
    }

    pub fn cached(row: &serde_json::Value, inputs: &str) -> Option<Self> {
        if row.as_object()?.len() != 4 || row["inputs"] != inputs {
            return None;
        }
        Some(Self {
            thunks: row["thunks"].as_u64()?,
            bytes: row["allocated_bytes"].as_u64()?,
            cpu_ms: row["cpu_ms"].as_u64()?,
        })
    }
}

pub enum Projection {
    Plan,
    Anchor,
    Check,
}

/// Marginals depend on the shared anchor, which can finish after a check.
#[derive(Default)]
pub struct EvalSamples {
    pub anchor: Option<EvalCost>,
    pending: Vec<(String, EvalCost)>,
    pub rows: std::collections::BTreeMap<String, EvalCost>,
}

impl EvalSamples {
    pub fn record(
        &mut self,
        key: &str,
        kind: &Projection,
        cost: EvalCost,
        mut publish: impl FnMut(&str, EvalCost) -> Result<(), String>,
    ) -> Result<(), String> {
        match kind {
            Projection::Plan => {
                publish(key, cost)?;
                self.rows.insert(key.into(), cost);
                return Ok(());
            }
            Projection::Anchor => {
                publish(key, cost)?;
                self.anchor = Some(cost);
            }
            Projection::Check => self.pending.push((key.into(), cost)),
        }
        if let Some(anchor) = self.anchor {
            for (key, raw) in self.pending.drain(..) {
                let marginal = raw.marginal(anchor);
                publish(&key, marginal)?;
                self.rows.insert(key, marginal);
            }
        }
        Ok(())
    }
}

pub struct DerivationMetadata {
    pub outputs: std::collections::BTreeMap<String, Vec<String>>,
    pub dependencies: std::collections::BTreeMap<String, Vec<String>>,
    pub unresolved_outputs: Vec<(String, usize)>,
}

pub fn parse_plan_metadata(output: &[u8]) -> Result<DerivationMetadata, String> {
    use serde_json::Value;
    let value: Value = serde_json::from_slice(output)
        .map_err(|error| format!("Nix derivation metadata is not JSON: {error}"))?;
    plan_metadata(&value)
}

pub fn plan_metadata(value: &serde_json::Value) -> Result<DerivationMetadata, String> {
    use serde_json::Value;
    use std::collections::BTreeMap;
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
        let mut paths = output_map
            .into_iter()
            .flat_map(|map| map.values())
            .filter_map(|output| output.get("path")?.as_str())
            .map(full_store_path)
            .collect::<Vec<_>>();
        if let Some(map) = output_map
            && paths.len() != map.len()
        {
            unresolved_outputs.push((drv.clone(), map.len()));
            paths.clear();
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
    Ok(DerivationMetadata {
        outputs,
        dependencies,
        unresolved_outputs,
    })
}

pub fn group_output_paths(
    derivations: &[(String, usize)],
    paths: &[String],
) -> Result<std::collections::BTreeMap<String, Vec<String>>, String> {
    let expected = derivations.iter().map(|(_, count)| count).sum::<usize>();
    if paths.len() != expected {
        return Err(format!(
            "Nix resolved {} output paths for {expected} declared outputs",
            paths.len()
        ));
    }
    let mut resolved = std::collections::BTreeMap::new();
    let mut offset = 0;
    for (drv, count) in derivations {
        let mut outputs = paths[offset..offset + count].to_vec();
        outputs.sort();
        resolved.insert(drv.clone(), outputs);
        offset += count;
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visit_evaluation_inputs_skips_ignored_dirs() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "bloomery-eval-inputs-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(root.join(".bloomery")).unwrap();
        fs::write(root.join(".bloomery/config.toml"), "").unwrap();
        fs::write(root.join("flake.nix"), "{}").unwrap();
        let ignored = [
            ".git",
            ".jj",
            ".direnv",
            ".cache",
            ".venv",
            "__pycache__",
            ".next",
            ".turbo",
            "node_modules",
            "target",
            "result",
            "result-bin",
        ];
        for dir in ignored {
            let path = root.join(dir);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("ignored.nix"), "{}").unwrap();
        }
        let mut seen = Vec::new();
        visit_evaluation_inputs(&root, &mut |path| {
            seen.push(
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
            Ok(())
        })
        .unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(seen, vec![".bloomery/config.toml", "flake.nix"]);
    }
}
