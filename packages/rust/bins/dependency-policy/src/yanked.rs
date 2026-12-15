use crate::{Entry, Findings};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    exceptions: BTreeMap<String, Exception>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Exception {
    Reason(String),
    Reviewed {
        reason: String,
        until: Option<String>,
    },
}

// First UTC midnight after the inclusive date, in Unix seconds.
fn deadline(until: &str) -> Result<u64, String> {
    let date = until
        .parse::<toml::value::Datetime>()
        .ok()
        .and_then(|d| d.date)
        .filter(|_| until.len() == 10)
        .ok_or_else(|| format!("invalid yank exception date {until}, expected YYYY-MM-DD"))?;
    let leap = |year: u16| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let months = [
        31,
        28 + u64::from(leap(date.year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if date.year < 1970 {
        return Ok(0);
    }
    let years: u64 = (1970..date.year)
        .map(|year| 365 + u64::from(leap(year)))
        .sum();
    Ok(
        (years + months[..usize::from(date.month) - 1].iter().sum::<u64>() + u64::from(date.day))
            * 86400,
    )
}

impl Config {
    pub fn scan(
        &self,
        member: &str,
        entries: &[Entry],
        findings: &mut Findings,
    ) -> Result<(), String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs();
        self.scan_at(member, entries, findings, now)
    }

    fn scan_at(
        &self,
        member: &str,
        entries: &[Entry],
        findings: &mut Findings,
        now: u64,
    ) -> Result<(), String> {
        let mut locked_yanks = std::collections::BTreeSet::new();
        for entry in entries {
            if !crate::vulnerabilities::crates_io(entry.source.as_deref()) {
                continue;
            }
            let (Some(yanked), Some(_)) = (entry.yanked, &entry.published) else {
                return Err(entry.message(
                    member,
                    "has no release snapshot. Run `bloomery sync` to refresh bloomery.lock.",
                ));
            };
            let key = format!("{}@{}", entry.name, entry.version);
            if !yanked {
                continue;
            }
            locked_yanks.insert(key.clone());
            if !self
                .exceptions
                .get(&key)
                .is_some_and(|exception| match exception {
                    Exception::Reason(reason) | Exception::Reviewed { reason, .. } => {
                        !reason.trim().is_empty()
                    }
                })
            {
                findings.violations.push(entry.message(member, &format!("was yanked on crates.io. Run `bloomery sync --update` first. Consider a reviewed [checks.yanked.exceptions] entry for {key} only if sync cannot move the pin.")));
            }
        }
        for (key, exception) in &self.exceptions {
            if !locked_yanks.contains(key) {
                findings.violations.push(format!("{key}: remove stale exception from [checks.yanked.exceptions]. No matching yanked crates.io pin in Cargo.lock."));
                continue;
            }
            if let Exception::Reviewed {
                until: Some(date), ..
            } = exception
            {
                let end = deadline(date)?;
                if now >= end {
                    findings.violations.push(format!("{key} yank exception expired after {date} UTC. Run `bloomery sync --update`."));
                }
                findings.expiries.insert(key.clone(), end);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(exception: Option<(&str, &str)>, yanked: Option<bool>) -> Result<Findings, String> {
        let config = Config {
            exceptions: exception
                .into_iter()
                .map(|(k, v)| (k.into(), Exception::Reason(v.into())))
                .collect(),
        };
        let entry = Entry {
            name: "demo".into(),
            version: "1.0.0".into(),
            source: Some("registry+https://github.com/rust-lang/crates.io-index".into()),
            published: Some("2025-01-01T00:00:00Z".into()),
            yanked,
            ..Entry::default()
        };
        let mut findings = Findings::default();
        config.scan("app", &[entry, Entry::default()], &mut findings)?;
        Ok(findings)
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-023"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-026"))]
    fn reports_yanked_pin() {
        assert!(scan(None, Some(false)).unwrap().violations.is_empty());
        let message = &scan(None, Some(true)).unwrap().violations[0];
        assert!(
            message.contains("demo@1.0.0")
                && message.contains("bloomery sync --update")
                && message.contains("only if sync cannot move")
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-024"))]
    fn exact_exception_requires_reason() {
        for (key, reason, allowed) in [
            ("demo", "why", false),
            ("demo@1.0.0", " ", false),
            ("demo@1.0.0", "pending upstream", true),
        ] {
            assert_eq!(
                scan(Some((key, reason)), Some(true))
                    .unwrap()
                    .violations
                    .is_empty(),
                allowed
            );
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-027"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-028"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-029"))]
    fn exception_expiry_is_inclusive_utc() {
        for value in [
            r#""reviewed""#,
            r#"{"reason":"reviewed"}"#,
            r#"{"reason":"reviewed","until":"2024-02-29"}"#,
        ] {
            let config: Config =
                serde_json::from_str(&format!(r#"{{"exceptions":{{"demo@1.0.0":{value}}}}}"#))
                    .unwrap();
            let entry = Entry {
                name: "demo".into(),
                version: "1.0.0".into(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".into()),
                published: Some("2024-01-01T00:00:00Z".into()),
                yanked: Some(true),
                ..Entry::default()
            };
            for now in [1709251199, 1709251200] {
                let mut findings = Findings::default();
                config
                    .scan_at(
                        "workspace",
                        std::slice::from_ref(&entry),
                        &mut findings,
                        now,
                    )
                    .unwrap();
                let expired = value.contains("until") && now == 1709251200;
                assert_eq!(findings.violations.len(), usize::from(expired));
                if expired {
                    assert!(findings.violations[0].contains("expired"));
                }
            }
            let mut unyanked = entry;
            unyanked.yanked = Some(false);
            for entries in [&[][..], std::slice::from_ref(&unyanked)] {
                let mut findings = Findings::default();
                config
                    .scan_at("workspace", entries, &mut findings, 1709251200)
                    .unwrap();
                assert_eq!(findings.violations.len(), 1);
                assert!(findings.violations[0].contains("remove stale exception"));
                assert!(findings.expiries.is_empty());
            }
        }
        assert!(deadline("2023-02-29").is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-025"))]
    fn missing_status_requires_sync() {
        assert!(scan(None, None).err().unwrap().contains("bloomery sync"));
    }
}
