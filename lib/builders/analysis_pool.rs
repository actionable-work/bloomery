//! Run independent metadata compilations for the unused dependency check.
use std::fs::{self, File, TryLockError};
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};
use std::{env, thread};

fn size(path: impl AsRef<Path>) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

#[derive(Clone, Copy)]
struct Sample {
    load: Option<(usize, f32)>,
    mib: usize,
}

fn cpu() -> Option<(usize, f32)> {
    // Field four includes this probe among the runnable tasks.
    let load = fs::read_to_string("/proc/loadavg").ok()?;
    let tasks = load.split_whitespace().nth(3)?.split_once('/')?.0;
    let running = tasks.parse::<usize>().ok()?.saturating_sub(1);
    let psi = fs::read_to_string("/proc/pressure/cpu").ok()?;
    let avg = psi.strip_prefix("some avg10=")?.split_whitespace().next()?;
    Some((running, avg.parse().ok()?))
}

fn sample() -> Option<Sample> {
    let mem = fs::read_to_string("/proc/meminfo").ok()?;
    let free = mem.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kib = free
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse::<usize>()
        .ok()?;
    Some(Sample {
        load: cpu(),
        mib: kib / 1024,
    })
}

const COMPILER_MIB: usize = 1536;

fn admit(active: usize, cap: usize, reading: Option<Sample>, slots: usize, backlog: bool) -> bool {
    let Some(s) = reading else { return false };
    if active >= cap || slots == 0 || s.mib < 512 + slots * COMPILER_MIB {
        return false;
    }
    active == 1
        || s.load.is_some_and(|(running, pressure)| {
            // Leave an extra CPU free under sustained contention.
            let free = running.max(active) + usize::from(pressure >= 20.) < cap;
            free || (backlog && running < 2 * cap && active < cap / 2)
        })
}

fn backlogged(age: Duration, pending: usize, active: usize) -> bool {
    age >= Duration::from_secs(2) && pending >= active
}

// Each empty directory is a distinct, immutable inode shared by bind mounts
// of the same tool output. Claim before counting so racing probes see us.
// Count the entire pool even after available memory drops. Close on release.
fn reserve(root: &Path) -> Option<(File, usize)> {
    let mut slot = None;
    let mut count = 0;
    for entry in fs::read_dir(root).ok()? {
        let file = File::open(entry.ok()?.path()).ok()?;
        match file.try_lock() {
            Ok(()) if slot.is_none() => slot = Some(file),
            Ok(()) => continue,
            Err(TryLockError::WouldBlock) => (),
            Err(_) => return None,
        }
        count += 1;
    }
    Some((slot?, count))
}

const RETRY: Duration = Duration::from_millis(100);

fn acquire<P>(
    active: usize,
    cap: usize,
    backlog: bool,
    read: impl Fn() -> Option<Sample>,
    claim: impl FnOnce() -> Option<(P, usize)>,
) -> Option<Option<P>> {
    // The first compiler always runs. Count it against other pools if possible.
    if active == 0 {
        return Some(claim().map(|(token, _)| token));
    }
    // Reject obvious misses before scanning the shared directories.
    if !admit(active, cap, read(), active + 1, backlog) {
        return None;
    }
    let (token, count) = claim()?;
    admit(active, cap, read(), count, backlog).then_some(Some(token))
}

fn main() -> std::io::Result<std::process::ExitCode> {
    use std::process::{Command, ExitCode};
    let mut args = env::args().skip(1);
    let root = args.next().expect("missing slots");
    let script = args.next().expect("missing compiler command");
    let units: Vec<_> = args.enumerate().collect();
    let cap = thread::available_parallelism().map_or(1, |n| n.get());
    let start = Instant::now();
    let results = drain(
        &units,
        cap,
        |(_, path)| size(path),
        |(index, _)| {
            Command::new("bash")
                .args(["-c", &script])
                .arg((index + 1).to_string())
                .output()
        },
        |active, pending| {
            acquire(
                active,
                cap,
                backlogged(start.elapsed(), pending, active),
                sample,
                || reserve(Path::new(&root)),
            )
        },
        Duration::from_millis(1),
    );
    let mut status = ExitCode::SUCCESS;
    for result in results {
        let output = result?;
        print!("{}", String::from_utf8_lossy(&output.stdout));
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        if !output.status.success() {
            status = ExitCode::FAILURE;
        }
    }
    Ok(status)
}

fn drain<T: Sync, R: Send, P: Send>(
    items: &[T],
    cap: usize,
    weight: impl Fn(&T) -> u64,
    work: impl Fn(&T) -> R + Sync,
    probe: impl Fn(usize, usize) -> Option<P>,
    stagger: Duration,
) -> Vec<R> {
    let mut results: Vec<_> = items.iter().map(|_| None).collect();
    let mut jobs: Vec<_> = items.iter().zip(&mut results).collect();
    jobs.sort_by_cached_key(|(item, _)| std::cmp::Reverse(weight(item)));
    let queue = Mutex::new(jobs.into_iter());
    let empty = Condvar::new();
    let take = || {
        let mut pending = queue.lock().unwrap();
        let job = pending.next();
        if pending.len() == 0 {
            empty.notify_one();
        }
        job
    };
    let failure = Mutex::new(None);
    let run = |job, _reservation: P| {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for (item, slot) in std::iter::once(job).chain(std::iter::from_fn(take)) {
                *slot = Some(work(item));
            }
        }));
        if let Err(payload) = outcome {
            // The coordinator may be waiting for the only worker to drain the queue.
            failure.lock().unwrap().get_or_insert(payload);
            *queue.lock().unwrap() = Vec::new().into_iter();
            empty.notify_one();
        }
    };
    thread::scope(|scope| {
        let mut active = 0;
        // Assign one item to each initial worker before any can take a second.
        let mut pending = queue.lock().unwrap();
        while active < cap.max(1) && pending.len() > 0 {
            let delay = if let Some(token) = probe(active, pending.len()) {
                let job = pending.next().unwrap();
                let run = &run;
                scope.spawn(move || run(job, token));
                active += 1;
                if active < 2 {
                    continue;
                }
                stagger
            } else {
                RETRY
            };
            if active < cap && !delay.is_zero() {
                pending = empty
                    .wait_timeout_while(pending, delay, |q| q.len() > 0)
                    .unwrap()
                    .0;
            }
        }
    });
    if let Some(payload) = failure.into_inner().unwrap() {
        std::panic::resume_unwind(payload);
    }
    results.into_iter().map(Option::unwrap).collect()
}

#[cfg(test)]
mod analysis_pool_tests;
