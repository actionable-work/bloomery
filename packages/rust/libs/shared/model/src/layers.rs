use crate::Diagnostic;
use toml::Value;

const DEFAULT_KINDS: &[&str] = &["normal", "build"];
const VALID_KINDS: &[&str] = &["normal", "build", "dev"];

/// One directional deny rule in `[[checks.layers.deny]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerRule {
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub kinds: Vec<String>,
    pub transitive: bool,
    pub message: Option<String>,
}

/// `[checks.layers]` policy consumed by `static:layer-boundaries`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LayersConfig {
    pub enabled: bool,
    pub deny: Vec<LayerRule>,
}

fn cfg_err(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new("ConfigurationError", msg)
}

impl LayersConfig {
    pub fn from_raw(raw: Option<&Value>) -> Result<Self, Diagnostic> {
        let Some(table) = raw
            .and_then(Value::as_table)
            .and_then(|root| root.get("checks"))
            .and_then(Value::as_table)
            .and_then(|checks| checks.get("layers"))
        else {
            return Ok(Self::default());
        };
        let table = table
            .as_table()
            .ok_or_else(|| cfg_err("checks.layers must be a table"))?;
        let enabled = table
            .get("enable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let deny = match table.get("deny") {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .ok_or_else(|| cfg_err("checks.layers.deny must be an array of tables"))?
                .iter()
                .enumerate()
                .map(|(i, item)| parse_rule(i, item))
                .collect::<Result<_, _>>()?,
        };
        Ok(Self { enabled, deny })
    }
}

fn parse_rule(index: usize, value: &Value) -> Result<LayerRule, Diagnostic> {
    let table = value
        .as_table()
        .ok_or_else(|| cfg_err(format!("checks.layers.deny[{index}] must be a table")))?;
    let from = string_list(table.get("from"), index, "from")?;
    let to = string_list(table.get("to"), index, "to")?;
    let kinds = match table.get("kinds") {
        None => DEFAULT_KINDS.iter().map(|s| (*s).to_owned()).collect(),
        Some(v) => {
            let list = string_list(Some(v), index, "kinds")?;
            if let Some(bad) = list.iter().find(|k| !VALID_KINDS.contains(&k.as_str())) {
                return Err(cfg_err(format!(
                    "checks.layers.deny[{index}].kinds contains invalid kind '{bad}'"
                )));
            }
            list
        }
    };
    let transitive = table
        .get("transitive")
        .map(|v| {
            v.as_bool().ok_or_else(|| {
                cfg_err(format!(
                    "checks.layers.deny[{index}].transitive must be a boolean"
                ))
            })
        })
        .transpose()?
        .unwrap_or(true);
    let message = table
        .get("message")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    cfg_err(format!(
                        "checks.layers.deny[{index}].message must be a non-empty string"
                    ))
                })
        })
        .transpose()?;
    Ok(LayerRule {
        from,
        to,
        kinds,
        transitive,
        message,
    })
}

fn string_list(value: Option<&Value>, index: usize, key: &str) -> Result<Vec<String>, Diagnostic> {
    let out: Vec<String> = value
        .and_then(Value::as_array)
        .ok_or_else(|| {
            cfg_err(format!(
                "checks.layers.deny[{index}].{key} must be a non-empty list of strings"
            ))
        })?
        .iter()
        .map(|e| {
            e.as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    cfg_err(format!(
                        "checks.layers.deny[{index}].{key} entries must be non-empty strings"
                    ))
                })
        })
        .collect::<Result<_, _>>()?;
    if out.is_empty() {
        return Err(cfg_err(format!(
            "checks.layers.deny[{index}].{key} must not be empty"
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::LayersConfig;
    use toml::Value;

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-LAYERS-001"))]
    fn layers_enable_is_catalogued() {
        assert!(crate::catalog::lookup(&["checks", "layers", "enable"]).is_some());
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-LAYERS-002"))]
    fn layers_policy_defaults_off_with_empty_rules() {
        let config = LayersConfig::from_raw(None).expect("default policy");
        assert!(!config.enabled);
        assert!(config.deny.is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-LAYERS-003"))]
    fn rule_defaults_to_transitive_normal_and_build() {
        let raw: Value = toml::from_str(
            "[checks.layers]\nenable = true\n[[checks.layers.deny]]\nfrom = [\"core\"]\nto = [\"web\"]\n",
        )
        .expect("TOML");
        let config = LayersConfig::from_raw(Some(&raw)).expect("valid policy");
        assert_eq!(config.deny.len(), 1);
        assert!(config.deny[0].transitive);
        assert_eq!(config.deny[0].kinds, ["normal", "build"]);
        assert_eq!(config.deny[0].message, None);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-CONFIGURATION-LAYERS-004"))]
    fn invalid_kind_is_rejected() {
        let raw: Value = toml::from_str(
            "[checks.layers]\nenable = true\n[[checks.layers.deny]]\nfrom = [\"core\"]\nto = [\"web\"]\nkinds = [\"bogus\"]\n",
        )
        .expect("TOML");
        assert!(LayersConfig::from_raw(Some(&raw)).is_err());
    }
}
