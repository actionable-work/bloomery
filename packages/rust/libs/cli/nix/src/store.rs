//! Store paths, derivation paths, and `nix` invocation details.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;

/// `nix derivation show` of one catalog record attribute.
pub fn record_args(output: &str, system: &str) -> Vec<OsString> {
    vec![
        OsString::from("derivation"),
        OsString::from("show"),
        OsString::from("--no-write-lock-file"),
        OsString::from("--no-update-lock-file"),
        OsString::from(format!(".#{output}.{system}")),
    ]
}

/// Realize a recorded formatter from its derivation without flake evaluation.
pub fn formatter_build_args(derivation: &str) -> Vec<OsString> {
    vec![
        OsString::from("build"),
        OsString::from("--no-link"),
        OsString::from(format!("{derivation}^out")),
    ]
}

pub fn metadata_args() -> Vec<OsString> {
    ["derivation", "show"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

pub fn validity_args() -> Vec<OsString> {
    ["path-info", "--json", "--stdin", "--offline"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

pub fn format_args() -> Vec<OsString> {
    ["fmt", "--no-write-lock-file", "--no-update-lock-file"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

/// Divide the available cores among the jobs in this invocation.
pub fn parallelism_args(jobs: u32, configured: usize) -> [OsString; 4] {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let jobs = jobs.max(1);
    let per_job = cores_per_job(cores, jobs, configured);
    [
        "--max-jobs".into(),
        jobs.to_string().into(),
        "--cores".into(),
        per_job.to_string().into(),
    ]
}

// Ask Nix to resolve includes and environment overrides once per run.
pub fn configured_cores(executable: &std::ffi::OsStr, root: &Path) -> Option<usize> {
    let output = std::process::Command::new(executable)
        .current_dir(root)
        .args(["config", "show", "cores"])
        .output()
        .ok()?;
    output.status.success().then_some(())?;
    std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub fn cores_per_job(available: usize, jobs: u32, configured: usize) -> usize {
    let per_job = (available / jobs as usize).max(1);
    if configured == 0 {
        per_job
    } else {
        per_job.min(configured)
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-010"))]
fn granted_jobs_respect_lower_configured_cores() {
    assert_eq!(cores_per_job(32, 4, 2), 2);
    assert_eq!(cores_per_job(32, 4, 0), 8);
    assert_eq!(cores_per_job(2, 4, 8), 1);
}

/// Arguments for one batched build of `derivations`, optionally keeping the
/// outputs rooted at a caller-owned link. `max_jobs` is the daemon's grant;
/// without one no `--max-jobs` is passed and the user's `nix.conf` applies.
pub fn batch_build_args(
    derivations: &[String],
    fail_fast: bool,
    link: Option<&Path>,
    max_jobs: Option<(u32, usize)>,
) -> Vec<OsString> {
    let mut args = vec![OsString::from("build")];
    match link {
        Some(path) => args.extend(["--out-link".into(), path.as_os_str().to_owned()]),
        None => args.push("--no-link".into()),
    }
    args.extend([
        OsString::from("--no-write-lock-file"),
        OsString::from("--no-update-lock-file"),
    ]);
    if let Some((jobs, configured)) = max_jobs {
        args.extend(parallelism_args(jobs, configured));
    }
    if !fail_fast {
        args.push(OsString::from("--keep-going"));
    }
    let mut seen = BTreeSet::new();
    args.extend(
        derivations
            .iter()
            .filter(|drv| seen.insert(*drv))
            .map(|derivation| OsString::from(format!("{derivation}^*"))),
    );
    args
}

fn store_prefix() -> &'static str {
    static PREFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PREFIX.get_or_init(|| {
        let path = std::env::var("NIX_STORE_DIR").unwrap_or_else(|_| "/nix/store".into());
        format!("{}/", path.trim_end_matches('/'))
    })
}

/// Whether `value` is an absolute path inside the Nix store.
pub fn is_store_path(value: &str) -> bool {
    value.starts_with(store_prefix())
}

/// Prefix a store-relative name with the store directory when it lacks one.
pub fn full_store_path(value: &str) -> String {
    if is_store_path(value) {
        value.to_owned()
    } else {
        format!("{}{value}", store_prefix())
    }
}

/// Whether `path` is one absolute `.drv` store path with no unsafe characters.
pub fn valid_derivation_path(path: &str) -> bool {
    let Some(name) = path.strip_prefix(store_prefix()) else {
        return false;
    };
    !name.is_empty()
        && name.ends_with(".drv")
        && !name.chars().any(|character| {
            character.is_control() || character.is_whitespace() || character == '/'
        })
}

/// Extract the derivation named by a `nix build` "Cannot build '…'" line.
pub fn parse_cannot_build(line: &str) -> Option<String> {
    let start = line.find("Cannot build '")? + "Cannot build '".len();
    let rest = &line[start..];
    let end = rest.find('\'')?;
    let derivation = &rest[..end];
    valid_derivation_path(derivation).then(|| derivation.to_owned())
}

/// Read one `{ success; drvPath; }` entry produced by a `tryEval drvPath`
/// projection: whether evaluation succeeded, and the derivation path when it
/// is a valid one.
pub fn evaluated_derivation(entry: &serde_json::Value) -> (bool, Option<String>) {
    let success = entry
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let derivation = entry
        .get("drvPath")
        .and_then(serde_json::Value::as_str)
        .filter(|path| valid_derivation_path(path))
        .map(str::to_owned);
    (success, derivation)
}

/// `nix eval` arguments that never write or update the flake lock file.
pub fn eval_base_args() -> Vec<OsString> {
    ["eval", "--no-write-lock-file", "--no-update-lock-file"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{full_store_path, parse_cannot_build, valid_derivation_path};

    #[test]
    fn store_paths_are_absolute_and_derivations_are_validated() {
        assert_eq!(full_store_path("abc-x.drv"), "/nix/store/abc-x.drv");
        assert_eq!(full_store_path("/nix/store/abc-x"), "/nix/store/abc-x");
        assert!(valid_derivation_path("/nix/store/abc-x.drv"));
        assert!(!valid_derivation_path("/nix/store/abc-x"));
        assert!(!valid_derivation_path("/nix/store/a b.drv"));
        assert!(!valid_derivation_path("/tmp/abc-x.drv"));
        assert_eq!(
            parse_cannot_build("error: Cannot build '/nix/store/abc-x.drv'."),
            Some("/nix/store/abc-x.drv".to_owned())
        );
        assert_eq!(parse_cannot_build("error: Cannot build 'nope'."), None);
    }
}

/// Leave ample room for flags, argv pointers and the inherited environment.
pub const INLINE_BYTES: usize = 16 * 1024;

/// For commands with store installables, use Nix's whitespace-separated
/// stdin protocol once the inline budget is exhausted.
pub fn installable_input(args: &mut Vec<OsString>) -> Result<Option<String>, String> {
    if args.iter().map(|a| a.len() + 1).sum::<usize>() <= INLINE_BYTES {
        return Ok(None);
    }
    let store_path = |a: &OsString| a.as_encoded_bytes().starts_with(store_prefix().as_bytes());
    let start = args
        .iter()
        .position(store_path)
        .ok_or("missing store paths in large Nix invocation")?;
    let count = args[start..].iter().take_while(|a| store_path(a)).count();
    let mut input = String::new();
    for arg in args.drain(start..start + count) {
        let path = arg.to_str().ok_or("invalid store path encoding")?;
        if path.contains(char::is_whitespace) {
            return Err("invalid whitespace in Nix installable".into());
        }
        input.push_str(path);
        input.push('\n');
    }
    if args.iter().map(|a| a.len() + 1).sum::<usize>() > INLINE_BYTES {
        return Err("expected store installables for large Nix invocation".into());
    }
    args.push("--stdin".into());
    Ok(Some(input))
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-052"))]
fn large_build_streams_all_installables_in_order() {
    let paths: Vec<_> = (0..12000)
        .map(|i| format!("/nix/store/{i}-{}.drv", "x".repeat(180)))
        .collect();
    let mut args = batch_build_args(&paths, false, None, Some((3, 0)));
    let input = installable_input(&mut args).unwrap().unwrap();
    assert!(input.len() > 2 * 1024 * 1024);
    assert!(input.lines().eq(paths.iter().map(|p| format!("{p}^*"))));
    assert_eq!(args.last().unwrap(), "--stdin");
    assert!(args.iter().map(|a| a.len() + 1).sum::<usize>() < INLINE_BYTES);
}

/// Bound argv even on hosts with small argument limits. Callers keep any
/// per-path metadata alongside each argument, in the original order.
pub fn store_path_batches<T>(
    mut paths: &[T],
    path: impl Fn(&T) -> &str,
) -> impl Iterator<Item = &[T]> {
    std::iter::from_fn(move || {
        let mut bytes = 0;
        let mut count = 0;
        for entry in paths.iter().take(1024) {
            bytes += path(entry).len() + 1 + size_of::<usize>();
            if bytes > 96 * 1024 && count != 0 {
                break;
            }
            count += 1;
        }
        let (batch, rest) = paths.split_at(count);
        paths = rest;
        (!batch.is_empty()).then_some(batch)
    })
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-058"))]
fn store_batches_fill_both_limits_in_order() {
    let short = vec!["x"; 1025];
    let sizes = |paths: &[&str]| {
        store_path_batches(paths, |s| *s)
            .map(<[_]>::len)
            .collect::<Vec<_>>()
    };
    assert_eq!(sizes(&short), [1024, 1]);
    let long = "x".repeat(96 * 1024 - 2 * (1 + size_of::<usize>()) - 1);
    let oversized = "x".repeat(96 * 1024);
    let paths = ["a", &long, "b", &oversized, "c"];
    assert_eq!(sizes(&paths), [2, 1, 1, 1]);
    assert!(sizes(&[]).is_empty());
    let records = [("b", 2), ("a", 1), ("b", 3)];
    assert_eq!(
        store_path_batches(&records, |r| r.0)
            .flatten()
            .copied()
            .collect::<Vec<_>>(),
        records
    );
}

/// A successful check reports only invalid paths. Never infer validity from
/// a failed process or a response that does not match the requested paths.
pub fn valid_paths(
    program: &std::ffi::OsStr,
    root: &Path,
    paths: &[String],
    jobs: usize,
    canceled: impl Fn() -> bool + Sync,
) -> Result<BTreeSet<String>, String> {
    query_batches(paths, jobs, |batch| {
        let mut valid = BTreeSet::new();
        if canceled() {
            return Err("store query canceled".into());
        }
        let result = crate::cancellable_output(
            std::process::Command::new(program)
                .current_dir(root)
                .args(["--check-validity", "--print-invalid"])
                .args(batch),
            &canceled,
        )
        .map_err(|e| crate::nix_start_error("output validity", e))?;
        if !result.status.success() {
            return Err(format!(
                "store validity query failed ({}): {}",
                result.status,
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
        valid.extend(batch.iter().copied().cloned());
        for path in std::str::from_utf8(&result.stdout)
            .map_err(|e| e.to_string())?
            .lines()
        {
            if batch
                .binary_search_by(|item| item.as_str().cmp(path))
                .is_err()
                || !valid.remove(path)
            {
                return Err(format!("unexpected invalid store path {path}"));
            }
        }
        Ok(valid)
    })
}

type Validity = Result<BTreeSet<String>, String>;

fn query_batches(
    paths: &[String],
    jobs: usize,
    query: impl Fn(&[&String]) -> Validity + Sync,
) -> Validity {
    let unique = paths
        .iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let batches = store_path_batches(&unique, |path| path.as_str()).collect::<Vec<_>>();
    let mut valid = BTreeSet::new();
    for group in batches.chunks(jobs.clamp(1, 4)) {
        if let [batch] = group {
            valid.append(&mut query(batch)?);
        } else {
            std::thread::scope(|scope| {
                let workers = group
                    .iter()
                    .map(|batch| scope.spawn(|| query(batch)))
                    .collect::<Vec<_>>();
                for worker in workers {
                    valid.append(&mut worker.join().expect("store query worker panicked")?);
                }
                Ok::<_, String>(())
            })?;
        }
    }
    Ok(valid)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-059"))]
fn validity_queries_share_the_local_limit() {
    use std::sync::{Condvar, Mutex};
    let mut paths = (0..4097).map(|i| format!("{i:04}")).collect::<Vec<_>>();
    paths.extend_from_within(0..1024);
    for (jobs, width) in [(1, 1), (2, 2), (8, 4)] {
        // The first group must be running together before any member returns.
        let started = Mutex::new(0);
        let ready = Condvar::new();
        let result = query_batches(&paths, jobs, |batch| {
            let mut n = started.lock().unwrap();
            *n += 1;
            ready.notify_all();
            let (guard, _) = ready
                .wait_timeout_while(n, std::time::Duration::from_secs(10), |n| *n < width)
                .unwrap();
            assert!(*guard >= width);
            Ok(batch.iter().copied().cloned().collect())
        });
        assert_eq!(result.unwrap(), paths.iter().cloned().collect());
        assert_eq!(started.into_inner().unwrap(), 5);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-060"))]
fn validity_error_discards_a_whole_lookup_and_stops_after_the_group() {
    let paths = (0..4097).map(|i| format!("{i:04}")).collect::<Vec<_>>();
    for (jobs, width) in [(1, 1), (2, 2), (32, 4)] {
        let queried = std::sync::Mutex::new(Vec::new());
        let result = query_batches(&paths, jobs, |batch| {
            queried.lock().unwrap().push(batch[0].clone());
            Err(batch[0].clone())
        });
        assert_eq!(result, Err("0000".into()));
        let mut starts = queried.into_inner().unwrap();
        starts.sort();
        assert_eq!(starts, ["0000", "1024", "2048", "3072"][..width]);
    }
}
