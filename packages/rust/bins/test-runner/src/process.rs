use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::os::unix::process::CommandExt;
use std::process::{self, Child, Command, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, thread};

pub struct Run {
    // Byte boundaries survive partial lines and arbitrary child output.
    pub pass_ends: Vec<usize>,
    pub log: Vec<u8>,
    pub cpu: Duration,
    pub elapsed: Duration,
    // None means we killed this binary at the deadline. A test can itself
    // exit with any code, including 124 or 137.
    pub exit: Option<ExitStatus>,
}

impl Run {
    pub fn passes(&self) -> impl Iterator<Item = &[u8]> {
        self.pass_ends.iter().scan(0, |start, &end| {
            let bytes = &self.log[*start..end];
            *start = end;
            Some(bytes)
        })
    }

    pub fn success(&self) -> bool {
        self.exit.is_some_and(|exit| exit.success())
    }
}

pub fn test(path: &str, filters: &[String], limit: Duration) -> io::Result<Run> {
    let mut command = Command::new(path);
    command.args(filters);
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
    let (exit, cpu) = match limit {
        Some(limit) => wait(&mut child, start, limit)?,
        None => (Some(child.wait()?), Duration::ZERO),
    };
    let elapsed = start.elapsed();
    file.rewind()?;
    let mut log = Vec::new();
    file.read_to_end(&mut log)?;
    Ok(Run {
        pass_ends: vec![log.len()],
        log,
        elapsed,
        exit,
        cpu,
    })
}

fn wait(
    child: &mut Child,
    start: Instant,
    limit: Duration,
) -> io::Result<(Option<ExitStatus>, Duration)> {
    loop {
        if let Some((status, cpu)) = reap(child.id(), true)? {
            return Ok((Some(status), cpu));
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
            loop {
                if let Some((_, cpu)) = reap(child.id(), false)? {
                    return Ok((None, cpu));
                }
            }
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

// The supported Linux and Darwin ABIs start rusage with two timevals,
// followed by fourteen long counters. Darwin uses a 32-bit suseconds_t.
#[repr(C)]
#[derive(Default)]
struct Timeval {
    seconds: std::ffi::c_long,
    #[cfg(target_os = "macos")]
    micros: i32,
    #[cfg(not(target_os = "macos"))]
    micros: std::ffi::c_long,
}
impl Timeval {
    fn duration(&self) -> Duration {
        Duration::from_secs(self.seconds as u64) + Duration::from_micros(self.micros as u64)
    }
}
#[repr(C)]
#[derive(Default)]
struct Usage {
    user: Timeval,
    system: Timeval,
    counters: [std::ffi::c_long; 14],
}

fn reap(pid: u32, poll: bool) -> io::Result<Option<(ExitStatus, Duration)>> {
    use std::os::unix::process::ExitStatusExt;
    unsafe extern "C" {
        fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut Usage) -> i32;
    }
    let mut status = 0;
    let mut usage = Usage::default();
    const WNOHANG: i32 = 1;
    // SAFETY: both output pointers remain valid throughout this call.
    // This is the only waiter for this child while polling the deadline.
    let result = unsafe {
        wait4(
            pid as i32,
            &mut status,
            if poll { WNOHANG } else { 0 },
            &mut usage,
        )
    };
    match result {
        -1 => {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                Ok(None)
            } else {
                Err(e)
            }
        }
        0 => Ok(None),
        _ => Ok(Some((
            ExitStatus::from_raw(status),
            usage.user.duration() + usage.system.duration(),
        ))),
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-033"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-040"))]
fn reaps_only_the_requested_child() {
    let mut command = Command::new("sh");
    command.args([
        "-c",
        "i=0; while [ $i -lt 10000 ]; do i=$((i+1)); done; exit 7",
    ]);
    let run = capture(command, Some(Duration::from_secs(10))).unwrap();
    assert_eq!(run.exit.unwrap().code(), Some(7));
    assert!(run.cpu > Duration::ZERO);
}
