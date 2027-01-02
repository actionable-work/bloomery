//! The only errors after which a batch is built again: a binary cache or a
//! download that could not be reached. Anything not listed here is final.

/// curl codes of `unable to download '<url>': <text> (<code>) <detail>`:
/// name resolution, connection, timeout, empty reply and receive failure.
const CURL_CODES: [u16; 5] = [6, 7, 28, 52, 56];
/// What curl says when a successful answer stops half way.
const CUT_OFF: [&str; 2] = ["Transferred a partial file", "Timeout was reached"];

/// Whether there is an error and every one of them is a transfer error.
pub(super) fn only_transfer_errors(errors: &[String]) -> bool {
    !errors.is_empty() && errors.iter().all(|error| is_transfer_error(error))
}

/// One diagnostic, which Nix may wrap in a trace or follow with the server's
/// answer.
fn is_transfer_error(message: &str) -> bool {
    let message = crate::details::normalize_display_text(message);
    let mut found = false;
    for line in message.lines().map(str::trim) {
        let line = line.strip_prefix("error:").map_or(line, str::trim_start);
        // The answer of the server ends the diagnostic.
        if found && line == "response body:" {
            break;
        }
        if line.is_empty() || is_disabled_trace(line) {
            continue;
        }
        if !is_download_failure(line) && !is_disabling(line) {
            return false;
        }
        found = true;
    }
    found
}

/// `disabling binary cache '<url>' for <n> seconds`
fn is_disabling(line: &str) -> bool {
    quoted_url(line, "disabling binary cache '").is_some_and(|rest| {
        rest.strip_prefix(" for ")
            .and_then(|rest| rest.strip_suffix(" seconds"))
            .is_some_and(|n| n.parse::<u32>().is_ok())
    })
}

/// The trace Nix puts above the error that disabled a cache.
fn is_disabled_trace(line: &str) -> bool {
    quoted_url(line, "… substituter '")
        == Some(" is temporarily disabled because of this error we received before")
}

/// `unable to download '<url>': <reason>`
fn is_download_failure(line: &str) -> bool {
    let Some(reason) =
        quoted_url(line, "unable to download '").and_then(|rest| rest.strip_prefix(": "))
    else {
        return false;
    };
    if reason == "timed out waiting for a connection" {
        return true;
    }
    if let Some(status) = reason.strip_prefix("HTTP error ") {
        return is_transient_status(status);
    }
    first_code(reason).is_some_and(|code| CURL_CODES.contains(&code))
}

/// The curl code, the first number in parentheses. Later text is curl's detail.
fn first_code(reason: &str) -> Option<u16> {
    reason
        .split(" (")
        .skip(1)
        .find_map(|part| part.split_once(')')?.0.parse().ok())
}

/// `5xx`, or `2xx (curl error: <cut off>)`.
fn is_transient_status(status: &str) -> bool {
    let (number, detail) = status.split_once(' ').unwrap_or((status, ""));
    match number.parse::<u16>() {
        Ok(500..=599) => true,
        Ok(200..=299) => CUT_OFF
            .iter()
            .any(|cut| detail == format!("(curl error: {cut})")),
        _ => false,
    }
}

/// What follows the quoted URL after `prefix`.
fn quoted_url<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let (url, rest) = line.strip_prefix(prefix)?.split_once('\'')?;
    url.contains("://").then_some(rest)
}

#[cfg(test)]
mod tests;
