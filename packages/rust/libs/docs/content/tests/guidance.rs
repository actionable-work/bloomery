use bloomery_content::{get_page, render_markdown};

#[test]
#[cfg_attr(any(), bloomery("DOCS-CONTENT-CATALOG-011"))]
fn shared_dependencies_need_another_comparison() {
    let guide = get_page("overrides").unwrap().markdown;
    for phrase in [
        "global allocator",
        "startup code",
        "Run `verify` again",
        "Verification summary: skipped",
    ] {
        assert!(guide.contains(phrase), "{phrase}");
    }
}

#[test]
#[cfg_attr(any(), bloomery("DOCS-CONTENT-CATALOG-012"))]
fn runner_updates_invalidate_equivalent_paths() {
    let guide = get_page("overrides").unwrap().markdown;
    assert!(guide.contains("same derivation path"));
    assert!(guide.contains("every crate’s tests run once"));
}

#[test]
#[cfg_attr(any(), bloomery("DOCS-CONTENT-CATALOG-008"))]
fn overrides_show_how_to_check_the_test_boundary() {
    let guide = get_page("overrides").unwrap().markdown;
    for example in [
        "tests/common/mod.rs",
        "[checks.tests]",
        "combineFrom = 4",
        "separateRuns = true",
        "test.separateRuns = false;",
        "verify = true",
        "test.singleProgram = 4;",
        "test.singleProgram = false;",
        "overrideAttrs",
        r#"test.singleProgram = "verify";"#,
        "test.singleProgram = true;",
        "module_path!()",
        "tracing",
        "testOnlyFileset = ./src/tests.rs;",
        "test.fileset = ./fixtures;",
        "checks.x86_64-linux.\"bloomery-content:test\".drvPath",
        "packages.x86_64-linux.bloomery-docs.drvPath",
    ] {
        assert!(
            guide.contains(example),
            "missing overrides example {example}"
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("DOCS-CONTENT-CATALOG-009"))]
fn quickstart_separates_admission_lookup_and_delivery() {
    let html = render_markdown(get_page("quickstart").unwrap().markdown);
    for field in ["wait_ms", "lease:catalog", "lookup", "logs/cache-push.log"] {
        assert!(
            html.contains(&format!(">{field}</code>")),
            "missing {field}"
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("DOCS-CONTENT-CATALOG-010"))]
fn quickstart_teaches_test_design() {
    let guide = get_page("quickstart").unwrap().markdown;
    for topic in [
        "✓ passed",
        "separate derivations",
        "fixed seed",
        "independent model",
        "Plant a fault",
    ] {
        assert!(guide.contains(topic), "missing {topic}");
    }
    assert!(
        get_page("overrides")
            .unwrap()
            .markdown
            .contains("tests/behavior/main.rs")
    );
}
