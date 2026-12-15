use bloomery_check_support::{context::CheckError, model::truncate_utf8};
use bloomery_cli_output as terminal_output;
use bloomery_cli_output::{Status, success_envelope};
use serde_json::{Value, json};
use std::io::Write;
use std::process::ExitCode;

pub fn write_page(
    json_mode: bool,
    color: terminal_output::ColorMode,
    bytes: Vec<u8>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let bytes = if json_mode {
        bytes
    } else {
        terminal_output::colorize_check(
            &String::from_utf8_lossy(&bytes),
            terminal_output::color_enabled(terminal_output::Stream::Stdout, false, color),
        )
        .into_bytes()
    };
    match stdout.write_all(&bytes).and_then(|()| stdout.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(stderr, "bloomery: unable to write check output: {error}");
            ExitCode::from(2)
        }
    }
}

pub fn report_error(
    json_mode: bool,
    error: &CheckError,
    run: Option<&str>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    if json_mode {
        let (message, _) = truncate_utf8(&error.message, 2048);
        let document = crate::output::error_document(error.code, &message, run);
        match crate::output::compact_json(&document) {
            Ok(bytes) => {
                let _ = stdout.write_all(&bytes).and_then(|()| stdout.flush());
            }
            Err(message) => {
                let _ = writeln!(stderr, "bloomery: {message}");
            }
        }
    } else {
        let _ =
            terminal_output::write_error(stderr, &error.message, terminal_output::ColorMode::Auto);
    }
    ExitCode::from(2)
}

pub fn hunt(
    failed: Vec<Value>,
    rows: Vec<Value>,
    errors: Vec<String>,
    variants: usize,
    json_mode: bool,
    stdout: &mut impl Write,
) -> Result<ExitCode, CheckError> {
    let (status, exit) = if !errors.is_empty() {
        (Status::Error, ExitCode::from(2))
    } else if failed.is_empty() {
        (Status::Succeeded, ExitCode::SUCCESS)
    } else {
        (Status::Failed, ExitCode::FAILURE)
    };
    let text = if json_mode {
        let result = json!({
            "variants":variants, "tests":rows, "failed_variants":failed, "errors":errors
        });
        success_envelope("check", Some("flakes"), status, result, vec![]).to_string()
    } else {
        let mut text = format!("{variants} variants, {} tests", rows.len());
        for row in rows {
            let field = |key: &str| row[key].as_str().unwrap_or_default();
            text.push_str(&format!(
                "\n{} {} {} {} passed {} failed {} failed seeds {}",
                field("check"),
                field("kind"),
                field("source"),
                field("test"),
                row["passes"],
                row["failures"],
                row["failed_seeds"]
            ));
        }
        for failure in failed {
            text.push_str(&format!(
                "\nFailed {}\nReplay: {}",
                failure["derivation"],
                failure["replay"].as_str().unwrap()
            ));
        }
        for error in errors {
            text.push_str(&format!("\n{error}"));
        }
        text
    };
    writeln!(stdout, "{text}").map_err(|e| CheckError::operational(e.to_string()))?;
    Ok(exit)
}
