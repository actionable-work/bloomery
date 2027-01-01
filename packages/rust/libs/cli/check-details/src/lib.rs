use bloomery_check_model::DISPLAY_RECORD_BYTE_LIMIT;

#[derive(Clone, Copy)]
enum EscapeState {
    Normal,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

pub fn normalize_display_bytes(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    display_records(&normalize_display_text(&text))
}

pub fn normalize_display_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut state = EscapeState::Normal;
    let mut after_carriage_return = false;

    for character in text.chars() {
        match state {
            EscapeState::Normal => {
                if after_carriage_return {
                    after_carriage_return = false;
                    if character == '\n' {
                        continue;
                    }
                }
                match character {
                    '\u{001b}' => state = EscapeState::Escape,
                    '\u{009b}' => state = EscapeState::Csi,
                    '\u{009d}' => state = EscapeState::Osc,
                    '\r' => {
                        output.push('\n');
                        after_carriage_return = true;
                    }
                    '\n' => output.push('\n'),
                    '\t' => output.push(' '),
                    value if value.is_control() => {}
                    value => output.push(value),
                }
            }
            EscapeState::Escape => match character {
                '[' => state = EscapeState::Csi,
                ']' => state = EscapeState::Osc,
                '\u{001b}' => state = EscapeState::Escape,
                _ => state = EscapeState::Normal,
            },
            EscapeState::Csi => {
                if ('@'..='~').contains(&character) {
                    state = EscapeState::Normal;
                } else if character == '\u{001b}' {
                    state = EscapeState::Escape;
                }
            }
            EscapeState::Osc => match character {
                '\u{0007}' | '\u{009c}' => state = EscapeState::Normal,
                '\u{001b}' => state = EscapeState::OscEscape,
                _ => {}
            },
            EscapeState::OscEscape => match character {
                '\\' | '\u{009c}' => state = EscapeState::Normal,
                '\u{001b}' => state = EscapeState::OscEscape,
                _ => state = EscapeState::Osc,
            },
        }
    }
    output
}

pub fn display_records(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let logical_lines = text.strip_suffix('\n').unwrap_or(text);
    let mut records = Vec::new();
    for line in logical_lines.split('\n') {
        if line.is_empty() {
            records.push(String::new());
            continue;
        }
        let mut current = String::new();
        for character in line.chars() {
            if current.len() + character.len_utf8() > DISPLAY_RECORD_BYTE_LIMIT {
                records.push(std::mem::take(&mut current));
            }
            current.push(character);
        }
        if !current.is_empty() {
            records.push(current);
        }
    }
    records
}

pub fn diagnostic_detail_text(
    code: &str,
    message: &str,
    location: Option<&bloomery_check_model::FailureLocation>,
    notes: &[String],
) -> String {
    let mut text = format!("ERROR [{code}]: {message}\n");
    if let Some(location) = location {
        text.push_str(&format!("  --> {}", location.path));
        if let Some(line) = location.line {
            text.push_str(&format!(":{line}"));
            if let Some(column) = location.column {
                text.push_str(&format!(":{column}"));
            }
        }
        text.push('\n');
    }
    for note in notes {
        text.push_str(&format!("  = note: {note}\n"));
    }
    normalize_display_text(&text)
}

#[cfg(test)]
mod tests {
    use super::{display_records, normalize_display_bytes, normalize_display_text};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-013"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-020"))]
    fn oversized_logical_lines_split_into_seekable_bounded_records() {
        let input = "é".repeat(600);
        let records = display_records(&input);
        assert_eq!(records.len(), 3);
        assert!(records.iter().all(|record| record.len() <= 512));
        assert_eq!(records.concat(), input);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-015"))]
    fn display_text_replaces_invalid_utf8_and_removes_terminal_controls() {
        let records = normalize_display_bytes(
            b"first\r\n\x1b[31mred\x1b[0m\x1b]0;private-title\x07\x01bad\xff\n",
        );
        assert_eq!(records, vec!["first", "redbad�"]);
        let normalized = normalize_display_text("a\tb\x1b[2Jc\u{009b}31md");
        assert_eq!(normalized, "a bcd");
        assert!(!normalized.chars().any(char::is_control));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-047"))]
    fn build_errors_name_the_first_failed_derivation() {
        let log = b"error: Cannot build 'source.drv'.\nReason: builder failed\nerror: Cannot build 'app.drv'.\nReason: 1 dependency failed";
        assert_eq!(
            super::bounded_process_error(log),
            "Cannot build 'source.drv'."
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-048"))]
    fn evaluation_errors_name_the_last_cause() {
        let log = b"error: evaluating checks\nerror: missing attribute 'web'";
        assert_eq!(super::bounded_process_error(log), "missing attribute 'web'");
    }
}

/// Select the fatal Nix diagnostic, ignoring notices and limiting retained text.
pub fn bounded_process_error(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let safe = normalize_display_text(&text);
    let lines = safe
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let fatal = lines.iter().enumerate().rev().find_map(|(index, line)| {
        let remainder = line.strip_prefix("error:")?.trim();
        if remainder.is_empty() {
            lines
                .iter()
                .skip(index + 1)
                .copied()
                .find(|line| !is_nix_notice(line))
        } else {
            Some(remainder)
        }
    });
    let builder = lines.iter().find_map(|line| {
        let error = line.strip_prefix("error:")?.trim();
        error.starts_with("Cannot build ").then_some(error)
    });
    let cause = builder.or(fatal).unwrap_or_else(|| {
        lines
            .iter()
            .copied()
            .find(|line| !is_nix_notice(line))
            .unwrap_or("")
    });
    let builder_detail = lines.iter().copied().find_map(|line| {
        let detail = line.strip_prefix("error:").unwrap_or(line).trim();
        let lower = detail.to_ascii_lowercase();
        (lower.contains("builder for ") && lower.contains("failed")).then_some(detail)
    });
    let message = match builder_detail {
        Some(detail) if !cause.contains(detail) => format!("{cause}; {detail}"),
        _ => cause.to_owned(),
    };
    bloomery_check_model::truncate_utf8(&message, 512).0
}

fn is_nix_notice(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.starts_with("trace:") || line.starts_with("warning:")
}
