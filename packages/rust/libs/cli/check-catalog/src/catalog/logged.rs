use super::*;
use bloomery_nix::OwnedCommand;
use std::process::ExitStatus;

type Reader = thread::JoinHandle<io::Result<()>>;

impl NixCli {
    pub(super) fn run_logged_command(&self, task: LoggedCommand<'_>) -> NixTaskResult<()> {
        match self.logged_status(&task) {
            Ok(Some(status)) if status.success() => NixTaskResult::Succeeded(()),
            Ok(Some(status)) => NixTaskResult::Failed {
                code: task.failure_code.to_owned(),
                message: format!("{} with {}", task.failure_description, status_text(status)),
            },
            Ok(None) => NixTaskResult::Canceled,
            Err(error) => NixTaskResult::OperationalError(error),
        }
    }

    fn logged_status(&self, task: &LoggedCommand<'_>) -> Result<Option<ExitStatus>, String> {
        let log = open_private_log(task.log_path, false)
            .map_err(|e| format!("unable to open retained task log: {e}"))?;
        let collector = task.progress.cloned();
        let mut command = input::command(task.program.unwrap_or(&self.executable), task.args)?;
        command.current_dir(task.root);
        configure_streams(&mut command, &log, collector.is_some())
            .map_err(|e| format!("unable to prepare retained task log: {e}"))?;
        let mut child =
            OwnedCommand::spawn(&mut command).map_err(|e| nix_start_error("task", e))?;
        let reader = collector.zip(child.stderr()).map(|(collector, pipe)| {
            thread::spawn(move || drain_progress_stderr(pipe, log, &collector))
        });
        let status = wait_for_task(&mut child, &task.cancellation, reader.as_ref());
        join_progress_stderr(reader).map_err(|e| format!("unable to retain Nix task log: {e}"))?;
        status.map_err(|e| format!("unable to wait for Nix task: {e}"))
    }
}

fn configure_streams(command: &mut Command, log: &File, progress: bool) -> io::Result<()> {
    let stderr = if progress {
        Stdio::piped()
    } else {
        log.try_clone()?.into()
    };
    command.stdout(log.try_clone()?).stderr(stderr);
    Ok(())
}

fn wait_for_task(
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

pub(super) fn open_private_log(path: &Path, append: bool) -> io::Result<File> {
    let file = private_open_options()
        .create(true)
        .truncate(!append)
        .append(append)
        .write(true)
        .open(path)?;
    restrict_to_owner(path)?;
    Ok(file)
}

/// Continuously drain a Nix progress pipe into the retained log and parser.
/// The first read, write, or flush failure is returned so retention failures
/// become operational errors; parser errors stay best-effort inside the
/// collector and cannot change the returned result.
pub(super) fn drain_progress_stderr<R: Read, W: Write>(
    mut pipe: R,
    mut log: W,
    collector: &NixProgressCollector,
) -> io::Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                log.write_all(&buffer[..count])?;
                collector.consume(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    log.flush()
}

fn join_progress_stderr(reader: Option<Reader>) -> io::Result<()> {
    match reader {
        None => Ok(()),
        Some(reader) => reader.join().unwrap_or_else(|_| {
            Err(io::Error::other(
                "Nix stderr reader terminated unexpectedly",
            ))
        }),
    }
}
