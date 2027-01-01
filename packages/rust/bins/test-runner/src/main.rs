mod process;
mod report;
mod single;
#[cfg(test)]
mod tests;

use std::env;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use process::Run;

fn main() -> io::Result<ExitCode> {
    let mut args = env::args().skip(1).peekable();
    let limit = Duration::from_secs(args.next().unwrap().parse().expect("timeout seconds"));
    let parallel = args.next().unwrap() == "parallel";
    let verify = args
        .next_if(|arg| arg == "--verify-single-program")
        .is_some();
    let combine = verify || args.next_if(|arg| arg == "--single-program").is_some();
    let mut files: Vec<_> = args.by_ref().take_while(|arg| arg != "--").collect();
    let flags: Vec<_> = args.collect();
    let cores = env::var("NIX_BUILD_CORES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    let mut out = io::stdout().lock();

    let replay = env::var("BLOOMERY_REPLAY").ok();
    // Replay the original shared program, including helper collisions and fallbacks.
    let replay_inputs = (combine && replay.is_some()).then(|| files.clone());
    if let Some(selector) = &replay {
        files.retain(|file| selector == &format!("integration:{}", integration_name(file)));
    }
    if Path::new("_unit_test_runner").is_file()
        && replay
            .as_ref()
            .is_none_or(|s| s == &format!("unit:{}", env::var("CRATE_NAME").unwrap_or_default()))
    {
        let name = env::var("CRATE_NAME").expect("CRATE_NAME");
        writeln!(out, "Running unit tests for {name}...")?;
        let run = process::test("./_unit_test_runner", &[], limit)?;
        run.replay(&mut out, "unit", &name, limit)?;
        if !run.success() {
            return Ok(ExitCode::FAILURE);
        }
    }

    let names: Vec<_> = files.iter().map(|file| integration_name(file)).collect();
    for (file, name) in files.iter().zip(&names) {
        writeln!(out, "Compiling integration test {name} from {file}...")?;
    }
    let jobs = if parallel { cores } else { 1 };
    let program = if combine && !files.is_empty() {
        let inputs = replay_inputs.as_deref().unwrap_or(&files);
        single::build(&mut out, inputs, &flags, limit)?
    } else {
        single::Program::default()
    };
    if verify {
        for name in &names {
            if !program.contains(name) {
                writeln!(
                    out,
                    "Verification skipped for {name} (separate program only)"
                )?;
            }
        }
    }
    let separate: Vec<_> = files
        .iter()
        .filter(|file| verify || !program.contains(integration_name(file)))
        .collect();
    let builds = ordered(&separate, cores, |file| compile(file, &flags));
    let separate_names: Vec<_> = separate.iter().map(|file| integration_name(file)).collect();
    if !compiled(&mut out, &separate_names, builds)? {
        return Ok(ExitCode::FAILURE);
    }
    let runs = ordered(&names, jobs, |name| program.run(name, limit, verify));
    let result = replay_suite(&mut out, &names, runs, limit)?;
    if verify {
        program.verification_summary(&mut out, &names)?;
    }
    Ok(result)
}

fn integration_name(file: &str) -> &str {
    let path = Path::new(file);
    let name = if path.ends_with("main.rs") && path.parent() != Some(Path::new("tests")) {
        path.parent().unwrap().file_name()
    } else {
        path.file_stem()
    };
    name.unwrap().to_str().unwrap()
}

fn compile(file: &str, flags: &[String]) -> io::Result<Run> {
    let name = integration_name(file);
    let mut command = Command::new(env::var_os("RUSTC").expect("RUSTC"));
    command
        .env("CARGO_CRATE_NAME", name)
        .args(["--test", file, "--crate-name", name])
        .args(flags)
        .arg("-o")
        .arg(format!("_test_{name}"));
    process::capture(command, None)
}

// Workers pull the next available job, writing to its original slot. No worker
// waits for an earlier, slower binary before taking another job.
fn ordered<T: Sync, R: Send>(items: &[T], jobs: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let mut slots: Vec<_> = items.iter().map(|_| None).collect();
    let queue = Mutex::new(items.iter().zip(&mut slots));
    thread::scope(|scope| {
        for _ in 0..jobs.max(1).min(items.len()) {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().unwrap().next();
                    let Some((item, slot)) = next else { break };
                    *slot = Some(work(item));
                }
            });
        }
    });
    slots.into_iter().map(Option::unwrap).collect()
}

fn compiled(
    out: &mut impl Write,
    names: &[&str],
    builds: Vec<io::Result<Run>>,
) -> io::Result<bool> {
    let mut success = true;
    for (name, build) in names.iter().zip(builds) {
        match build {
            Ok(run) => {
                out.write_all(&run.log)?;
                if run.success() {
                    continue;
                }
            }
            Err(error) => writeln!(out, "{error}")?,
        }
        writeln!(out, "Integration test {name} failed to compile")?;
        success = false;
    }
    Ok(success)
}

fn replay_suite(
    out: &mut impl Write,
    names: &[&str],
    runs: Vec<io::Result<Run>>,
    limit: Duration,
) -> io::Result<ExitCode> {
    let mut failed = Vec::new();
    for (&name, result) in names.iter().zip(runs) {
        writeln!(out, "Running integration test {name}...")?;
        match result {
            Ok(run) => {
                run.replay(out, "integration", name, limit)?;
                if run.success() {
                    continue;
                }
            }
            Err(error) => writeln!(out, "{error}")?,
        }
        failed.push(name);
    }
    if failed.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        writeln!(out, "Failed integration tests: {}", failed.join(" "))?;
        Ok(ExitCode::FAILURE)
    }
}
