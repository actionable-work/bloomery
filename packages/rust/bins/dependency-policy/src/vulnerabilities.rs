use crate::{Entry, Findings};
use bloomery_semver::{Range, Version};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use toml::Value;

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
    ignore_advisories: Vec<String>,
    informational: HashMap<String, Outcome>,
}

struct Advisory {
    id: String,
    package: String,
    title: String,
    informational: Vec<String>,
    withdrawn: bool,
    safe: Vec<Range>,
}

fn selectors(versions: &toml::Table) -> Result<Vec<Range>, String> {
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
                Some(range) => ranges.push(range),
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
        if lines.next() != Some("---") {
            return Err("has no TOML front matter".into());
        }
        let mut front = String::new();
        loop {
            let line = lines.next().ok_or("has unterminated TOML front matter")?;
            if line == "---" {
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
        let package = field("package").ok_or(missing)?.into();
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
            id,
            package,
            title,
            safe: selectors(versions)?,
            withdrawn: record.contains_key("withdrawn"),
            informational: categories(record.get("informational"))?,
        })
    }

    fn outcome(&self, config: &Config) -> Outcome {
        if self.withdrawn || config.ignore_advisories.contains(&self.id) {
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

fn advisory_file(name: &str) -> bool {
    let Some((year, number)) = name
        .strip_prefix("RUSTSEC-")
        .and_then(|s| s.strip_suffix(".md"))
        .and_then(|s| s.split_once('-'))
    else {
        return false;
    };
    year.len() == 4
        && !number.is_empty()
        && year
            .bytes()
            .chain(number.bytes())
            .all(|b| b.is_ascii_digit())
}

fn load(dir: &Path, records: &mut Vec<Advisory>) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", dir.display());
    let mut files = fs::read_dir(dir)
        .map_err(error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    files.sort_by_key(|file| file.file_name());
    for file in files {
        let kind = file.file_type().map_err(error)?;
        let path = file.path();
        if kind.is_dir() {
            load(&path, records)?;
        } else if kind.is_file() && advisory_file(&file.file_name().to_string_lossy()) {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            records.push(
                Advisory::parse(&text)
                    .map_err(|e| format!("RustSec advisory '{}' {e}", path.display()))?,
            );
        }
    }
    Ok(())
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
        if !self.database.is_dir() {
            return Err(
                "rustsecAdvisoryDb must be a directory containing RustSec advisory records".into(),
            );
        }
        let mut records = Vec::new();
        load(&self.database, &mut records)?;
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
                if record.safe.iter().any(|r| r.matches(&version)) {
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
