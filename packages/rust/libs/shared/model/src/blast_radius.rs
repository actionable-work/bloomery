use crate::Diagnostic;
use toml::Value;

pub const DEFAULT_BLAST_RADIUS_BASELINE: &str = ".bloomery/blast-radius-summary.toml";

/// `[checks.blastRadius]` policy consumed by `static:blast-radius`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlastRadiusConfig {
    pub enabled: bool,
    pub baseline: String,
    /// Optional workspace crate names or globs to track. Empty tracks all workspace crates.
    pub crates: Vec<String>,
    pub include_dev_dependencies: bool,
    pub max_regression: u32,
}

impl Default for BlastRadiusConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            baseline: DEFAULT_BLAST_RADIUS_BASELINE.to_owned(),
            crates: Vec::new(),
            include_dev_dependencies: false,
            max_regression: 0,
        }
    }
}

impl BlastRadiusConfig {
    pub fn from_raw(raw: Option<&Value>) -> Result<Self, Diagnostic> {
        let Some(table) = raw
            .and_then(Value::as_table)
            .and_then(|root| root.get("checks"))
            .and_then(Value::as_table)
            .and_then(|checks| checks.get("blastRadius"))
        else {
            return Ok(Self::default());
        };
        let table = table.as_table().ok_or_else(|| {
            Diagnostic::new("ConfigurationError", "checks.blastRadius must be a table")
        })?;
        let enabled = table
            .get("enable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let baseline = table
            .get("baseline")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_BLAST_RADIUS_BASELINE)
            .to_owned();
        if baseline.trim().is_empty() {
            return Err(Diagnostic::new(
                "ConfigurationError",
                "checks.blastRadius.baseline must not be empty",
            ));
        }
        let crates = table
            .get("crates")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut seen = std::collections::BTreeSet::new();
        for name in &crates {
            if name.trim().is_empty() {
                return Err(Diagnostic::new(
                    "ConfigurationError",
                    "checks.blastRadius.crates entries must be non-empty crate names or globs",
                ));
            }
            if !seen.insert(name.as_str()) {
                return Err(Diagnostic::new(
                    "ConfigurationError",
                    format!("checks.blastRadius.crates contains duplicate entry '{name}'"),
                ));
            }
        }
        let include_dev_dependencies = table
            .get("includeDevDependencies")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_regression = match table.get("maxRegression").and_then(Value::as_integer) {
            None => 0,
            Some(value) if value >= 0 && value <= u32::MAX as i64 => value as u32,
            Some(_) => {
                return Err(Diagnostic::new(
                    "ConfigurationError",
                    "checks.blastRadius.maxRegression must be an unsigned 32-bit integer",
                ));
            }
        };
        Ok(Self {
            enabled,
            baseline,
            crates,
            include_dev_dependencies,
            max_regression,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{BlastRadiusConfig, DEFAULT_BLAST_RADIUS_BASELINE};
    use toml::Value;

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BLAST-001"))]
    fn blast_radius_keys_are_catalogued() {
        for key in [
            "enable",
            "baseline",
            "crates",
            "includeDevDependencies",
            "maxRegression",
        ] {
            assert!(
                crate::catalog::lookup(&["checks", "blastRadius", key]).is_some(),
                "missing catalog entry checks.blastRadius.{key}"
            );
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BLAST-002"))]
    fn blast_radius_policy_defaults_off_tracking_all_crates() {
        let config = BlastRadiusConfig::from_raw(None).expect("default policy");
        assert!(!config.enabled);
        assert_eq!(config.baseline, DEFAULT_BLAST_RADIUS_BASELINE);
        assert!(config.crates.is_empty());
        assert!(!config.include_dev_dependencies);
        assert_eq!(config.max_regression, 0);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BLAST-002"))]
    fn blast_radius_policy_reads_configured_values() {
        let raw: Value = toml::from_str(
            r#"
[checks.blastRadius]
enable = true
baseline = ".bloomery/custom-blast.toml"
crates = ["bloomery-model", "bloomery-check*"]
includeDevDependencies = true
maxRegression = 2
"#,
        )
        .expect("TOML");
        let config = BlastRadiusConfig::from_raw(Some(&raw)).expect("valid policy");
        assert!(config.enabled);
        assert_eq!(config.baseline, ".bloomery/custom-blast.toml");
        assert_eq!(config.crates, ["bloomery-model", "bloomery-check*"]);
        assert!(config.include_dev_dependencies);
        assert_eq!(config.max_regression, 2);
    }
}
