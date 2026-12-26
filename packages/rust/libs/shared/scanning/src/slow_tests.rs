use crate::{AnalysisSession, prepare_modules};
use bloomery_model::{Diagnostic, slow_tests::SlowTests};
pub use bloomery_test_syntax::playwright::playwright_waits;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub fn rust_targets(
    root: &Path,
    targets: &[(PathBuf, bool)],
    policy: &SlowTests,
    session: &AnalysisSession,
) -> Vec<Diagnostic> {
    let mut visited = BTreeSet::new();
    let mut diagnostics = Vec::new();
    let policy = std::sync::Arc::new(policy.clone());
    let roots = targets.iter().map(|(target, integration)| {
        let integration = *integration;
        let root = root.to_owned();
        let policy = policy.clone();
        prepare_modules(
            target,
            session,
            bloomery_test_syntax::test_predicate,
            move |parsed, scoped, _| {
                let Ok(path) = parsed.path.strip_prefix(&root) else {
                    return vec![
                        Diagnostic::new(
                            "SlowTestSourceError",
                            "Rust source resolves outside the repository",
                        )
                        .at(&parsed.path, None),
                    ];
                };
                // Both sleep and sleep_until contain this identifier fragment.
                if policy.exceptions.contains(path) || !parsed.source.contains("sleep") {
                    Vec::new()
                } else {
                    #[cfg(test)]
                    crate::tree_tests::WAIT_WALKS.with(|count| count.set(count.get() + 1));
                    bloomery_test_syntax::rust(
                        path,
                        &parsed.source,
                        &parsed.syntax,
                        integration || scoped,
                        policy.threshold_ms,
                    )
                }
            },
        )
    });
    for finish in session.prefetch(roots) {
        for file in finish(&mut visited) {
            match file {
                Ok(found) => diagnostics.extend(found),
                Err(error) => diagnostics.push(
                    Diagnostic::new("SlowTestSourceError", error.message).at(error.path, None),
                ),
            }
        }
    }
    diagnostics
}

use bloomery_model::slow_tests::TimedTest;
pub use bloomery_test_syntax::playwright::{slow_cases, slow_tag};
pub fn prepare_timed_tests<'a>(
    root: &Path,
    entry: &Path,
    session: &'a AnalysisSession,
) -> impl FnOnce() -> Result<Vec<TimedTest>, String> + 'a {
    let root = root.to_owned();
    let finish = prepare_modules(
        entry,
        session,
        |_| false,
        move |parsed, _, prefix| {
            let path = parsed
                .path
                .strip_prefix(&root)
                .map_err(|_| "Test source outside repository")?;
            let mut found = Vec::new();
            bloomery_test_syntax::collect_tests(
                &parsed.syntax.items,
                prefix,
                path,
                &crate::positions::SourceMap::new(&parsed.source),
                &mut found,
            );
            Ok::<_, &str>(found)
        },
    );
    move || {
        let mut tests = Vec::new();
        for file in finish(&mut BTreeSet::new()) {
            tests.extend(file.map_err(|err| err.message)??);
        }
        Ok(tests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnalysisSession, MemoryTree};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-002"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-007"))]
    fn rust_waits_respect_scope_and_literal_boundaries() {
        let source = r#"fn production(){sleep(Duration::from_secs(5));}
#[cfg(test)] mod tests {
    fn helper(){
        std::thread::sleep(Duration::from_secs(1));
        tokio::time::sleep(std::time::Duration::from_millis(1_001)).await;
        sleep_until(Instant::now() + Duration::from_secs(2)).await;
        sleep(Duration::from_millis(999));
        sleep(Duration::from_secs(1+2));
        sleep(Duration::from_secs(DELAY));
        // sleep(Duration::from_secs(2));
    }
    #[test] #[cfg_attr(any(), bloomery(slow = "Tests real clock"))]
    fn allowed(){sleep(Duration::from_secs(1));}
}"#;
        let path = Path::new("src/lib.rs");
        let session = AnalysisSession::new();
        let file = session
            .rust_source_file(path, || Ok(source.to_owned()))
            .unwrap();
        let findings = bloomery_test_syntax::rust(path, &file.source, &file.syntax, false, 1000);
        assert_eq!(findings.len(), 3);
        let location = findings[0].location.as_ref().unwrap();
        assert_eq!(location.path, path);
        assert_eq!(location.line, Some(4));
        assert!(
            findings[0].message.contains("std::thread::sleep")
                && findings[0].message.contains("clock")
        );
        let tree = MemoryTree::new([("src/lib.rs", source)]).unwrap();
        let (output, _) =
            crate::rust::scan(&tree, &[path.to_owned()], &session, None, false).unwrap();
        assert!(output.evidence.is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-003"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-004"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-008"))]
    fn playwright_waits_respect_test_tags() {
        let _guard = crate::tests::scan_lock();
        let path = Path::new("demo.spec.ts");
        let source = r#"test('timer', {tag:['@bloomery:slow Checks timers','@bloomery:ID']}, async()=>{await page.waitForTimeout(2000)});
await page.waitForTimeout(1_000);
await new Promise(resolve=>setTimeout(resolve, 1200));
window.setTimeout(callback, 999);
page.waitForTimeout(500+500);
const text = 'page.waitForTimeout(3000)';
"#;
        let findings = playwright_waits(path, source, 1000);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].location.as_ref().unwrap().line, Some(2));
        assert!(
            findings[1].message.contains("setTimeout") && findings[1].message.contains("condition")
        );
        let tree = MemoryTree::new([("demo.spec.ts", source)]).unwrap();
        let output = crate::typescript::scan(&tree, &[path.to_owned()], "@bloomery:").unwrap();
        assert_eq!(output.tests[0].references, ["ID"]);
    }
}
