use crate::{Entry, Findings};
use bloomery_semver::{Range, Version};
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf};
use toml::Value;
mod index;
pub(crate) use index::prepare;

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Ignore,
    Warn,
    Deny,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    database: PathBuf,
    index: Option<PathBuf>,
    ignore_advisories: Vec<String>,
    informational: HashMap<String, Outcome>,
}

#[derive(serde::Serialize, Deserialize)]
struct Advisory {
    toolchain: bool,
    id: String,
    package: String,
    title: String,
    informational: Vec<String>,
    withdrawn: bool,
    safe: Vec<String>,
}

fn selectors(versions: &toml::Table) -> Result<Vec<String>, String> {
    let mut ranges = Vec::new();
    let mut invalid = Vec::new();
    let error = "has unsupported patched or unaffected selectors";
    for key in ["patched", "unaffected"] {
        let Some(value) = versions.get(key) else {
            continue;
        };
        for item in value.as_array().ok_or(error)? {
            let s = item.as_str().ok_or(error)?;
            match Range::parse(s) {
                Some(_) => ranges.push(s.to_owned()),
                None => invalid.push(s),
            }
        }
    }
    if invalid.is_empty() {
        Ok(ranges)
    } else {
        Err(format!(
            "has unsupported version selector(s): {}",
            invalid.join(", ")
        ))
    }
}

fn categories(value: Option<&Value>) -> Result<Vec<String>, String> {
    let error = "has an unsupported informational category";
    match value {
        None => Ok(vec![]),
        Some(Value::String(s)) => Ok(vec![s.clone()]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(|| error.into()))
            .collect(),
        _ => Err(error.into()),
    }
}

impl Advisory {
    fn parse(contents: &str) -> Result<Self, String> {
        let mut lines = contents.lines();
        let fence = match lines.next() {
            Some("```toml") => "```",
            Some("---") => "---",
            _ => return Err("has no TOML front matter".into()),
        };
        let mut front = String::new();
        loop {
            let line = lines.next().ok_or("has unterminated TOML front matter")?;
            if line == fence {
                break;
            }
            front.push_str(line);
            front.push('\n');
        }
        let doc: toml::Table =
            toml::from_str(&front).map_err(|_| "has invalid TOML front matter")?;
        let missing = "is missing its ID or package";
        let record = match doc.get("advisory") {
            None => &doc,
            Some(value) => value.as_table().ok_or(missing)?,
        };
        let field = |key: &str| record.get(key).and_then(Value::as_str);
        let id = field("id").ok_or(missing)?.into();
        let package = field("package")
            .filter(|s| !s.is_empty() && !s.contains(['\n', '\r', '\t']))
            .ok_or(missing)?
            .into();
        let title = lines
            .find_map(|line| line.strip_prefix("# "))
            .or_else(|| field("title"))
            .unwrap_or_default()
            .into();
        let versions = doc
            .get("versions")
            .and_then(Value::as_table)
            .ok_or("has no supported versions table")?;
        Ok(Self {
            toolchain: false,
            id,
            package,
            title,
            safe: selectors(versions)?,
            withdrawn: record.contains_key("withdrawn"),
            informational: categories(record.get("informational"))?,
        })
    }

    fn is_safe(&self, version: &Version) -> Result<bool, String> {
        for selector in &self.safe {
            let range = Range::parse(selector)
                .ok_or_else(|| format!("{}: invalid prepared range", self.id))?;
            if range.matches(version) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn outcome(&self, config: &Config) -> Outcome {
        if self.withdrawn || self.toolchain || config.ignore_advisories.contains(&self.id) {
            return Outcome::Ignore;
        }
        self.informational
            .iter()
            .map(|category| {
                config
                    .informational
                    .get(category)
                    .or_else(|| config.informational.get("unknown"))
                    .copied()
                    .unwrap_or(Outcome::Warn)
            })
            .max()
            .unwrap_or(Outcome::Deny)
    }
}

pub(crate) fn crates_io(source: Option<&str>) -> bool {
    matches!(
        source.map(|s| s.trim_end_matches('/')),
        Some(
            "registry+https://github.com/rust-lang/crates.io-index"
                | "registry+https://index.crates.io"
                | "sparse+https://index.crates.io"
        )
    )
}

impl Config {
    pub fn scan(
        &self,
        member: &str,
        entries: &[Entry],
        findings: &mut Findings,
    ) -> Result<(), String> {
        let records = match &self.index {
            Some(path) => index::candidates(path, entries)?,
            None => index::load(&self.database)?,
        };
        let mut by_package = HashMap::<_, Vec<_>>::new();
        for record in &records {
            let outcome = record.outcome(self);
            if outcome != Outcome::Ignore {
                by_package
                    .entry(&record.package)
                    .or_default()
                    .push((record, outcome));
            }
        }
        for entry in entries.iter().filter(|e| crates_io(e.source.as_deref())) {
            let Some(candidates) = by_package.get(&entry.name) else {
                continue;
            };
            let version = Version::locked(&entry.version)?;
            for (record, outcome) in candidates {
                if record.is_safe(&version)? {
                    continue;
                }
                let message = entry.message(member, &format!("{}: {}", record.id, record.title));
                match outcome {
                    Outcome::Warn => findings.warnings.push(message),
                    Outcome::Deny => findings.violations.push(message),
                    Outcome::Ignore => unreachable!(),
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
