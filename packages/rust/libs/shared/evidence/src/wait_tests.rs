#[cfg(test)]
mod tests {
    use crate::{AnalysisSession, MemoryTree};
    use bloomery_lint_scanning::slow_tests::playwright_waits;
    use std::path::Path;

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
