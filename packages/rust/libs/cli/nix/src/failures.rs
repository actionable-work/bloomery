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
