//! Retain the output of a supervised task in a private log.
use crate::interrupt::CancellationToken;
use crate::private_file::{private_open_options, restrict_to_owner};
use bloomery_nix::OwnedCommand;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::Duration;

/// The thread draining a task's piped stderr.
pub type Reader = thread::JoinHandle<io::Result<()>>;

pub fn open_private_log(path: &Path, append: bool) -> io::Result<File> {
    let file = private_open_options()
        .create(true)
        .truncate(!append)
        .append(append)
        .write(true)
        .open(path)?;
    restrict_to_owner(path)?;
    Ok(file)
}

/// Send output to `log`, piping stderr when the caller also reads progress.
pub fn configure_streams(command: &mut Command, log: &File, progress: bool) -> io::Result<()> {
    let stderr = if progress {
        Stdio::piped()
    } else {
        log.try_clone()?.into()
    };
    command.stdout(log.try_clone()?).stderr(stderr);
    Ok(())
}

/// The task's status, or `None` after cancellation stopped it.
pub fn wait_for_task(
    child: &mut OwnedCommand,
    cancellation: &CancellationToken,
    reader: Option<&Reader>,
) -> io::Result<Option<ExitStatus>> {
    while !cancellation.is_canceled() {
        // A grandchild can hold the pipe open. Keep the group cancellable until EOF.
        if reader.is_none_or(|r| r.is_finished()) {
            match child.try_wait() {
                Ok(None) => {}
                Ok(status) => return Ok(status),
                Err(error) => {
                    child.terminate();
                    return Err(error);
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    child.terminate();
    Ok(None)
}

/// Drain a progress pipe into the retained log, showing each block to `see`.
/// The first read, write, or flush failure is returned so retention failures
/// become operational errors; what `see` makes of the bytes cannot change the
/// returned result.
pub fn drain<R: Read, W: Write>(mut pipe: R, mut log: W, see: impl Fn(&[u8])) -> io::Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                log.write_all(&buffer[..count])?;
                see(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    log.flush()
}

pub fn join_reader(reader: Option<Reader>) -> io::Result<()> {
    match reader {
        None => Ok(()),
        Some(reader) => reader.join().unwrap_or_else(|_| {
            Err(io::Error::other(
                "Nix stderr reader terminated unexpectedly",
            ))
        }),
    }
}
