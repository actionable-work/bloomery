//! `bloomery daemon`: machine-wide commands that need no workspace.

use crate::{output, report_runtime_error, report_usage_error};
use bloomery_cli_types::{DaemonArgs, DaemonOperation};
use bloomery_daemon::{DaemonConfig, Listener, SOCKET_ENV, Shutdown, log::JsonLines, serve};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

pub(crate) fn run_daemon(
    args: DaemonArgs,
    json_mode: bool,
    color: output::ColorMode,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let command = args.operation.path();
    let socket = args.operation.socket();
    let Some(socket) = socket.or_else(|| std::env::var_os(SOCKET_ENV).map(PathBuf::from)) else {
        let message = format!("bloomery {command} needs --socket PATH or {SOCKET_ENV}");
        return report_usage_error(Some("daemon"), &message, json_mode, color, stdout, stderr);
    };
    match args.operation {
        DaemonOperation::Serve { config, .. } => {
            run_serve(socket, config, json_mode, stdout, stderr)
        }
        DaemonOperation::Status { .. } => run_status(socket, json_mode, stdout, stderr),
    }
}

fn run_serve(
    socket: PathBuf,
    config: Option<PathBuf>,
    json_mode: bool,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let fail = |message: String, stdout: &mut _, stderr: &mut _| {
        report_runtime_error("daemon", &message, json_mode, stdout, stderr)
    };
    let config = match config {
        Some(path) => match bloomery_daemon::config::load(&path) {
            Ok(config) => config,
            Err(error) => return fail(error.to_string(), stdout, stderr),
        },
        None => DaemonConfig::default(),
    };
    let shutdown = Shutdown::on_signals();
    // A socket unit that owns the path passes its listener; otherwise bind it.
    let listener = match Listener::activated(&socket) {
        Ok(Some(listener)) => listener,
        Ok(None) => match Listener::bind(&socket) {
            Ok(listener) => listener,
            Err(error) => return fail(error.to_string(), stdout, stderr),
        },
        Err(error) => return fail(error.to_string(), stdout, stderr),
    };
    let _ = writeln!(stderr, "bloomery daemon: serving on {}", socket.display());
    let log = Box::new(JsonLines::new(io::stderr()));
    let pressure = Box::new(bloomery_daemon::pressure::ProcPressure);
    match serve(listener, &config, &shutdown, log, pressure) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(error.to_string(), stdout, stderr),
    }
}

/// Print one read-only snapshot of the daemon at `socket`. Dispatch only:
/// the exchange, the table and the JSON envelope live in
/// `bloomery-daemon-status`.
fn run_status(
    socket: PathBuf,
    json_mode: bool,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    match bloomery_daemon_status::fetch_snapshot(&socket) {
        Ok(snapshot) => bloomery_daemon_status::report(&snapshot, json_mode, stdout, stderr),
        Err(error) => report_runtime_error("daemon", &error.to_string(), json_mode, stdout, stderr),
    }
}

#[cfg(test)]
mod tests;
