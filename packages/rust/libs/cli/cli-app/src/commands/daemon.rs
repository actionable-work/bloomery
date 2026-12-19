//! `bloomery daemon`: machine-wide commands that need no workspace.

use crate::{output, report_runtime_error, report_usage_error};
use bloomery_cli_types::{DaemonArgs, DaemonOperation};
use bloomery_daemon::log::JsonLines;
use bloomery_daemon::{DaemonConfig, Listener, SOCKET_ENV, Shutdown, serve};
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
    let DaemonOperation::Serve { socket, config } = args.operation;
    let Some(socket) = socket.or_else(|| std::env::var_os(SOCKET_ENV).map(PathBuf::from)) else {
        let message = format!("bloomery daemon serve needs --socket PATH or {SOCKET_ENV}");
        return report_usage_error(Some("daemon"), &message, json_mode, color, stdout, stderr);
    };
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

#[cfg(test)]
mod tests;
