// Compiled as a child of single only for the two-stage runner.
use super::{BINARY, Program, complete, with_log};
use crate::{Run, compile, compiled, integration_name, ordered, process, replay_suite, report};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

type Listing = BTreeMap<String, Vec<String>>;
const UNIT: &str = "./_unit_test_runner";

pub(crate) fn main() -> io::Result<ExitCode> {
    let mut args = env::args().skip(1).peekable();
    let limit = Duration::from_secs(args.next().unwrap().parse().expect("timeout seconds"));
    let parallel = args.next().unwrap() == "parallel";
    let verify = args.next_if(|s| s == "--verify-single-program").is_some();
    let combine = verify || args.next_if(|s| s == "--single-program").is_some();
    let files: Vec<_> = args.by_ref().take_while(|s| s != "--").collect();
    let cores = env::var("NIX_BUILD_CORES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    let mut out = io::stdout().lock();
    let names: Vec<_> = files.iter().map(|file| integration_name(file)).collect();
    if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
        return Err(io::Error::other("duplicate integration target"));
    }
    if let Some(path) = env::var_os("BLOOMERY_TEST_MANIFEST") {
        let inventory: serde_json::Value = serde_json::from_reader(File::open(path)?)?;
        if inventory["directory"] != env::current_dir()?.to_string_lossy().as_ref()
            || inventory["files"] != serde_json::json!(files)
            || inventory["unit"].is_array() != Path::new(UNIT).is_file()
        {
            return Err(io::Error::other(
                "test directory or files differ from build",
            ));
        }
        return run(
            &mut out,
            names,
            inventory,
            limit,
            if parallel { cores } else { 1 },
            verify,
        );
    }
    let flags: Vec<_> = args.collect();
    let program = if combine {
        super::build(&mut out, &files, &flags, limit)?
    } else {
        Program::default()
    };
    let separate: Vec<_> = files
        .iter()
        .filter(|file| verify || !program.contains(integration_name(file)))
        .collect();
    let targets: Vec<_> = separate.iter().map(|file| integration_name(file)).collect();
    let builds = ordered(&separate, cores, |file| compile(file, &flags));
    if !compiled(&mut out, &targets, builds)? {
        return Ok(ExitCode::FAILURE);
    }
    let output = std::path::PathBuf::from(env::var_os("out").expect("out"));
    fs::create_dir_all(output.join("bin"))?;
    let unit = if Path::new(UNIT).is_file() {
        Some(complete::list(UNIT, limit)?)
    } else {
        None
    };
    if program.listed.is_empty() && Path::new(BINARY).exists() {
        fs::remove_file(output.join("bin").join(BINARY))?;
    }
    let listings = ordered(&targets, cores, |name| {
        let binary = format!("./_test_{name}");
        let tests = complete::list(&binary, limit)?;
        Ok::<_, io::Error>((name.to_string(), tests))
    })
    .into_iter()
    .collect::<io::Result<Listing>>()?;
    serde_json::to_writer(
        File::create(output.join("tests.json"))?,
        &serde_json::json!({
            "directory": env::current_dir()?, "files": files, "unit": unit,
            "shared": program.listed, "total": program.total, "separate": listings
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run(
    out: &mut impl Write,
    mut names: Vec<&str>,
    mut inventory: serde_json::Value,
    limit: Duration,
    jobs: usize,
    verify: bool,
) -> io::Result<ExitCode> {
    let program = Program {
        listed: serde_json::from_value(inventory["shared"].take())?,
        total: serde_json::from_value(inventory["total"].take())?,
    };
    let separate: Listing = serde_json::from_value(inventory["separate"].take())?;
    let replay = env::var("BLOOMERY_REPLAY").ok();
    let selected = |kind: &str, name: &str| {
        replay
            .as_ref()
            .is_none_or(|s| s == &format!("{kind}:{name}"))
    };
    let unit: Option<Vec<String>> = serde_json::from_value(inventory["unit"].take())?;
    let name = env::var("CRATE_NAME").expect("CRATE_NAME");
    let unit = unit.filter(|_| selected("unit", &name));
    names.retain(|name| selected("integration", name));
    if replay.is_some() && names.is_empty() && unit.is_none() {
        return Err(io::Error::other("unknown replay target"));
    }
    if let Some(listed) = unit {
        writeln!(out, "Running unit tests for {name}...")?;
        let result = process::test(UNIT, &[], limit)?;
        result.replay(out, "unit", &name, limit)?;
        if !result.success() {
            return Ok(ExitCode::FAILURE);
        }
        validate(&result, &listed)?;
    }
    let runs = ordered(&names, jobs, |&name| {
        let result = program.run(name, limit, verify)?;
        if result.success() {
            if let Some(shared) = program.listed.get(name) {
                let listed: Vec<_> = shared
                    .iter()
                    .map(|test| test[name.len() + 2..].to_owned())
                    .collect();
                validate(&result, &listed)?;
            } else {
                validate(&result, &separate[name])?;
            }
        }
        Ok(result)
    });
    let result = replay_suite(out, &names, runs, limit)?;
    if verify {
        program.verification_summary(out, &names)?;
    }
    Ok(result)
}

// Restoring module names changes byte offsets. Delimit restored passes by
// their summaries and require each one to report every listed result.
fn validate(run: &Run, listed: &[String]) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    let expected: BTreeSet<_> = listed.iter().map(String::as_str).collect();
    let mismatch = || with_log(io::Error::other("test inventory mismatch"), run);
    let log = String::from_utf8_lossy(&run.log);
    let mut passes = 0;
    let mut start = 0;
    let mut end = 0;
    for line in log.split_inclusive('\n') {
        end += line.len();
        if let Some((name, _)) = report::result(line.trim_end())
            && !seen.insert(name)
        {
            return Err(mismatch());
        }
        if line.starts_with("test result: ") {
            if seen != expected || seen.len() != listed.len() {
                return Err(mismatch());
            }
            complete::results(
                std::iter::once(&log.as_bytes()[start..end]),
                listed,
                listed,
                0,
                "",
            )
            .map_err(|_| mismatch())?;
            seen.clear();
            passes += 1;
            start = end;
        }
    }
    if passes != run.pass_ends.len() || !seen.is_empty() {
        return Err(mismatch());
    }
    Ok(())
}
