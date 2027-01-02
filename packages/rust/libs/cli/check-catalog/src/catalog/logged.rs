use super::*;
use bloomery_check_support::task_log::{self, configure_streams, join_reader, wait_for_task};
use bloomery_nix::OwnedCommand;
use std::process::ExitStatus;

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

    pub(super) fn logged_status(
        &self,
        task: &LoggedCommand<'_>,
    ) -> Result<Option<ExitStatus>, String> {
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
        join_reader(reader).map_err(|e| format!("unable to retain Nix task log: {e}"))?;
        status.map_err(|e| format!("unable to wait for Nix task: {e}"))
    }
}

/// Continuously drain a Nix progress pipe into the retained log and parser.
pub(super) fn drain_progress_stderr<R: Read, W: Write>(
    pipe: R,
    log: W,
    collector: &NixProgressCollector,
) -> io::Result<()> {
    task_log::drain(pipe, log, |bytes| collector.consume(bytes))
}
