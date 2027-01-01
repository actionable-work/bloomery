//! Private Rust projections. The portable diagnostics crate stays independent
//! of the cache format. Only Rust evidence uses these scanner-free records.
use bloomery_diagnostics::{Diagnostic, SourceLocation};
use bloomery_test_model::{Evidence, TestSite, TimedTest};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(remote = "SourceLocation")]
struct Location {
    path: PathBuf,
    line: Option<usize>,
    column: Option<usize>,
    end_line: Option<usize>,
    end_column: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Site(#[serde(with = "Location")] SourceLocation);

#[derive(Clone, Serialize, Deserialize)]
pub struct Message {
    code: String,
    message: String,
    location: Option<Site>,
    notes: Vec<String>,
}

impl From<Diagnostic> for Message {
    fn from(d: Diagnostic) -> Self {
        Self {
            code: d.code,
            message: d.message,
            notes: d.notes,
            location: d.location.map(|v| Site(*v)),
        }
    }
}

impl From<Message> for Diagnostic {
    fn from(d: Message) -> Self {
        Self {
            code: d.code,
            message: d.message,
            notes: d.notes,
            location: d.location.map(|v| Box::new(v.0)),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TimedTest")]
struct Test {
    name: String,
    #[serde(with = "Location")]
    location: SourceLocation,
    exempt: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Timing(#[serde(with = "Test")] pub TimedTest);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CfgExpression {
    Flag(String),
    Value(String, String),
    List(String, Vec<Self>),
    Attributes(Vec<Self>),
    All(Vec<Self>),
    Unsupported(String),
}

#[derive(Serialize, Deserialize)]
pub struct RustEvidence {
    harness: Vec<(Site, Vec<Site>, CfgExpression)>,
    evidence: Vec<(String, Site)>,
    tests: Vec<(Option<String>, Site, Vec<String>)>,
    messages: Vec<Message>,
}

impl RustEvidence {
    pub fn new(evidence: Vec<Evidence>, tests: Vec<TestSite>, messages: Vec<Diagnostic>) -> Self {
        Self {
            harness: Vec::new(),
            evidence: evidence
                .into_iter()
                .map(|e| (e.id, Site(e.location)))
                .collect(),
            tests: tests
                .into_iter()
                .map(|t| (t.name, Site(t.location), t.references))
                .collect(),
            messages: messages.into_iter().map(Into::into).collect(),
        }
    }

    pub fn add_harness(
        &mut self,
        test: SourceLocation,
        refs: Vec<SourceLocation>,
        attrs: CfgExpression,
    ) {
        self.harness
            .push((Site(test), refs.into_iter().map(Site).collect(), attrs));
    }

    pub fn harness(
        &self,
        path: &Path,
    ) -> Vec<(SourceLocation, Vec<SourceLocation>, CfgExpression)> {
        let at = |site: &Site| SourceLocation {
            path: path.to_owned(),
            ..site.0
        };
        self.harness
            .iter()
            .map(|(test, refs, attrs)| (at(test), refs.iter().map(at).collect(), attrs.clone()))
            .collect()
    }

    pub fn at_path(&self, path: &Path) -> (Vec<Evidence>, Vec<TestSite>, Vec<Diagnostic>) {
        let location = |site: &Site| SourceLocation {
            path: path.to_owned(),
            ..site.0
        };
        let evidence = self
            .evidence
            .iter()
            .map(|(id, site)| Evidence {
                id: id.clone(),
                scanner: "rust",
                location: location(site),
            })
            .collect();
        let tests = self
            .tests
            .iter()
            .map(|(name, site, references)| TestSite {
                name: name.clone(),
                scanner: "rust",
                location: location(site),
                references: references.clone(),
            })
            .collect();
        let messages = self
            .messages
            .iter()
            .cloned()
            .map(|m| {
                let mut d = Diagnostic::from(m);
                if let Some(site) = &mut d.location {
                    site.path = path.to_owned();
                }
                d
            })
            .collect();
        (evidence, tests, messages)
    }
}
