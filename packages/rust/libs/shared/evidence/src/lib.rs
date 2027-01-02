//! Static discovery over caller-authorized source trees.
//!
//! ```
//! use bloomery_model::config::ScannersConfig;
//! use bloomery_evidence::{MemoryTree, scan_tree};
//!
//! let tree = MemoryTree::new([("tests/a.rs", "#[test] fn example() {}")])?;
//! let mut config = ScannersConfig::default();
//! config.rust.paths = vec!["tests/**/*.rs".into()];
//! config.playwright.enabled = false;
//! config.nix.enabled = false;
//! let analysis = scan_tree(&tree, &config).map_err(|errors| format!("{errors:?}"))?;
//! assert_eq!(analysis.output.tests[0].name.as_deref(), Some("example"));
//! assert!(!analysis.is_complete());
//! # Ok::<(), String>(())
//! ```

use bloomery_test_syntax::analysis;
mod conditions;
use bloomery_test_syntax::module_tree;
mod modules;
mod nix;
use bloomery_test_syntax::positions;
mod rust;
mod tree_scan;
mod typescript;

pub use bloomery_workspace::source::{FilesystemTree, MemoryTree, SourceTree};
pub use conditions::{CfgExpression, RustCondition};
pub use modules::RustModule;
pub use tree_scan::scan_tree_with_conditions;
pub use tree_scan::scan_tree_with_rust_root;
pub use tree_scan::{DiscoveryState, ScanAnalysis, ScanScope, ScannerDiscovery, scan_tree};

#[cfg(test)]
mod tree_tests;

pub use analysis::{AnalysisSession, ParsedRustFile, RustWorkers};
use bloomery_model::{Context, Diagnostic, Evidence, TestSite};
pub use bloomery_test_syntax::AnalysisPlan;
pub use module_tree::{ModuleSourceError, prepare_facts, prepare_modules, project_modules};
pub use rust::plan as plan_evidence;

#[cfg(test)]
use bloomery_lint_scanning::slow_tests::{plan_tests, plan_waits};
#[cfg(test)]
mod wait_tests;
#[cfg(test)]
use bloomery_health_metrics::{
    HealthSourceCrate, HealthTarget, analyze_compact_code_health, analyze_indexed_code_health,
    plan as plan_health, plan_indexed as plan_indexed_health,
};
#[cfg(test)]
use bloomery_lint_scanning::{find_clippy_suppressions, plan_clippy, slow_tests};

/// One scanner pass: requirement references plus discovered test sites.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanOutput {
    pub evidence: Vec<Evidence>,
    pub tests: Vec<TestSite>,
}

impl ScanOutput {
    fn absorb(&mut self, other: ScanOutput) {
        self.evidence.extend(other.evidence);
        self.tests.extend(other.tests);
    }
}

pub fn scan_all(context: &Context) -> Result<ScanOutput, Vec<Diagnostic>> {
    scan_all_with_session(context, &AnalysisSession::new())
}

/// Scan with an ingestion cache shared with other command-scoped consumers.
pub fn scan_all_with_session(
    context: &Context,
    session: &AnalysisSession,
) -> Result<ScanOutput, Vec<Diagnostic>> {
    scan_with_harness(context, session).map(|(output, _)| output)
}

/// The cached scanner keeps harness conditions for potentially ignored tests.
pub fn scan_with_harness(
    context: &Context,
    session: &AnalysisSession,
) -> Result<(ScanOutput, Vec<RustCondition>), Vec<Diagnostic>> {
    let mut analysis = tree_scan::scan_with_session(
        &FilesystemTree::new(&context.root),
        &context.config.scanners,
        session,
        Some(&context.root),
        false,
    )
    .map_err(|mut diagnostics| {
        for diagnostic in &mut diagnostics {
            if let Some(location) = &mut diagnostic.location {
                location.path = context.root.join(&location.path);
            }
        }
        diagnostics
    })?;
    for condition in &mut analysis.rust_conditions {
        for site in std::iter::once(&mut condition.test).chain(&mut condition.references) {
            site.path = context.root.join(&site.path);
        }
    }
    for item in &mut analysis.output.evidence {
        item.location.path = context.root.join(&item.location.path);
    }
    for test in &mut analysis.output.tests {
        test.location.path = context.root.join(&test.location.path);
    }
    Ok((analysis.output, analysis.rust_conditions))
}

#[cfg(test)]
mod tests {
    use super::scan_all;
    use crate::{AnalysisSession, HealthSourceCrate, HealthTarget, scan_all_with_session};
    use crate::{nix, typescript};
    use bloomery_model::config::{
        NixScannerConfig, PlaywrightScannerConfig, RustScannerConfig, ScannersConfig, SpecsConfig,
    };
    use bloomery_model::{Config, Context, TestSite};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Serializes tests that read the process-wide parse counters so counts are
    /// not perturbed by other tests running in parallel.
    static SCAN_LOCK: Mutex<()> = Mutex::new(());

    pub(super) fn scan_lock() -> std::sync::MutexGuard<'static, ()> {
        SCAN_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn root(name: &str) -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("bloomery-scanning-{name}-{suffix}"))
    }

    fn context(
        root: &Path,
        rust_paths: &[&str],
        playwright_paths: &[&str],
        nix_paths: &[&str],
        nix_test_paths: &[&str],
    ) -> Context {
        Context {
            specs_enabled: true,
            root: root.to_path_buf(),
            config: Config {
                specs: SpecsConfig {
                    enable: None,
                    dir: "specs".into(),
                },
                scanners: ScannersConfig {
                    rust: RustScannerConfig {
                        enabled: !rust_paths.is_empty(),
                        paths: rust_paths.iter().map(|path| (*path).to_owned()).collect(),
                    },
                    playwright: PlaywrightScannerConfig {
                        enabled: !playwright_paths.is_empty(),
                        paths: playwright_paths
                            .iter()
                            .map(|path| (*path).to_owned())
                            .collect(),
                        tag_prefix: "@bloomery:".into(),
                    },
                    nix: NixScannerConfig {
                        enabled: !nix_paths.is_empty() || !nix_test_paths.is_empty(),
                        paths: nix_paths.iter().map(|path| (*path).to_owned()).collect(),
                        test_paths: nix_test_paths
                            .iter()
                            .map(|path| (*path).to_owned())
                            .collect(),
                    },
                },
                ..Config::default()
            },
            areas: Vec::new(),
        }
    }

    fn site<'a>(tests: &'a [TestSite], name: &str) -> &'a TestSite {
        tests
            .iter()
            .find(|site| site.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("test site '{name}' should be discovered"))
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-STATIC-001"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-STATIC-002"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-STATIC-003"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-STATIC-004"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-STATIC-005"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-009"))]
    fn extracts_static_references_with_locations_without_running_tests() {
        let _guard = scan_lock();
        let root = root("static");
        fs::create_dir_all(root.join("tests")).expect("tests");
        fs::create_dir_all(root.join("e2e")).expect("e2e");
        fs::write(
            root.join("tests/example.rs"),
            "#[cfg_attr(any(), bloomery(\"PARSER-SCANNING-TESTS-001\"))]\n#[test]\nfn example() { panic!(\"scanner must not execute source tests\") }\n",
        )
        .expect("Rust source");
        fs::write(
            root.join("e2e/example.spec.ts"),
            "test('example', { tag: ['@bloomery:PARSER-SCANNING-TESTS-002'] }, async () => { throw new Error('scanner must not execute source tests'); });\n",
        )
        .expect("Playwright source");
        fs::write(
            root.join("checks.nix"),
            r#"# passthru.bloomery = [ "PARSER-SCANNING-TESTS-999" ];
let decoy = "passthru.bloomery = [ PARSER-SCANNING-TESTS-998 ];";
in builtins.seq (builtins.abort "scanner must not evaluate Nix") {
  nested = {
    passthru = {
      bloomery = [
        "PARSER-SCANNING-TESTS-003"
      ];
    };
  };
  direct = {
    passthru.bloomery = lib.optionals (name == "basic-workspace") [
      "PARSER-SCANNING-TESTS-004"
    ];
  };
  indented = ''
    passthru.bloomery = [ "PARSER-SCANNING-TESTS-997" ];
    ''${notMetadata}
  '';
}
"#,
        )
        .expect("Nix source");
        let context = context(
            &root,
            &["tests/**/*.rs"],
            &["e2e/**/*.spec.ts"],
            &["checks.nix"],
            &[],
        );
        let output = scan_all(&context).expect("scanners should succeed");
        let evidence = &output.evidence;
        assert_eq!(evidence.len(), 4);
        let rust = evidence
            .iter()
            .find(|item| item.id == "PARSER-SCANNING-TESTS-001")
            .expect("Rust test reference");
        assert_eq!(rust.scanner, "rust");
        assert_eq!(rust.location.path, root.join("tests/example.rs"));
        assert_eq!(rust.location.line, Some(1));

        let playwright = evidence
            .iter()
            .find(|item| item.id == "PARSER-SCANNING-TESTS-002")
            .expect("Playwright test reference");
        assert_eq!(playwright.scanner, "playwright");
        assert_eq!(playwright.location.path, root.join("e2e/example.spec.ts"));
        assert_eq!(playwright.location.line, Some(1));

        let nix_nested = evidence
            .iter()
            .find(|item| item.id == "PARSER-SCANNING-TESTS-003")
            .expect("nested Nix metadata reference");
        assert_eq!(nix_nested.scanner, "nix");
        assert_eq!(nix_nested.location.path, root.join("checks.nix"));
        assert_eq!(nix_nested.location.line, Some(7));

        let nix_direct = evidence
            .iter()
            .find(|item| item.id == "PARSER-SCANNING-TESTS-004")
            .expect("direct Nix metadata reference");
        assert_eq!(nix_direct.scanner, "nix");
        assert_eq!(nix_direct.location.path, root.join("checks.nix"));
        assert_eq!(nix_direct.location.line, Some(13));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-001"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-003"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-004"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-006"))]
    fn rust_discovery_creates_test_sites() {
        let root = root("rust-discovery");
        fs::create_dir_all(root.join("tests")).expect("tests");
        fs::write(
            root.join("tests/a.rs"),
            "#[cfg_attr(any(), bloomery(\"PARSER-SCANNING-DISC-001\"))]\n#[test]\nfn tagged() {}\n\n#[test]\nfn untagged() {}\n\n#[cfg_attr(any(), bloomery(\"PARSER-SCANNING-DISC-002\"))]\nfn not_a_test() {}\n",
        )
        .expect("Rust source");
        let context = context(&root, &["tests/**/*.rs"], &[], &[], &[]);
        let output = scan_all(&context).expect("scan");
        assert_eq!(output.tests.len(), 2, "only test functions are sites");
        let tagged = site(&output.tests, "tagged");
        assert_eq!(tagged.scanner, "rust");
        assert_eq!(tagged.references, ["PARSER-SCANNING-DISC-001"]);
        assert_eq!(tagged.location.path, root.join("tests/a.rs"));
        let untagged = site(&output.tests, "untagged");
        assert!(untagged.references.is_empty());
        assert!(
            !output
                .tests
                .iter()
                .any(|site| site.name.as_deref() == Some("not_a_test"))
        );
        assert!(
            output
                .evidence
                .iter()
                .all(|item| item.id != "PARSER-SCANNING-DISC-002"),
            "non-test functions contribute no evidence"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-002"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-003"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-004"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-007"))]
    fn playwright_discovery_creates_test_sites() {
        let _guard = scan_lock();
        let root = root("playwright-discovery");
        fs::create_dir_all(root.join("e2e")).expect("e2e");
        fs::write(
            root.join("e2e/a.spec.ts"),
            "test('tagged', { tag: ['@bloomery:PARSER-SCANNING-DISC-003'] }, async () => {});\ntest('untagged', async () => {});\nnotATest('ignored', { tag: ['@bloomery:PARSER-SCANNING-DISC-004'] }, async () => {});\n",
        )
        .expect("Playwright source");
        let context = context(&root, &[], &["e2e/**/*.spec.ts"], &[], &[]);
        let output = scan_all(&context).expect("scan");
        assert_eq!(output.tests.len(), 2);
        assert_eq!(
            site(&output.tests, "tagged").references,
            ["PARSER-SCANNING-DISC-003"]
        );
        assert!(site(&output.tests, "untagged").references.is_empty());
        assert!(
            !output
                .tests
                .iter()
                .any(|site| site.name.as_deref() == Some("ignored"))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-008"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-011"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-012"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-013"))]
    fn nix_test_paths_discover_sites() {
        let _guard = scan_lock();
        let root = root("nix-discovery");
        fs::create_dir_all(root.join("lib")).expect("lib");
        fs::write(
            root.join("lib/tagged.test.nix"),
            "{\n  passthru.bloomery = [ \"PARSER-SCANNING-DISC-005\" ];\n}\n",
        )
        .expect("tagged Nix test");
        fs::write(root.join("lib/untagged.test.nix"), "{ }\n").expect("untagged Nix test");
        fs::write(
            root.join("checks.nix"),
            "{\n  passthru.bloomery = [ \"PARSER-SCANNING-DISC-006\" ];\n}\n",
        )
        .expect("Nix check");
        let context = context(&root, &[], &[], &["*.nix"], &["**/*.test.nix"]);
        let output = scan_all(&context).expect("scan");
        assert_eq!(output.tests.len(), 2);
        assert_eq!(
            site(&output.tests, "tagged.test").references,
            ["PARSER-SCANNING-DISC-005"]
        );
        assert!(site(&output.tests, "untagged.test").references.is_empty());
        assert!(
            output
                .evidence
                .iter()
                .any(|item| item.id == "PARSER-SCANNING-DISC-006")
        );
        assert!(
            output
                .evidence
                .iter()
                .any(|item| item.id == "PARSER-SCANNING-DISC-005")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-005"))]
    fn discovery_is_keyed_by_source_location() {
        let root = root("location-dedup");
        fs::create_dir_all(root.join("tests")).expect("tests");
        fs::write(root.join("tests/once.rs"), "#[test]\nfn once() {}\n").expect("Rust source");
        let context = context(&root, &["tests/**/*.rs", "tests/once.rs"], &[], &[], &[]);
        let output = scan_all(&context).expect("scan");
        assert_eq!(output.tests.len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-010"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-005"))]
    fn unparsable_file_reports_one_diagnostic() {
        let _guard = scan_lock();
        let root = root("parse-error");
        fs::create_dir_all(root.join("tests")).expect("tests");
        fs::write(root.join("tests/bad.rs"), "fn broken( {").expect("bad source");
        let context = context(&root, &["tests/**/*.rs", "tests/bad.rs"], &[], &[], &[]);
        let errors = scan_all(&context).expect_err("parse error");
        assert_eq!(errors.len(), 1, "one diagnostic per file per command");
        assert_eq!(errors[0].code, "RustParseError");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-001"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-002"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-003"))]
    fn single_parse_serves_references_and_discovery() {
        let _guard = scan_lock();
        let root = root("parse-once");
        fs::create_dir_all(root.join("tests")).expect("tests");
        fs::write(
            root.join("tests/once.rs"),
            "#[cfg_attr(any(), bloomery(\"PARSER-SCANNING-DISC-007\"))]\n#[test]\nfn once() {}\n",
        )
        .expect("Rust source");
        let context = context(&root, &["tests/**/*.rs", "tests/once.rs"], &[], &[], &[]);
        let session = AnalysisSession::new();
        let before = session.parse_count();
        let output = scan_all_with_session(&context, &session).expect("scan");
        let parsed = session.parse_count() - before;
        assert_eq!(parsed, 1, "overlapping globs and both roles parse once");
        assert_eq!(output.tests.len(), 1);
        assert_eq!(output.evidence.len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-024"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-025"))]
    fn warm_projections_match_local_analysis_and_follow_policy_changes() {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let _guard = scan_lock();
        let root = root("warm-rust");
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let uid = root.metadata().unwrap().uid();
        let entry = root.join("lib.rs");
        fs::write(&entry, "mod inner;\npub fn value() -> usize { 1 }").unwrap();
        fs::write(
            root.join("inner.rs"),
            r#"
            #[allow(clippy::unwrap_used)]
            #[cfg_attr(any(), bloomery("EXAMPLE-001"))]
            #[test]
            fn case() { std::thread::sleep(Duration::from_millis(50)); }
        "#,
        )
        .unwrap();
        let run = |cache, relaxed| {
            let mut policy = bloomery_model::slow_tests::SlowTests::from_raw(None);
            policy.threshold_ms = if relaxed { 100 } else { 10 };
            let allowed = if relaxed {
                vec!["clippy::unwrap_used".to_owned()]
            } else {
                vec![]
            };
            let mut plan = crate::AnalysisPlan::coordinated(&root, cache);
            crate::plan_indexed_health(&mut plan, root.clone());
            crate::plan_evidence(&mut plan);
            crate::plan_clippy(&mut plan, root.clone(), &allowed);
            crate::plan_waits(&mut plan, root.clone(), policy.clone());
            crate::plan_tests(&mut plan, root.clone());
            let session = crate::RustWorkers::planned(8, plan).1.session();
            let health = crate::analyze_indexed_code_health(
                &root,
                &[HealthSourceCrate {
                    name: "demo".into(),
                    manifest_path: "Cargo.toml".into(),
                    targets: vec![HealthTarget {
                        kind: "library".into(),
                        path: "lib.rs".into(),
                    }],
                }],
                16,
                &session,
            )
            .unwrap();
            let evidence =
                scan_all_with_session(&context(&root, &["*.rs"], &[], &[], &[]), &session).unwrap();
            let clippy = crate::find_clippy_suppressions(
                &root,
                std::slice::from_ref(&entry),
                &allowed,
                &session,
            );
            let waits = crate::slow_tests::rust_targets(
                &root,
                &[(entry.clone(), false)],
                &policy,
                &session,
            );
            let tests = crate::slow_tests::prepare_timed_tests(&root, &entry, &session)().unwrap();
            let tests = tests
                .into_iter()
                .map(|t| (t.name, t.location, t.exempt))
                .collect::<Vec<_>>();
            (
                session.parse_count(),
                (health, evidence, clippy, waits, tests),
            )
        };
        let runtime = || Some((root.clone(), uid));
        let (count, local) = run(None, false);
        assert_eq!(count, 2);
        assert_eq!(local.1.evidence.len(), 1);
        assert!(local.2.is_err());
        assert_eq!(local.3.len(), 1);
        assert_eq!(local.4[0].0, "inner::case");
        let (cold, first) = run(runtime(), false);
        assert_eq!(cold, 2);
        assert_eq!(first, local);
        let (warm, second) = run(runtime(), false);
        assert_eq!(warm, 0);
        assert_eq!(second, local);
        let (changed, relaxed) = run(runtime(), true);
        assert_eq!(changed, 2);
        assert!(relaxed.2.is_ok() && relaxed.3.is_empty());
        assert_eq!(run(runtime(), true), (0, relaxed));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-007"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-008"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-011"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-009"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-HEALTH-010"))]
    fn health_and_evidence_share_one_parse_and_bad_tags_stay_independent() {
        let _guard = scan_lock();
        let root = root("health-shared-parse");
        fs::create_dir_all(root.join("crates/demo/src")).expect("source");
        fs::write(
            root.join("crates/demo/src/lib.rs"),
            "#[cfg_attr(any(), bloomery(not_a_string))]\n#[test]\nfn bad_tag() {}\npub fn production() { if true { let _ = 1; } }\n",
        )
        .expect("Rust source");
        let mut plan = crate::AnalysisPlan::default();
        crate::plan_health(&mut plan, root.canonicalize().unwrap());
        crate::plan_evidence(&mut plan);
        let session = crate::RustWorkers::planned(4, plan).1.session();
        let before = session.parse_count();
        let health = crate::analyze_compact_code_health(
            &root,
            &[HealthSourceCrate {
                name: "demo".to_owned(),
                manifest_path: "crates/demo/Cargo.toml".to_owned(),
                targets: vec![HealthTarget {
                    kind: "library".to_owned(),
                    path: "src/lib.rs".to_owned(),
                }],
            }],
            16,
            &session,
        )
        .expect("health is independent of evidence tag validation");
        let context = context(&root, &["crates/demo/src/**/*.rs"], &[], &[], &[]);
        let errors = scan_all_with_session(&context, &session).unwrap_err();
        assert_eq!(errors[0].code, "RustReferenceError");
        let parsed = session.parse_count() - before;
        assert_eq!(parsed, 1, "both consumers use the same parsed Rust file");
        assert_eq!(health[0].callables.len(), 1);
        assert_eq!(
            health[0].callables[0].identity.split('#').next(),
            Some("production")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-001"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-003"))]
    fn nix_union_of_paths_and_test_paths_parses_once() {
        let _guard = scan_lock();
        let root = root("nix-parse-once");
        fs::create_dir_all(root.join("lib")).expect("lib");
        fs::write(
            root.join("lib/union.test.nix"),
            "{\n  passthru.bloomery = [ \"PARSER-SCANNING-DISC-008\" ];\n}\n",
        )
        .expect("Nix test");
        let context = context(&root, &[], &[], &["lib/**/*.nix"], &["**/*.test.nix"]);
        let before = nix::PARSE_COUNT.load(Ordering::Relaxed);
        let output = scan_all(&context).expect("scan");
        let parsed = nix::PARSE_COUNT.load(Ordering::Relaxed) - before;
        assert_eq!(parsed, 1, "union scans a file once");
        assert_eq!(output.tests.len(), 1);
        assert_eq!(output.evidence.len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-PARSING-004"))]
    fn parse_cache_is_command_scoped() {
        let _guard = scan_lock();
        let root = root("cache-scope");
        fs::create_dir_all(root.join("tests")).expect("tests");
        fs::write(root.join("tests/once.rs"), "#[test]\nfn once() {}\n").expect("Rust source");
        let context = context(&root, &["tests/**/*.rs"], &[], &[], &[]);
        let first_session = AnalysisSession::new();
        scan_all_with_session(&context, &first_session).expect("first scan");
        let first = first_session.parse_count();
        let second_session = AnalysisSession::new();
        scan_all_with_session(&context, &second_session).expect("second scan");
        let second = second_session.parse_count();
        assert_eq!(first, 1);
        assert_eq!(second, 1, "the cache does not persist across commands");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-003"))]
    #[cfg_attr(any(), bloomery("PARSER-SCANNING-DISCOVERY-004"))]
    fn playwright_parse_count_is_per_file() {
        let _guard = SCAN_LOCK.lock().expect("scan lock");
        let root = root("playwright-once");
        fs::create_dir_all(root.join("e2e")).expect("e2e");
        fs::write(root.join("e2e/a.spec.ts"), "test('a', async () => {});\n").expect("source");
        let context = context(&root, &[], &["e2e/**/*.spec.ts", "e2e/a.spec.ts"], &[], &[]);
        let before = typescript::PARSE_COUNT.load(Ordering::Relaxed);
        scan_all(&context).expect("scan");
        let parsed = typescript::PARSE_COUNT.load(Ordering::Relaxed) - before;
        assert_eq!(parsed, 1);
        let _ = fs::remove_dir_all(root);
    }
}
