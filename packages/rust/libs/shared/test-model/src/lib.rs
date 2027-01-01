//! Source observations shared by syntax scanners and check policies.
use bloomery_diagnostics::SourceLocation;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub id: String,
    pub location: SourceLocation,
    pub scanner: &'static str,
}

/// A statically discovered test declaration with the requirement references it
/// carries. An empty `references` vector marks an untied graduation candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSite {
    pub scanner: &'static str,
    pub name: Option<String>,
    pub location: SourceLocation,
    pub references: Vec<String>,
}

#[derive(Clone)]
pub struct TimedTest {
    pub name: String,
    pub location: SourceLocation,
    pub exempt: bool,
}

#[derive(Default)]
pub struct DurationSources {
    pub reasons: BTreeMap<String, BTreeSet<SourceLocation>>,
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
