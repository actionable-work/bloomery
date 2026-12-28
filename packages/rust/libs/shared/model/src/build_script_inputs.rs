use crate::Diagnostic;
use std::collections::BTreeMap;
use toml::Value;

/// `[checks.buildScriptInputs]` policy consumed by `static:build-script-inputs`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuildScriptInputsConfig {
    pub enabled: bool,
    /// Crate names or globs forbidden in any build script's dependency closure.
    pub deny: Vec<String>,
    /// Optional per-crate allowlist of direct build-dependencies.
    pub allow: BTreeMap<String, Vec<String>>,
}

fn cfg_err(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new("ConfigurationError", msg)
}

impl BuildScriptInputsConfig {
    pub fn from_raw(raw: Option<&Value>) -> Result<Self, Diagnostic> {
        let Some(table) = raw
            .and_then(Value::as_table)
            .and_then(|root| root.get("checks"))
            .and_then(Value::as_table)
            .and_then(|checks| checks.get("buildScriptInputs"))
        else {
            return Ok(Self::default());
        };
        let table = table
            .as_table()
            .ok_or_else(|| cfg_err("checks.buildScriptInputs must be a table"))?;
        let enabled = table
            .get("enable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let deny = table
            .get("deny")
            .map(|v| parse_patterns(v, "checks.buildScriptInputs.deny"))
            .transpose()?
            .unwrap_or_default();
        let mut allow = BTreeMap::new();
        if let Some(section) = table.get("allow") {
            let section = section
                .as_table()
                .ok_or_else(|| cfg_err("checks.buildScriptInputs.allow must be a table"))?;
            for (krate, val) in section {
                allow.insert(
                    krate.clone(),
                    parse_patterns(val, &format!("checks.buildScriptInputs.allow.{krate}"))?,
                );
            }
        }
        Ok(Self {
            enabled,
            deny,
            allow,
        })
    }
}

fn parse_patterns(value: &Value, key: &str) -> Result<Vec<String>, Diagnostic> {
    value
        .as_array()
        .ok_or_else(|| cfg_err(format!("{key} must be a list of strings")))?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| cfg_err(format!("{key} entries must be non-empty strings")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::BuildScriptInputsConfig;
    use toml::Value;

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BUILDSCRIPT-001"))]
    fn build_script_inputs_is_catalogued() {
        assert!(crate::catalog::lookup(&["checks", "buildScriptInputs", "enable"]).is_some());
        assert!(crate::catalog::lookup(&["checks", "buildScriptInputs", "deny"]).is_some());
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BUILDSCRIPT-002"))]
    fn build_script_inputs_defaults_off_with_empty_lists() {
        let config = BuildScriptInputsConfig::from_raw(None).expect("default policy");
        assert!(!config.enabled);
        assert!(config.deny.is_empty());
        assert!(config.allow.is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-BUILDSCRIPT-003"))]
    fn build_script_inputs_reads_deny_and_allow() {
        let raw: Value = toml::from_str(
            "[checks.buildScriptInputs]\nenable = true\ndeny = [\"pulldown-cmark\"]\n[checks.buildScriptInputs.allow]\nui_pages = [\"topcoat-bundler\"]\n",
        )
        .expect("TOML");
        let config = BuildScriptInputsConfig::from_raw(Some(&raw)).expect("valid policy");
        assert!(config.enabled);
        assert_eq!(config.deny, ["pulldown-cmark"]);
        assert_eq!(config.allow["ui_pages"], ["topcoat-bundler"]);
    }
}
