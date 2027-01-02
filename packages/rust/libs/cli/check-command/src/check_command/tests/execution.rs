use crate::check_command::catalog::NixTaskResult;
use crate::check_command::command::{
    CheckContext, CheckOperation, DetailsArgs, FailureArgs, HealthArgs, ListArgs, run_at_with,
    run_gate_at_with_backend,
};
use crate::check_command::execution::{FailureDraft, assign_failure_ids, default_jobs};
use crate::check_command::interrupt::InterruptFlag;
use crate::check_command::model::{Outcome, RunStatus};
use crate::check_command::store::RunStore;
use crate::check_command::test_support::{
    FakeNix, fixture, fixture_without_specs, invoke, invoke_with_interrupt, invoke_with_mode,
    request,
};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-018"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-047"))]
fn traceability_failure_stops_nix_work_without_waiting_for_builds() {
    let (root, cache) = fixture(true);
    let requirement = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let contents = fs::read_to_string(&requirement).expect("fixture requirement");
    fs::write(
        &requirement,
        contents.replace("manual = true", "manual = false"),
    )
    .expect("automated requirement without evidence");
    let backend = FakeNix {
        names: vec!["running".to_owned(), "queued".to_owned()],
        wait_for_cancellation: true,
        ..FakeNix::default()
    };
    let mut args = request();
    args.jobs = Some(2);
    args.fail_fast = true;
    let (status, _, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let (record, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    assert_eq!(record.failures.len(), 1);
    assert_eq!(record.failures[0].check, "static:traceability");
    let nix = record
        .outcomes
        .iter()
        .filter(|outcome| outcome.id.starts_with("nix:"))
        .collect::<Vec<_>>();
    assert_eq!(nix.len(), 2);
    assert!(nix.iter().all(|outcome| outcome.outcome == Outcome::NotRun));
    assert!(backend.build_commands.load(Ordering::SeqCst) <= 1);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-024"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-024"))]
fn failed_nix_checks_retain_referenced_derivation_log_paths() {
    let (root, cache) = fixture(true);
    let store_path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-failed-check.drv";
    let backend = FakeNix {
        names: vec!["broken".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "NixCheckFailed".to_owned(),
            message: "build failed".to_owned(),
        }),
        log_contents: Some(format!("For full logs, run: nix log {store_path}\n").into_bytes()),
        ..FakeNix::default()
    };
    let (status, summary, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let summary: Value = serde_json::from_slice(&summary).expect("check summary");
    let run_id = summary["result"]["run"].as_str().expect("run ID");
    let store = RunStore::open(&root, Some(&cache)).expect("run store");
    let (record, _) = store.load(run_id).expect("retained run");

    assert_eq!(record.failures.len(), 1);
    assert_eq!(record.failures[0].nix_log.as_deref(), Some(store_path));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-019"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-020"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-011"))]
fn aliased_check_build_requests_rely_on_native_store_deduplication() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["alias-a".to_owned(), "alias-b".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 1);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 1);
    let result: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(result["result"]["counts"]["passed"], 3);
    assert_eq!(result["result"]["total"], 0);
    let store =
        crate::check_command::store::RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("latest run").0;
    assert!(retained.outcomes.iter().any(|outcome| {
        outcome.id == "nix:x86_64-linux:alias-a" && outcome.outcome == Outcome::Passed
    }));
    assert!(retained.outcomes.iter().any(|outcome| {
        outcome.id == "nix:x86_64-linux:alias-b" && outcome.outcome == Outcome::Passed
    }));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-029"))]
fn aggregate_sub_flake_check_is_realized_as_one_check() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["aggregate:checks".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    let (status, _stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 1);
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("latest run").0;
    let aggregate = retained
        .outcomes
        .iter()
        .find(|outcome| outcome.id == "nix:x86_64-linux:aggregate:checks")
        .expect("aggregate outcome");
    assert_eq!(aggregate.outcome, Outcome::Passed);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-021"))]
fn default_execution_attempts_other_independent_checks_after_a_build_failure() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["failed".to_owned(), "independent".to_owned()],
        unique_derivations: true,
        realization_result: Some(NixTaskResult::Failed {
            code: "BuildFailed".to_owned(),
            message: "build failed".to_owned(),
        }),
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    args.jobs = Some(1);
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 2);
    let result: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(result["result"]["counts"]["failed"], 2);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-011"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-017"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-004"))]
fn default_jobs_are_positive_task_output_isolated_and_locks_are_unchanged() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["one".to_owned(), "two".to_owned()],
        unique_derivations: true,
        formatter_edits: vec![("formatted-source.rs".to_owned(), b"// formatted\n".to_vec())],
        ..FakeNix::default()
    };
    assert!(default_jobs() >= 1);
    let lock_files = ["Cargo.lock", "bloomery.lock", "flake.lock"]
        .into_iter()
        .map(|name| {
            let path = root.join(name);
            let data = match name {
                "Cargo.lock" => "version = 4\npackage = []\n".to_string(),
                "bloomery.lock" => format!("version = 6\ncargo-lock-hash = '{}'\n", "0".repeat(64)),
                _ => r#"{"version":7,"nodes":{"root":{}},"root":"root"}"#.into(),
            };
            fs::write(&path, data).expect("lock fixture");
            let contents = fs::read(&path).expect("lock before run");
            (path, contents)
        })
        .collect::<Vec<_>>();
    let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 1);
    // Formatter edits persist, while repository lockfiles are untouched.
    assert_eq!(
        fs::read(root.join("formatted-source.rs")).expect("formatter edit"),
        b"// formatted\n"
    );
    for (path, before) in lock_files {
        assert_eq!(fs::read(&path).expect("lock after run"), before);
    }
    let output = String::from_utf8(stdout).expect("JSON summary");
    assert!(!output.contains("build log output"));
    let store =
        crate::check_command::store::RunStore::open(&root, Some(&cache)).expect("retained store");
    let (retained, directory) = store.latest().expect("latest run");
    let batch_logs = retained
        .outcomes
        .iter()
        .flat_map(|outcome| outcome.logs.iter())
        .filter(|log| log.contains("nix-batch"))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(batch_logs.len(), 1);
    let batch_log = batch_logs.iter().next().expect("batch log reference");
    let contents = fs::read_to_string(
        crate::check_command::store::resolve_log_path(&directory, batch_log)
            .expect("safe retained log path"),
    )
    .expect("batch log");
    assert!(contents.contains("one"));
    assert!(contents.contains("two"));
    assert!(backend.maximum_active.load(Ordering::SeqCst) >= 1);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-014"))]
fn evaluation_failures_are_check_failures_and_store_failures_are_operational() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["bad-evaluation".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "EvaluationFailed".to_owned(),
            message: "attribute evaluation failed".to_owned(),
        }),
        ..FakeNix::default()
    };
    let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let result: Value = serde_json::from_slice(&stdout).expect("evaluation failure");
    assert_eq!(result["result"]["failures"][0]["code"], "EvaluationFailed");

    let (root2, cache2) = fixture(true);
    let blocked_cache = root2.join("not-a-directory");
    fs::write(&blocked_cache, "file").expect("cache collision");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let backend = FakeNix::default();
    let status = run_at_with(
        request(),
        CheckContext {
            analysis_runtime: None,
            root: &root2,
            json_mode: true,
            color: bloomery_cli_output::ColorMode::Auto,
            no_write: false,
            backend: &backend,
            interrupt: InterruptFlag::new(),
            cache_base: Some(&blocked_cache),
            terminal: bloomery_cli_output::TerminalFacts::default(),
        },
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(status, std::process::ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).expect("operational error");
    assert_eq!(error["error"]["code"], "OperationalError");
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
    let _ = fs::remove_dir_all(root2);
    let _ = fs::remove_dir_all(cache2);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-022"))]
fn fail_fast_retains_started_results_and_does_not_admit_queued_work() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["broken".to_owned(), "queued".to_owned()],
        unique_derivations: true,
        realization_result: Some(NixTaskResult::Failed {
            code: "BuildFailed".to_owned(),
            message: "failed build".to_owned(),
        }),
        ..FakeNix::default()
    };
    let mut args = request();
    args.fail_fast = true;
    args.jobs = Some(1);
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let result: Value = serde_json::from_slice(&stdout).expect("summary");
    assert!(result["result"]["counts"]["not_run"].as_u64().unwrap_or(0) > 0);
    let record = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap()
        .0;
    assert_eq!(
        record
            .outcomes
            .iter()
            .find(|o| o.id.ends_with(":queued"))
            .unwrap()
            .outcome,
        Outcome::NotRun
    );
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 1);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-007"))]
fn failure_ids_are_stable_when_task_completion_order_changes() {
    let make_failures = || {
        vec![
            FailureDraft {
                check: "nix:x86_64-linux:z".to_owned(),
                code: "BuildFailed".to_owned(),
                subject: None,
                location: None,
                message: "z failed".to_owned(),
                notes: Vec::new(),
                log: None,
                nix_log: None,
                focus_tail: true,
                occurrence: 0,
            },
            FailureDraft {
                check: "nix:x86_64-linux:a".to_owned(),
                code: "BuildFailed".to_owned(),
                subject: None,
                location: None,
                message: "a failed".to_owned(),
                notes: Vec::new(),
                log: None,
                nix_log: None,
                focus_tail: true,
                occurrence: 1,
            },
        ]
    };
    let forward = assign_failure_ids(make_failures());
    let reverse = assign_failure_ids(make_failures().into_iter().rev().collect());
    assert_eq!(forward, reverse);
    assert_eq!(forward[0].check, "nix:x86_64-linux:a");
    assert_eq!(forward[0].id, "f1");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-016"))]
fn failure_to_finalize_a_run_never_returns_success() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["check".to_owned()],
        force_manifest_failure: true,
        ..FakeNix::default()
    };
    let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).expect("finalization error");
    assert_eq!(error["error"]["code"], "OperationalError");
    assert!(
        error["error"]["details"]
            .get("run")
            .and_then(Value::as_str)
            .is_some()
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-027"))]
fn independent_nix_derivations_realize_concurrently_within_the_job_limit() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["first".to_owned(), "second".to_owned(), "third".to_owned()],
        unique_derivations: true,
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    args.jobs = Some(2);
    let (status, _, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 3);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    assert_eq!(backend.validity_queries.load(Ordering::SeqCst), 2);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-012"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-013"))]
fn interrupted_runs_retain_completed_outcomes_and_return_130() {
    let (root, cache) = fixture(true);
    let interrupt = InterruptFlag::new();
    let backend = FakeNix {
        names: vec!["interrupted".to_owned()],
        interrupt_on_evaluation: Some(interrupt.clone()),
        ..FakeNix::default()
    };
    let (status, stdout, _) =
        invoke_with_interrupt(request(), &root, &cache, &backend, true, interrupt);
    assert_eq!(status, std::process::ExitCode::from(130));
    let result: Value = serde_json::from_slice(&stdout).expect("interrupted summary");
    assert_eq!(result["result"]["status"], "interrupted");
    let store =
        crate::check_command::store::RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("interrupted run").0;
    assert_eq!(retained.status, RunStatus::Interrupted);
    // Only the formatter is guaranteed to finish before the interrupt.
    assert!(
        retained
            .outcomes
            .iter()
            .any(|outcome| outcome.id == "format:workspace" && outcome.outcome == Outcome::Passed)
    );
    assert!(
        retained
            .outcomes
            .iter()
            .any(|outcome| outcome.id == "nix:x86_64-linux:interrupted"
                && outcome.outcome == Outcome::Canceled)
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-006"))]
fn prerequisite_failures_block_dependents_without_suppressing_nix_checks() {
    let (root, cache) = fixture(true);
    fs::remove_file(root.join(".bloomery/specs/CLI/CHECK/README.md"))
        .expect("remove the static prerequisite");
    let backend = FakeNix {
        names: vec!["independent".to_owned()],
        ..FakeNix::default()
    };
    let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let result: Value = serde_json::from_slice(&stdout).expect("summary JSON");
    assert_eq!(result["result"]["counts"]["failed"], 1);
    assert_eq!(result["result"]["counts"]["blocked"], 1);
    assert_eq!(result["result"]["counts"]["passed"], 2);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 1);
    assert_eq!(
        backend.systems.lock().unwrap().as_slice(),
        &["x86_64-linux", "x86_64-linux"]
    );
    assert_eq!(result["result"]["failures"].as_array().unwrap().len(), 1);
    let store =
        crate::check_command::store::RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("retained run").0;
    let blocked = retained
        .outcomes
        .iter()
        .find(|outcome| outcome.id == "static:traceability")
        .expect("blocked traceability outcome");
    assert_eq!(blocked.blocked_by.as_deref(), Some("f1"));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-RUN-015"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-011"))]
fn successful_exit_requires_every_selected_check_to_pass() {
    let (root, cache) = fixture(true);
    let backend = FakeNix::default();
    let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CONTRACT-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-022"))]
fn check_passes_without_spec_management() {
    let (root, cache) = fixture_without_specs(true, "[specs]\nenable = false\n");
    let backend = FakeNix {
        names: vec!["core:test".to_owned()],
        ..FakeNix::default()
    };
    let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let result: Value = serde_json::from_slice(&stdout).expect("summary JSON");
    // The formatter gate plus the single Nix check; no static checks exist.
    assert_eq!(result["result"]["counts"]["passed"], 2);
    assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 1);
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 1);
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("retained run").0;
    assert!(
        !retained
            .outcomes
            .iter()
            .any(|outcome| outcome.id.starts_with("static:")),
        "no static outcome is recorded when management is disabled"
    );
    assert!(retained.outcomes.iter().any(|outcome| {
        outcome.id == "nix:x86_64-linux:core:test" && outcome.outcome == Outcome::Passed
    }));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CONTRACT-005"))]
fn disabled_spec_management_skips_static_validation_of_a_present_tree() {
    let (root, cache) = fixture_without_specs(true, "[specs]\nenable = false\n");
    // A present but structurally invalid tree would fail static:structure.
    let feature = root.join(".bloomery/specs/CLI/CHECK");
    fs::create_dir_all(&feature).expect("feature directory");
    fs::write(
        root.join(".bloomery/specs/CLI/README.md"),
        "---\nid: CLI\nname: CLI\ntagline: CLI\ndescription: Area\n---\n# CLI\n",
    )
    .expect("area README");
    let backend = FakeNix {
        names: vec!["core:test".to_owned()],
        ..FakeNix::default()
    };
    let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let result: Value = serde_json::from_slice(&stdout).expect("summary JSON");
    assert_eq!(result["result"]["counts"]["passed"], 2);
    if let Some(failures) = result["result"]["failures"].as_array() {
        assert!(
            failures.iter().all(|failure| !failure["check"]
                .as_str()
                .unwrap_or_default()
                .starts_with("static:")),
            "static validation must not run against an ignored tree"
        );
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-011"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-014"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-PRESENTATION-014"))]
fn summaries_agree_between_human_and_json_and_do_not_stream_logs() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["failure".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "BuildFailed".to_owned(),
            message: "diagnostic is longer than the summary".to_owned(),
        }),
        ..FakeNix::default()
    };
    let (json_status, json_bytes, _) = invoke(request(), &root, &cache, &backend, true);
    let (text_status, text_bytes, _) = invoke(request(), &root, &cache, &backend, false);
    assert_eq!(json_status, text_status);
    assert_eq!(json_status, std::process::ExitCode::FAILURE);
    let json: Value = serde_json::from_slice(&json_bytes).expect("compact JSON summary");
    let text = String::from_utf8(text_bytes).expect("human summary");
    assert!(text.contains("failed"));
    assert!(text.contains("1 failure record"));
    assert!(text.contains("f1"));
    assert!(
        text.contains("details: `bloomery check details f1 --run "),
        "{text}"
    );
    assert!(!text.contains("mode: write"), "{text}");
    assert!(!text.lines().any(|line| line.starts_with("run ")), "{text}");
    assert!(!text.contains("build log output"));
    assert_eq!(json["result"]["counts"]["failed"], 1);
    assert!(json["result"]["failures"][0].get("message").is_none());
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-018"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-030"))]
fn every_execution_shape_formats_once_before_any_check() {
    for selectors in [
        Vec::new(),
        vec!["nix:*".to_owned()],
        vec!["static:*".to_owned()],
    ] {
        let (root, cache) = fixture(true);
        let backend = FakeNix {
            names: vec!["one".to_owned(), "two".to_owned()],
            ..FakeNix::default()
        };
        let mut args = request();
        args.selectors = selectors.clone();
        let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::SUCCESS);
        let summary: Value = serde_json::from_slice(&stdout).expect("summary");
        assert_eq!(summary["result"]["mode"], "write");
        let store = RunStore::open(&root, Some(&cache)).expect("run store");
        let record = store.latest().expect("latest run").0;
        assert_eq!(record.mode, crate::check_command::model::RunMode::Write);
        assert!(record.outcomes.iter().any(|outcome| {
            outcome.id == "format:workspace" && outcome.outcome == Outcome::Passed
        }));
        assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 1);
        let events = backend.events.lock().unwrap().clone();
        assert_eq!(events.first().map(String::as_str), Some("format"));
        let catalog_events = backend.catalog_events.lock().unwrap().clone();
        if selectors.is_empty()
            || selectors
                .iter()
                .any(|selector| selector.starts_with("nix:"))
        {
            assert!(catalog_events[0].starts_with("discover:"));
            assert_eq!(catalog_events[1], "format");
            assert!(catalog_events[2].starts_with("plan:"));
        } else {
            assert_eq!(catalog_events, ["format"]);
        }
        assert!(
            events[1..]
                .iter()
                .all(|event| event == "batch" || event.starts_with("realize:"))
        );
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(cache);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-011"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-031"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-FLAGS-034"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-001"))]
fn no_write_selects_and_deduplicates_the_native_formatter_per_system() {
    let (root, cache) = fixture(true);
    let important = root.join("preserve-on-no-write.txt");
    fs::write(&important, b"unchanged\n").expect("sentinel");
    let check_readme = root.join(".bloomery/specs/CLI/CHECK/README.md");
    let original_readme = fs::read(&check_readme).expect("existing spec README");
    let backend = FakeNix {
        names: vec!["core:treefmt-check".to_owned(), "other".to_owned()],
        formatter_edits: vec![("should-not-exist.txt".to_owned(), b"write".to_vec())],
        formatter_removals: vec![".bloomery/specs/CLI/CHECK/README.md".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec![
        "static:structure".to_owned(),
        "nix:*:core:treefmt-check".to_owned(),
    ];
    args.systems = vec!["x86_64-linux".to_owned(), "aarch64-linux".to_owned()];
    let (status, stdout, _) = invoke_with_mode(args, &root, &cache, &backend, true, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 2);
    assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 0);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    assert_eq!(
        backend.catalog_events.lock().unwrap().as_slice(),
        [
            "discover:aarch64-linux",
            "discover:x86_64-linux",
            "plan:aarch64-linux",
            "plan:x86_64-linux",
        ]
    );
    assert_eq!(
        fs::read(&important).expect("preserved sentinel"),
        b"unchanged\n"
    );
    assert_eq!(
        fs::read(&check_readme).expect("preserved README"),
        original_readme
    );
    assert!(!root.join("should-not-exist.txt").exists());

    let summary: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(summary["result"]["mode"], "no-write");
    assert_eq!(summary["result"]["counts"]["passed"], 3);
    let store = RunStore::open(&root, Some(&cache)).expect("run store");
    let record = store.latest().expect("latest run").0;
    assert_eq!(record.mode, crate::check_command::model::RunMode::NoWrite);
    assert!(
        !record
            .outcomes
            .iter()
            .any(|outcome| outcome.id == "format:workspace")
    );
    for system in ["aarch64-linux", "x86_64-linux"] {
        assert_eq!(
            record
                .outcomes
                .iter()
                .filter(|outcome| outcome.id == format!("nix:{system}:core:treefmt-check"))
                .count(),
            1
        );
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-012"))]
fn no_write_rejects_a_catalog_without_the_native_formatter_before_work() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["ordinary-check".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["static:structure".to_owned()];
    let (status, stdout, _) = invoke_with_mode(args, &root, &cache, &backend, true, true);
    assert_eq!(status, std::process::ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).expect("catalog error");
    assert_eq!(error["error"]["code"], "OperationalError");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("core:treefmt-check")
    );
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 0);
    assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 0);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 0);
    assert!(
        RunStore::open(&root, Some(&cache))
            .unwrap()
            .latest()
            .is_err()
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-009"))]
fn native_no_write_formatter_failure_is_an_ordinary_batched_check_failure() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["core:treefmt-check".to_owned(), "independent".to_owned()],
        unique_derivations: true,
        failing_attributes: vec!["core:treefmt-check".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    let (status, stdout, _) = invoke_with_mode(args, &root, &cache, &backend, true, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 0);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    let summary: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(summary["result"]["mode"], "no-write");
    assert_eq!(summary["result"]["counts"]["failed"], 1);
    assert_eq!(summary["result"]["counts"]["passed"], 1);
    assert_eq!(
        summary["result"]["failures"][0]["check"],
        "nix:x86_64-linux:core:treefmt-check"
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-006"))]
fn formatter_failure_stops_all_check_work_regardless_of_fail_fast() {
    for fail_fast in [false, true] {
        let (root, cache) = fixture(true);
        let backend = FakeNix {
            names: vec!["one".to_owned(), "two".to_owned()],
            unique_derivations: true,
            formatter_result: Some(NixTaskResult::Failed {
                code: "NixFormatFailed".to_owned(),
                message: "nix fmt failed with exit code 1".to_owned(),
            }),
            ..FakeNix::default()
        };
        let mut args = request();
        args.fail_fast = fail_fast;
        args.jobs = Some(1);
        let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::FAILURE);
        assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 1);
        assert_eq!(backend.realizations.load(Ordering::SeqCst), 0);
        let result: Value = serde_json::from_slice(&stdout).expect("summary");
        assert_eq!(result["result"]["counts"]["failed"], 1);
        assert!(result["result"]["counts"]["not_run"].as_u64().unwrap_or(0) >= 2);
        assert_eq!(result["result"]["failures"][0]["check"], "format:workspace");
        assert_eq!(result["result"]["failures"][0]["code"], "NixFormatFailed");
        let store = RunStore::open(&root, Some(&cache)).expect("retained store");
        let record = store.latest().expect("retained run").0;
        assert!(record.outcomes.iter().any(|outcome| {
            outcome.id == "format:workspace" && outcome.outcome == Outcome::Failed
        }));
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(cache);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-003"))]
fn selected_checks_run_against_the_formatted_workspace() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        formatter_removals: vec![".bloomery/specs/CLI/CHECK/README.md".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["static:*".to_owned()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let result: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(result["result"]["failures"][0]["code"], "MissingDocument");
    assert!(!root.join(".bloomery/specs/CLI/CHECK/README.md").exists());
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-004"))]
fn partial_formatter_edits_persist_after_failure() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        formatter_edits: vec![("partial-format.txt".to_owned(), b"partial".to_vec())],
        formatter_result: Some(NixTaskResult::Failed {
            code: "NixFormatFailed".to_owned(),
            message: "nix fmt failed".to_owned(),
        }),
        ..FakeNix::default()
    };
    let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    assert_eq!(
        fs::read(root.join("partial-format.txt")).expect("partial formatter edit"),
        b"partial"
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-005"))]
fn read_only_check_operations_do_not_format() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["one".to_owned()],
        ..FakeNix::default()
    };
    let operations = [
        CheckOperation::List(ListArgs::default()),
        CheckOperation::Failures(FailureArgs {
            run: None,
            offset: 0,
            limit: 20,
        }),
        CheckOperation::Details(DetailsArgs {
            failure: "f1".to_owned(),
            run: None,
            offset: None,
            limit: 20,
        }),
        CheckOperation::Health(HealthArgs {
            run: None,
            offset: 0,
            limit: 20,
        }),
    ];
    for operation in operations {
        let mut args = request();
        args.operation = Some(operation);
        let _ = invoke(args, &root, &cache, &backend, true);
        assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 0);
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-007"))]
fn formatter_output_is_captured_in_a_run_local_log_and_not_streamed() {
    let (root, cache) = fixture(true);
    let secret = "formatter secret output line";
    let backend = FakeNix {
        names: vec!["one".to_owned()],
        formatter_log_contents: Some(format!("{secret}\n").into_bytes()),
        ..FakeNix::default()
    };
    let (status, stdout, stderr) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert!(!String::from_utf8_lossy(&stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&stderr).contains(secret));
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let (record, directory) = store.latest().expect("retained run");
    let format = record
        .outcomes
        .iter()
        .find(|outcome| outcome.id == "format:workspace")
        .expect("retained format outcome");
    assert_eq!(format.logs.len(), 1);
    let path = crate::check_command::store::resolve_log_path(&directory, &format.logs[0])
        .expect("formatter log path");
    assert!(fs::read_to_string(path).unwrap().contains(secret));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

fn git_is_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn run_git(root: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .status()
        .expect("start git");
    assert!(status.success(), "git {arguments:?} failed");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-023"))]
fn git_dirty_state_is_sampled_after_formatter_edits() {
    if !git_is_available() {
        eprintln!("skipping post-format git-state test: git is unavailable");
        return;
    }
    let (root, cache) = fixture(true);
    run_git(&root, &["init", "-q"]);
    run_git(&root, &["add", "-A"]);
    run_git(
        &root,
        &[
            "-c",
            "user.email=bloomery@example.invalid",
            "-c",
            "user.name=Bloomery",
            "commit",
            "-q",
            "-m",
            "fixture",
        ],
    );
    let backend = FakeNix {
        names: vec!["one".to_owned()],
        formatter_edits: vec![("formatted-source.rs".to_owned(), b"// formatted\n".to_vec())],
        ..FakeNix::default()
    };
    let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let record = store.latest().expect("retained run").0;
    assert_eq!(record.source_dirty, Some(true));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-023"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-026"))]
fn selective_batch_failures_are_attributed_per_check() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["failed".to_owned(), "passed".to_owned()],
        unique_derivations: true,
        failing_attributes: vec!["failed".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let result: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(result["result"]["counts"]["failed"], 1);
    assert_eq!(result["result"]["counts"]["passed"], 2);
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let (record, _) = store.latest().expect("retained run");
    assert!(record.outcomes.iter().any(|outcome| {
        outcome.id == "nix:x86_64-linux:failed" && outcome.outcome == Outcome::Failed
    }));
    assert!(record.outcomes.iter().any(|outcome| {
        outcome.id == "nix:x86_64-linux:passed" && outcome.outcome == Outcome::Passed
    }));
    let failed = record
        .failures
        .iter()
        .find(|failure| failure.check == "nix:x86_64-linux:failed")
        .expect("failed check record");
    assert_eq!(failed.nix_log.as_deref(), Some("/nix/store/failed.drv"));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-025"))]
fn dependency_failure_retains_a_causal_derivation_log() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["dependent".to_owned(), "dependency".to_owned()],
        unique_derivations: true,
        failing_attributes: vec!["dependency".to_owned()],
        derivation_dependencies: vec![("dependent".to_owned(), "dependency".to_owned())],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*".to_owned()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let result: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(result["result"]["counts"]["failed"], 2);
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let (record, _) = store.latest().expect("retained run");
    let dependent = record
        .failures
        .iter()
        .find(|failure| failure.check == "nix:x86_64-linux:dependent")
        .expect("dependent failure record");
    assert_eq!(
        dependent.nix_log.as_deref(),
        Some("/nix/store/dependency.drv")
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-BUILD-EXECUTION-027"))]
fn check_gate_passes_without_spec_management() {
    let (root, cache) = fixture_without_specs(true, "[specs]\nenable = false\n");
    let backend = FakeNix {
        names: vec!["core:test".to_owned()],
        ..FakeNix::default()
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let outcome = run_gate_at_with_backend(
        request(),
        &root,
        Some(&cache),
        &backend,
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(outcome.status, RunStatus::Passed);
    assert!(outcome.failed_checks.is_empty());
    assert_eq!(outcome.exit_code, 0);
    let store = RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("retained run").0;
    assert!(
        !retained
            .outcomes
            .iter()
            .any(|outcome| outcome.id.starts_with("static:")),
        "the gate must not require static checks when management is disabled"
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-015"))]
fn write_mode_drops_the_native_treefmt_check_without_planning_it() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["core:treefmt-check".to_owned(), "other".to_owned()],
        unique_derivations: true,
        ..FakeNix::default()
    };
    let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(
        backend.planned_attributes.lock().unwrap().as_slice(),
        [vec!["x86_64-linux:other".to_owned()]]
    );
    let record = RunStore::open(&root, Some(&cache))
        .expect("run store")
        .latest()
        .expect("latest run")
        .0;
    assert!(
        !record
            .outcomes
            .iter()
            .any(|outcome| outcome.id.ends_with(":core:treefmt-check"))
    );
    assert!(
        !record
            .selection
            .selected_checks
            .iter()
            .any(|id| id.ends_with(":core:treefmt-check"))
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-016"))]
fn write_mode_accepts_a_selector_matching_only_the_superseded_check() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["core:treefmt-check".to_owned(), "other".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*:core:treefmt-check".to_owned()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let summary: Value = serde_json::from_slice(&stdout).expect("summary");
    assert_eq!(summary["result"]["counts"]["passed"], 1);
    assert_eq!(backend.formatter_runs.load(Ordering::SeqCst), 1);
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 0);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 0);
    let record = RunStore::open(&root, Some(&cache))
        .expect("run store")
        .latest()
        .expect("latest run")
        .0;
    assert_eq!(
        record
            .outcomes
            .iter()
            .map(|outcome| outcome.id.as_str())
            .collect::<Vec<_>>(),
        ["format:workspace"]
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-038"))]
fn partial_selections_plan_only_selected_attributes() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec![
            "core:treefmt-check".to_owned(),
            "one".to_owned(),
            "two".to_owned(),
        ],
        unique_derivations: true,
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*:one".to_owned()];
    let (status, _, _) = invoke_with_mode(args, &root, &cache, &backend, true, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(
        backend.planned_attributes.lock().unwrap().as_slice(),
        [vec![
            "x86_64-linux:core:treefmt-check".to_owned(),
            "x86_64-linux:one".to_owned(),
        ]]
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-013"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-014"))]
fn the_formatter_gate_uses_the_host_catalog_formatter_when_recorded() {
    let formatter = crate::check_command::catalog::RecordedFormatter {
        derivation: "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-treefmt.drv".to_owned(),
        program: "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-treefmt/bin/treefmt".to_owned(),
    };
    for recorded in [
        None,
        Some(crate::check_command::catalog::RecordedCatalog {
            formatter: Some(formatter.clone()),
            ..Default::default()
        }),
    ] {
        let (root, cache) = fixture(true);
        let backend = FakeNix {
            recorded: recorded.clone(),
            ..FakeNix::default()
        };
        let args = request();
        let (status, _, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::SUCCESS);
        let expected = recorded.and_then(|catalog| catalog.formatter);
        assert_eq!(backend.formatters.lock().unwrap().as_slice(), [expected]);
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(cache);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-011"))]
fn project_profiles_use_one_baseline_across_selections_and_refreshes() {
    use crate::check_command::catalog::{
        EvalBaseline::{Discovery, Workspace},
        RecordedCatalog,
    };
    for (selectors, plan) in [
        (vec![], vec!["a", "b", "project"]),
        (vec!["project"], vec!["project"]),
        (vec!["b", "project"], vec!["b", "project"]),
    ] {
        let (root, cache) = fixture(true);
        fs::write(
            root.join(".bloomery/config.toml"),
            "version = 4\nchecks.evalCost.enable = true\nchecks.codeHealth.enable = false\n",
        )
        .unwrap();
        let backend = FakeNix {
            names: vec!["a".into(), "b".into(), "project".into()],
            recorded: Some(RecordedCatalog {
                project_checks: Some(["project".to_owned()].into()),
                evaluation_baseline: Workspace,
                ..Default::default()
            }),
            ..FakeNix::default()
        };
        let mut args = request();
        args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
        args.selectors = selectors
            .iter()
            .map(|name| format!("nix:x86_64-linux:{name}"))
            .collect();
        // Use serial profiling here to verify the precise projection order.
        args.jobs = Some(1);
        let expected = vec![
            (Discovery, plan.into_iter().map(str::to_owned).collect()),
            (Workspace, vec![]),
            (Workspace, vec!["project".into()]),
        ];
        for (force, cached) in [(false, false), (false, true), (true, false)] {
            args.init_eval_costs = force;
            let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
            assert_eq!(
                status,
                std::process::ExitCode::SUCCESS,
                "{}",
                String::from_utf8_lossy(&stdout)
            );
            let calls = std::mem::take(&mut *backend.profiles.lock().unwrap());
            if cached {
                assert!(calls.is_empty());
            } else {
                assert_eq!(calls, expected);
            }
            assert!(!root.join(".bloomery/eval-cost-summary.toml").exists());
            let store = RunStore::open(&root, Some(&cache)).unwrap();
            let (_, dir) = store.latest().unwrap();
            let report: Value = bloomery_check_storage::store::read_evaluation(&dir)
                .unwrap()
                .unwrap();
            let row = &report["checks"][0]["cost"];
            assert_eq!(row["thunks"], 7);
            assert_eq!(row["allocated_bytes"], 11);
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-028"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-024"))]
fn cached_suite_over_cap_fails_without_selected_health() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.testDuration]\nenable=true\nmaxExceptionsPerCrate=0",
    );
    fs::write(
        root.join(".bloomery/test-duration-summary.toml"),
        r#"schema_version = 1

[accepted_ms."nix:other:web playwright \"a.ts\" login"]
ms = 50000
"#,
    )
    .unwrap();
    let backend = FakeNix {
        names: vec!["web".into()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*:web".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(
        status,
        std::process::ExitCode::FAILURE,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    assert!(String::from_utf8_lossy(&stdout).contains("SlowExceptionLimit"));
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-065"))]
fn static_duration_selection_skips_catalog_and_source_inventory() {
    let (root, cache) = fixture(true);
    let config = root.join(".bloomery/config.toml");
    fs::write(
        &config,
        format!(
            "{}\n[checks.testDuration]\nenable = true\n",
            fs::read_to_string(&config).unwrap()
        ),
    )
    .unwrap();
    fs::write(
        root.join(".bloomery/test-duration-summary.toml"),
        r#"schema_version = 1

[accepted_ms."nix:host:gone unit \"x\" test y"]
ms = 7
"#,
    )
    .unwrap();
    fs::write(root.join("Cargo.toml"), "invalid manifest").unwrap();
    let backend = FakeNix::default();
    let mut args = request();
    args.selectors = vec!["static:structure".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(
        status,
        std::process::ExitCode::SUCCESS,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    assert_eq!(*backend.catalog_events.lock().unwrap(), ["format"]);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-016"))]
fn evaluation_refresh_prunes_only_missing_attributes_in_known_systems() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true",
    );
    let path = root.join(".bloomery/eval-cost-summary.toml");
    let allowance = serde_json::json!({"accepted":{"thunks":55}});
    let expected = serde_json::json!({"schema_version":2,"checks":{"nix:x86_64-linux:kept":allowance,"nix:other:gone":allowance}});
    let mut initial = expected.clone();
    initial["checks"]["nix:x86_64-linux:gone"] = allowance;
    bloomery_check_storage::decisions::write(&path, &initial).unwrap();
    let backend = FakeNix {
        names: vec!["web".into(), "kept".into()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.selectors = vec!["nix:*:web".into()];
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Off);
    args.init_eval_costs = true;
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(
        status,
        std::process::ExitCode::SUCCESS,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    assert_eq!(
        bloomery_check_storage::decisions::parse(&fs::read(path).unwrap()).unwrap(),
        expected
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-015"))]
fn fresh_and_cached_evaluations_enforce_the_same_margin() {
    use std::process::ExitCode;

    // FakeNix charges 11 bytes. The 10% margin includes 11 only for the first allowance.
    for (accepted, expected) in [(10, ExitCode::SUCCESS), (9, ExitCode::FAILURE)] {
        let (root, cache) = fixture_without_specs(
            true,
            "[specs]\nenable=false\n[checks.evalCost]\nenable=true\nallocatedBytes=1\nregressionPercent=10",
        );
        let path = root.join(".bloomery/eval-cost-summary.toml");
        let summary = serde_json::json!({
            "schema_version": 2,
            "checks": {"nix:x86_64-linux:web": {"accepted": {"allocated_bytes": accepted}}}
        });
        let summary =
            String::from_utf8(bloomery_check_storage::decisions::encode(&summary).unwrap())
                .unwrap();
        fs::write(&path, &summary).unwrap();
        let backend = FakeNix {
            names: vec!["web".into()],
            ..FakeNix::default()
        };
        let mut args = request();
        args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
        args.selectors = vec!["nix:*:web".into()];
        for cached in [false, true] {
            let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
            let output = String::from_utf8_lossy(&stdout);
            assert_eq!(status, expected, "{output}");
            assert_eq!(
                output.contains("EvalCostBudgetExceeded"),
                expected == ExitCode::FAILURE
            );
            let calls = std::mem::take(&mut *backend.profiles.lock().unwrap());
            assert_eq!(calls.is_empty(), cached);
            assert_eq!(fs::read_to_string(&path).unwrap(), summary);
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-024"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-017"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-023"))]
fn one_plan_starts_one_build_alongside_bounded_profiles() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\nchecks.evalCost.thunks = 6\n",
    )
    .unwrap();
    let backend = FakeNix {
        names: vec!["a".into(), "b".into(), "c".into()],
        overlap: Some(Default::default()),
        ..Default::default()
    };
    let mut args = request();
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    args.jobs = Some(3);
    args.selectors = vec!["nix:*".into()];
    let (status, stdout, stderr) = invoke(args, &root, &cache, &backend, false);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    assert_eq!(status, std::process::ExitCode::FAILURE, "{text}");
    assert!(text.contains("EvalCostBudgetExceeded"), "{text}");
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 1);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    assert_eq!(backend.profiles.lock().unwrap().len(), 5);
    let gate = backend.overlap.unwrap();
    assert_eq!(gate.peak.load(Ordering::SeqCst), 2);
    assert_eq!(gate.paths.lock().unwrap().len(), 5);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
fn subset_pruning_skips_individual_checks_when_group_is_within_budget() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\nchecks.evalCost.thunks = 1000\nchecks.evalCost.allocatedBytes = 1000\n",
    )
    .unwrap();
    let backend = FakeNix {
        names: (0..8).map(|i| format!("c{i}")).collect(),
        ..Default::default()
    };
    let mut args = request();
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    args.jobs = Some(3);
    args.selectors = vec!["nix:*".into()];
    let (status, stdout, stderr) = invoke(args.clone(), &root, &cache, &backend, true);
    assert_eq!(
        status,
        std::process::ExitCode::SUCCESS,
        "{}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    // Discovery plan + anchor only: plan marginal (8 * 7 = 56) <= 1000 proves all 8 checks pass.
    assert_eq!(backend.profiles.lock().unwrap().len(), 2);
    // Second run hits cache for plan and anchor with zero profiles.
    backend.profiles.lock().unwrap().clear();
    let (status, _, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.profiles.lock().unwrap().len(), 0);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-018"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-019"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-020"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-027"))]
fn samples_are_atomic_and_forced_initialization_repairs_corruption() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["web".into()],
        ..Default::default()
    };
    let mut args = request();
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    args.selectors = vec!["nix:*".into()];
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\n",
    )
    .unwrap();
    for _ in 0..2 {
        let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
        assert_eq!(
            status,
            std::process::ExitCode::SUCCESS,
            "{}",
            String::from_utf8_lossy(&stdout)
        );
        assert_eq!(backend.profiles.lock().unwrap().len(), 3);
    }
    let shared = RunStore::open(&root, Some(&cache))
        .unwrap()
        .evaluation_cache()
        .unwrap();
    let entries = fs::read_dir(shared)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 3);
    for entry in &entries {
        let row: Value =
            toml::from_slice::<Value>(&fs::read(entry).unwrap()).unwrap()["data"].take();
        assert_eq!(row["inputs"], entry.file_stem().unwrap().to_str().unwrap());
    }
    // Readers holding the previous file must still see the complete old sample.
    let entry = &entries[0];
    let mut old: Value =
        toml::from_slice::<Value>(&fs::read(entry).unwrap()).unwrap()["data"].take();
    let expected = old.clone();
    old["cpu_ms"] = Value::from(9876);
    fs::write(
        entry,
        toml::to_string(&serde_json::json!({"data":old})).unwrap(),
    )
    .unwrap();
    let reader = fs::File::open(entry).unwrap();
    args.init_eval_costs = true;
    let (status, _, _) = invoke(args.clone(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(
        toml::from_str::<Value>(&std::io::read_to_string(reader).unwrap()).unwrap()["data"],
        old
    );
    let new: Value = toml::from_slice::<Value>(&fs::read(entry).unwrap()).unwrap()["data"].take();
    assert_eq!(new, expected);
    args.init_eval_costs = false;
    fs::write(&entries[0], b"{}").unwrap();
    let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::from(2));
    assert!(String::from_utf8_lossy(&stdout).contains("invalid evaluation cache entry"));
    assert_eq!(backend.profiles.lock().unwrap().len(), 6);
    let summary = root.join(".bloomery/eval-cost-summary.toml");
    fs::write(&summary, "{").unwrap();
    args.init_eval_costs = true;
    assert_eq!(
        invoke(args.clone(), &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(
        bloomery_check_storage::decisions::parse(&fs::read(summary).unwrap()).unwrap(),
        serde_json::json!({"schema_version":2,"checks":{}})
    );
    args.init_eval_costs = false;
    assert_eq!(
        invoke(args, &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(backend.profiles.lock().unwrap().len(), 9);
    for dir in [root, cache] {
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-018"))]
fn evaluation_samples_follow_workspace_inputs_and_nix_version() {
    let (root, cache) = fixture(true);
    let (other, _) = fixture(true);
    let backend = FakeNix {
        names: vec!["web".into()],
        ..Default::default()
    };
    let mut args = request();
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    args.selectors = vec!["nix:*".into()];
    args.jobs = Some(1);
    let measure = |dir: &Path, count| {
        let (status, stdout, _) = invoke(args.clone(), dir, &cache, &backend, true);
        assert_eq!(
            status,
            std::process::ExitCode::SUCCESS,
            "{}",
            String::from_utf8_lossy(&stdout)
        );
        assert_eq!(
            std::mem::take(&mut *backend.profiles.lock().unwrap()).len(),
            count
        );
    };
    let inputs = [
        "flake.nix",
        "flake.lock",
        ".bloomery/config.toml",
        "Cargo.lock",
        "bloomery.lock",
        "Cargo.toml",
        "nested/Cargo.toml",
    ];
    for (index, dir) in [&root, &other].into_iter().enumerate() {
        fs::create_dir(dir.join("nested")).unwrap();
        for path in inputs {
            fs::write(
                dir.join(path),
                if path.ends_with("config.toml") {
                    "version = 4\nchecks.evalCost.enable = true\n"
                } else {
                    ""
                },
            )
            .unwrap();
        }
        measure(dir, if index == 0 { 3 } else { 0 });
        measure(dir, 0);
    }
    let store = RunStore::open(&root, Some(&cache)).unwrap();
    let legacy = store
        .latest()
        .unwrap()
        .1
        .parent()
        .unwrap()
        .join("evaluation-cache.json");
    fs::write(&legacy, "{}").unwrap();
    for path in inputs {
        let file = root.join(path);
        fs::write(&file, format!("{}\n", fs::read_to_string(&file).unwrap())).unwrap();
        measure(&root, 3);
    }
    assert!(!legacy.exists());
    assert!(store.evaluation_cache().unwrap().ends_with("evaluation/v1"));
    backend.version.store(1, Ordering::SeqCst);
    measure(&root, 3);
    measure(&root, 0);
    for dir in [root, other, cache] {
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-025"))]
fn operational_review_failure_cancels_the_running_batch_without_fail_fast() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\n",
    )
    .unwrap();
    let backend = FakeNix {
        names: vec!["web".into()],
        overlap: Some(Default::default()),
        fail_profile: true,
        wait_for_cancellation: true,
        ..Default::default()
    };
    let mut args = request();
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    args.jobs = Some(3);
    args.selectors = vec!["nix:*".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::from(2));
    assert!(String::from_utf8_lossy(&stdout).contains("profile failed"));
    assert_eq!(backend.canceled_batches.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-026"))]
fn batch_failure_stops_active_and_queued_profiles() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\n",
    )
    .unwrap();
    for mode in [
        bloomery_cli_types::EvalCosts::Report,
        bloomery_cli_types::EvalCosts::Enforce,
    ] {
        let backend = FakeNix {
            names: vec!["web".into()],
            overlap: Some(Default::default()),
            failing_attributes: vec!["web".into()],
            block_profiles: true,
            ..Default::default()
        };
        let mut args = request();
        args.eval_costs = Some(mode);
        args.jobs = Some(3);
        args.fail_fast = mode == bloomery_cli_types::EvalCosts::Enforce;
        args.selectors = vec!["nix:*".into()];
        let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(
            status,
            std::process::ExitCode::FAILURE,
            "{}",
            String::from_utf8_lossy(&stdout)
        );
        assert_eq!(backend.canceled_profiles.load(Ordering::SeqCst), 2);
        assert_eq!(backend.overlap.unwrap().paths.lock().unwrap().len(), 2);
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-028"))]
fn evaluation_mode_precedence_is_explicit() {
    use bloomery_cli_types::EvalCosts::*;
    let mut args = request();
    assert_eq!(args.eval_mode(None), Measured);
    for ci in ["false", "FaLsE", "0", ""] {
        assert_eq!(args.eval_mode(Some(ci)), Measured);
    }
    for ci in ["true", "1", "TRUE", "yes"] {
        assert_eq!(args.eval_mode(Some(ci)), Enforce);
    }
    for mode in [Report, Off, Enforce] {
        args.eval_costs = Some(mode);
        assert_eq!(args.eval_mode(Some("true")), mode);
        assert_eq!(args.eval_mode(None), mode);
        args.init_eval_costs = true;
        assert_eq!(args.eval_mode(None), Enforce);
        args.init_eval_costs = false;
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-029"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-032"))]
fn interrupted_reports_resume_at_the_first_missing_sample() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true\nthunks=1",
    );
    let mut args = request();
    args.jobs = Some(2);
    args.selectors = vec!["nix:*".into()];
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Report);
    // One profiler. Release the batch when the last projection starts, before
    // it returns any stats. The second run can finish just that projection.
    for interrupted in [true, false] {
        let backend = FakeNix {
            names: vec!["a".into(), "b".into()],
            release_on_profile: Some("b".into()),
            block_profiles: interrupted,
            ..Default::default()
        };
        let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
        let output = String::from_utf8_lossy(&stdout);
        assert_eq!(status, std::process::ExitCode::SUCCESS, "{output}");
        assert_eq!(
            output.contains("EvalCostIncomplete"),
            interrupted,
            "{output}"
        );
        assert!(!root.join(".bloomery/eval-cost-summary.toml").exists());
        let profiles = backend.profiles.lock().unwrap();
        if interrupted {
            assert_eq!(profiles.len(), 3);
            assert_eq!(backend.canceled_profiles.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles[0].1, ["b"]);
            assert!(
                output.contains("EvalCostBudgetExceeded") && output.contains("warning:"),
                "{output}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-034"))]
fn enforcement_keeps_findings_for_passed_siblings() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true\nthunks=1",
    );
    let backend = FakeNix {
        names: vec!["a".into(), "b".into()],
        unique_derivations: true,
        failing_attributes: vec!["a".into()],
        ..Default::default()
    };
    let mut args = request();
    args.jobs = Some(1);
    args.selectors = vec!["nix:*".into()];
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(
        status,
        std::process::ExitCode::FAILURE,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    let (record, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    let ids = record
        .failures
        .iter()
        .filter(|f| f.code == "EvalCostBudgetExceeded")
        .map(|f| f.check.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["nix:x86_64-linux:b"]);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-036"))]
fn failed_plan_keeps_enforced_sibling_cost() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true\nthunks=1",
    );
    let backend = FakeNix {
        names: vec!["bad".into(), "web".into()],
        plan_eval_failures: vec!["bad".into()],
        ..Default::default()
    };
    let mut args = request();
    args.jobs = Some(1);
    args.selectors = vec!["nix:*".into()];
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
    let (status, _, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let (record, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    assert!(
        record
            .failures
            .iter()
            .any(|f| f.check.ends_with(":bad") && f.code != "EvalCostBudgetExceeded")
    );
    assert!(
        record
            .failures
            .iter()
            .any(|f| f.check.ends_with(":web") && f.code == "EvalCostBudgetExceeded")
    );
    assert_eq!(backend.profiles.lock().unwrap()[0].1, ["web"]);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-038"))]
fn serial_report_resumes_one_projection_per_run() {
    serial_projections(Some(bloomery_cli_types::EvalCosts::Report));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-038"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-039"))]
fn serial_local_review_enforces_each_completed_measurement() {
    serial_projections(None);
}

fn serial_projections(mode: Option<bloomery_cli_types::EvalCosts>) {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true\nthunks=1",
    );
    let backend = FakeNix {
        names: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    let mut args = request();
    args.jobs = Some(1);
    args.selectors = vec!["nix:*".into()];
    args.eval_costs = mode;
    for (index, expected) in [
        Some(vec!["a", "b"]),
        Some(vec![]),
        Some(vec!["a"]),
        Some(vec!["b"]),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
        let enforced = mode.is_none() && index >= 2;
        assert_eq!(
            status,
            if enforced {
                std::process::ExitCode::FAILURE
            } else {
                std::process::ExitCode::SUCCESS
            },
            "run {index}: {}",
            String::from_utf8_lossy(&stdout)
        );
        if enforced {
            let (record, _) = RunStore::open(&root, Some(&cache))
                .unwrap()
                .latest()
                .unwrap();
            let checks = record
                .failures
                .iter()
                .map(|failure| {
                    assert_eq!(failure.code, "EvalCostBudgetExceeded");
                    failure.check.as_str()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                checks,
                &["nix:x86_64-linux:a", "nix:x86_64-linux:b"][..(index - 1).min(2)]
            );
        }
        let calls = std::mem::take(&mut *backend.profiles.lock().unwrap());
        assert_eq!(calls.len(), usize::from(expected.is_some()));
        if let Some(names) = expected {
            assert_eq!(calls[0].1, names);
        }
        assert_eq!(
            String::from_utf8_lossy(&stdout).contains("EvalCostIncomplete"),
            index < 3
        );
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-035"))]
fn no_derivations_need_no_profile() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true",
    );
    let backend = FakeNix {
        names: vec!["bad".into()],
        plan_eval_failures: vec!["bad".into()],
        ..Default::default()
    };
    let mut args = request();
    args.jobs = Some(1);
    args.selectors = vec!["nix:*".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    assert!(!String::from_utf8_lossy(&stdout).contains("EvalCostIncomplete"));
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-030"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-031"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-017"))]
fn report_retires_active_profiles_and_skips_queued_work() {
    use bloomery_cli_types::EvalCosts::*;
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true",
    );
    for (mode, jobs, active) in [(Report, 32, 2), (Report, 3, 2), (Off, 3, 0)] {
        let backend = FakeNix {
            names: vec!["web".into()],
            overlap: (active > 0).then(Default::default),
            block_profiles: true,
            ..Default::default()
        };
        let mut args = request();
        args.jobs = Some(jobs);
        args.selectors = vec!["nix:*".into()];
        args.eval_costs = Some(mode);
        let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
        let output = String::from_utf8_lossy(&stdout);
        assert_eq!(status, std::process::ExitCode::SUCCESS, "{output}");
        assert_eq!(
            output.contains("EvalCostIncomplete"),
            mode == Report,
            "{output}"
        );
        assert_eq!(
            output.contains("Remaining samples skipped"),
            mode == Report,
            "{output}"
        );
        assert_eq!(backend.canceled_profiles.load(Ordering::SeqCst), active);
        let shared = RunStore::open(&root, Some(&cache))
            .unwrap()
            .evaluation_cache()
            .unwrap();
        assert_eq!(fs::read_dir(shared).unwrap().count(), 0);
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-029"))]
fn reporting_profile_errors_do_not_cancel_the_build() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true",
    );
    let backend = FakeNix {
        names: vec!["web".into()],
        overlap: Some(Default::default()),
        fail_profile: true,
        ..Default::default()
    };
    let mut args = request();
    args.jobs = Some(3);
    args.fail_fast = true;
    args.eval_costs = Some(bloomery_cli_types::EvalCosts::Report);
    args.selectors = vec!["nix:*".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    let output = String::from_utf8_lossy(&stdout);
    assert_eq!(status, std::process::ExitCode::SUCCESS, "{output}");
    assert!(
        output.contains("profile failed") && output.contains("warning:"),
        "{output}"
    );
    assert_eq!(backend.canceled_batches.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-032"))]
fn early_marginal_waits_for_the_anchor() {
    use crate::check_command::catalog::{EvalCost, EvalSamples, Projection};
    let mut samples = EvalSamples::default();
    let cost = |thunks| EvalCost {
        thunks,
        ..Default::default()
    };
    samples
        .record("first", &Projection::Check, cost(13), |_, _| {
            panic!("missing anchor")
        })
        .unwrap();
    let mut writes = Vec::new();
    samples
        .record("anchor", &Projection::Anchor, cost(10), |key, value| {
            writes.push((key.to_owned(), value.thunks));
            Ok(())
        })
        .unwrap();
    assert_eq!(writes, [("anchor".into(), 10), ("first".into(), 3)]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-039"))]
fn local_review_enforces_fresh_and_cached_excesses_with_an_unfinished_sibling() {
    let (root, cache) = fixture_without_specs(
        true,
        "[specs]\nenable=false\n[checks.evalCost]\nenable=true\nthunks=1",
    );
    let mut args = request();
    args.jobs = Some(2);
    args.selectors = vec!["nix:*".into()];
    for expected_calls in [3, 0] {
        let backend = FakeNix {
            names: vec!["a".into(), "b".into()],
            release_on_profile: Some("b".into()),
            block_profiles: true,
            ..Default::default()
        };
        let (status, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
        let output = String::from_utf8_lossy(&stdout);
        assert_eq!(status, std::process::ExitCode::FAILURE, "{output}");
        assert!(output.contains("EvalCostIncomplete"), "{output}");
        assert_eq!(backend.profiles.lock().unwrap().len(), expected_calls);
        assert_eq!(backend.canceled_profiles.load(Ordering::SeqCst), 1);
        let (record, _) = RunStore::open(&root, Some(&cache))
            .unwrap()
            .latest()
            .unwrap();
        let notice = record
            .notices
            .iter()
            .find(|notice| notice.code == "EvalCostIncomplete")
            .unwrap();
        assert!(
            notice
                .message
                .starts_with("note: evaluation profiling incomplete ("),
            "{notice:?}"
        );
        assert_eq!(
            record
                .outcomes
                .iter()
                .map(|r| (r.id.as_str(), &r.outcome))
                .collect::<Vec<_>>(),
            [
                ("format:workspace", &Outcome::Passed),
                ("nix:x86_64-linux:a", &Outcome::Failed),
                ("nix:x86_64-linux:b", &Outcome::Passed)
            ]
        );
        assert_eq!(
            record
                .failures
                .iter()
                .map(|f| (f.check.as_str(), f.code.as_str()))
                .collect::<Vec<_>>(),
            [("nix:x86_64-linux:a", "EvalCostBudgetExceeded")]
        );
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-012"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-015"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-054"))]
fn disjoint_decisions_merge_despite_measurement_noise() {
    use bloomery_check_storage::decisions;
    use bloomery_check_support::model::{DurationMeasurement, DurationReview};
    use serde_json::json;
    use std::collections::BTreeMap;

    // Simulate reviewed edits to adjacent decisions alongside varying observations.
    let baseline = json!({"schema_version":5,"algorithm_version":2,
        "policy":{"selection":{},"scoring":{}},"workspace":9000,"crates":{"a":9000,"b":9000}});
    let run = |a: u64, b: u64, noise: u64| {
        let mut health = baseline.clone();
        health["workspace"] = json!(9000 + noise);
        let measured = |score| if score == 9000 { score + noise } else { score };
        health["crates"] = json!({"a":measured(a),"b":measured(b)});
        decisions::retain_close_floors(&mut health, &baseline, 200).unwrap();
        let mut eval = json!({"schema_version":1,"plans":{},"checks":{}});
        let mut accepted = BTreeMap::new();
        let mut failures = Vec::new();
        for (id, allowance) in [("nix:s:a", a), ("nix:s:b", b)] {
            eval["checks"][id] = json!({"accepted":{"thunks":allowance},
                "cpu_ms":noise,"inputs":noise.to_string(),"thunks":allowance+noise,"allocated_bytes":noise});
            accepted.insert(format!("{id} binary cpu"), allowance);
            DurationReview {
                percent: 10,
                margin: 0,
                multiplier: 3,
                adopt: true,
                accepted: &mut accepted,
                failures: &mut failures,
            }
            .measure(
                id,
                DurationMeasurement {
                    subject: "binary cpu".into(),
                    ms: allowance + noise,
                    limit: 5000,
                    location: None,
                    exempt: false,
                },
            );
        }
        assert!(failures.is_empty());
        [
            health,
            decisions::evaluation(&eval).unwrap(),
            json!({"schema_version":1,"accepted_ms":accepted}),
        ]
    };
    let (root, _) = fixture_without_specs(false, "");
    let git = std::env::var_os("BLOOMERY_TEST_GIT").unwrap_or_else(|| "git".into());
    let merge = || {
        Command::new(&git)
            .current_dir(&root)
            .args(["merge-file", "-p", "left", "base", "right"])
            .output()
            .unwrap()
    };
    for (index, base) in run(9000, 9000, 0).iter().enumerate() {
        let write = |name: &str, value: &Value| {
            let path = root.join(name);
            decisions::write(&path, value).unwrap();
            fs::read(path).unwrap()
        };
        let original = write("base", base);
        assert_eq!(write("base", &run(9000, 9000, 3)[index]), original);
        write("left", &run(8500, 9000, 5)[index]);
        write("right", &run(9000, 9400, 7)[index]);
        let merged = merge();
        assert!(
            merged.status.success(),
            "{}",
            String::from_utf8_lossy(&merged.stdout)
        );
        assert_eq!(
            merged.stdout,
            decisions::encode(&run(8500, 9400, 0)[index]).unwrap()
        );
    }

    for (index, section) in ["crates", "checks", "accepted_ms"].iter().enumerate() {
        let fixture = |entries: &[(char, u64)]| {
            let mut doc = run(9000, 9000, 0)[index].clone();
            doc[section] = json!({});
            for (key, n) in entries {
                let id = format!("nix:s:{key} test");
                doc[section][id] = if index == 1 {
                    json!({"accepted":{"thunks":n}})
                } else {
                    json!(n)
                };
            }
            doc
        };
        let base = [('a', 10), ('c', 30), ('e', 50), ('g', 70)];
        let save = |file: &str, entries: &[_]| {
            decisions::write(&root.join(file), &fixture(entries)).unwrap()
        };
        save("base", &base);
        for (left, right) in [
            (('g', 71), ('i', 90)), // edit last and append
            (('e', 51), ('g', 0)),  // edit and remove last
            (('c', 31), ('b', 20)), // edit and insert before
            (('b', 20), ('f', 60)),
            (('a', 0), ('e', 0)),
            (('b', 20), ('i', 90)),
        ] {
            let apply = |changes: &[(char, u64)]| {
                let mut map = BTreeMap::from(base);
                for &(key, value) in changes {
                    if value == 0 {
                        map.remove(&key);
                    } else {
                        map.insert(key, value);
                    }
                }
                map.into_iter().collect::<Vec<_>>()
            };
            save("left", &apply(&[left]));
            save("right", &apply(&[right]));
            let result = merge();
            assert!(
                result.status.success(),
                "{section} {left:?} {right:?}: {}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert_eq!(
                decisions::parse(&result.stdout).unwrap(),
                fixture(&apply(&[left, right]))
            );
        }
        save("left", &[('a', 11), ('c', 30), ('e', 50), ('g', 70)]);
        save("right", &[('a', 12), ('c', 30), ('e', 50), ('g', 70)]);
        assert_eq!(merge().status.code(), Some(1));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-017"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DECISION-018"))]
fn full_checks_report_oversize_and_stale_custom_summaries() {
    let (root, cache) = fixture_without_specs(
        true,
        "[checks.testDuration]\nbaseline = '.bloomery/times.toml'\nenable=false",
    );
    let backend = FakeNix {
        names: vec!["demo".into()],
        ..FakeNix::default()
    };
    for (owner, padding, expected) in [
        (
            "demo",
            2048,
            r#"entry [ms.'nix:x86_64-linux:demo unit "demo" test case'] has 2109 bytes, limit 1024"#,
        ),
        (
            "gone",
            0,
            r#"stale accepted_ms entry nix:x86_64-linux:gone unit "demo" test case"#,
        ),
    ] {
        let path = root.join(".bloomery/times.toml");
        let text = format!(
            "schema_version = 1\n[ms.'nix:x86_64-linux:{owner} unit \"demo\" test case']\nms = 10\n#{}\n",
            "x".repeat(padding)
        );
        fs::write(&path, &text).unwrap();
        let (status, stdout, _) = invoke(request(), &root, &cache, &backend, false);
        let summary = String::from_utf8(stdout).unwrap();
        assert_eq!(status, std::process::ExitCode::FAILURE, "{summary}");
        let entry = text.lines().nth(1).unwrap();
        let finding = format!(
            "  .bloomery/times.toml: {} bytes, bound 640 bytes. {expected}. Largest contributors: {entry} {} B, header 19 B",
            text.len(),
            61 + padding
        );
        assert_eq!(
            summary
                .lines()
                .skip(1)
                .take_while(|line| !line.starts_with("details:"))
                .collect::<Vec<_>>(),
            [
                "f1 static:generated-files GeneratedFileBudget .bloomery/times.toml",
                &finding
            ]
        );
        assert_eq!(fs::read_to_string(path).unwrap(), text);
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

fn cutoff_backend() -> FakeNix {
    FakeNix {
        names: vec!["runtime".into()],
        cutoff: Some(Ok("a".repeat(64))),
        ..Default::default()
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-028"))]
fn only_missing_checks_need_recursive_cutoff_lookups() {
    for missing in 0..=1 {
        let (root, cache) = fixture(true);
        let names: Vec<String> = (0..128).map(|index| format!("runtime-{index}")).collect();
        let warm = names
            .iter()
            .skip(missing)
            .map(|name| format!("/nix/store/{name}-out"))
            .collect();
        let backend = FakeNix {
            names,
            unique_derivations: true,
            preexisting_outputs: std::sync::Mutex::new(warm),
            ..cutoff_backend()
        };
        let (status, out, _) = invoke(request(), &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::SUCCESS);
        let json: Value = serde_json::from_slice(&out).unwrap();
        assert!(json["result"].get("cached_by_output").is_none());
        assert_eq!(backend.cutoff_links.lock().unwrap().len(), missing);
        assert_eq!(backend.build_commands.load(Ordering::SeqCst), missing);
        let queries = backend.queried_outputs.lock().unwrap();
        assert_eq!(queries.first().unwrap().len(), 128);
        assert_eq!(queries.last().unwrap().len(), 128);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-029"))]
fn collected_check_output_still_needs_ordinary_admission() {
    let (root, cache) = fixture(true);
    let backend = cutoff_backend();
    backend
        .transient_outputs
        .lock()
        .unwrap()
        .insert("/nix/store/check-out".into());
    let mut args = request();
    args.selectors = vec!["*:runtime".into()];
    assert_eq!(
        invoke(args, &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    assert!(backend.cutoff_links.lock().unwrap().is_empty());
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-009"))]
fn cutoff_reuses_selected_pass_until_bypassed() {
    let (root, cache) = fixture(true);
    let backend = cutoff_backend();
    let mut args = request();
    args.selectors = vec!["*:runtime".into()];
    let run = |args, json| invoke(args, &root, &cache, &backend, json);
    assert_eq!(run(args.clone(), true).0, std::process::ExitCode::SUCCESS);
    // Exercise reuse when the check itself is gone but its inputs still match.
    backend.valid_outputs.lock().unwrap().clear();
    let (status, out, _) = run(args.clone(), true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let json: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(json["result"]["cached_by_output"], 1);
    assert!(
        json["result"]["reused_checks"][0]
            .as_str()
            .unwrap()
            .ends_with(":runtime")
    );
    let (record, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    assert!(
        record
            .outcomes
            .iter()
            .any(|r| r.outcome == Outcome::CachedByOutput)
    );
    assert_eq!(json["result"]["counts"]["passed"], 2);
    let (_, out, err) = run(args.clone(), false);
    assert!(String::from_utf8_lossy(&[out, err].concat()).contains("1 cached by output"));
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    args.no_cutoff = true;
    backend.valid_outputs.lock().unwrap().clear();
    assert_eq!(run(args, true).0, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 2);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-011"))]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-027"))]
fn cutoff_failure_and_key_errors_never_skip_work() {
    let (root, cache) = fixture(true);
    let mut backend = cutoff_backend();
    backend.failing_attributes.push("runtime".into());
    assert_eq!(
        invoke(request(), &root, &cache, &backend, true).0,
        std::process::ExitCode::FAILURE
    );
    backend.failing_attributes.clear();
    assert_eq!(
        invoke(request(), &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    let group = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let text = fs::read_to_string(&group).unwrap();
    fs::write(
        group,
        text.replace("manual = true", "manual = false\nplanned = true"),
    )
    .unwrap();
    backend.cutoff = Some(Err("missing NAR".into()));
    backend.valid_outputs.lock().unwrap().clear();
    let (status, out, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let json: Value = serde_json::from_slice(&out).unwrap();
    assert!(
        json["result"]["notices"]
            .to_string()
            .contains("missing NAR")
    );
    assert!(
        json["result"]["notices"][0]["message"]
            .as_str()
            .unwrap()
            .contains("missing NAR")
    );
    assert!(
        json["result"]["notices"]
            .to_string()
            .contains("PlannedRequirements")
    );
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 3);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-010"))]
fn interrupted_cutoff_miss_leaves_no_key() {
    let (root, cache) = fixture(true);
    let interrupt = InterruptFlag::new();
    let backend = FakeNix {
        interrupt_after_build: Some(interrupt.clone()),
        ..cutoff_backend()
    };
    let (status, _, _) = invoke_with_interrupt(request(), &root, &cache, &backend, true, interrupt);
    assert_eq!(status, std::process::ExitCode::from(130));
    assert_eq!(backend.cutoff_links.lock().unwrap().len(), 1);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    assert_eq!(backend.canceled_batches.load(Ordering::SeqCst), 0);
    assert!(!backend.valid_outputs.lock().unwrap().is_empty());
    let store = RunStore::open(&root, Some(&cache)).unwrap();
    assert!(store.cutoff_keys().unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

fn cutoff_namespace(root: &Path, cache: &Path) -> std::path::PathBuf {
    let store = RunStore::open(root, Some(cache)).unwrap();
    store
        .allocate()
        .unwrap()
        .directory
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-014"))]
fn corrupt_and_oversized_cutoff_files_warn_once_then_heal() {
    let (root, cache) = fixture(true);
    let backend = cutoff_backend();
    let path = cutoff_namespace(&root, &cache).join("cutoff-v1");
    for bytes in [vec![255], b"bad key".to_vec(), vec![b'a'; 65 * 4096 + 1]] {
        fs::write(&path, bytes).unwrap();
        backend.valid_outputs.lock().unwrap().clear();
        for expected in [0, 1] {
            let (status, out, _) = invoke(request(), &root, &cache, &backend, true);
            assert_eq!(status, std::process::ExitCode::SUCCESS);
            let json: Value = serde_json::from_slice(&out).unwrap();
            let notices = json["result"]["notices"].to_string();
            assert_eq!(
                notices.matches("cannot read cutoff cache").count(),
                1 - expected
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "a".repeat(64));
        }
    }
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 3);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-019"))]
fn cutoff_save_warning_survives_finalization() {
    let (root, cache) = fixture(true);
    fs::create_dir(cutoff_namespace(&root, &cache).join("cutoff.lock")).unwrap();
    assert_eq!(
        invoke(request(), &root, &cache, &cutoff_backend(), true).0,
        std::process::ExitCode::SUCCESS
    );
    let store = RunStore::open(&root, Some(&cache)).unwrap();
    assert!(
        store
            .latest()
            .unwrap()
            .0
            .notices
            .iter()
            .any(|n| n.message.contains("cannot save cutoff"))
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-012"))]
fn cutoff_hit_refreshes_oldest_entry_before_eviction() {
    let (root, cache) = fixture(true);
    let store = RunStore::open(&root, Some(&cache)).unwrap();
    let key = "a".repeat(64);
    store.record_cutoff(&[key.clone()].into()).unwrap();
    store
        .record_cutoff(&(0..4095).map(|i| format!("{i:064x}")).collect())
        .unwrap();
    let backend = cutoff_backend();
    assert_eq!(
        invoke(request(), &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 0);
    store.record_cutoff(&["f".repeat(64)].into()).unwrap();
    assert!(store.cutoff_keys().unwrap().contains(&key));
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-017"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-018"))]
fn batched_cutoff_lookups_hold_distinct_roots_through_batch() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["one".into(), "two".into(), "three".into()],
        check_cutoff_roots: true,
        unique_derivations: true,
        ..cutoff_backend()
    };
    let mut args = request();
    args.jobs = Some(2);
    assert_eq!(
        invoke(args, &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    let (_, dir) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    let links = backend.cutoff_links.lock().unwrap();
    assert_eq!(
        links
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3
    );
    assert!(
        links
            .iter()
            .all(|link| link.starts_with(&dir) && !link.exists())
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-047"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-048"))]
fn plan_failure_stops_admission_without_canceling_siblings_or_claiming_a_log() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["bad".into(), "queued".into()],
        plan_eval_failures: vec!["bad".into()],
        ..Default::default()
    };
    let mut args = request();
    args.fail_fast = true;
    args.selectors = vec!["nix:*".into()];
    let (status, _, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let record = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap()
        .0;
    let queued = record
        .outcomes
        .iter()
        .find(|o| o.id.ends_with(":queued"))
        .unwrap();
    assert_eq!(queued.outcome, Outcome::NotRun);
    assert!(queued.logs.is_empty());
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-045"))]
fn worker_panics_become_operational_errors() {
    for worker in ["planning", "build"] {
        let (root, cache) = fixture(true);
        let backend = FakeNix {
            names: vec!["web".into()],
            panic_worker: Some(worker),
            ..Default::default()
        };
        let (status, stdout, _) = invoke(request(), &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::from(2));
        assert!(String::from_utf8_lossy(&stdout).contains(&format!("{worker} worker panicked")));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

fn detail_backend() -> FakeNix {
    FakeNix {
        names: vec!["alpha".into(), "beta".into()],
        log_contents: Some(b"first detail\nsecond detail\nthird detail\n".to_vec()),
        realization_result: Some(NixTaskResult::Failed {
            code: "BuildFailed".into(),
            message: "build failed".into(),
        }),
        ..FakeNix::default()
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-030"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-033"))]
fn expanded_details_follow_ci_and_flags() {
    let (root, cache) = fixture(true);
    for (ci, flag, expected) in [
        ("true", None, true),
        ("0", None, false),
        ("False", None, false),
        ("", None, false),
        ("", Some(true), true),
        ("1", Some(false), false),
    ] {
        let backend = detail_backend();
        let mut args = request();
        args.failure_details = flag;
        let mut stdout = Vec::new();
        let status = run_at_with(
            args,
            CheckContext {
                analysis_runtime: None,
                root: &root,
                json_mode: false,
                color: bloomery_cli_output::ColorMode::Auto,
                no_write: false,
                backend: &backend,
                interrupt: InterruptFlag::new(),
                cache_base: Some(&cache),
                terminal: bloomery_cli_output::TerminalFacts {
                    ci: Some(ci.into()),
                    ..Default::default()
                },
            },
            &mut stdout,
            &mut Vec::new(),
        );
        assert_eq!(status, std::process::ExitCode::FAILURE);
        let text = String::from_utf8(stdout).unwrap();
        assert_eq!(text.contains("--- f1 · "), expected, "{text}");
        assert!(!text.contains('\x1b'));
        let mut details = request();
        details.operation = Some(CheckOperation::Details(DetailsArgs {
            failure: "f1".into(),
            run: None,
            offset: None,
            limit: bloomery_cli_types::DETAIL_PAGE_LIMIT,
        }));
        let (_, page, _) = invoke(details, &root, &cache, &backend, false);
        assert_eq!(
            text.contains(&String::from_utf8(page).unwrap()),
            expected,
            "{text}"
        );
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-031"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-034"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-035"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-039"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-040"))]
fn configured_caps_and_flag_overrides() {
    let (root, cache) = fixture_without_specs(
        true,
        "[checks]\nfailureDetailsLimit = 1\nfailureDetailsLines = 1\nfailureDetailsBytes = 320",
    );
    let mut args = request();
    args.failure_details = Some(true);
    let captured = |first: &str| {
        format!(
            r#"@nix {{"action":"start","type":105,"id":7,"fields":["/nix/store/check.drv"]}}
@nix {{"action":"result","type":101,"id":7,"fields":["{first}"]}}
@nix {{"action":"result","type":101,"id":7,"fields":["second detail"]}}
@nix {{"action":"result","type":101,"id":7,"fields":["third detail"]}}
"#
        )
        .into_bytes()
    };
    let mut backend = detail_backend();
    backend.log_contents = Some(captured("first detail"));
    let (_, bytes, _) = invoke(args.clone(), &root, &cache, &backend, false);
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("--- f1 · "), "{text}");
    assert!(!text.contains("--- f2 · "), "{text}");
    assert!(!text.contains("second detail"), "{text}");
    let (run, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    assert!(
        text.contains(&format!(
            "bloomery check details f1 --run {} --offset 0",
            run.id
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "bloomery check failures --run {} --offset 1",
            run.id
        )),
        "{text}"
    );
    assert!(text.contains("third detail"), "{text}");
    assert!(text.contains("Nix derivation log: /nix/store/check.drv"));
    args.failure_details_limit = std::num::NonZeroUsize::new(2);
    args.failure_details_lines = std::num::NonZeroUsize::new(40);
    backend.log_contents = Some(captured(&"a".repeat(300)));
    let (_, bytes, _) = invoke(args.clone(), &root, &cache, &backend, false);
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains(&"a".repeat(300)), "{text}");
    assert!(text.contains("third detail"), "{text}");
    args.failure_details_bytes = std::num::NonZeroUsize::new(1024);
    let (_, bytes, _) = invoke(args, &root, &cache, &backend, false);
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("--- f2 · "), "{text}");
    assert!(text.contains("second detail"), "{text}");
    assert!(!text.contains("details truncated"), "{text}");
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-032"))]
fn successful_and_json_runs_keep_compact_summaries() {
    let (root, cache) = fixture(true);
    let mut args = request();
    args.failure_details = Some(true);
    let (status, bytes, _) = invoke(args.clone(), &root, &cache, &FakeNix::default(), false);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert!(!String::from_utf8(bytes).unwrap().contains("--- f"));
    let (status, bytes, _) = invoke(args, &root, &cache, &detail_backend(), true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let summary: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(summary["result"]["failures"][0].get("message").is_none());
    assert!(!summary.to_string().contains("second detail"));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-030"))]
fn expanded_stdout_follows_final_metrics() {
    let (root, cache) = fixture(true);
    let mut backend = detail_backend();
    backend.names.truncate(1);
    backend.scripted_events.lock().unwrap().push(
        crate::check_command::progress::DerivationEvent::BuildFailed {
            drv: "/nix/store/check.drv".into(),
        },
    );
    let mut args = request();
    args.selectors = vec!["nix:*".into()];
    args.failure_details = Some(true);
    let (_, stdout, _) = crate::check_command::test_support::invoke_with_terminal(
        args,
        &root,
        &cache,
        &backend,
        false,
        InterruptFlag::new(),
        bloomery_cli_output::TerminalFacts {
            stderr_is_terminal: true,
            columns: Some("200".into()),
            ..Default::default()
        },
    );
    let (run, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    let id = run.id;
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        format!(
            "✗ failed · 1 passed · 1 failed · 1 failure record
partial selection: nix:* · systems x86_64-linux
notice: Running evidence not evaluated for partial selection
f1 nix:x86_64-linux:alpha BuildFailed
details: `bloomery check details f1 --run {id}`
built 0 · cached 0 · pending 1 · total 1

--- f1 · nix:x86_64-linux:alpha ---
run {id} · f1 · failed BuildFailed · records 1–4 of 4
check: nix:x86_64-linux:alpha
build failed
Nix derivation log: /nix/store/check.drv
first detail
second detail
third detail
Nix derivation log unavailable: no fake log configured for /nix/store/check.drv. Logs may be disabled, on a remote builder or in another store. The derivation may not have been built in this run (substituted, or a dependency failed).
"
        )
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-040"))]
fn expanded_panic_keeps_all_three_hundred_lines() {
    let (root, cache) = fixture(true);
    let mut backend = detail_backend();
    let mut panic = String::from(
        "thread 'tests::example' panicked at src/lib.rs:42:5:\nassertion failed: result.is_ok()\nstack backtrace:\n",
    );
    for frame in 0..297 {
        panic.push_str(&format!(
            "  {frame:3}: example::tests::example::frame at src/lib.rs:42:5\n"
        ));
    }
    backend.log_contents = Some(panic.as_bytes().to_vec());
    let mut args = request();
    args.failure_details = Some(true);
    let (_, stdout, _) = invoke(args, &root, &cache, &backend, false);
    assert!(String::from_utf8(stdout).unwrap().contains(&panic));
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-036"))]
fn forced_color_reaches_expanded_log_lines() {
    let (root, cache) = fixture(true);
    let mut backend = detail_backend();
    backend.log_contents = Some(b"FAIL example\n".to_vec());
    let mut args = request();
    args.failure_details = Some(true);
    let mut stdout = Vec::new();
    run_at_with(
        args,
        CheckContext {
            analysis_runtime: None,
            root: &root,
            backend: &backend,
            json_mode: false,
            color: bloomery_cli_output::ColorMode::Always,
            no_write: false,
            interrupt: InterruptFlag::new(),
            cache_base: Some(&cache),
            terminal: Default::default(),
        },
        &mut stdout,
        &mut Vec::new(),
    );
    let text = String::from_utf8(stdout).unwrap();
    assert!(
        text.lines()
            .any(|line| line.contains("FAIL example") && line.contains('\x1b')),
        "{text}"
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-037"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-038"))]
fn unavailable_log_explains_error_and_interrupt_stops_expansion() {
    let (root, cache) = fixture(true);
    let backend = detail_backend();
    invoke(request(), &root, &cache, &backend, false);
    let (run, directory) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    let context = bloomery_check_output::context::HealthContext {
        root: &root,
        backend: &backend as &dyn crate::check_command::catalog::NixBackend,
        json_mode: false,
        color: bloomery_cli_output::ColorMode::Never,
        cache_base: Some(&cache),
        interrupt: InterruptFlag::new(),
    };
    let limits = crate::check_command::retrieval::DetailLimits {
        failures: 2,
        lines: 400,
        bytes: 65536,
    };
    let mut stdout = Vec::new();
    limits
        .write(
            &run,
            &directory.join("\x1b[31mmissing"),
            &context,
            &mut stdout,
        )
        .unwrap();
    let text = String::from_utf8(stdout).unwrap();
    assert!(
        text.contains("Details unavailable: retained detail log is unavailable:"),
        "{text}"
    );
    assert!(!text.contains('\x1b'));
    assert!(text.contains("--- f2"));
    context.interrupt.interrupt();
    let mut stdout = Vec::new();
    limits
        .write(&run, &directory, &context, &mut stdout)
        .unwrap();
    assert!(stdout.is_empty());
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-067"))]
fn scheduled_duration_scan_failure_survives_until_review() {
    let (root, _) = fixture(true);
    let manifest = root.join("Cargo.toml");
    fs::write(&manifest, "invalid manifest").unwrap();
    let raw = toml::from_str("checks.testDuration.enable = true").unwrap();
    let policy = bloomery_model::slow_tests::DurationPolicy::from_raw(Some(&raw)).unwrap();
    let inventory = bloomery_check_health::DurationInventory::default();
    let failure = inventory.load(&root, &policy).err().unwrap();
    fs::remove_file(manifest).unwrap();
    assert_eq!(inventory.load(&root, &policy).err(), Some(failure));
    assert!(
        bloomery_check_health::DurationInventory::default()
            .load(&root, &policy)
            .is_ok()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-025"))]
fn ordinary_build_runs_during_cutoff_lookup() {
    let (root, cache) = fixture(true);
    let (tx, rx) = std::sync::mpsc::channel();
    let backend = FakeNix {
        names: vec!["ordinary".into(), "runtime".into()],
        unique_derivations: true,
        cutoff_waits_for_build: Some(rx.into()),
        notify_build: Some(tx),
        ..cutoff_backend()
    };
    assert_eq!(
        invoke(request(), &root, &cache, &backend, true).0,
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 2);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-068"))]
fn scheduled_duration_scan_reuses_metadata_and_rust_syntax() {
    let (root, _) = fixture(true);
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    let source = root.join("src/lib.rs");
    fs::write(&source, "mod nested { #[test] fn first() {} }").unwrap();
    let policy = bloomery_model::slow_tests::SlowTests::from_raw(None);
    let scan = bloomery_check::slow_tests::check(&root, &policy, &[], Default::default()).unwrap();
    fs::write(&manifest, "broken manifest").unwrap();
    fs::write(&source, "broken syntax {").unwrap();
    let raw = toml::from_str("checks.testDuration.enable = true").unwrap();
    let duration = bloomery_model::slow_tests::DurationPolicy::from_raw(Some(&raw)).unwrap();
    let inventory = bloomery_check_health::DurationInventory::default();
    inventory.prepare(Ok(scan), &duration);
    let index = inventory.load(&root, &duration).unwrap();
    assert!(index.get("demo", "demo", "nested::first", false).is_some());
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-021"))]
fn planned_without_tests_passes_and_is_counted() {
    let (root, cache) = fixture(true);
    let group = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let text = fs::read_to_string(&group).unwrap();
    fs::write(
        group,
        text.replace("manual = true", "manual = false\nplanned = true"),
    )
    .unwrap();
    let (status, _, _) = invoke(request(), &root, &cache, &FakeNix::default(), true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let (record, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    assert!(
        record
            .notices
            .iter()
            .any(|n| n.message == "Planned requirements (1) CLI-CHECK-CONTRACT-001")
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-022"))]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-027"))]
fn full_plan_reports_unused_evidence_without_extra_evaluation() {
    let (root, cache) = fixture(true);
    let file = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let group = fs::read_to_string(&file).unwrap();
    fs::write(file, group.replace("manual = true", "manual = false")).unwrap();
    fs::write(
        root.join("unused.nix"),
        "{ passthru.bloomery = [ \"CLI-CHECK-CONTRACT-001\" ]; }",
    )
    .unwrap();
    let backend = FakeNix {
        names: (0..1000).map(|n| format!("check-{n}")).collect(),
        ..FakeNix::default()
    };
    let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let (record, _) = RunStore::open(&root, Some(&cache))
        .unwrap()
        .latest()
        .unwrap();
    assert!(
        record
            .notices
            .iter()
            .any(|n| n.message.contains("CLI-CHECK-CONTRACT-001 not run")
                && n.message.contains("unused.nix:1"))
    );
    assert_eq!(
        backend
            .planned_attributes
            .lock()
            .unwrap()
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        [1000]
    );
    assert!(
        !record
            .notices
            .iter()
            .any(|n| n.code == "PlannedRequirements")
    );
    let mut args = request();
    args.operation = Some(CheckOperation::Evidence(FailureArgs {
        run: Some(record.id),
        ..Default::default()
    }));
    let (status, text, _) = invoke(args, &root, &cache, &backend, false);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&text).contains("CLI-CHECK-CONTRACT-001 not run"));
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    assert_eq!(backend.build_commands.load(Ordering::SeqCst), 1);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-023"))]
fn enforcement_uses_the_full_plan_and_accepts_evaluated_metadata() {
    let (root, cache) = fixture(true);
    let file = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let group = fs::read_to_string(&file).unwrap();
    fs::write(&file, group.replace("manual = true", "manual = false")).unwrap();
    let config = root.join(".bloomery/config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        settings.replace("enable = true", "enable = true\nnotRun = 'deny'"),
    )
    .unwrap();
    let id = "CLI-CHECK-CONTRACT-001";
    let unused = root.join("unused.nix");
    fs::write(&unused, format!("{{ passthru.bloomery = [ \"{id}\" ]; }}")).unwrap();
    let mut backend = FakeNix {
        names: vec!["proof".into()],
        ..Default::default()
    };
    let run = |args, backend: &FakeNix| {
        let (status, _, _) = invoke(args, &root, &cache, backend, true);
        let (record, _) = RunStore::open(&root, Some(&cache))
            .unwrap()
            .latest()
            .unwrap();
        (status, record)
    };
    let (status, full) = run(request(), &backend);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    assert_eq!(full.failures[0].code, "RequirementNotRun");
    let mut partial = request();
    partial.selectors = vec!["static:*".into()];
    let (status, part) = run(partial, &backend);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert!(
        part.notices
            .iter()
            .any(|n| n.code == "EvidenceNotEvaluated")
    );
    backend.evidence.insert("proof".into(), vec![id.into()]);
    fs::remove_file(unused).unwrap();
    assert_eq!(run(request(), &backend).0, std::process::ExitCode::SUCCESS);
    fs::write(
        file,
        group.replace("manual = true", "manual = false\nplanned = true"),
    )
    .unwrap();
    assert_eq!(
        run(request(), &backend).1.failures[0].code,
        "IllegalPlanReference"
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-023"))]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-026"))]
fn rust_evidence_needs_an_eligible_harness_and_an_active_crate() {
    let (root, cache) = fixture(true);
    let file = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let group = fs::read_to_string(&file).unwrap();
    fs::write(file, group.replace("manual = true", "manual = false")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("packages/rust")).unwrap();
    for (guard, ignored) in [
        ("miri", false),
        ("windows", false),
        ("unix", true),
        ("target_os = \"linux\"", true),
        ("feature = \"slow\"", false),
        ("all()", true),
        ("any()", false),
    ] {
        fs::write(root.join("packages/rust/a.rs"),format!("#[cfg_attr({guard},ignore)] #[cfg_attr(any(), bloomery(\"CLI-CHECK-CONTRACT-001\"))] #[test] fn proof() {{}}")).unwrap();
        for check in ["demo:test", "demo:doctest", "other:test"] {
            let backend = FakeNix {
                names: vec![check.into()],
                ..Default::default()
            };
            let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
            assert_eq!(status, std::process::ExitCode::SUCCESS);
            let (record, _) = RunStore::open(&root, Some(&cache))
                .unwrap()
                .latest()
                .unwrap();
            let notice = record
                .notices
                .iter()
                .find(|n| n.code == "RequirementNotRun");
            assert_eq!(
                notice.is_some(),
                ignored || check == "other:test",
                "{ignored} {check}"
            );
            if guard.starts_with("feature") && check != "other:test" {
                assert!(
                    record
                        .notices
                        .iter()
                        .any(|n| n.code == "EvidenceUncertain"
                            && n.message.contains("may be ignored"))
                );
            }
            if ignored {
                assert!(notice.unwrap().message.contains("ignored"));
                assert!(notice.unwrap().message.contains("service check"));
            }
        }
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}
#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-024"))]
fn nested_rust_tests_require_the_matching_workspace_and_harness() {
    let (root, cache) = fixture(true);
    let file = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let group = fs::read_to_string(&file).unwrap();
    fs::write(file, group.replace("manual = true", "manual = false")).unwrap();
    let config = root.join(".bloomery/config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    let child = root.join("packages/rust/child");
    fs::create_dir_all(&child).unwrap();
    fs::write(
        child.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(
        child.join("lib.rs"),
        r#"#[cfg_attr(any(), bloomery("CLI-CHECK-CONTRACT-001"))] #[test] fn proof() {}"#,
    )
    .unwrap();
    for (mode, name, nested, covered) in [
        ("individual", "child:demo:test", vec![], true),
        (
            "aggregate",
            "child:checks",
            vec!["demo:test".to_owned()],
            true,
        ),
        (
            "aggregate",
            "child:checks",
            vec!["other:test".to_owned()],
            false,
        ),
        ("individual", "demo:test", vec![], false),
    ] {
        fs::write(
            &config,
            format!("{settings}\n[flakes.child]\npath='packages/rust/child'\nchecks='{mode}'\n"),
        )
        .unwrap();
        let backend = FakeNix {
            names: vec![name.into()],
            nested_tests: [(name.into(), nested)].into(),
            ..Default::default()
        };
        let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::SUCCESS);
        let (record, _) = RunStore::open(&root, Some(&cache))
            .unwrap()
            .latest()
            .unwrap();
        assert_eq!(
            !record.notices.iter().any(|n| n.code == "RequirementNotRun"),
            covered
        );
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-028"))]
fn only_the_declaring_child_can_supply_child_only_ids() {
    let (root, cache) = fixture(true);
    let (child, _) = fixture(true);
    let group = child.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let text = fs::read_to_string(&group).unwrap();
    let id = "CLI-CHECK-CONTRACT-002";
    fs::write(
        group,
        text.replace("manual = true", "manual = false")
            .replace("CLI-CHECK-CONTRACT-001", id),
    )
    .unwrap();
    fs::rename(child, root.join("child")).unwrap();
    let config = root.join(".bloomery/config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{settings}\n[flakes.child]\npath='child'\nchecks='aggregate'\n"),
    )
    .unwrap();
    for (name, expected) in [
        ("child:checks", std::process::ExitCode::SUCCESS),
        ("other:checks", std::process::ExitCode::FAILURE),
    ] {
        let backend = FakeNix {
            names: vec![name.into()],
            evidence: [(name.into(), vec![id.into()])].into(),
            ..Default::default()
        };
        let (status, out, _) = invoke(request(), &root, &cache, &backend, true);
        assert_eq!(status, expected, "{}", String::from_utf8_lossy(&out));
        if status == std::process::ExitCode::FAILURE {
            assert!(String::from_utf8_lossy(&out).contains("OrphanTestReference"));
        }
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

// `demo` has ignored tests only; `plain` has none.
fn ignored_test_fixture() -> (std::path::PathBuf, std::path::PathBuf) {
    let (root, cache) = fixture(true);
    let file = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let group = fs::read_to_string(&file).unwrap();
    fs::write(file, group.replace("manual = true", "manual = false")).unwrap();
    let config = root.join(".bloomery/config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    let deny = settings.replace("enable = true", "enable = true\nnotRun = 'deny'");
    fs::write(config, deny).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=['packages/rust/demo','packages/rust/plain']\n",
    )
    .unwrap();
    for (name, source) in [
        (
            "demo",
            r#"#[test] #[ignore] #[cfg_attr(any(), bloomery("CLI-CHECK-CONTRACT-001"))] fn proof() {}"#,
        ),
        ("plain", "#[test] fn unit() {}"),
    ] {
        let dir = root.join("packages/rust").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\n"),
        )
        .unwrap();
        fs::write(dir.join("lib.rs"), source).unwrap();
    }
    (root, cache)
}

fn run_declaring(
    (root, cache): &(std::path::PathBuf, std::path::PathBuf),
    mut backend: FakeNix,
    declared: Option<&str>,
) -> (std::process::ExitCode, Vec<String>, String) {
    if let Some(name) = declared {
        backend
            .runs_ignored
            .insert("service".into(), vec![("".into(), name.into())]);
    }
    let (status, _, _) = invoke(request(), root, cache, &backend, true);
    let (record, _) = RunStore::open(root, Some(cache)).unwrap().latest().unwrap();
    let codes = record.failures.iter().map(|f| f.code.clone()).collect();
    (status, codes, format!("{:?}", record.notices))
}

fn service() -> FakeNix {
    FakeNix {
        names: vec!["demo:test".into(), "service".into()],
        unique_derivations: true,
        ..FakeNix::default()
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-029"))]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-032"))]
fn ignored_tests_count_only_while_their_declaring_check_is_in_the_run() {
    let paths = ignored_test_fixture();
    let success = std::process::ExitCode::SUCCESS;
    let (status, codes, notices) = run_declaring(&paths, service(), None);
    assert_ne!(status, success);
    assert_eq!(codes, ["RequirementNotRun"]);
    assert!(notices.contains("bloomeryRunsIgnored"), "{notices}");
    let (status, codes, notices) = run_declaring(&paths, service(), Some("demo"));
    assert_eq!((status, codes.len()), (success, 0), "{notices}");
    assert!(!notices.contains("not run"));
    // Not in the evaluated plan.
    let absent = FakeNix {
        names: vec!["demo:test".into()],
        ..FakeNix::default()
    };
    let (status, codes, _) = run_declaring(&paths, absent, Some("demo"));
    assert_ne!(status, success);
    assert_eq!(codes, ["RequirementNotRun"]);
    let mut unevaluated = service();
    unevaluated.plan_eval_failures = vec!["service".into()];
    let (status, codes, notices) = run_declaring(&paths, unevaluated, Some("demo"));
    assert_ne!(status, success);
    assert!(codes.contains(&"RequirementNotRun".to_owned()), "{codes:?}");
    assert!(notices.contains("not run"));
    let mut failed = service();
    failed.failing_attributes = vec!["service".into()];
    let (status, codes, _) = run_declaring(&paths, failed, Some("demo"));
    assert_ne!(status, success);
    assert_eq!(codes.len(), 1, "{codes:?}");
    fs::remove_dir_all(paths.0).unwrap();
    fs::remove_dir_all(paths.1).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-030"))]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-031"))]
fn a_declaration_naming_the_wrong_crate_fails_the_run() {
    let paths = ignored_test_fixture();
    for (declared, expected) in [
        ("demmo", "UnknownIgnoredTestCrate"),
        ("plain", "NoIgnoredTests"),
    ] {
        let (status, codes, _) = run_declaring(&paths, service(), Some(declared));
        assert_ne!(status, std::process::ExitCode::SUCCESS);
        assert!(codes.contains(&expected.to_owned()), "{codes:?}");
    }
    fs::remove_dir_all(paths.0).unwrap();
    fs::remove_dir_all(paths.1).unwrap();
}

// The root, child `a` and a's child `b` each have a crate `demo`. Only the
// ignored test of `owner` carries the ID.
fn nested_fixture(owner: &str, child_path: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let (root, cache) = ignored_test_fixture();
    let proof = root.join("packages/rust/demo/lib.rs");
    let traced = fs::read_to_string(&proof).unwrap();
    let untraced = "#[test] #[ignore] fn proof() {}";
    let config = root.join(".bloomery/config.toml");
    let mut settings = fs::read_to_string(&config).unwrap();
    settings.push_str(&format!(
        "\n[flakes.a]\npath='{child_path}'\nchecks='individual'\n"
    ));
    fs::write(config, settings).unwrap();
    for (flake, dir) in [("a", "kid"), ("a:b", "kid/kid")] {
        let package = root.join(dir).join("packages/rust/demo");
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(root.join(dir).join(".bloomery")).unwrap();
        fs::write(
            root.join(dir).join(".bloomery/config.toml"),
            if flake == "a" {
                "version = 4\n[flakes.b]\npath='kid'\nchecks='individual'\n"
            } else {
                "version = 4\n"
            },
        )
        .unwrap();
        fs::write(
            root.join(dir).join("Cargo.toml"),
            "[workspace]\nmembers=['packages/rust/demo']\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname='demo'\nversion='0.1.0'\n",
        )
        .unwrap();
        let source = if flake == owner {
            traced.as_str()
        } else {
            untraced
        };
        fs::write(package.join("lib.rs"), source).unwrap();
    }
    if !owner.is_empty() {
        fs::write(proof, untraced).unwrap();
    }
    let config = root.join(".bloomery/config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    let scanned = "\n[scanners.rust]\npaths=['packages/rust/**/*.rs','kid/**/*.rs']\n";
    fs::write(config, settings + scanned).unwrap();
    (root, cache)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-028"))]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-029"))]
fn a_declaration_credits_the_declaring_flake_only() {
    for (owner, child_path, declaring, proven) in [
        ("a", "kid", "a:b", false),
        ("a", "kid", "a", true),
        ("a:b", "kid", "a:b", true),
        ("a:b", "kid", "a", false),
        ("", "./kid", "a", false),
        ("", "kid", "a", false),
        ("a", "./kid", "a", true),
        ("", "./kid", "", true),
    ] {
        let paths = nested_fixture(owner, child_path);
        let mut backend = service();
        backend
            .runs_ignored
            .insert("service".into(), vec![(declaring.into(), "demo".into())]);
        let (status, codes, notices) = run_declaring(&paths, backend, None);
        let expected: &[&str] = if proven { &[] } else { &["RequirementNotRun"] };
        assert_eq!(
            codes, expected,
            "{owner} {child_path} {declaring} {notices}"
        );
        assert_eq!(status == std::process::ExitCode::SUCCESS, proven);
        fs::remove_dir_all(paths.0).unwrap();
        fs::remove_dir_all(paths.1).unwrap();
    }
}

// A flake beside a root package's tests is no crate boundary.
#[test]
#[cfg_attr(any(), bloomery("CLI-SPEC-TRACE-028"))]
fn a_child_without_a_manifest_leaves_files_with_the_parent_crate() {
    for child in ["tests", "./tests"] {
        let (root, cache) = ignored_test_fixture();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='app'\nversion='0.1.0'\n",
        )
        .unwrap();
        fs::remove_dir_all(root.join("packages")).unwrap();
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(
            root.join("tests/it.rs"),
            r#"#[test] #[cfg_attr(any(), bloomery("CLI-CHECK-CONTRACT-001"))] fn proof() {}"#,
        )
        .unwrap();
        let config = root.join(".bloomery/config.toml");
        let mut settings = fs::read_to_string(&config).unwrap();
        settings.push_str(&format!(
            "\n[flakes.dev]\npath='{child}'\n[scanners.rust]\npaths=['tests/**/*.rs']\n"
        ));
        fs::write(config, settings).unwrap();
        let backend = FakeNix {
            names: vec!["app:test".into()],
            ..FakeNix::default()
        };
        let paths = (root, cache);
        let (status, codes, notices) = run_declaring(&paths, backend, None);
        assert_eq!(status, std::process::ExitCode::SUCCESS, "{child} {codes:?}");
        assert!(!notices.contains("RequirementNotRun"), "{notices}");
        fs::remove_dir_all(paths.0).unwrap();
        fs::remove_dir_all(paths.1).unwrap();
    }
}
