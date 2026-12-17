//! Nix CLI conventions shared by the commands that drive Nix.

pub mod cutoff;
mod path_info;
mod store;
mod system;

pub use path_info::{PathEntry, PathInfo, parse_path_info};
pub use store::{
    batch_build_args, eval_base_args, evaluated_derivation, full_store_path, is_store_path,
    parse_cannot_build, valid_derivation_path,
};
pub use system::{deduplicate_systems, host_nix_system, valid_system_name};

use std::{fs, path::Path};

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
            if !matches!(
                entry.file_name().to_str(),
                Some(".git" | ".jj" | ".direnv" | "node_modules" | "target")
            ) {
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
    use std::{
        io::{self, Read, Write},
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
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Descendants may keep descriptors open even after the child exits.
    // Owned threads detach on cancellation, including a blocked stdin writer.
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdin = child.stdin.take();
    let out = thread::spawn(move || drain(stdout));
    let err = thread::spawn(move || drain(stderr));
    let writer = input.map(|data| thread::spawn(move || stdin.unwrap().write_all(data.as_bytes())));
    loop {
        match child.try_wait() {
            Ok(Some(status))
                if out.is_finished()
                    && err.is_finished()
                    && writer.as_ref().is_none_or(|w| w.is_finished()) =>
            {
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
                let _ = child.kill();
                let _ = child.wait();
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
    use std::collections::BTreeMap;
    let value: Value = serde_json::from_slice(output)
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
