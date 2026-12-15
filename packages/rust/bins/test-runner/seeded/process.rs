// Opt-in process module for bloomery-test-runner. Keep the normal tool's
// sources (and therefore the store paths of its consumers) unchanged.
#[path = "ordinary.rs"]
mod ordinary;
pub use ordinary::{Run, capture};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

fn threads(seed: u64) -> u64 {
    1 << (seed.wrapping_sub(1) % 4)
}

fn shuffled(path: &str, seed: u64) -> Command {
    let mut command = Command::new(path);
    command
        .env("RUSTC_BOOTSTRAP", "1")
        .args([
            "--report-time",
            "-Z",
            "unstable-options",
            "--shuffle",
            "--shuffle-seed",
        ])
        .arg(seed.to_string())
        .arg("--test-threads")
        .arg(threads(seed).to_string())
        .process_group(0);
    command
}

pub fn test(path: &str, limit: Duration) -> io::Result<Run> {
    let settings = std::env::var("BLOOMERY_SCHEDULE").expect("seeded schedule");
    let (mode, value) = settings.split_once(':').expect("mode:value");
    let n: u64 = value.parse().expect("positive schedule value");
    let mut result = if mode == "soak" {
        Some(ordinary::test(path, limit)?)
    } else {
        None
    };
    let start = if result.is_some() { 1 } else { n };
    for seed in start..=n {
        if result.as_ref().is_some_and(|run| !run.success()) {
            break;
        }
        let mut run = capture(shuffled(path, seed), Some(limit))?;
        let mut log = result.take().map_or_else(Vec::new, |previous| {
            run.elapsed += previous.elapsed;
            run.cpu += previous.cpu;
            previous.log
        });
        log.extend_from_slice(
            format!("Bloomery {mode} seed {seed} threads {}\n", threads(seed)).as_bytes(),
        );
        log.append(&mut run.log);
        run.log = log;
        result = Some(run);
    }
    Ok(result.unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_selects_order_and_worker_count() {
        for (seed, count) in [(1, 1), (2, 2), (3, 4), (4, 8), (5, 1), (u64::MAX, 4)] {
            let cmd = shuffled("fixture", seed);
            let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
            assert!(args.ends_with(&[
                "--shuffle",
                "--shuffle-seed",
                &seed.to_string(),
                "--test-threads",
                &count.to_string()
            ]));
        }
    }
}
