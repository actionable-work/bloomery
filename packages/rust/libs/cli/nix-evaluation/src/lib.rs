//! Evaluation policy and decoding for Nix flake records.
pub mod snapshot;

use bloomery_nix::{EvalCost, eval_base_args, nix_string_literal};
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Bloomery's directory in the user cache.
pub fn user_cache() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
        .map(|cache| cache.join("bloomery"))
}

/// Evaluation caches named after what else decides their entries: Nix keys
/// them by the locked source alone, not its version or settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCache {
    base: PathBuf,
    key: String,
    reusable: bool,
}

impl RecordCache {
    pub fn new(base: &Path, key: String) -> Self {
        Self {
            base: base.to_owned(),
            key,
            reusable: false,
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// The directories holding one cache per key.
    pub fn directories(&self) -> [PathBuf; 2] {
        [self.base.join("strict"), self.base.join("permissive")]
    }

    /// Drop the evaluation cache files of one policy that record the
    /// derivation named in `stderr`, or all of them when none is found. Nix
    /// never replaces an entry whose derivation it can no longer recreate.
    pub fn forget(&self, allowed: bool, stderr: &[u8]) -> bool {
        let caches: Vec<_> = entries(&self.directory(allowed).join("nix"))
            .filter(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with("eval-cache")
            })
            .flat_map(|version| entries(&version))
            .collect();
        let name = collected_derivation(stderr).unwrap_or_default();
        let records = |path: &&PathBuf| {
            !name.is_empty()
                && std::fs::read(path)
                    .is_ok_and(|bytes| bytes.windows(name.len()).any(|w| w == name))
        };
        let mut stale: Vec<_> = caches.iter().filter(records).map(|c| database(c)).collect();
        if stale.is_empty() {
            stale = caches.iter().map(|c| database(c)).collect();
        }
        let mut removed = false;
        for cache in caches.iter().filter(|c| stale.contains(&database(c))) {
            removed |= std::fs::remove_file(cache).is_ok();
        }
        removed
    }

    fn directory(&self, allowed: bool) -> PathBuf {
        let policy = if allowed { "permissive" } else { "strict" };
        self.base.join(policy).join(&self.key)
    }
}

/// Cache complete records by policy-specific attribute name.
pub fn guard(command: &mut Command, allowed: bool) -> &mut Command {
    guard_in(command, allowed, None)
}

/// [`guard`], keeping records under `records` when the run has them.
pub fn guard_in<'a>(
    command: &'a mut Command,
    allowed: bool,
    records: Option<&RecordCache>,
) -> &'a mut Command {
    let record_read = command
        .get_args()
        .next()
        .is_some_and(|arg| arg == "derivation");
    if record_read {
        // A permissive Nix command can warm even a strict attribute by name.
        let directory = match records {
            Some(records) => Some(records.directory(allowed)),
            None => user_cache()
                .filter(|_| !allowed)
                .map(|cache| cache.join("strict")),
        };
        match directory {
            // `NIX_CACHE_HOME` would otherwise take precedence.
            Some(directory) => {
                command
                    .env_remove("NIX_CACHE_HOME")
                    .env("XDG_CACHE_HOME", directory);
            }
            None if !allowed => {
                command.arg("--no-eval-cache");
            }
            None => {}
        }
    }
    command.args([
        "--show-trace",
        "--option",
        "allow-import-from-derivation",
        if allowed { "true" } else { "false" },
    ])
}

fn has_flake_config(root: &Path) -> Result<bool, String> {
    let path = root.join("flake.nix");
    Ok(path.exists()
        && std::fs::read_to_string(path)
            .map_err(|e| e.to_string())?
            .contains("nixConfig"))
}

/// Inspect the setting as Nix data before resolving any installable.
/// Even a permanently trusted flake setting can override CLI options.
pub fn check_flake_config(
    executable: &std::ffi::OsStr,
    root: &std::path::Path,
    failure: impl Fn(&str, &std::process::Output) -> String,
) -> Result<(), String> {
    if !has_flake_config(root)? {
        return Ok(());
    }
    let args = [
        "eval",
        "--json",
        "--file",
        "flake.nix",
        "--apply",
        r#"flake: let value = flake.nixConfig.allow-import-from-derivation or false; in builtins.elem value [true 1 "true" "yes" "1"]"#,
    ];
    let output = guard(
        std::process::Command::new(executable)
            .current_dir(root)
            .args(args),
        false,
    )
    .output()
    .map_err(|e| bloomery_nix::nix_start_error("flake configuration", e))?;
    if !output.status.success() {
        return Err(failure("flake configuration", &output));
    }
    if serde_json::from_slice::<bool>(&output.stdout).map_err(|e| e.to_string())? {
        return Err("flake.nix enables nixConfig.allow-import-from-derivation. Remove that setting or set checks.allowWorkspaceIFD = \"reason\" in .bloomery/config.toml to turn off the guard for the entire workspace.".into());
    }
    Ok(())
}

/// A catalog record read from a flake attribute with `nix derivation show`.
pub struct CatalogRecord {
    pub output: &'static str,
    pub field: &'static str,
    pub operation: &'static str,
}

pub const CATALOG_RECORD: CatalogRecord = CatalogRecord {
    output: "bloomeryCatalog",
    field: "catalog",
    operation: "check catalog read",
};

pub const PLAN_RECORD: CatalogRecord = CatalogRecord {
    output: "bloomeryPlan",
    field: "plan",
    operation: "check plan read",
};

/// Recover a record whose derivation is gone: drop the stale cache through
/// `forget` and record it afresh, or else read it uncached. Older flakes share
/// one installable across policies, so never consult its cache for a strict
/// read.
pub fn record_output(
    system: &str,
    target: &str,
    fallback: Option<&str>,
    run: impl Fn(&[OsString]) -> Result<std::process::Output, String>,
    forget: impl Fn(&[u8]) -> bool,
) -> Result<(std::process::Output, bool), String> {
    let mut args = bloomery_nix::record_args(target, system);
    let output = run(&args)?;
    if output.status.success() {
        return Ok((output, false));
    }
    let old_record = fallback.filter(|_| missing_flake_attribute(&output.stderr));
    if let Some(old) = old_record {
        args = bloomery_nix::record_args(old, system);
    } else if !collected(&output.stderr) {
        return Ok((output, false));
    } else if forget(&output.stderr) {
        let retried = run(&args)?;
        if !collected(&retried.stderr) {
            return Ok((retried, false));
        }
    }
    args.push("--no-eval-cache".into());
    Ok((run(&args)?, old_record.is_some()))
}

fn collected(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr).contains("don't know how to recreate store derivation")
}

/// The file name of the derivation Nix could not recreate.
fn collected_derivation(stderr: &[u8]) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(stderr);
    let (_, rest) = text.split_once("recreate store derivation '")?;
    let (path, _) = rest.split_once('\'')?;
    Some(path.rsplit('/').next()?.as_bytes().to_vec())
}

fn entries(directory: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
}

/// A SQLite database and its `-wal` and `-shm` files share one name.
fn database(path: &Path) -> String {
    let path = path.to_string_lossy();
    let base = path
        .strip_suffix("-wal")
        .or_else(|| path.strip_suffix("-shm"));
    base.unwrap_or(&path).to_owned()
}

pub fn diagnostic(stderr: &[u8], old_record: bool) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let reason = text
        .lines()
        .rev()
        .find(|line| line.contains("allow-import-from-derivation") && line.contains("disabled"))?;
    let name = text.lines().find_map(|line| {
        let (_, name) = line.split_once("Bloomery check ")?;
        serde_json::from_str::<String>(name.trim()).ok()
    });
    let location = text
        .lines()
        .rev()
        .filter_map(|line| line.trim().strip_prefix("at "))
        .find(|line| line.contains(".nix:"))
        .map(|line| format!(" at {}", line.trim_end_matches(':')))
        .unwrap_or_default();
    let advice = match name {
        Some(name) => format!(
            "Check {name} requires import-from-derivation{location}. Move the read into the builder or add {name:?} = \"reason\" under [checks.allowIFD] in .bloomery/config.toml."
        ),
        None => format!(
            "Check discovery requires import-from-derivation{location}. Move the read into a builder or set allowWorkspaceIFD = \"reason\" under [checks] in .bloomery/config.toml to permit evaluation builds for the entire workspace (checks.allowWorkspaceIFD)."
        ),
    };
    let upgrade = if old_record {
        " With an older Bloomery library, upgrade the flake input before adding the key."
    } else {
        ""
    };
    Some(format!(
        "{advice} Nix stops at the first violation, so another may follow.{upgrade} {}",
        reason.trim()
    ))
}

/// Nix reports an absent flake attribute with this phrase; any other failure
/// is an operational error.
pub fn missing_flake_attribute(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr).contains("does not provide attribute")
}

/// Decode the JSON stored in one environment field of a shown record.
pub fn parse_record(output: &[u8], field: &str) -> Result<Value, String> {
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

pub fn string_list(value: &Value, subject: &str) -> Result<Vec<String>, String> {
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

pub fn hunt_expression(attributes: &[&str], first: u64, repeat: u32) -> String {
    let names = attributes
        .iter()
        .map(|name| nix_string_literal(name))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"checks: builtins.concatMap (name:
            let check = builtins.getAttr name checks;
                variants = if check ? hunt then builtins.genList (i:
                    let seed = {first} + i; variant = check.hunt seed; in
                    [name seed variant.drvPath variant.outPath]) {repeat}
                else [];
            in builtins.addErrorContext "Bloomery check ${{builtins.toJSON name}}" (builtins.deepSeq variants variants)) [{names}]"#
    )
}

pub fn confirmation_expression(name: &str, selector: &str, nonce: &str) -> String {
    format!(
        r#"checks: let name = {}; check = checks.${{name}}; replay = check.replay or check.overrideAttrs;
            in builtins.addErrorContext "Bloomery check ${{builtins.toJSON name}}" ((replay {{ BLOOMERY_REPLAY = {}; BLOOMERY_NONCE = {}; allowSubstitutes = false; }}).drvPath)"#,
        nix_string_literal(name),
        nix_string_literal(selector),
        nix_string_literal(nonce)
    )
}
pub fn discover_args(system: &str, expression: &str) -> Vec<OsString> {
    projection_args(system, expression.into(), false)
}

pub fn projection_args(system: &str, plan: String, workspace: bool) -> Vec<OsString> {
    let (target, expression) = if workspace {
        (
            format!(".#bloomeryCatalog.{system}.evaluation"),
            format!("x: builtins.deepSeq x.baseline (({plan}) x.checks)"),
        )
    } else {
        (format!(".#checks.{system}"), plan)
    };
    let mut args = eval_base_args();
    args.extend([
        "--json".into(),
        target.into(),
        "--apply".into(),
        expression.into(),
    ]);
    args
}

pub fn plan_expression(attributes: &[String], projection: &str) -> String {
    let names = attributes
        .iter()
        .map(|name| nix_string_literal(name))
        .collect::<Vec<_>>()
        .join(" ");
    format!("checks: ({projection}) [{names}] checks")
}

pub fn health_sources_args(system: &str) -> Vec<OsString> {
    let mut args = eval_base_args();
    args.extend([
        OsString::from("--json"),
        OsString::from(format!(".#healthSources.{system}")),
    ]);
    args
}

/// Match planning's evaluator boundaries even for aggregate cost samples.
pub fn measure(
    names: &[String],
    exceptions: &std::collections::BTreeSet<String>,
    run: impl Fn(&[String], bool) -> Result<EvalCost, String>,
) -> Result<EvalCost, String> {
    if !names.iter().any(|name| exceptions.contains(name)) {
        return run(names, false);
    }
    let (allowed, strict): (Vec<_>, Vec<_>) = names
        .iter()
        .cloned()
        .partition(|name| exceptions.contains(name));
    if strict.is_empty() {
        return run(&allowed, true);
    }
    let mut total = run(&strict, false)?;
    let shared = run(&[], false)?;
    let extra = run(&allowed, true)?;
    total.bytes += extra.bytes.saturating_sub(shared.bytes);
    total.thunks += extra.thunks.saturating_sub(shared.thunks);
    total.cpu_ms += extra.cpu_ms.saturating_sub(shared.cpu_ms);
    Ok(total)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-041"))]
fn mixed_costs_include_one_baseline() {
    let cost = measure(
        &["a".into(), "b".into()],
        &["b".into()].into(),
        |names, allowed| {
            assert_eq!(allowed, names == ["b"]);
            let n = 10 + names.len() as u64;
            Ok(EvalCost {
                bytes: n,
                thunks: n,
                cpu_ms: n,
            })
        },
    )
    .unwrap();
    assert_eq!((cost.bytes, cost.thunks, cost.cpu_ms), (12, 12, 12));
}
