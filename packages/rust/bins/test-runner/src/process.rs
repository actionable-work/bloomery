use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::os::unix::process::CommandExt;
use std::process::{self, Child, Command, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, thread};

pub struct Run {
    pub log: Vec<u8>,
    pub elapsed: Duration,
    // None means we killed this binary at the deadline. A test can itself
    // exit with any code, including 124 or 137.
    pub exit: Option<ExitStatus>,
}

impl Run {
    pub fn success(&self) -> bool {
        self.exit.is_some_and(|exit| exit.success())
    }
}

pub fn test(path: &str, limit: Duration) -> io::Result<Run> {
    let mut command = Command::new(path);
    command
        .env("RUSTC_BOOTSTRAP", "1")
        .args(["--report-time", "-Z", "unstable-options"])
        .process_group(0);
    capture(command, Some(limit))
}

// One shared file offset preserves interleaved writes and avoids blocking on
// pipe buffers or descendants that inherit the descriptors.
fn buffer() -> io::Result<File> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = env::temp_dir().join(format!("bloomery-{}-{id}", process::id()));
    let file = File::create_new(&path)?;
    fs::remove_file(path)?;
    Ok(file)
}

pub fn capture(mut command: Command, limit: Option<Duration>) -> io::Result<Run> {
    let mut file = buffer()?;
    command.stdout(file.try_clone()?).stderr(file.try_clone()?);
    let start = Instant::now();
    let mut child = command.spawn()?;
    let exit = match limit {
        Some(limit) => wait(&mut child, start, limit)?,
        None => Some(child.wait()?),
    };
    let elapsed = start.elapsed();
    file.rewind()?;
    let mut log = Vec::new();
    file.read_to_end(&mut log)?;
    Ok(Run { log, elapsed, exit })
}

fn wait(child: &mut Child, start: Instant, limit: Duration) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = limit.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            // The unreaped child owns this process group. Include any helpers
            // it spawned, falling back to a direct kill if kill is unavailable.
            let group = format!("-{}", child.id());
            if !Command::new("kill")
                .args(["-KILL", "--", &group])
                .status()
                .is_ok_and(|s| s.success())
            {
                child.kill()?;
            }
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(poll_interval(remaining));
    }
}

fn poll_interval(remaining: Duration) -> Duration {
    remaining.min(Duration::from_millis(50))
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-069"))]
fn polling_respects_the_deadline() {
    assert_eq!(
        poll_interval(Duration::from_secs(1)),
        Duration::from_millis(50)
    );
    assert_eq!(
        poll_interval(Duration::from_millis(3)),
        Duration::from_millis(3)
    );
    assert_eq!(poll_interval(Duration::ZERO), Duration::ZERO);
}
