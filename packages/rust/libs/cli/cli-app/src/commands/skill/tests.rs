use super::SKILLS;
use crate::{run_args_at, tests::fixture_root};
use bloomery_cli_parser::parse_from;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

fn invoke(root: &Path, args: &[&str], expected: ExitCode) -> String {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let command = ["bloomery", "skill", "export"]
        .into_iter()
        .chain(args.iter().copied());
    let status = run_args_at(command, root, &mut stdout, &mut stderr);
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&stderr));
    String::from_utf8(if status == ExitCode::SUCCESS {
        stdout
    } else {
        stderr
    })
    .unwrap()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-001"))]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-007"))]
fn preview_without_workspace_and_reject_read_only_writes() {
    let root = fixture_root("preview");
    let expected = SKILLS.iter().map(|(_, text)| *text).collect::<String>();
    assert_eq!(invoke(&root, &[], ExitCode::SUCCESS), expected);
    assert_eq!(invoke(&root, &["--no-write"], ExitCode::SUCCESS), expected);
    invoke(&root, &["--no-write", "--out", "skills"], ExitCode::from(2));
    assert!(!root.exists());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-006"))]
fn documents_identify_their_workflow() {
    let path = std::env::var_os("BLOOMERY_SKILL_INDEX")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/content/src/docs/architecture.md")
        });
    let index = fs::read_to_string(path).unwrap();
    let documented = index.lines().filter_map(|line| {
        let name = line.strip_prefix("- `")?.split_once('`')?.0;
        name.starts_with("bloomery-").then_some(name)
    });
    assert_eq!(
        SKILLS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        documented.collect::<Vec<_>>()
    );
    for (name, text) in SKILLS {
        let (description, body) = text
            .strip_prefix(&format!("---\nname: {name}\ndescription: Use when "))
            .unwrap()
            .split_once("\n---\n")
            .unwrap();
        assert!(!description.is_empty() && !description.contains(['\n', ':']));
        assert!(body.trim_start().starts_with("# "));
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-011"))]
fn workspace_guide_distinguishes_test_inputs() {
    let guide = skill_text("bloomery-workspace");
    for example in [
        "tests/common/mod.rs",
        "testOnlyFileset = ./src/tests.rs;",
        "test.fileset = ./fixtures;",
        "drvPath",
    ] {
        assert!(
            guide.contains(example),
            "missing workspace example {example}"
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-012"))]
fn checks_guide_locates_waits_and_upload_results() {
    let guide = skill_text("bloomery-checks");
    for example in [
        "bloomery check timings --run RUN",
        "bloomery daemon status",
        "lease:planner",
        "lookup",
        "logs/cache-push.log",
    ] {
        assert!(guide.contains(&format!("`{example}`")), "missing {example}");
    }
}

fn expect_topics(name: &str, topics: &[&str]) {
    let text = skill_text(name)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for topic in topics {
        assert!(text.contains(topic), "{name} missing {topic}");
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-013"))]
fn guide_limits_rebuilds() {
    expect_topics(
        "bloomery-workspace",
        &[
            "one responsibility",
            "binaries thin",
            "private crate",
            "intended new dependency edge",
        ],
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-014"))]
fn guide_selects_test_boundaries() {
    expect_topics(
        "bloomery-testing",
        &[
            "unit test",
            "two hosts",
            "tests/behavior/main.rs",
            "process-wide",
            "global logs",
            "readiness event",
            "clock",
        ],
    );
    expect_topics("bloomery-nix-checks", &["separate derivations"]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-015"))]
fn guide_proves_invariants() {
    expect_topics(
        "bloomery-testing",
        &[
            "by name",
            "fixed seed",
            "independent model",
            "refused operations",
            "shrinking",
            "named regression",
            "Plant the fault",
        ],
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-016"))]
fn guide_targets_and_diagnoses_checks() {
    expect_topics(
        "bloomery-checks",
        &[
            "one full",
            "✓ passed",
            "slowest fresh build",
            "Force the failing order",
        ],
    );
    expect_topics("bloomery-testing", &["large state once", "separate tests"]);
}

fn skill_text(name: &str) -> &'static str {
    SKILLS.iter().find(|(key, _)| *key == name).unwrap().1
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-005"))]
fn every_example_parses() {
    for (name, text) in SKILLS {
        let mut examples = 0;
        for (index, part) in text.split('`').enumerate() {
            if index % 2 == 1 && part.starts_with("bloomery ") {
                // Examples use single-token placeholders and shell-quoted globs.
                let args = part.split_whitespace().map(|word| word.trim_matches('\''));
                if let Err(error) = parse_from(args) {
                    assert!(
                        part.starts_with("bloomery help ")
                            && error.kind() == bloomery_cli_parser::ParseErrorKind::DisplayHelp,
                        "{name}: {part}: {error}"
                    );
                }
                examples += 1;
            } else {
                assert!(
                    (index % 2 == 1
                        && (part.starts_with("nix run ")
                            || part.starts_with("NIX_SHOW_STATS=1 nix eval ")))
                        || part.lines().all(|line| line == "---"
                            || (!line.contains("--")
                                && !line.split_whitespace().any(|word| word == "bloomery"))),
                    "{name}: put commands and flags in complete inline examples: {part}"
                );
            }
        }
        assert!(examples > 0, "{name}");
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-002"))]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-003"))]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-004"))]
fn preflight_all_files_then_replace_only_documents() {
    let root = fixture_root("conflict");
    let out = root.join("skills");
    let dir = out.join("bloomery-workspace");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), "local").unwrap();
    fs::write(dir.join("notes"), "keep").unwrap();
    let error = invoke(&root, &["--out", "skills"], ExitCode::FAILURE);
    assert!(error.contains("--force"));
    assert!(!out.join("bloomery-checks").exists());
    assert_eq!(fs::read_to_string(dir.join("SKILL.md")).unwrap(), "local");
    invoke(&root, &["--out", "skills", "--force"], ExitCode::SUCCESS);
    for (name, text) in SKILLS {
        assert_eq!(
            fs::read_to_string(out.join(name).join("SKILL.md")).unwrap(),
            *text
        );
    }
    assert_eq!(fs::read_to_string(dir.join("notes")).unwrap(), "keep");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-008"))]
fn force_rejects_linked_directories_and_files() {
    use std::os::unix::fs::symlink;
    let root = fixture_root("linked");
    let dir = root.join("skills/bloomery-checks");
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    symlink(&root, &dir).unwrap();
    let args = ["--out", "skills", "--force"];
    invoke(&root, &args, ExitCode::FAILURE);
    fs::remove_file(&dir).unwrap();
    fs::create_dir(&dir).unwrap();
    symlink(root.join("SKILL.md"), dir.join("SKILL.md")).unwrap();
    invoke(&root, &args, ExitCode::FAILURE);
    assert!(!root.join("SKILL.md").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-009"))]
fn json_reports_preview_content_or_written_paths() {
    let root = fixture_root("json");
    let preview: Value =
        serde_json::from_str(&invoke(&root, &["--json"], ExitCode::SUCCESS)).unwrap();
    let written: Value = serde_json::from_str(&invoke(
        &root,
        &["--json", "--out", "skills"],
        ExitCode::SUCCESS,
    ))
    .unwrap();
    assert_eq!(preview["command"], "skill");
    for (index, (name, text)) in SKILLS.iter().enumerate() {
        let skill = &preview["result"]["skills"][index];
        assert_eq!(skill["name"], *name);
        assert_eq!(skill["content"], *text);
        let path = written["result"]["paths"][index].as_str().unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), *text);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SKILL-EXPORT-010"))]
fn skills_cover_commands_and_config_tables() {
    use bloomery_config_model::catalog::{CATALOG, DYNAMIC_TABLES};
    use std::collections::BTreeSet;

    let spans: BTreeSet<_> = SKILLS
        .iter()
        .flat_map(|(_, text)| text.split('`').skip(1).step_by(2))
        .collect();
    let mut missing = BTreeSet::new();
    for path in bloomery_cli_parser::command_paths() {
        let command = format!("bloomery {path}");
        if !spans.iter().any(|span| {
            span.strip_prefix(&command)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        }) {
            missing.insert(command);
        }
    }

    let tables = CATALOG
        .iter()
        .map(|entry| &entry.path[..entry.path.len() - 1])
        .chain(DYNAMIC_TABLES.iter().copied());
    for table in tables {
        for depth in 1..=table.len() {
            let name = table[..depth].join(".");
            if !spans.contains(name.as_str()) {
                missing.insert(name);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "Missing from exported skills: {missing:#?}"
    );
}
