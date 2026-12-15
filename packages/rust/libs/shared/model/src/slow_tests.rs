use crate::catalog::{effective_value, raw_at};
use std::collections::BTreeSet;
use std::path::PathBuf;
use toml::Value;

#[derive(Clone, Debug)]
pub struct SlowTests {
    pub enabled: bool,
    pub threshold_ms: u64,
    pub playwright_roots: Vec<PathBuf>,
    pub exceptions: BTreeSet<PathBuf>,
}

impl SlowTests {
    /// Read catalog-validated settings, including the defaults for absent keys.
    pub fn from_raw(raw: Option<&Value>) -> Self {
        let setting =
            |key| effective_value(raw, &["checks", "slowTests", key]).expect("catalog default");
        let exceptions = raw
            .and_then(|raw| raw_at(raw, &["checks", "slowTests", "exceptions"]))
            .and_then(Value::as_table)
            .into_iter()
            .flat_map(|table| table.keys())
            .map(PathBuf::from)
            .collect();
        Self {
            enabled: setting("enable").as_bool().expect("boolean"),
            threshold_ms: setting("thresholdMs")
                .as_integer()
                .expect("positive integer") as u64,
            playwright_roots: setting("playwrightRoots")
                .as_array()
                .expect("paths")
                .iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect(),
            exceptions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{DefaultValue, lookup, validate_raw};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-005"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-006"))]
    fn slow_policy_validates_reasons_and_defaults() {
        let policy = SlowTests::from_raw(None);
        assert!(!policy.enabled);
        assert_eq!(policy.threshold_ms, 1000);
        assert_eq!(
            lookup(&["checks", "slowTests", "enable"])
                .unwrap()
                .recommended,
            Some(DefaultValue::Bool(true))
        );
        for invalid in [
            "thresholdMs = 0",
            "enable = 1",
            "exceptions.'tests/a.rs' = '  '",
            "exceptions.'../a.rs' = 'outside'",
            "playwrightRoots = ['/tmp']",
        ] {
            let raw = toml::from_str(&format!("[checks.slowTests]\n{invalid}")).unwrap();
            assert!(validate_raw(&raw).is_err(), "{invalid}");
        }
    }
}
