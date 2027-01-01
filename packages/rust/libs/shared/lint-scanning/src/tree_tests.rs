use bloomery_diagnostics::Diagnostic;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

// A serial session runs its visitors on the test thread.
thread_local! {
    pub(crate) static SUPPRESSION_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static WAIT_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn run_policies(fixture: &Fixture, files: usize) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    SUPPRESSION_WALKS.set(0);
    WAIT_WALKS.set(0);
    let root = fixture.0.canonicalize().unwrap();
    let entry = root.join("lib.rs");
    let session = crate::AnalysisSession::new();
    let lints = crate::find_clippy_suppressions(&root, std::slice::from_ref(&entry), &[], &session)
        .unwrap_err();
    let waits = crate::slow_tests::rust_targets(
        &root,
        &[(entry, true)],
        &bloomery_policy_model::slow_tests::SlowTests::from_raw(None),
        &session,
    );
    assert_eq!(session.parse_count(), files);
    (lints, waits)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SUPPRESSIONS-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-009"))]
fn policies_walk_only_candidates_and_still_reach_their_children() {
    let fixture = Fixture::new(&[
        ("lib.rs", "mod helper; mod nested; mod text;"),
        ("helper.rs", "fn helper() {}"),
        (
            "nested.rs",
            "#![cfg_attr(any(), allow(clippy :: all))] mod timer;",
        ),
        (
            "nested/timer.rs",
            "fn test() { sleep_until(now() + Duration::from_secs(2)); }",
        ),
        ("text.rs", "// clippy::all and sleep are only comments here"),
    ]);
    let (lints, waits) = run_policies(&fixture, 5);
    assert_eq!(lints.len(), 1);
    assert_eq!(lints[0].code, "ClippySuppression");
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].code, "SlowTest");
    assert_eq!((SUPPRESSION_WALKS.get(), WAIT_WALKS.get()), (2, 2));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SUPPRESSIONS-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SLOW-009"))]
fn both_policies_report_source_errors_without_candidate_text() {
    let fixture = Fixture::new(&[("lib.rs", "mod broken;"), ("broken.rs", "fn broken(")]);
    let (lints, waits) = run_policies(&fixture, 2);
    assert_eq!(lints.len(), 1);
    assert_eq!(lints[0].code, "ClippySourceError");
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].code, "SlowTestSourceError");
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "bloomery-lints-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("root");
        for (path, source) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            fs::write(path, source).expect("source");
        }
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove fixture");
    }
}
