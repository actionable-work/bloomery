use crate::{Entry, Findings};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    exceptions: BTreeMap<String, String>,
}

impl Config {
    pub fn scan(
        &self,
        member: &str,
        entries: &[Entry],
        findings: &mut Findings,
    ) -> Result<(), String> {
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
            if yanked
                && !self
                    .exceptions
                    .get(&key)
                    .is_some_and(|reason| !reason.trim().is_empty())
            {
                findings.violations.push(entry.message(member, &format!("was yanked on crates.io. Run `bloomery sync --update rust` or adjust manifest constraints to replace {key}.")));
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
                .map(|(k, v)| (k.into(), v.into()))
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
    fn reports_yanked_pin() {
        assert!(scan(None, Some(false)).unwrap().violations.is_empty());
        let message = &scan(None, Some(true)).unwrap().violations[0];
        assert!(message.contains("demo@1.0.0") && message.contains("sync --update rust"));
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
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-025"))]
    fn missing_status_requires_sync() {
        assert!(scan(None, None).err().unwrap().contains("bloomery sync"));
    }
}
