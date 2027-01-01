use crate::{AnalysisPlan, AnalysisSession, ParsedRustFile, prepare_facts};
use bloomery_diagnostics::Diagnostic;
use bloomery_policy_model::slow_tests::SlowTests;
pub use bloomery_test_syntax::playwright::playwright_waits;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(serde::Serialize, serde::Deserialize)]
struct Waits(Vec<(bool, bloomery_test_syntax::stored::Message)>);

pub fn plan_waits(plan: &mut AnalysisPlan, root: PathBuf, policy: SlowTests) {
    plan.cacheable_modules(
        (policy.threshold_ms, &policy.exceptions),
        bloomery_test_syntax::test_predicate,
        waits(root, policy.clone()),
    );
}

fn waits(root: PathBuf, policy: SlowTests) -> impl Fn(&ParsedRustFile) -> Waits + Clone {
    let policy = std::sync::Arc::new(policy);
    move |parsed| {
        let Ok(path) = parsed.path.strip_prefix(&root) else {
            return Waits(vec![(
                true,
                Diagnostic::new(
                    "SlowTestSourceError",
                    "Rust source resolves outside the repository",
                )
                .at(&parsed.path, None)
                .into(),
            )]);
        };
        if policy.exceptions.contains(path) || !parsed.source.contains("sleep") {
            return Waits(Vec::new());
        }
        #[cfg(test)]
        crate::tree_tests::WAIT_WALKS.with(|count| count.set(count.get() + 1));
        Waits(
            bloomery_test_syntax::scoped_waits(
                path,
                &parsed.source,
                &parsed.syntax,
                policy.threshold_ms,
            )
            .into_iter()
            .map(|(scope, d)| (scope, d.into()))
            .collect(),
        )
    }
}

pub fn rust_targets(
    root: &Path,
    targets: &[(PathBuf, bool)],
    policy: &SlowTests,
    session: &AnalysisSession,
) -> Vec<Diagnostic> {
    let mut visited = BTreeSet::new();
    let mut diagnostics = Vec::new();
    let scan = waits(root.to_owned(), policy.clone());
    let roots = targets.iter().map(|(target, integration)| {
        let integration = *integration;
        prepare_facts(
            target,
            session,
            bloomery_test_syntax::test_predicate,
            scan.clone(),
            move |facts, scoped, _| {
                facts
                    .0
                    .iter()
                    .filter(|(local, _)| *local || integration || scoped)
                    .map(|(_, d)| Diagnostic::from(d.clone()))
                    .collect::<Vec<_>>()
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
    session.release_modules::<Waits>();
    diagnostics
}

pub use bloomery_test_syntax::playwright::{slow_cases, slow_tag};
pub use bloomery_test_syntax::timed::{finish_tests, plan_tests, prepare_timed_tests};
