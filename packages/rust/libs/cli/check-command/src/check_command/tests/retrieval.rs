use crate::check_command::catalog::NixTaskResult;
use crate::check_command::command::{CheckOperation, DetailsArgs, FailureArgs, ListArgs};
use crate::check_command::test_support::{FakeNix, fixture, invoke, request};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-BREADTH-006"))]
fn test_breadth_failures_retain_all_requirement_declarations() {
    let (root, cache) = fixture(true);
    let path = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let mut source = fs::read_to_string(&path)
        .unwrap()
        .replace("manual = true", "manual = false");
    source.push_str("\n[[requirements]]\nid = 'CLI-CHECK-CONTRACT-002'\ntitle = 'Second behavior'\nmanual = false\nears = {type = 'ubiquitous', system = 'fixture', action = 'exercise second behavior'}\n");
    fs::write(path, source).unwrap();
    let config = root.join(".bloomery/config.toml");
    fs::write(
        &config,
        fs::read_to_string(&config).unwrap().replace(
            "[checks.specifications]",
            "[checks.specifications]\nmaxRequirementsPerTest = 1",
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("packages/rust")).unwrap();
    fs::write(root.join("packages/rust/a.rs"), "#[cfg_attr(any(), bloomery(\"CLI-CHECK-CONTRACT-001\"), bloomery(\"CLI-CHECK-CONTRACT-002\"))]\n#[test] fn broad() {}\n").unwrap();
    let backend = FakeNix::default();
    let (status, summary, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let summary: Value = serde_json::from_slice(&summary).unwrap();
    assert_eq!(
        summary["result"]["failures"][0]["code"],
        "TooManyRequirementsForTest"
    );
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: summary["result"]["failures"][0]["id"]
            .as_str()
            .unwrap()
            .into(),
        run: Some(summary["result"]["run"].as_str().unwrap().into()),
        offset: None,
        limit: 40,
    }));
    let (status, details, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let details: Value = serde_json::from_slice(&details).unwrap();
    assert_eq!(details["result"]["location"]["path"], "packages/rust/a.rs");
    assert_eq!(
        details["result"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|record| record
                .as_str()
                .is_some_and(|text| text.contains("declared at")))
            .count(),
        2
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-GRANULARITY-013"))]
fn granularity_failures_retain_every_contributing_site_for_details() {
    let (root, cache) = fixture(true);
    let path = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let requirement = fs::read_to_string(&path)
        .unwrap()
        .replace("manual = true", "manual = false");
    fs::write(path, requirement).unwrap();
    fs::create_dir_all(root.join("packages/rust")).unwrap();
    let source = (0..6).map(|index| format!("#[cfg_attr(any(), bloomery(\"CLI-CHECK-CONTRACT-001\"))]\n#[test] fn case{index}() {{}}\n")).collect::<String>();
    fs::write(root.join("packages/rust/a.rs"), source).unwrap();
    let backend = FakeNix::default();
    let (status, summary, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let summary: Value = serde_json::from_slice(&summary).unwrap();
    assert_eq!(
        summary["result"]["failures"][0]["code"],
        "TooManyTestsForRequirement"
    );
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: summary["result"]["failures"][0]["id"]
            .as_str()
            .unwrap()
            .into(),
        run: Some(summary["result"]["run"].as_str().unwrap().into()),
        offset: None,
        limit: 40,
    }));
    let (status, details, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let details: Value = serde_json::from_slice(&details).unwrap();
    let records = details["result"]["records"].as_array().unwrap();
    assert_eq!(
        records
            .iter()
            .filter(|record| record
                .as_str()
                .is_some_and(|text| text.contains("rust packages/rust/a.rs:")))
            .count(),
        6
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-021"))]
fn oversized_catalog_ids_return_an_error_instead_of_a_stalled_page() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["x".repeat(9000)],
        ..FakeNix::default()
    };
    for json_mode in [true, false] {
        let mut args = request();
        args.operation = Some(CheckOperation::List(ListArgs {
            selectors: vec!["nix:*".to_owned()],
            systems: Vec::new(),
            offset: 0,
            limit: 20,
        }));
        let (status, output, errors) = invoke(args, &root, &cache, &backend, json_mode);
        assert_eq!(status, std::process::ExitCode::from(2));
        assert!(output.len() + errors.len() <= 8192);
        if json_mode {
            let page: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(page["error"]["code"], "OperationalError");
        } else {
            assert!(String::from_utf8_lossy(&errors).contains("cannot fit a bounded page"));
        }
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-027"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-028"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-008"))]
fn concurrent_alias_retrieval_freezes_one_shared_derivation_log_snapshot() {
    let (root, cache) = fixture(true);
    let store_path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-failed-check.drv";
    let backend = FakeNix {
        names: vec!["alias-a".to_owned(), "alias-b".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "NixCheckFailed".to_owned(),
            message: "failed".to_owned(),
        }),
        log_contents: Some(format!("For full logs, run: nix log {store_path}\n").into_bytes()),
        nix_logs: Mutex::new(BTreeMap::from([(
            store_path.to_owned(),
            Ok((0..80)
                .map(|i| format!("derivation line {i}\n"))
                .collect::<String>()
                .into_bytes()),
        )])),
        ..FakeNix::default()
    };
    let (_, summary, _) = invoke(request(), &root, &cache, &backend, true);
    let summary: Value = serde_json::from_slice(&summary).unwrap();
    let run = summary["result"]["run"].as_str().unwrap().to_owned();
    let (_, directory) = crate::check_command::store::RunStore::open(&root, Some(&cache))
        .unwrap()
        .load(&run)
        .unwrap();
    let manifest = fs::read(directory.join("manifest.toml")).unwrap();
    let details = |failure: &str| {
        let mut args = request();
        args.operation = Some(CheckOperation::Details(DetailsArgs {
            failure: failure.to_owned(),
            run: Some(run.clone()),
            offset: Some(30),
            limit: 5,
        }));
        let (status, output, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::SUCCESS);
        serde_json::from_slice::<Value>(&output).unwrap()
    };
    let pages = std::thread::scope(|scope| {
        let a = scope.spawn(|| details("f1"));
        let b = scope.spawn(|| details("f2"));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(backend.nix_log_requests.load(Ordering::SeqCst), 1);
    assert_eq!(pages.0["result"]["records"], pages.1["result"]["records"]);
    assert_eq!(pages.0["result"]["total"], 81);
    assert_eq!(pages.0["result"]["derivation"], store_path);
    backend
        .nix_logs
        .lock()
        .unwrap()
        .insert(store_path.to_owned(), Err("log disappeared".to_owned()));
    assert_eq!(details("f1"), pages.0);
    assert_eq!(backend.nix_log_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(directory.join("manifest.toml")).unwrap(), manifest);
    assert_eq!(
        fs::read_dir(directory.join("derivation-logs"))
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "toml"))
            .count(),
        1
    );
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-011"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-012"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-018"))]
fn diagnostics_keep_full_messages_and_default_details_start_at_the_failure() {
    let (root, cache) = fixture(true);
    let requirement = root.join(".bloomery/specs/CLI/CHECK/requirements/CONTRACT.toml");
    let contents = fs::read_to_string(&requirement).expect("fixture requirement");
    fs::write(
        &requirement,
        contents.replace("manual = true", "manual = false"),
    )
    .expect("make requirement automated");
    let backend = FakeNix::default();
    let (status, summary, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let summary: Value = serde_json::from_slice(&summary).expect("summary");
    let run = summary["result"]["run"]
        .as_str()
        .expect("run ID")
        .to_owned();
    let failure = summary["result"]["failures"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure,
        run: Some(run),
        offset: None,
        limit: 40,
    }));
    let (status, output, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let details: Value = serde_json::from_slice(&output).expect("structured details");
    assert_eq!(details["result"]["offset"], 0);
    assert_eq!(details["result"]["code"], "MissingAutomatedTest");
    assert!(
        details["result"]["location"]["path"]
            .as_str()
            .unwrap()
            .contains("requirements/CONTRACT.toml")
    );
    let displayed = details["result"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(displayed.contains("MissingAutomatedTest"));
    assert!(displayed.contains("Owner:"));
    let store =
        crate::check_command::store::RunStore::open(&root, Some(&cache)).expect("retained store");
    let retained = store.latest().expect("retained run").0;
    assert!(!retained.failures[0].message.is_empty());
    assert!(!retained.failures[0].notes.is_empty());
    assert!(retained.failures[0].location.is_some());
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-008"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-007"))]
fn listing_discovers_and_filters_ids_without_executing_builds() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["first".to_owned(), "second".to_owned()],
        ..FakeNix::default()
    };
    let mut args = request();
    args.operation = Some(CheckOperation::List(ListArgs {
        selectors: vec!["nix:*:first".to_owned()],
        systems: Vec::new(),
        offset: 0,
        limit: 20,
    }));
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let result: Value = serde_json::from_slice(&stdout).expect("list JSON");
    assert_eq!(result["result"]["checks"].as_array().unwrap().len(), 1);
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), 0);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), 0);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-014"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-017"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-010"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-007"))]
fn retrieval_pages_failures_and_details_without_reexecuting_work() {
    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["broken".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "BuildFailed".to_owned(),
            message: "build failed; see retained log".to_owned(),
        }),
        ..FakeNix::default()
    };
    let (status, _, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let evaluations = backend.evaluations.load(Ordering::SeqCst);
    let builds = backend.realizations.load(Ordering::SeqCst);

    let mut args = request();
    args.operation = Some(CheckOperation::Failures(FailureArgs {
        run: None,
        offset: 0,
        limit: 20,
    }));
    let (status, failures, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let failures: Value = serde_json::from_slice(&failures).expect("failure page");
    let id = failures["result"]["failures"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: id,
        run: None,
        offset: None,
        limit: 40,
    }));
    let (status, details, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let details: Value = serde_json::from_slice(&details).expect("details page");
    assert_eq!(details["result"]["code"], "BuildFailed");
    assert!(
        details["result"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| {
                line.as_str()
                    .is_some_and(|line| line.contains("build log output"))
            })
    );
    assert_eq!(backend.evaluations.load(Ordering::SeqCst), evaluations);
    assert_eq!(backend.realizations.load(Ordering::SeqCst), builds);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

fn missing_activity_log(drv: &str) -> Vec<u8> {
    let msg = format!("For full logs, run: nix log {drv}\noriginal build output");
    let record = serde_json::json!({"action": "msg", "msg": msg});
    format!(
        r#"@nix {{"action":"start","type":105,"id":1,"fields":["/nix/store/other.drv"]}}
@nix {{"action":"result","type":101,"id":1,"fields":["unrelated"]}}
@nix {record}
"#
    )
    .into_bytes()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-044"))]
fn ci_plan_failure_omits_the_batch_stream_without_progress() {
    use crate::check_command::interrupt::InterruptFlag;
    use crate::check_command::test_support::invoke_with_terminal;

    let (root, cache) = fixture(true);
    let backend = FakeNix {
        names: vec!["broken".into(), "other".into()],
        plan_eval_failures: vec!["broken".into()],
        log_contents: Some(missing_activity_log("/nix/store/other.drv")),
        ..FakeNix::default()
    };
    let (status, stdout, stderr) = invoke_with_terminal(
        request(),
        &root,
        &cache,
        &backend,
        false,
        InterruptFlag::new(),
        bloomery_cli_output::TerminalFacts {
            ci: Some("true".into()),
            progress_interval: Some("0".into()),
            ..Default::default()
        },
    );
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let text = String::from_utf8(stdout).unwrap();
    assert!(text.contains("--- f1 · "));
    assert!(text.contains("attribute evaluation failed for broken"));
    assert!(!text.contains("@nix"));
    assert!(!text.contains("original build output"));
    assert!(!String::from_utf8_lossy(&stderr).contains("@nix"));
    assert!(!String::from_utf8_lossy(&stderr).contains("progress:"));
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: "f1".into(),
        run: None,
        offset: None,
        limit: 40,
    }));
    let (status, page, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let page = String::from_utf8(page).unwrap();
    assert!(page.contains("attribute evaluation failed for broken"));
    assert!(!page.contains("@nix"));
    assert!(!page.contains("original build output"));
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-025"))]
fn detail_retrieval_loads_a_retained_nix_log_on_demand() {
    let (root, cache) = fixture(true);
    let store_path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-failed-check.drv";
    let backend = FakeNix {
        names: vec!["broken".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "NixCheckFailed".to_owned(),
            message: "build failed".to_owned(),
        }),
        log_contents: Some(missing_activity_log(store_path)),
        nix_logs: Mutex::new(BTreeMap::from([(
            store_path.to_owned(),
            Ok(b"full derivation log: missing requirement\n".to_vec()),
        )])),
        ..FakeNix::default()
    };
    let (status, summary, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    assert_eq!(backend.nix_log_requests.load(Ordering::SeqCst), 0);
    let summary: Value = serde_json::from_slice(&summary).expect("check summary");
    let run = summary["result"]["run"]
        .as_str()
        .expect("run ID")
        .to_owned();
    let failure = summary["result"]["failures"][0]["id"]
        .as_str()
        .expect("failure ID")
        .to_owned();

    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure,
        run: Some(run),
        offset: Some(0),
        limit: 40,
    }));
    let (status, details, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    assert_eq!(backend.nix_log_requests.load(Ordering::SeqCst), 1);
    let details: Value = serde_json::from_slice(&details).expect("details page");
    let records = details["result"]["records"]
        .as_array()
        .expect("detail records")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(records.contains("full derivation log: missing requirement"));
    assert!(!records.contains("@nix"));
    assert!(!records.contains("unrelated"));
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-026"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-043"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-027"))]
fn an_unavailable_nix_log_preserves_captured_failure_details() {
    let (root, cache) = fixture(true);
    let store_path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-failed-check.drv";
    let backend = FakeNix {
        names: vec!["broken".to_owned()],
        realization_result: Some(NixTaskResult::Failed {
            code: "NixCheckFailed".to_owned(),
            message: "build failed".to_owned(),
        }),
        log_contents: Some(missing_activity_log(store_path)),
        nix_logs: Mutex::new(BTreeMap::from([(
            store_path.to_owned(),
            Err("store log is unavailable".to_owned()),
        )])),
        ..FakeNix::default()
    };
    let (status, summary, _) = invoke(request(), &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let summary: Value = serde_json::from_slice(&summary).expect("check summary");
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: summary["result"]["failures"][0]["id"]
            .as_str()
            .expect("failure ID")
            .to_owned(),
        run: Some(
            summary["result"]["run"]
                .as_str()
                .expect("run ID")
                .to_owned(),
        ),
        offset: Some(0),
        limit: 40,
    }));
    let (status, details, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, std::process::ExitCode::SUCCESS);
    let details: Value = serde_json::from_slice(&details).expect("details page");
    let records = details["result"]["records"]
        .as_array()
        .expect("detail records")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(records.contains("original build output"));
    assert!(!records.contains("@nix"));
    assert!(!records.contains("unrelated"));
    assert!(records.contains("not have been built in this run"));
    assert!(records.contains("substituted, or a dependency failed"));
    assert!(records.contains("Nix derivation log unavailable: store log is unavailable"));
    backend
        .nix_logs
        .lock()
        .unwrap()
        .insert(store_path.to_owned(), Ok(b"newly available log\n".to_vec()));
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: summary["result"]["failures"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned(),
        run: Some(summary["result"]["run"].as_str().unwrap().to_owned()),
        offset: Some(0),
        limit: 40,
    }));
    let (_, repeated, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(serde_json::from_slice::<Value>(&repeated).unwrap(), details);
    assert_eq!(backend.nix_log_requests.load(Ordering::SeqCst), 1);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-015"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-016"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-020"))]
fn retrieval_rejects_missing_runs_and_preserves_only_safe_display_records() {
    let (root, cache) = fixture(true);
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: "f1".to_owned(),
        run: Some("missing".to_owned()),
        offset: Some(0),
        limit: 40,
    }));
    let (status, stdout, _) = invoke(args, &root, &cache, &FakeNix::default(), true);
    assert_eq!(status, std::process::ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).expect("retrieval error");
    assert_eq!(error["error"]["code"], "RetrievalError");
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(cache);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-041"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-045"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-042"))]
fn expanded_and_retrieved_details_isolate_concurrent_builders() {
    let (root, cache) = fixture(true);
    let log = br#"@nix {"action":"start","type":105,"id":7,"fields":["/nix/store/alpha.drv"]}
@nix {"action":"start","type":105,"id":8,"fields":["/nix/store/beta.drv"]}
@nix {"action":"start","type":105,"id":9,"fields":["/nix/store/other.drv"]}
@nix {"action":"result","type":101,"id":7,"fields":["first line"]}
@nix {"action":"result","type":101,"id":9,"fields":["unrelated"]}
@nix {"action":"result","type":110,"id":8,"fields":["unrelated status"]}
@nix {"action":"start","id":10,"parent":7,"type":10113}
@nix {"action":"start","id":11,"parent":10,"type":0}
@nix {"action":"result","type":101,"id":11,"fields":["nested line"]}
@nix {"action":"stop","id":11}
@nix {"action":"result","type":101,"id":11,"fields":["unrelated late child"]}
@nix {"action":"stop","id":10}
@nix {"action":"result","type":101,"id":7,"fields":["second line"]}
@nix {"action":"stop","id":7}
@nix {"action":"result","type":101,"id":7,"fields":["unrelated late line"]}
@nix {"action":"result","type":101,"id":9,"fields":["unrelated tail"]}
"#;
    let backend = FakeNix {
        names: vec!["alpha".into(), "beta".into()],
        unique_derivations: true,
        realization_result: Some(NixTaskResult::Failed {
            code: "NixCheckFailed".into(),
            message: "builder failed with exit code 1".into(),
        }),
        log_contents: Some(log.to_vec()),
        ..FakeNix::default()
    };
    let mut args = request();
    args.failure_details = Some(true);
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, false);
    assert_eq!(status, std::process::ExitCode::FAILURE);
    let text = String::from_utf8(stdout).unwrap();
    let silent = "the builder produced no output before failing";
    assert!(text.contains(
        "Nix derivation log: /nix/store/alpha.drv\nfirst line\nnested line\nsecond line"
    ));
    assert!(text.contains(&format!(
        "Nix derivation log: /nix/store/beta.drv\n{silent}"
    )));
    assert!(!text.contains("unrelated"));
    for (failure, expected) in [
        ("f1", vec!["first line", "nested line", "second line"]),
        ("f2", vec![silent]),
    ] {
        let mut args = request();
        args.operation = Some(CheckOperation::Details(DetailsArgs {
            failure: failure.into(),
            run: None,
            offset: None,
            limit: 40,
        }));
        let (status, bytes, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(status, std::process::ExitCode::SUCCESS);
        let details: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(details["result"]["records"], serde_json::json!(expected));
    }
    assert_eq!(backend.nix_log_requests.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}
