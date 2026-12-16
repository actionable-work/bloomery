use super::{
    Notice, Outcome, RunAllocation, RunRecord, RunStore, private_open_options, read_test_timings,
    write_private_file,
};
use crate::artifact;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::path::Path;

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Subject {
    derivation: String,
    test: Option<(String, String, String)>,
}

impl Subject {
    fn from_finding(row: &Value) -> Option<Self> {
        let test = match row.get("test") {
            None => None,
            Some(name) => Some((
                row["kind"].as_str()?.into(),
                row["source"].as_str()?.into(),
                name.as_str()?.into(),
            )),
        };
        Some(Self {
            derivation: row["derivation"].as_str()?.into(),
            test,
        })
    }

    fn finding(&self, check: &str, failed: &str, passed: &str) -> Value {
        let mut row = json!({"derivation": self.derivation, "check": check, "failed_run": failed, "passed_run": passed});
        if let Some((kind, source, test)) = &self.test {
            row["kind"] = json!(kind);
            row["source"] = json!(source);
            row["test"] = json!(test);
        }
        row
    }
}

fn builds(record: &RunRecord) -> impl Iterator<Item = (&str, &str, Outcome)> {
    record.outcomes.iter().filter_map(|check| {
        let timing = check.timing.as_ref()?;
        let drv = timing.derivation.as_deref()?;
        Some((check.id.as_str(), drv, timing.build_outcome))
    })
}

#[derive(Default)]
struct Results {
    check: String,
    passed: bool,
    failed: bool,
}

type Observations = BTreeMap<Subject, Results>;

fn observe(results: &mut Observations, subject: Subject, check: &str, outcome: Outcome) {
    let seen = results.entry(subject).or_insert_with(|| Results {
        check: check.into(),
        ..Results::default()
    });
    seen.passed |= outcome == Outcome::Passed;
    seen.failed |= outcome == Outcome::Failed;
}

fn observations(record: &RunRecord, directory: &Path) -> Observations {
    let mut results = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for (check, drv, outcome) in builds(record) {
        paths.insert(check, drv);
        if matches!(outcome, Outcome::Passed | Outcome::Failed) {
            observe(
                &mut results,
                Subject {
                    derivation: drv.into(),
                    test: None,
                },
                check,
                outcome,
            );
        }
    }
    for row in read_test_timings(directory).unwrap_or_default() {
        let (Some(check), Some(kind), Some(source), Some(test)) = (
            row["check"].as_str(),
            row["kind"].as_str(),
            row["binary"].as_str().or_else(|| row["file"].as_str()),
            row["test"].as_str(),
        ) else {
            continue;
        };
        let Some(&drv) = paths.get(check) else {
            continue;
        };
        let outcome = match row["status"].as_str() {
            Some("ok" | "passed") => Outcome::Passed,
            Some("failed") => Outcome::Failed,
            _ => continue,
        };
        observe(
            &mut results,
            Subject {
                derivation: drv.into(),
                test: Some((kind.into(), source.into(), test.into())),
            },
            check,
            outcome,
        );
    }
    results
}

const MAX_EVIDENCE: usize = 1024;
const MAX_COMPARISONS: usize = 64;

impl RunStore {
    pub fn flakes(&self) -> io::Result<Vec<Value>> {
        match artifact::rows(&self.namespace.join("flakes.toml")) {
            Ok(rows) => Ok(rows),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    fn compare_runs(
        &self,
        allocation: &RunAllocation,
        record: &RunRecord,
    ) -> io::Result<Vec<Value>> {
        let mut current = observations(record, &allocation.directory);
        let paths: BTreeSet<_> = builds(record).map(|(_, drv, _)| drv).collect();
        let mut findings = Vec::new();
        // Bound manifest and timing reads even in a long-lived cache.
        let mut runs = Vec::new();
        for entry in fs::read_dir(self.namespace.join("runs"))? {
            let entry = entry?;
            if let Ok(modified) = artifact::existing(entry.path().join("manifest.toml"))
                .metadata()
                .and_then(|m| m.modified())
            {
                runs.push((modified, entry.file_name()));
            }
        }
        runs.sort_unstable();
        for (_, id) in runs.into_iter().rev().take(MAX_COMPARISONS) {
            if current.is_empty() {
                break;
            }
            let Some(id) = id.to_str() else { continue };
            if id == record.id {
                continue;
            }
            // Incomplete, foreign and concurrently pruned runs provide no evidence.
            let Ok((prior, directory)) = self.load(id) else {
                continue;
            };
            if !builds(&prior).any(|(_, drv, _)| paths.contains(drv)) {
                continue;
            }
            for (subject, previous) in observations(&prior, &directory) {
                let Some(now) = current.get(&subject) else {
                    continue;
                };
                let (failed, passed) = if now.failed && previous.passed {
                    (record.id.as_str(), id)
                } else if now.passed && previous.failed {
                    (id, record.id.as_str())
                } else {
                    continue;
                };
                findings.push(subject.finding(&now.check, failed, passed));
                current.remove(&subject);
            }
        }
        Ok(findings)
    }

    fn retain_flakes(&self, findings: Vec<Value>) -> io::Result<()> {
        let mut history = self.flakes()?;
        let known: BTreeSet<_> = history.iter().filter_map(Subject::from_finding).collect();
        let before = history.len();
        history.extend(
            findings
                .into_iter()
                .filter(|row| Subject::from_finding(row).is_some_and(|key| !known.contains(&key))),
        );
        if history.len() == before {
            return Ok(());
        }
        self.write_history(&history)
    }

    pub fn retain_hunt(&self, rows: &[Value]) -> io::Result<()> {
        let _lock = self.lock_history()?;
        let mut history = self.flakes()?;
        history.extend_from_slice(rows);
        self.write_history(&history)
    }

    fn write_history(&self, history: &[Value]) -> io::Result<()> {
        let history = &history[history.len().saturating_sub(MAX_EVIDENCE)..];
        let temp = self.namespace.join("flakes.toml.tmp");
        write_private_file(&temp, &artifact::encode(Value::Array(history.to_vec()))?)?;
        fs::rename(temp, self.namespace.join("flakes.toml"))?;
        let _ = fs::remove_file(self.namespace.join("flakes.json"));
        File::open(&self.namespace)?.sync_all()
    }

    fn lock_history(&self) -> io::Result<File> {
        private_open_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.namespace.join("flakes.lock"))
            .and_then(|file| {
                file.lock()?;
                Ok(file)
            })
    }

    pub fn finalize_with_flakes(
        &self,
        allocation: &RunAllocation,
        record: &mut RunRecord,
    ) -> Result<(), String> {
        if builds(record).next().is_none() {
            return self.finalize(allocation, record);
        }
        // Serialize comparisons through publication so concurrent runs see one another.
        let lock = self.lock_history();
        let findings = match &lock {
            Ok(_) => self.compare_runs(allocation, record),
            Err(error) => Err(io::Error::other(error.to_string())),
        };
        if let Ok(rows) = &findings
            && let Some(row) = rows
                .iter()
                .find(|row| row.get("test").is_some())
                .or_else(|| rows.first())
        {
            let test = row["test"]
                .as_str()
                .map(|name| format!(" {name}"))
                .unwrap_or_default();
            let field = |key: &str| row[key].as_str().unwrap_or_default();
            let message = format!(
                "Local flake evidence ({}). See `bloomery check flakes`. {}{test} {} failed in {}, passed in {}",
                rows.len(),
                field("check"),
                field("derivation"),
                field("failed_run"),
                field("passed_run"),
            );
            record.notices.insert(
                0,
                Notice {
                    code: "FlakeDetected".into(),
                    message,
                },
            );
        }
        self.finalize(allocation, record)?;
        if let Err(error) = findings.and_then(|rows| {
            if rows.is_empty() {
                Ok(())
            } else {
                self.retain_flakes(rows)
            }
        }) {
            record.notices.insert(
                0,
                Notice {
                    code: "FlakeHistoryIncomplete".into(),
                    message: format!("Unable to update local flake history: {error}"),
                },
            );
        }
        Ok(())
    }
}
