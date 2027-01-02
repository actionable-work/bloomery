//! Failure evidence in Nix build output. Callers normalize the output for
//! display first, so nothing here sees terminal control sequences.

use crate::{parse_cannot_build, valid_derivation_path};
use serde_json::Value;

/// Retained failure evidence for one failed derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureBlock {
    pub derivation: String,
    pub code: String,
    pub message: String,
    pub log_hint: Option<String>,
    pub excerpt: Vec<String>,
}

/// Build output with each internal-JSON log line replaced by its message.
pub fn log_messages(text: &str) -> String {
    let mut extracted = String::new();
    for line in text.lines() {
        if let Some(payload) = line.trim_start().strip_prefix("@nix ") {
            let Ok(value) = serde_json::from_str::<Value>(payload) else {
                continue;
            };
            let Some(message) = value.get("msg").and_then(Value::as_str) else {
                continue;
            };
            extracted.push_str(message);
        } else {
            extracted.push_str(line);
        }
        extracted.push('\n');
    }
    extracted
}

/// One failure block per failed derivation in normalized output, so details
/// can be attributed without relying on the localized text.
pub fn failure_blocks(safe: &str) -> Vec<FailureBlock> {
    let mut blocks: Vec<FailureBlock> = Vec::new();
    for line in safe.lines() {
        let trimmed = line.trim();
        if let Some(derivation) = parse_cannot_build(trimmed) {
            blocks.push(FailureBlock {
                derivation,
                code: "NixCheckFailed".to_owned(),
                message: String::new(),
                log_hint: None,
                excerpt: Vec::new(),
            });
            continue;
        }
        let Some(block) = blocks.last_mut() else {
            continue;
        };
        if block.message.is_empty()
            && let Some(reason) = trimmed.strip_prefix("Reason:")
        {
            block.message = reason.trim().to_owned();
        } else if block.log_hint.is_none()
            && let Some(path) = log_path_from_line(trimmed)
        {
            block.log_hint = Some(path);
        } else if let Some(excerpt) = trimmed.strip_prefix('>') {
            block.excerpt.push(excerpt.trim().to_owned());
        }
    }
    blocks
}

/// The derivation that a "for full logs" hint in normalized output names.
pub fn log_hint_path(safe: &str) -> Option<String> {
    let mut expects_log_command = false;
    for line in safe.lines() {
        if line.to_ascii_lowercase().contains("for full logs") {
            if let Some(path) = log_path_from_line(line) {
                return Some(path);
            }
            expects_log_command = true;
            continue;
        }
        if expects_log_command {
            if line.trim().is_empty() {
                continue;
            }
            expects_log_command = false;
            if let Some(path) = log_path_from_line(line) {
                return Some(path);
            }
        }
    }
    None
}

fn log_path_from_line(line: &str) -> Option<String> {
    let (_, command) = line.split_once("nix log")?;
    let command = command.trim_start().trim_start_matches(['\'', '"', '`']);
    let candidate = command
        .split_whitespace()
        .next()?
        .trim_end_matches(['\'', '"', '`', '.', ',', ';', ')', ']']);
    valid_derivation_path(candidate).then(|| candidate.to_owned())
}

/// Every error diagnostic of a log, unbounded. An internal-JSON line that does
/// not parse, such as a cut off one, counts as an error of its own.
pub fn error_diagnostics(log: impl std::io::BufRead) -> std::io::Result<Vec<String>> {
    let mut errors = Vec::new();
    for bytes in log.split(b'\n') {
        let bytes = bytes?;
        let line = String::from_utf8_lossy(&bytes);
        let line = line.trim_start();
        let unreadable = line
            .strip_prefix("@nix ")
            .is_some_and(|json| serde_json::from_str::<Value>(json).is_err());
        if unreadable {
            errors.push(line.to_owned());
        } else {
            errors.extend(build_error(line));
        }
    }
    Ok(errors)
}

/// Whether the progress records of a log show that no build failed: no count of
/// failed builds is above zero, and a log with started builds holds a count.
/// Anything unreadable proves nothing.
pub fn no_build_failed(log: impl std::io::BufRead) -> std::io::Result<bool> {
    const BUILDS: u64 = 104;
    const BUILD: u64 = 105;
    const PROGRESS: u64 = 105;
    let mut counters = std::collections::BTreeSet::new();
    let (mut started, mut counted) = (false, false);
    for bytes in log.split(b'\n') {
        let bytes = bytes?;
        let line = String::from_utf8_lossy(&bytes);
        let Some(json) = line.trim_start().strip_prefix("@nix ") else {
            continue;
        };
        let Ok(row) = serde_json::from_str::<Value>(json) else {
            return Ok(false);
        };
        let id = row["id"].as_u64();
        match (row["action"].as_str(), row["type"].as_u64()) {
            (Some("start"), Some(BUILDS)) => counters.extend(id),
            (Some("start"), Some(BUILD)) => started = true,
            (Some("result"), Some(PROGRESS)) if id.is_some_and(|id| counters.contains(&id)) => {
                // done, expected, running, failed
                if row["fields"][3].as_u64() != Some(0) {
                    return Ok(false);
                }
                counted = true;
            }
            _ => {}
        }
    }
    Ok(!started || counted)
}

/// Bounded diagnostic excerpt. Builder output and transfer events are not
/// process errors. The complete original stream stays in the retained log.
pub fn build_errors(log: impl std::io::BufRead) -> std::io::Result<String> {
    let mut errors = String::new();
    for bytes in log.split(b'\n') {
        let bytes = bytes?;
        let line = String::from_utf8_lossy(&bytes);
        if let Some(message) = build_error(line.trim_start()) {
            errors.push_str(&message);
            errors.push('\n');
            if errors.len() >= 8192 {
                break;
            }
        }
    }
    Ok(errors)
}

fn build_error(line: &str) -> Option<String> {
    let Some(json) = line.strip_prefix("@nix ") else {
        return (line.contains("error:") || line.contains("Cannot build '"))
            .then(|| line.to_owned());
    };
    let row = serde_json::from_str::<Value>(json).ok()?;
    let message = if row["action"] == "msg" && row["level"] == 0 {
        row["msg"].as_str().or_else(|| row["raw_msg"].as_str())
    } else if row["type"] == 110 && row["payload"]["success"] == false {
        row["payload"]["errorMsg"].as_str()
    } else {
        return None;
    };
    Some(message.filter(|s| !s.is_empty()).unwrap_or(line).to_owned())
}
