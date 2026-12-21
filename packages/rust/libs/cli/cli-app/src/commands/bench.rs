//! Run the manual harness only on explicit invocation.
use crate::report_runtime_error;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::Path;
use std::process::{Command, ExitCode};

pub(crate) fn run(
    checks: NonZeroUsize,
    mode: &str,
    output: &Path,
    force: bool,
    json: bool,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let result = std::env::current_exe().and_then(|cli| {
        Command::new("python3")
            .args(["-I", "-c", include_str!("bench.py")])
            .arg(cli)
            .arg(checks.to_string())
            .arg(mode)
            .arg(output)
            .arg(force.to_string())
            .output()
    });
    let message = match result {
        Ok(child) if child.status.success() => {
            let report = output.join("report.toml");
            if json {
                let value = bloomery_cli_output::success_envelope(
                    "bench",
                    Some("bench daemon"),
                    bloomery_cli_output::Status::Succeeded,
                    serde_json::json!({"report":report}),
                    Vec::new(),
                );
                let _ = writeln!(stdout, "{value}");
            } else {
                let _ = writeln!(stdout, "{}", report.display());
            }
            return ExitCode::SUCCESS;
        }
        Ok(child) => String::from_utf8_lossy(&child.stderr).trim().to_owned(),
        Err(error) => format!("cannot launch benchmark with python3: {error}"),
    };
    report_runtime_error("bench", &message, json, stdout, stderr)
}
