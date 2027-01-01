use crate::catalog::{effective_value, raw_at};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use toml::Value;

#[derive(Clone, Debug)]
pub struct SlowTests {
    pub enabled: bool,
    pub threshold_ms: u64,
    pub playwright_roots: Vec<PathBuf>,
    pub exceptions: BTreeSet<PathBuf>,
}

impl SlowTests {
    pub fn is_script(path: &Path) -> bool {
        matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts")
        )
    }

    /// The most specific configured suite owns a script's duration exceptions.
    pub fn script_owner<'a>(path: &Path, roots: &'a [PathBuf]) -> Option<&'a PathBuf> {
        if !Self::is_script(path) {
            return None;
        }
        roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
    }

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

#[derive(Clone, Debug)]
pub struct EvalPolicy {
    pub thunks: u64,
    pub bytes: u64,
    pub percent: u64,
}

impl EvalPolicy {
    pub fn from_raw(raw: Option<&Value>) -> Option<Self> {
        let setting =
            |key| effective_value(raw, &["checks", "evalCost", key]).expect("catalog default");
        let number = |key| setting(key).as_integer().expect("validated integer") as u64;
        setting("enable").as_bool()?.then(|| Self {
            thunks: number("thunks"),
            bytes: number("allocatedBytes"),
            percent: number("regressionPercent"),
        })
    }
}

#[derive(Clone, Debug)]
pub struct DurationPolicy {
    pub baseline: String,
    pub rust_test: u64,
    pub binary: u64,
    pub multiplier: u64,
    pub max_replays: u64,
    pub roots: Vec<PathBuf>,
    pub playwright_test: u64,
    pub check: u64,
    pub percent: u64,
    pub margin: u64,
    pub cap: u64,
    pub exceptions: BTreeSet<PathBuf>,
}

impl DurationPolicy {
    pub fn from_raw(raw: Option<&Value>) -> Option<Self> {
        let setting =
            |key| effective_value(raw, &["checks", "testDuration", key]).expect("catalog default");
        let number = |key| setting(key).as_integer().expect("validated integer") as u64;
        setting("enable").as_bool()?.then(|| Self {
            baseline: setting("baseline")
                .as_str()
                .expect("validated path")
                .to_owned(),
            rust_test: number("rustTestMs"),
            binary: number("binaryMs"),
            multiplier: raw
                .and_then(|r| raw_at(r, &["checks", "testDuration", "wallMultiplier"]))
                .and_then(Value::as_integer)
                .unwrap_or(3) as u64,
            max_replays: raw
                .and_then(|r| raw_at(r, &["checks", "testDuration", "maxReplays"]))
                .and_then(Value::as_integer)
                .unwrap_or(3) as u64,
            roots: SlowTests::from_raw(raw).playwright_roots,
            playwright_test: number("playwrightTestMs"),
            check: number("checkMs"),
            percent: number("regressionPercent"),
            margin: number("regressionMs"),
            cap: number("maxExceptionsPerCrate"),
            exceptions: SlowTests::from_raw(raw).exceptions,
        })
    }
}
#[derive(Clone)]
pub struct TimedTest {
    pub name: String,
    pub location: crate::SourceLocation,
    pub exempt: bool,
}

#[derive(Default)]
pub struct DurationSources {
    pub reasons: BTreeMap<String, BTreeSet<crate::SourceLocation>>,
    tests: BTreeMap<(String, String, String, bool), TimedTest>,
}

impl DurationSources {
    pub fn count(&self, package: &str) -> usize {
        self.reasons.get(package).map_or(0, BTreeSet::len)
    }

    pub fn get(
        &self,
        package: &str,
        binary: &str,
        name: &str,
        integration: bool,
    ) -> Option<&TimedTest> {
        self.tests
            .get(&(package.into(), binary.into(), name.into(), integration))
    }

    pub fn add(
        &mut self,
        package: &str,
        target: &str,
        integration: bool,
        tests: Vec<TimedTest>,
        exceptions: &BTreeSet<PathBuf>,
    ) {
        let binary = if integration {
            target.to_owned()
        } else {
            target.replace('-', "_")
        };
        let reasons = self.reasons.entry(package.into()).or_default();
        for mut test in tests {
            let location = &test.location;
            if exceptions.contains(&location.path) {
                reasons.insert(location.clone());
                test.exempt = true;
            } else if test.exempt {
                reasons.insert(location.clone());
            }
            self.tests.insert(
                (
                    package.into(),
                    binary.clone(),
                    test.name.clone(),
                    integration,
                ),
                test,
            );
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

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-051"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-038"))]
    fn duration_limits_are_opt_in() {
        assert!(DurationPolicy::from_raw(None).is_none());
        let raw = toml::from_str("checks.testDuration.enable = true").unwrap();
        let p = DurationPolicy::from_raw(Some(&raw)).unwrap();
        assert_eq!(
            (p.rust_test, p.binary, p.playwright_test, p.check),
            (5000, 15000, 10000, 180000)
        );
        assert_eq!((p.multiplier, p.max_replays), (3, 3));
        assert_eq!((p.percent, p.margin, p.cap), (50, 2000, 5));
        for bad in [
            "wallMultiplier = 0",
            "maxReplays = -1",
            "checkMs = 0",
            "regressionPercent = -1",
            "baseline = '../out.json'",
        ] {
            let raw = toml::from_str(&format!("[checks.testDuration]\n{bad}")).unwrap();
            assert!(validate_raw(&raw).is_err());
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-001"))]
    fn evaluation_limits_are_opt_in() {
        assert!(EvalPolicy::from_raw(None).is_none());
        let raw = toml::from_str("checks.evalCost.enable=true").unwrap();
        let policy = EvalPolicy::from_raw(Some(&raw)).unwrap();
        assert_eq!(
            (policy.thunks, policy.bytes, policy.percent),
            (2000000, 268435456, 10)
        );
        for bad in ["thunks=0", "allocatedBytes=-1", "regressionPercent=-1"] {
            let raw = toml::from_str(&format!("[checks.evalCost]\n{bad}")).unwrap();
            assert!(validate_raw(&raw).is_err());
        }
    }
}
