//! Static test wait policy over Cargo targets and Playwright suite sources.
use bloomery_cargo_metadata::{CargoDiscovery, Metadata};
use bloomery_diagnostics::{Diagnostic, sort_diagnostics};
use bloomery_lint_scanning::{AnalysisSession, slow_tests};
use bloomery_policy_model::slow_tests::SlowTests;
use bloomery_workspace::source::{FilesystemTree, SourceTree};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Owned by one slow-test job, including its optional duration pass.
pub struct TestScan {
    root: PathBuf,
    metadata: Arc<Metadata>,
    session: AnalysisSession,
}

pub fn check(
    root: &Path,
    policy: &SlowTests,
    specs: &[String],
    session: AnalysisSession,
) -> Result<TestScan, Vec<Diagnostic>> {
    check_with_discovery(&CargoDiscovery::new(root), policy, specs, session)
}

pub fn check_with_discovery(
    discovery: &CargoDiscovery,
    policy: &SlowTests,
    specs: &[String],
    session: AnalysisSession,
) -> Result<TestScan, Vec<Diagnostic>> {
    let mut diagnostics = check_playwright(discovery.root(), policy, specs);
    let scan = match TestScan::with_discovery(discovery, session) {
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
    if !diagnostics.is_empty() {
        sort_diagnostics(&mut diagnostics);
        return Err(diagnostics);
    }
    Ok(scan)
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

pub use bloomery_lint_scanning::slow_tests::slow_tag;
use bloomery_test_model::DurationSources;
use std::collections::BTreeSet;

impl TestScan {
    pub fn load(root: &Path) -> Result<Self, String> {
        Self::with_session(root, Default::default())
    }

    pub fn with_session(root: &Path, session: AnalysisSession) -> Result<Self, String> {
        Self::with_discovery(&CargoDiscovery::new(root), session)
    }

    pub fn with_discovery(
        cargo: &CargoDiscovery,
        session: AnalysisSession,
    ) -> Result<Self, String> {
        Ok(Self {
            root: cargo.root().canonicalize().map_err(|e| e.to_string())?,
            metadata: cargo.optional()?,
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
        slow_tests::finish_tests(&self.session);
        Ok(index)
    }
}

/// Include unreferenced modules and inactive targets, independently of Cargo features.
pub fn check_ignored(root: &Path) -> Result<(), Vec<Diagnostic>> {
    let tree = FilesystemTree::new(root);
    let error = |message| Diagnostic::new("IgnoredTestSourceError", message);
    let mut findings = Vec::new();
    for name in tree.paths().map_err(|e| vec![error(e)])? {
        if !name.ends_with(".rs") || name.split('/').any(|part| part == "vendor") {
            continue;
        }
        match tree.read(&name) {
            Ok(source) => findings.extend(bloomery_lint_scanning::ignored::scan(
                Path::new(&name),
                &source,
            )),
            Err(e) => findings.push(error(e).at(name, None)),
        }
    }
    sort_diagnostics(&mut findings);
    if findings.is_empty() {
        Ok(())
    } else {
        Err(findings)
    }
}
