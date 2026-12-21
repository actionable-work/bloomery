//! Nix CLI backend for the build command.

use bloomery_daemon_client::Leases;
use bloomery_nix::{eval_base_args, evaluated_derivation, full_store_path, parse_cannot_build};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// One discovered production package and its evaluated derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagePlan {
    pub name: String,
    pub system: String,
    pub derivation: Option<String>,
    pub eval_error: Option<String>,
}

/// Result of one batched realization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Realization {
    pub failed: BTreeMap<String, String>,
    pub canceled: BTreeSet<String>,
    pub not_run: BTreeSet<String>,
    pub operational_error: Option<String>,
}

/// Backend operations required by the build command.
pub trait NixBackend {
    fn host_system(&self, root: &Path) -> Result<String, String>;
    fn plan_packages(&self, root: &Path, system: &str) -> Result<Vec<PackagePlan>, String>;
    fn realize(&self, root: &Path, derivations: &[String]) -> Realization;
    fn output_paths(
        &self,
        root: &Path,
        derivations: &[String],
    ) -> Result<BTreeMap<String, Vec<String>>, String>;
    fn validate_outputs(&self, root: &Path, outputs: &[String])
    -> Result<BTreeSet<String>, String>;
}

/// Nix CLI-backed implementation.
#[derive(Debug, Clone)]
pub struct NixCli {
    executable: OsString,
    cores: std::sync::Arc<std::sync::OnceLock<usize>>,
    leases: Leases,
}

impl Default for NixCli {
    fn default() -> Self {
        Self {
            executable: OsString::from("nix"),
            leases: Leases::default(),
            cores: Default::default(),
        }
    }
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

    /// Admit each realization through `leases`.
    pub fn with_leases(leases: Leases) -> Self {
        Self {
            leases,
            ..Self::default()
        }
    }

    fn run(&self, root: &Path, args: &[OsString]) -> Result<std::process::Output, String> {
        let mut args = args.to_vec();
        let input = bloomery_nix::installable_input(&mut args)?;
        let mut command = Command::new(&self.executable);
        command.args(args).current_dir(root);
        match input {
            Some(data) => {
                bloomery_nix::cancellable_input_output(&mut command, Some(data), || false)
            }
            None => command.output(),
        }
        .map_err(|error| format!("unable to run nix: {error}"))
    }
}

impl NixBackend for NixCli {
    fn host_system(&self, _root: &Path) -> Result<String, String> {
        bloomery_nix::host_nix_system()
    }

    fn plan_packages(&self, root: &Path, system: &str) -> Result<Vec<PackagePlan>, String> {
        let args = plan_args(system);
        let output = self.run(root, &args)?;
        if !output.status.success() {
            return Err(format!(
                "unable to evaluate packages.{system}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        parse_packages_json(system, &output.stdout)
    }

    fn realize(&self, root: &Path, derivations: &[String]) -> Realization {
        if derivations.is_empty() {
            return Realization::default();
        }
        let Some((lease, jobs)) = self.leases.build(None, &|| false) else {
            return Realization::default();
        };
        let output = self.run(root, &realize_args(derivations, self.limits(root, jobs)));
        // The invocation is complete: its job slots return to the pool.
        drop(lease);
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                return Realization {
                    operational_error: Some(error),
                    ..Realization::default()
                };
            }
        };
        parse_build_result(
            derivations,
            output.status.success(),
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).as_ref(),
        )
    }

    fn output_paths(
        &self,
        root: &Path,
        derivations: &[String],
    ) -> Result<BTreeMap<String, Vec<String>>, String> {
        if derivations.is_empty() {
            return Ok(BTreeMap::new());
        }
        let args = derivation_show_args(derivations);
        let output = self.run(root, &args)?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        parse_derivation_show_json(&output.stdout)
    }

    fn validate_outputs(
        &self,
        root: &Path,
        outputs: &[String],
    ) -> Result<BTreeSet<String>, String> {
        if outputs.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut args = validity_args();
        args.extend(outputs.iter().map(OsString::from));
        let output = self.run(root, &args)?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        valid_outputs(&output.stdout)
    }
}

pub(crate) fn parse_packages_json(system: &str, bytes: &[u8]) -> Result<Vec<PackagePlan>, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Nix returned invalid packages JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "Nix packages catalog is not an object".to_owned())?;
    let mut plans = Vec::with_capacity(object.len());
    for (name, entry) in object {
        let (success, derivation) = evaluated_derivation(entry);
        plans.push(PackagePlan {
            name: name.clone(),
            system: system.to_owned(),
            derivation: if success { derivation } else { None },
            eval_error: (!success).then(|| format!("{name} did not evaluate to a derivation")),
        });
    }
    plans.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(plans)
}

pub(crate) fn parse_build_result(
    derivations: &[String],
    success: bool,
    code: Option<i32>,
    stderr: &str,
) -> Realization {
    if code == Some(130) {
        return Realization {
            canceled: derivations.iter().cloned().collect(),
            ..Realization::default()
        };
    }
    if success {
        return Realization::default();
    }
    let mut failed = BTreeMap::new();
    for line in stderr.lines() {
        if let Some(derivation) = parse_cannot_build(line) {
            failed.insert(derivation, line.trim().to_owned());
        }
    }
    if failed.is_empty() {
        return Realization {
            operational_error: Some(format!(
                "nix build failed without a per-derivation failure: {}",
                stderr.trim()
            )),
            ..Realization::default()
        };
    }
    Realization {
        failed,
        ..Realization::default()
    }
}

pub(crate) fn parse_derivation_show_json(
    bytes: &[u8],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Nix returned invalid derivation JSON: {error}"))?;
    let object = value
        .get("derivations")
        .and_then(serde_json::Value::as_object)
        .or_else(|| value.as_object())
        .ok_or_else(|| "Nix derivation show is not an object".to_owned())?;
    let mut paths = BTreeMap::new();
    for (derivation, entry) in object {
        let mut outputs = Vec::new();
        if let Some(output_map) = entry.get("outputs").and_then(serde_json::Value::as_object) {
            for output in output_map.values() {
                if let Some(path) = output.get("path").and_then(serde_json::Value::as_str) {
                    outputs.push(full_store_path(path));
                }
            }
        }
        paths.insert(full_store_path(derivation), outputs);
    }
    Ok(paths)
}

/// Outputs `nix path-info --json` reports as present in the store.
pub(crate) fn valid_outputs(bytes: &[u8]) -> Result<BTreeSet<String>, String> {
    let info = bloomery_nix::parse_path_info(bytes)?;
    Ok(info.valid.into_iter().map(|entry| entry.path).collect())
}

pub(crate) fn plan_args(system: &str) -> Vec<OsString> {
    let mut args = eval_base_args();
    args.extend([
        OsString::from("--json"),
        OsString::from(format!(".#packages.{system}")),
        OsString::from("--apply"),
        OsString::from(
            r#"packages:
  builtins.mapAttrs (name: value:
    let attempt = builtins.tryEval value.drvPath;
    in if attempt.success
       then { success = true; drvPath = attempt.value; }
       else { success = false; }
  ) packages"#,
        ),
    ]);
    args
}

/// `max_jobs` is the daemon's grant; without one the user's `nix.conf` applies.
pub(crate) fn realize_args(
    derivations: &[String],
    max_jobs: Option<(u32, usize)>,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("build"),
        OsString::from("--no-link"),
        OsString::from("--keep-going"),
        OsString::from("--no-write-lock-file"),
        OsString::from("--no-update-lock-file"),
    ];
    if let Some((jobs, configured)) = max_jobs {
        args.extend(bloomery_nix::parallelism_args(jobs, configured));
    }
    args.extend(
        derivations
            .iter()
            .map(|derivation| OsString::from(format!("{derivation}^*"))),
    );
    args
}

fn derivation_show_args(derivations: &[String]) -> Vec<OsString> {
    let mut args = vec![OsString::from("derivation"), OsString::from("show")];
    args.extend(derivations.iter().map(OsString::from));
    args
}

fn validity_args() -> Vec<OsString> {
    vec![
        OsString::from("path-info"),
        OsString::from("--json"),
        OsString::from("--no-write-lock-file"),
        OsString::from("--no-update-lock-file"),
    ]
}
