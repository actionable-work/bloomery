//! One independent process owns each service. Only the runner owns the
//! other end of its control socket, so even SIGKILL requests shutdown.
use super::process;
use std::fs;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::{fs::DirBuilderExt, process::CommandExt};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub const WORKER: &str = "__bloomery-service";

pub fn supervise() -> ExitCode {
    let Some(program) = std::env::args_os().nth(2) else {
        return ExitCode::FAILURE;
    };
    worker(Command::new(program), Duration::from_secs(10)).into()
}

pub(super) const TIMEOUT: u8 = 2;
pub(super) const UNCLEAN: u8 = 3;
pub(super) const EARLY: u8 = 4;

pub(crate) fn worker(mut service: Command, grace: Duration) -> u8 {
    let dir = std::env::temp_dir().join(format!("bloomery-service-{}", std::process::id()));
    if fs::DirBuilder::new().mode(0o700).create(&dir).is_err() {
        return 1;
    }
    let status = watch(service.current_dir(&dir), grace).unwrap_or(1);
    if fs::remove_dir_all(dir).is_err() && status == 0 {
        return 1;
    }
    status
}

enum Event {
    Stop,
    Exit,
}

fn watch(service: &mut Command, grace: Duration) -> io::Result<u8> {
    #[cfg(target_os = "linux")]
    process::protect(service)?;
    let (tx, rx) = mpsc::channel();
    let stop = tx.clone();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = stop.send(Event::Stop);
    });
    // Linux ties the parent-death signal to the spawning thread. Keep it alive through wait.
    let mut child = service
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(io::stdin().as_fd().try_clone_to_owned()?))
        .spawn()?;
    let group = child.id() as i32;
    let input = child.stdin.take();
    let waiter = thread::spawn(move || {
        let result = process::exited(group, false);
        let _ = tx.send(Event::Exit);
        result
    });
    let first = rx.recv();
    drop(input);
    let stopped = matches!(first, Ok(Event::Stop));
    let timed_out = stopped && rx.recv_timeout(grace).is_err();
    // Keep the leader waitable until its group can no longer receive signals.
    process::signal_group(group, 9);
    // The unreaped child may have moved to another group.
    let _ = child.kill();
    let observed = waiter.join();
    let status = child.wait()?;
    #[cfg(target_os = "linux")]
    process::drain()?;
    Ok(if !matches!(observed, Ok(Ok(true))) {
        1
    } else if !stopped {
        EARLY
    } else if timed_out {
        TIMEOUT
    } else if !status.success() {
        UNCLEAN
    } else {
        0
    })
}
