//! Extract test names relative to one file. A target adds its module prefix.
use crate::stored::Timing;
use crate::{AnalysisPlan, AnalysisSession, analysis::ParsedRustFile, module_tree::prepare_facts};
use bloomery_model::slow_tests::TimedTest;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

type FileTests = Result<Vec<Timing>, String>;

pub fn finish_tests(session: &AnalysisSession) {
    session.release_modules::<FileTests>();
}

pub fn plan_tests(plan: &mut AnalysisPlan, root: PathBuf) {
    plan.cacheable_modules((), |_| false, tests_in_file(root));
}

fn tests_in_file(root: PathBuf) -> impl Fn(&ParsedRustFile) -> FileTests + Clone {
    move |parsed| {
        let path = parsed
            .path
            .strip_prefix(&root)
            .map_err(|_| "Test source outside repository")?;
        let mut found = Vec::new();
        crate::collect_tests(
            &parsed.syntax.items,
            "",
            path,
            &crate::positions::SourceMap::new(&parsed.source),
            &mut found,
        );
        Ok(found.into_iter().map(Timing).collect())
    }
}

pub fn prepare_timed_tests<'a>(
    root: &Path,
    entry: &Path,
    session: &'a AnalysisSession,
) -> impl FnOnce() -> Result<Vec<TimedTest>, String> + 'a {
    let finish = prepare_facts(
        entry,
        session,
        |_| false,
        tests_in_file(root.to_owned()),
        |facts, _, prefix| {
            let found = facts.as_ref().map_err(Clone::clone)?;
            Ok::<_, String>(
                found
                    .iter()
                    .map(|item| {
                        let mut test = item.0.clone();
                        test.name.insert_str(0, prefix);
                        test
                    })
                    .collect::<Vec<_>>(),
            )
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
