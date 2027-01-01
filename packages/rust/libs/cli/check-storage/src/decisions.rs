//! Evaluation sample cache and compatibility exports for reviewed decisions.
pub use bloomery_summary::*;
use serde_json::json;
use std::path::Path;

use bloomery_check_support::model::EvalCost;

pub struct EvaluationCache<'a> {
    pub directory: &'a Path,
    pub force: bool,
}

impl EvaluationCache<'_> {
    pub fn publish(&self, inputs: &str, cost: EvalCost) -> Result<(), String> {
        let mut row = cost.metrics();
        row["inputs"] = json!(inputs);
        super::store::write_artifact(&self.directory.join(format!("{inputs}.toml")), &row)
    }

    pub fn read(&self, inputs: &str) -> Result<Option<EvalCost>, String> {
        if self.force {
            return Ok(None);
        }
        let path = crate::artifact::existing(self.directory.join(format!("{inputs}.toml")));
        let access = bloomery_check_support::private_file::sample_age(&path);
        if access
            .as_ref()
            .is_some_and(|(_, age)| *age > super::store::SAMPLE_RETENTION)
        {
            return Ok(None);
        }
        let invalid = |reason: String| {
            format!(
                "invalid evaluation cache entry {}: {reason}. Remove this entry to remeasure.",
                path.display()
            )
        };
        let row = match crate::artifact::read(&path) {
            Ok(row) => row,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(invalid(e.to_string())),
        };
        let cost = EvalCost::cached(&row, inputs)
            .ok_or_else(|| invalid("unexpected key or metrics".into()))?;
        // Refresh recency at most once per day. Eviction racing a read is harmless.
        if let Some((file, age)) = access
            && age.as_secs() >= 86400
        {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
        Ok(Some(cost))
    }
}

#[cfg(test)]
struct Cleanup(std::path::PathBuf);
#[cfg(test)]
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-019"))]
fn retained_data_preserves_legacy_nulls_and_marker_strings() {
    let root = std::env::temp_dir().join(format!("retained-format-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let path = root.join("health-report.toml");
    let report = json!({"test":"~","message":"~~text","score":null});
    std::fs::write(path.with_extension("json"), report.to_string()).unwrap();
    assert_eq!(crate::artifact::read(&path).unwrap(), report);
    crate::store::write_artifact(&path, &report).unwrap();
    std::fs::remove_file(path.with_extension("json")).unwrap();
    assert_eq!(crate::artifact::read(&path).unwrap(), report);
}
