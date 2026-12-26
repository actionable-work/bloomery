//! Static test wait policy over Cargo targets and Playwright suite sources.
use bloomery_cargo_metadata::Metadata;
use bloomery_model::{Diagnostic, slow_tests::SlowTests, sort_diagnostics};
use bloomery_scanning::{FilesystemTree, SourceTree, slow_tests};
use std::path::{Path, PathBuf};

/// Owned by one slow-test job, including its optional duration pass.
pub struct TestScan {
    root: PathBuf,
    metadata: Metadata,
    session: crate::AnalysisSession,
}

pub fn check(
    root: &Path,
    policy: &SlowTests,
    specs: &[String],
    session: crate::AnalysisSession,
) -> Result<TestScan, Vec<Diagnostic>> {
    let mut diagnostics = check_playwright(root, policy, specs);
    let scan = match TestScan::with_session(root, session) {
        Ok(scan) => scan,
        Err(error) => {
            diagnostics.push(source_error(error));
            sort_diagnostics(&mut diagnostics);
            return Err(diagnostics);
        }
    };
    let targets = scan.metadata.test_first_sources();
    diagnostics.extend(slow_tests::rust_targets(
        &scan.root,
        &targets,
        policy,
        &scan.session,
    ));
    sort_diagnostics(&mut diagnostics);
    if diagnostics.is_empty() {
        Ok(scan)
    } else {
        Err(diagnostics)
    }
}

fn check_playwright(root: &Path, policy: &SlowTests, specs: &[String]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let tree = FilesystemTree::new(root);
    let paths = match tree.paths() {
        Ok(paths) => paths,
        Err(error) => return vec![source_error(error.to_string())],
    };
    for name in paths {
        let path = Path::new(&name);
        if policy.exceptions.contains(path) || !playwright_source(path, policy, specs) {
            continue;
        }
        match tree.read(&name) {
            Ok(source) => diagnostics.extend(slow_tests::playwright_waits(
                path,
                &source,
                policy.threshold_ms,
            )),
            Err(error) => diagnostics.push(source_error(error).at(path, None)),
        }
    }
    diagnostics
}

fn source_error(message: String) -> Diagnostic {
    Diagnostic::new("SlowTestSourceError", message)
}

fn playwright_source(path: &Path, policy: &SlowTests, specs: &[String]) -> bool {
    SlowTests::script_owner(path, &policy.playwright_roots).is_some()
        || (SlowTests::is_script(path)
            && specs
                .iter()
                .any(|pattern| bloomery_glob::path_matches(pattern, path)))
}

use bloomery_model::slow_tests::DurationSources;
pub use bloomery_scanning::slow_tests::slow_tag;
use std::collections::BTreeSet;

impl TestScan {
    pub fn load(root: &Path) -> Result<Self, String> {
        Self::with_session(root, Default::default())
    }

    pub fn with_session(root: &Path, session: crate::AnalysisSession) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let metadata = Metadata::load_if_present(&root)?;
        Ok(Self {
            root,
            metadata,
            session,
        })
    }

    pub fn durations(
        &self,
        exceptions: &BTreeSet<PathBuf>,
        roots: &[PathBuf],
    ) -> Result<DurationSources, String> {
        let root = &self.root;
        let mut index = DurationSources::default();
        let tree = FilesystemTree::new(root);
        for name in tree.paths().map_err(|e| e.to_string())? {
            let path = Path::new(&name);
            let Some(owner) = SlowTests::script_owner(path, roots) else {
                continue;
            };
            let text = tree.read(&name).map_err(|e| e.to_string())?;
            for pos in slow_tests::slow_cases(path, &text, exceptions.contains(path)) {
                index
                    .reasons
                    .entry(owner.display().to_string())
                    .or_default()
                    .insert(pos);
            }
        }
        let targets = self
            .metadata
            .test_targets()
            .map(|(package, target, integration)| {
                let finish = slow_tests::prepare_timed_tests(root, &target.src_path, &self.session);
                (package, &target.name, integration, finish)
            });
        for (package, name, integration, finish) in self.session.prefetch(targets) {
            index.add(package, name, integration, finish()?, exceptions);
        }
        Ok(index)
    }
}
