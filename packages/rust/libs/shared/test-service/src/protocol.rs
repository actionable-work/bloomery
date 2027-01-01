use serde::Deserializer;
use serde::de::{self, MapAccess, Visitor};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{BufRead, Read};

pub(crate) type Variables = BTreeMap<String, String>;

pub const EOF: &str = "service exited before readiness";
struct Announcement;

impl<'de> Visitor<'de> for Announcement {
    type Value = Variables;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a service environment")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Variables, M::Error> {
        let mut vars = Variables::new();
        let mut valid = true;
        while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
            let serde_json::Value::String(value) = value else {
                valid = false;
                continue;
            };
            if !valid_name(&key) || value.contains('\0') || vars.insert(key, value).is_some() {
                valid = false;
            }
        }
        if !valid {
            return Err(de::Error::custom("invalid environment"));
        }
        Ok(vars)
    }
}

// Scan tokens independently of structural validation. A bad entry can stop
// deserialization before a later private string, including a nested one.
fn collect_values(line: &[u8], valid: bool, private: &mut Vec<String>) {
    let mut start = 0;
    while start < line.len() {
        if line[start] == b'"' {
            let mut end = start + 1;
            while end < line.len() && line[end] != b'"' {
                end += if line[end] == b'\\' { 2 } else { 1 };
            }
            // Only a validated object lets us safely distinguish names from values.
            if valid && line[end + 1..].trim_ascii_start().starts_with(b":") {
                start = end + 1;
                continue;
            }
            let raw = &line[start + 1..end.min(line.len())];
            if !raw.is_empty() {
                private.push(
                    String::from_utf8_lossy(raw)
                        .trim_end_matches('\n')
                        .to_owned(),
                );
            }
            if end < line.len()
                && raw.contains(&b'\\')
                && let Ok(value) = serde_json::from_slice::<String>(&line[start..=end])
            {
                let json = serde_json::to_string(&value).expect("strings serialize to JSON");
                let encoded = &json[1..json.len() - 1];
                if encoded.as_bytes() != raw && encoded != value {
                    private.push(encoded.to_owned());
                }
                private.push(value);
            }
            start = end + 1;
        } else if separator(line[start]) {
            start += 1;
        } else {
            let end = start
                + line[start..]
                    .iter()
                    .position(|&b| separator(b) || b == b'"')
                    .unwrap_or(line.len() - start);
            private.push(String::from_utf8_lossy(&line[start..end]).into_owned());
            start = end;
        }
    }
}

fn separator(byte: u8) -> bool {
    byte.is_ascii_whitespace() || b"{}[],:".contains(&byte)
}

pub(super) fn redact(text: &str, private: &[String]) -> String {
    // Cover overlapping matches in the original text before inserting markers.
    let mut masked = vec![false; text.len()];
    for value in private.iter().filter(|v| !v.is_empty()) {
        let mut from = 0;
        while let Some(offset) = text[from..].find(value) {
            let start = from + offset;
            masked[start..start + value.len()].fill(true);
            from = start + value.chars().next().unwrap().len_utf8();
        }
    }
    let mut output = String::new();
    for (i, ch) in text.char_indices() {
        if !masked[i] {
            output.push(ch);
        } else if i == 0 || !masked[i - 1] {
            output.push_str("[redacted]");
        }
    }
    output
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().enumerate().all(|(index, b)| {
            b == b'_' || b.is_ascii_alphabetic() || (index > 0 && b.is_ascii_digit())
        })
}

pub(crate) fn read(
    input: &mut impl BufRead,
    private: &mut Vec<String>,
) -> Result<Variables, &'static str> {
    let mut line = Vec::new();
    let invalid = "invalid readiness line";
    let result = input.take(1024 * 1024).read_until(b'\n', &mut line);
    let parsed = result.map_err(|_| invalid).and_then(|_| parse(&line));
    collect_values(&line, parsed.is_ok(), private);
    parsed
}

fn parse(line: &[u8]) -> Result<Variables, &'static str> {
    let invalid = "invalid readiness line";
    if line.is_empty() {
        return Err(EOF);
    }
    let mut parser = serde_json::Deserializer::from_slice(line);
    let vars = (&mut parser)
        .deserialize_map(Announcement)
        .map_err(|_| invalid)?;
    if line.last() != Some(&b'\n') {
        return Err(invalid);
    }
    parser.end().map_err(|_| invalid)?;
    Ok(vars)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-002"))]
fn strict_single_line_environment() {
    let mut private = Vec::new();
    for bad in [
        r#"{"0":"v"}"#,
        r#"{"A-B":"v"}"#,
        r#"{"":"v"}"#,
        r#"{"A":4}"#,
        r#"{"A":"\u0000"}"#,
        r#"{"A":"v","A":"w"}"#,
        "[]",
        "null",
        "{}{}",
        "{",
    ] {
        assert!(read(&mut format!("{bad}\n").as_bytes(), &mut private).is_err());
    }
    assert!(read(&mut &b"{}"[..], &mut private).is_err());
    assert_eq!(
        read(&mut &b"{\"_a2\":\"v\"}\n"[..], &mut private).unwrap()["_a2"],
        "v"
    );
}
