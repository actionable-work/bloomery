use crate::check_command::catalog::{
    CheckPlan, NIX_DISCOVER_EXPRESSION, NixBackend, NixCli, PlanRequest, SystemCatalog,
    plan_expression,
};
use crate::check_command::command::{CheckArgs, CheckOperation, DetailsArgs};
use crate::check_command::interrupt::{CancellationToken, InterruptFlag};
use crate::check_command::model::Outcome;
use crate::check_command::progress::ProgressSink;
use crate::check_command::store::RunStore;
use crate::check_command::test_support::subprocess::NixFixture;
use crate::check_command::test_support::{fixture, invoke, invoke_with_mode, request};
use bloomery_daemon::log::{Decision, DecisionEvent, Reason, Recording};
use bloomery_daemon::protocol::{EvalKind, LeaseKind, LeaseRequest};
use bloomery_daemon::{DaemonConfig, Listener, Shutdown, serve};
use bloomery_daemon_client::{Admission, ClientOptions, Leases};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const SHARED: &str = "/nix/store/shared.drv";
const OUTPUT: &str = "/nix/store/shared-out";

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn eval_args(system: &str, expression: String) -> Vec<String> {
    vec![
        "eval".into(),
        "--no-write-lock-file".into(),
        "--no-update-lock-file".into(),
        "--json".into(),
        format!(".#checks.{system}"),
        "--apply".into(),
        expression,
        "--show-trace".into(),
        "--option".into(),
        "allow-import-from-derivation".into(),
        "false".into(),
    ]
}

fn discovery_args(system: &str) -> Vec<String> {
    eval_args(system, NIX_DISCOVER_EXPRESSION.to_owned())
}

/// Restricted plan evaluation of the selected attribute names.
fn plan_args(system: &str, names: &[&str]) -> Vec<String> {
    let mut names = names
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    names.sort();
    eval_args(system, plan_expression(&names))
}

fn record_args(output: &str, system: &str) -> Vec<String> {
    vec![
        "derivation".into(),
        "show".into(),
        "--no-write-lock-file".into(),
        "--no-update-lock-file".into(),
        format!(".#{output}.{system}"),
        "--show-trace".into(),
        "--option".into(),
        "allow-import-from-derivation".into(),
        "false".into(),
    ]
}

/// A generic flake without Bloomery catalog records.
fn missing_record(script: &mut NixFixture, output: &str, system: &str) -> PathBuf {
    if output == "bloomeryCatalog" {
        missing_record(script, "bloomeryStrictCatalog", system);
    }
    let mut args = record_args(output, system);
    if output == "bloomeryCatalog" {
        args.insert(5, "--no-eval-cache".into());
    }
    let call = script.expect(&args, "");
    fs::write(call.join("status"), "1").unwrap();
    fs::write(
        call.join("stderr"),
        format!("error: flake 'path:/workspace' does not provide attribute '{output}.{system}'\n"),
    )
    .unwrap();
    call
}

/// A shown catalog record whose environment field holds `value` as JSON.
fn record(script: &mut NixFixture, output: &str, field: &str, system: &str, value: &Value) {
    let shown = json!({"derivations": {
        format!("/nix/store/{output}.drv"): {"env": {field: value.to_string()}},
    }});
    let mut args = record_args(output, system);
    if output == "bloomeryStrictPlan" {
        args.insert(5, "--no-eval-cache".into());
    }
    script.expect(&args, &shown.to_string());
}

fn host() -> String {
    NixCli::with_executable("/missing/nix")
        .host_system(Path::new("."))
        .expect("host system")
}

fn metadata(entries: &[(&str, &str, &[&str])]) -> Value {
    let mut derivations = serde_json::Map::new();
    for (drv, output, inputs) in entries {
        let dependencies = inputs
            .iter()
            .map(|input| ((*input).to_owned(), json!(["out"])))
            .collect::<serde_json::Map<_, _>>();
        derivations.insert(
            (*drv).to_owned(),
            json!({
                "outputs": {"out": {"path": output}}, "inputDrvs": dependencies,
            }),
        );
    }
    json!({"derivations": derivations})
}

fn plan_calls(script: &mut NixFixture, names: &[(&str, &str)], metadata: Value) {
    let plans = names
        .iter()
        .map(|(name, drv)| ((*name).to_owned(), json!({"success": true, "drvPath": drv})))
        .collect::<serde_json::Map<_, _>>();
    let selected = names.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    script.expect(
        &plan_args("x86_64-linux", &selected),
        &json!({"legacy": false, "plan": plans}).to_string(),
    );
    let mut args = strings(&["derivation", "show"]);
    let mut names = names.to_vec();
    names.sort_by_key(|(name, _)| *name);
    args.extend(names.iter().map(|(_, drv)| (*drv).to_owned()));
    script.expect(&args, &metadata.to_string());
}

pub(crate) fn discover_calls(script: &mut NixFixture, system: &str, names: &[&str]) {
    missing_record(script, "bloomeryCatalog", system);
    let mut names = names.to_vec();
    names.sort();
    script.expect(&discovery_args(system), &json!(names).to_string());
}

fn formatter(script: &mut NixFixture) -> PathBuf {
    script.expect(
        &strings(&["fmt", "--no-write-lock-file", "--no-update-lock-file"]),
        "formatter stdout\n",
    )
}

fn build(script: &mut NixFixture, drvs: &[&str], fail_fast: bool) -> PathBuf {
    build_mode(script, drvs, fail_fast, false)
}

fn build_mode(script: &mut NixFixture, drvs: &[&str], fail_fast: bool, rebuild: bool) -> PathBuf {
    // Without a daemon grant no --max-jobs is passed: nix.conf applies.
    let args = build_args(drvs, fail_fast, rebuild, None);
    script.expect(&args, "")
}

/// The argv of one batched build, passing a granted `jobs` as `--max-jobs`.
pub(crate) fn build_args(
    drvs: &[&str],
    fail_fast: bool,
    rebuild: bool,
    jobs: Option<&str>,
) -> Vec<String> {
    let mut args = strings(&[
        "build",
        "--no-link",
        "--no-write-lock-file",
        "--no-update-lock-file",
    ]);
    if let Some(jobs) = jobs {
        let cores = super::super::catalog::parallelism_args(jobs.parse().unwrap(), 0)[3]
            .to_string_lossy()
            .into_owned();
        args.extend(strings(&[
            "--max-jobs",
            jobs,
            "--cores",
            &cores.to_string(),
        ]));
    }
    if !fail_fast {
        args.push("--keep-going".into());
    }
    args.extend(drvs.iter().map(|drv| format!("{drv}^*")));
    if rebuild {
        args.push("--rebuild".into());
    }
    args.extend(strings(&["--log-format", "internal-json"]));
    args
}

fn validity(script: &mut NixFixture, paths: &[(&str, bool)]) -> PathBuf {
    let mut args = strings(&["--check-validity", "--print-invalid"]);
    let mut missing = String::new();
    for (path, valid) in paths
        .iter()
        .copied()
        .collect::<std::collections::BTreeMap<_, _>>()
    {
        args.push(path.to_owned());
        if !valid {
            missing.push_str(path);
            missing.push('\n');
        }
    }
    script.expect(&args, &missing)
}

fn push_info(script: &mut NixFixture, paths: &[(&str, bool)]) -> PathBuf {
    let result = paths
        .iter()
        .map(|(path, valid)| {
            (
                (*path).to_owned(),
                if *valid { json!({}) } else { Value::Null },
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let call = script.expect(
        &strings(&["path-info", "--json", "--stdin", "--offline"]),
        &json!(result).to_string(),
    );
    fs::write(
        call.join("stdin"),
        format!(
            "{}\n",
            paths
                .iter()
                .map(|(path, _)| *path)
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();
    call
}

fn selected() -> CheckArgs {
    let mut args = request();
    args.systems = vec!["x86_64-linux".into()];
    args.selectors = vec!["nix:*".into()];
    args
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-036"))]
fn retained_tests_follow_shared_active_builds_and_warn_once() {
    use bloomery_cli_types::{TimingView, TimingsArgs};
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["a", "b"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("a", SHARED), ("b", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    let batch = build(&mut script, &[SHARED], false);
    let mut log = format!(
        "@nix {}\n",
        json!({"action":"start","type":105,"id":1,"fields":[SHARED]})
    );
    let rust = r#"@bloomery-test {"kind":"unit","binary":"lib","test":"rust","exec_time_ms":0.25,"status":"ok"}"#;
    for line in [
        rust,
        r#"@bloomery-test-binary {"kind":"integration","binary":"bin","wall_time_ms":30,"cpu_time_ms":4,"status":"timeout"}"#,
        r#"@bloomery-test {"kind":"playwright","file":"a.ts","title":"web","tags":["@a"],"duration_ms":3,"status":"passed"}"#,
        r#"@bloomery-test {"kind":"playwright-suite","duration_ms":20,"status":"failed"}"#,
        "@bloomery-test broken",
        "@bloomery-test {}",
        &format!("{rust}{}", " ".repeat(65536)),
    ] {
        log.push_str(&format!(
            "@nix {}\n",
            json!({"action":"result","type":101,"id":1,"fields":[line]})
        ));
    }
    log.push_str(&format!(
        "@nix {}\n@nix {}\n",
        json!({"action":"stop","id":1}),
        json!({"action":"result","type":101,"id":1,"fields":[rust]})
    ));
    fs::write(batch.join("stderr"), log).unwrap();
    validity(&mut script, &[(OUTPUT, true); 2]);
    let backend = script.backend();
    let (status, stdout, _) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    let record = latest(&root, &cache);
    assert_eq!(
        record
            .notices
            .iter()
            .filter(|notice| notice.code == "TestTimingsIncomplete")
            .count(),
        1
    );
    let retrieve = |view| {
        let mut args = request();
        args.operation = Some(CheckOperation::Timings(TimingsArgs {
            run: Some(record.id.clone()),
            view,
            limit: 20,
        }));
        let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(status, ExitCode::SUCCESS);
        serde_json::from_slice::<Value>(&stdout).unwrap()["result"]["timings"].clone()
    };
    let tests = retrieve(TimingView::Tests);
    assert_eq!(tests.as_array().unwrap().len(), 4);
    assert_eq!(tests[0]["tags"], json!(["@a"]));
    assert_eq!(tests[0]["check"], "nix:x86_64-linux:a");
    assert_eq!(tests[1]["check"], "nix:x86_64-linux:b");
    assert_eq!(tests[2]["duration_ms"], 0.25);
    let binaries = retrieve(TimingView::Binaries);
    assert_eq!(binaries.as_array().unwrap().len(), 4);
    assert_eq!(binaries[0]["status"], "timeout");
    assert_eq!(binaries[0]["cpu_time_ms"], 4);
    assert_eq!(binaries[2]["kind"], "playwright-suite");
    script.verify().unwrap();
}

fn latest(root: &Path, cache: &Path) -> crate::check_command::model::RunRecord {
    RunStore::open(root, Some(cache))
        .unwrap()
        .latest()
        .unwrap()
        .0
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-016"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-019"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-020"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-032"))]
fn production_adapter_preserves_names_and_builds_shared_derivations_once() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join("flake.lock"),
        r#"{"version":7,"nodes":{"root":{}},"root":"root"}"#,
    )
    .unwrap();
    let mut script = NixFixture::new(&root);
    let names = [
        "alias-a",
        "alias-b",
        "with spaces",
        "quote\"",
        "Unicode ☃",
        "line\nbreak",
        "tab\tname",
        "control-\u{1}",
        "percent-%0A-#",
    ];
    let mut sorted = names.to_vec();
    sorted.sort();
    discover_calls(&mut script, "x86_64-linux", &names);
    let backend = script.backend();
    assert_eq!(
        backend
            .catalog(
                &root,
                "x86_64-linux",
                CancellationToken::new(InterruptFlag::new()),
            )
            .unwrap(),
        SystemCatalog {
            attributes: sorted.iter().map(|name| (*name).to_owned()).collect(),
            recorded: None,
        }
    );
    discover_calls(&mut script, "x86_64-linux", &names);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &names.map(|name| (name, SHARED)),
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    let batch = build(&mut script, &[SHARED], false);
    fs::write(
        batch.join("stderr"),
        format!(
            "@nix {}\n@nix {}\n",
            json!({"action":"start","type":105,"id":1,"fields":[SHARED]}),
            json!({"action":"stop","id":1}),
        ),
    )
    .unwrap();
    // Output validation queries every selected alias in one request.
    validity(&mut script, &vec![(OUTPUT, true); names.len()]);
    let (status, stdout, stderr) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    let record = latest(&root, &cache);
    let timing = record
        .outcomes
        .iter()
        .find_map(|check| check.timing.as_ref())
        .unwrap();
    for name in names {
        assert!(
            record
                .outcomes
                .iter()
                .any(|outcome| outcome.id == format!("nix:x86_64-linux:{name}")
                    && outcome.timing.as_ref() == Some(timing)
                    && outcome.outcome == Outcome::Passed)
        );
    }
    assert_eq!(
        fs::read_to_string(root.join("flake.lock")).unwrap(),
        r#"{"version":7,"nodes":{"root":{}},"root":"root"}"#
    );
    assert!(!root.join("result").exists());
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-011"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-020"))]
fn production_adapter_distinguishes_missing_and_empty_systems() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    missing_record(&mut script, "bloomeryCatalog", "aarch64-darwin");
    let missing = script.expect(&discovery_args("aarch64-darwin"), "");
    fs::write(missing.join("status"), "1").unwrap();
    fs::write(missing.join("stderr"), "missing checks output\n").unwrap();
    let mut args = request();
    args.systems = vec!["aarch64-darwin".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_eq!(status, ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(error["error"]["code"], "OperationalError");
    discover_calls(&mut script, "aarch64-linux", &[]);
    // The formatter comes from the host catalog, read separately when the
    // host system is not selected.
    discover_calls(&mut script, &host(), &[]);
    formatter(&mut script);
    let mut args = request();
    args.systems = vec!["aarch64-linux".into()];
    let (status, _, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_eq!(status, ExitCode::SUCCESS);
    assert!(
        latest(&root, &cache)
            .outcomes
            .iter()
            .any(|outcome| outcome.id == "static:structure" && outcome.outcome == Outcome::Passed)
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-017"))]
fn operational_catalog_error_reports_the_fatal_cause_after_notices() {
    let mut messages = Vec::new();

    for json_mode in [true, false] {
        let (root, cache) = fixture(true);
        let mut script = NixFixture::new(&root);
        discover_calls(&mut script, "x86_64-linux", &["core:unit-tests"]);
        formatter(&mut script);
        let failed_plan = script.expect(&plan_args("x86_64-linux", &["core:unit-tests"]), "");
        fs::write(failed_plan.join("status"), "1").unwrap();
        fs::write(
            failed_plan.join("stderr"),
            "trace: Obsolete option programs.ruff.enable was renamed\nwarning: compatibility notice\nerror: builder for '/nix/store/opt-app-pgo-training.drv' failed with exit code 139\n",
        )
        .unwrap();

        let backend = script.backend();
        let (status, stdout, stderr) = invoke(selected(), &root, &cache, &backend, json_mode);
        assert_eq!(status, ExitCode::from(2));

        let message = if json_mode {
            let error: Value = serde_json::from_slice(&stdout).expect("JSON operational error");
            error["error"]["message"]
                .as_str()
                .expect("error message")
                .to_owned()
        } else {
            let rendered = String::from_utf8_lossy(&stderr);
            let message_start = rendered
                .find("Nix check catalog evaluation failed")
                .unwrap_or_else(|| panic!("human error message missing from: {rendered}"));
            rendered[message_start..]
                .trim()
                .trim_end_matches("\u{1b}[0m")
                .to_owned()
        };

        assert!(message.contains("Nix check catalog evaluation failed"));
        assert!(message.contains(
            "builder for '/nix/store/opt-app-pgo-training.drv' failed with exit code 139"
        ));
        assert!(!message.contains("Obsolete option"));
        messages.push(message);
        script.verify().unwrap();
    }

    assert_eq!(messages[0], messages[1]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-017"))]
fn operational_nix_error_falls_back_to_status_and_non_notice_detail() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    missing_record(&mut script, "bloomeryCatalog", "x86_64-linux");
    let failed_discovery = script.expect(&discovery_args("x86_64-linux"), "");
    fs::write(failed_discovery.join("status"), "7").unwrap();
    fs::write(
        failed_discovery.join("stderr"),
        "trace: Obsolete option programs.ruff.enable was renamed\nwarning: compatibility notice\nevaluation context could not be loaded\n",
    )
    .unwrap();

    let backend = script.backend();
    let error = backend
        .catalog(
            &root,
            "x86_64-linux",
            CancellationToken::new(InterruptFlag::new()),
        )
        .expect_err("failed Nix discovery");

    assert!(error.contains("Nix check discovery failed with exit code 7"));
    assert!(error.contains("evaluation context could not be loaded"));
    assert!(!error.contains("Obsolete option"));
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-011"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-031"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-OUTPUT-001"))]
fn production_no_write_realizes_the_native_treefmt_check_without_formatting() {
    let (root, cache) = fixture(true);
    let sentinel = root.join("no-write-sentinel.txt");
    fs::write(&sentinel, "unchanged\n").unwrap();
    let mut script = NixFixture::new(&root);
    discover_calls(
        &mut script,
        "x86_64-linux",
        &["core:treefmt-check", "unselected"],
    );
    plan_calls(
        &mut script,
        &[("core:treefmt-check", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    build(&mut script, &[SHARED], false);
    validity(&mut script, &[(OUTPUT, true)]);
    let backend = script.backend();
    let mut args = request();
    args.systems = vec!["x86_64-linux".into()];
    args.selectors = vec!["static:structure".into()];
    let (status, stdout, _) = invoke_with_mode(args, &root, &cache, &backend, true, true);
    assert_eq!(status, ExitCode::SUCCESS);
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "unchanged\n");
    let summary: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(summary["result"]["mode"], "no-write");
    assert_eq!(summary["result"]["counts"]["passed"], 2);
    let record = latest(&root, &cache);
    assert!(record.outcomes.iter().any(|outcome| {
        outcome.id == "nix:x86_64-linux:core:treefmt-check" && outcome.outcome == Outcome::Passed
    }));
    assert!(
        !record
            .outcomes
            .iter()
            .any(|outcome| outcome.id == "format:workspace")
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-012"))]
fn production_no_write_requires_the_native_treefmt_attribute_before_check_work() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["core:unit-tests"]);
    let mut args = request();
    args.systems = vec!["x86_64-linux".into()];
    args.selectors = vec!["static:structure".into()];
    let (status, stdout, _) = invoke_with_mode(args, &root, &cache, &script.backend(), true, true);
    assert_eq!(status, ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(error["error"]["code"], "OperationalError");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("core:treefmt-check")
    );
    assert!(
        RunStore::open(&root, Some(&cache))
            .unwrap()
            .latest()
            .is_err()
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-021"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-023"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-024"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-025"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-026"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-027"))]
fn production_batch_retains_sibling_success_causal_failure_and_log() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let pass = "/nix/store/pass.drv";
    let fail = "/nix/store/fail.drv";
    let dependent = "/nix/store/dependent.drv";
    let data = metadata(&[
        (dependent, "/nix/store/dependent-out", &[fail]),
        (fail, "/nix/store/fail-out", &[]),
        (pass, "/nix/store/pass-out", &[]),
    ]);
    discover_calls(&mut script, "x86_64-linux", &["pass", "fail", "dependent"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("pass", pass), ("fail", fail), ("dependent", dependent)],
        data.clone(),
    );
    validity(
        &mut script,
        &[
            ("/nix/store/dependent-out", false),
            ("/nix/store/fail-out", false),
            ("/nix/store/pass-out", false),
        ],
    );
    let batch = build(&mut script, &[dependent, fail, pass], false);
    fs::write(batch.join("status"), "1").unwrap();
    fs::write(batch.join("stderr"), format!("error: Cannot build '{fail}'.\n  Reason: builder failed\n  For full logs, run: nix log {fail}\n  > causal builder output\nerror: Cannot build '{dependent}'.\n  Reason: dependency failed\n")).unwrap();
    script.expect(
        &strings(&["derivation", "show", "--recursive", dependent, fail, pass]),
        &data.to_string(),
    );
    validity(
        &mut script,
        &[
            ("/nix/store/dependent-out", false),
            ("/nix/store/fail-out", false),
            ("/nix/store/pass-out", true),
        ],
    );
    let backend = script.backend();
    let (status, _, _) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(status, ExitCode::FAILURE);
    let record = latest(&root, &cache);
    assert!(
        record
            .outcomes
            .iter()
            .any(|outcome| outcome.id.ends_with(":pass") && outcome.outcome == Outcome::Passed)
    );
    let failure = record
        .failures
        .iter()
        .find(|failure| failure.check.ends_with(":dependent"))
        .unwrap();
    assert_eq!(failure.nix_log.as_deref(), Some(fail));
    let direct = record
        .failures
        .iter()
        .find(|failure| failure.check.ends_with(":fail"))
        .unwrap();
    assert_eq!(direct.nix_log.as_deref(), Some(fail));
    script.expect(&strings(&["log", fail]), "full causal builder log\n");
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: failure.id.clone(),
        run: None,
        offset: None,
        limit: 100,
    }));
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, false);
    assert_eq!(status, ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&stdout).contains("full causal builder log"));
    assert!(String::from_utf8_lossy(&stdout).contains(&format!("Failing dependency: {fail}")));
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-006"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-007"))]
fn production_formatter_edits_logs_and_gate_are_observed() {
    for formatter_fails in [false, true] {
        for fail_fast in [false, true] {
            let (root, cache) = fixture(true);
            let mut script = NixFixture::new(&root);
            discover_calls(&mut script, "x86_64-linux", &["one"]);
            let format = formatter(&mut script);
            // Formatting invalidates structure: the static branch must read the edited file.
            fs::write(
                format.join("edit-path"),
                ".bloomery/specs/CLI/CHECK/README.md",
            )
            .unwrap();
            fs::write(
                format.join("edit-contents"),
                "formatted but invalid frontmatter\n",
            )
            .unwrap();
            fs::write(format.join("stderr"), "formatter stderr\n").unwrap();
            if formatter_fails {
                fs::write(format.join("status"), "1").unwrap();
            } else {
                plan_calls(
                    &mut script,
                    &[("one", SHARED)],
                    metadata(&[(SHARED, OUTPUT, &[])]),
                );
                // Select Nix alone in fail-fast mode so a static failure cannot
                // race with admission of the independent batch.
                validity(&mut script, &[(OUTPUT, false)]);
                build(&mut script, &[SHARED], fail_fast);
                validity(&mut script, &[(OUTPUT, true)]);
            }
            let mut args = selected();
            args.fail_fast = fail_fast;
            if !fail_fast {
                args.selectors.clear();
            }
            let (status, stdout, stderr) = invoke(args, &root, &cache, &script.backend(), true);
            assert_eq!(
                status,
                if formatter_fails || !fail_fast {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            );
            assert_eq!(
                fs::read_to_string(root.join(".bloomery/specs/CLI/CHECK/README.md")).unwrap(),
                "formatted but invalid frontmatter\n"
            );
            let record = latest(&root, &cache);
            let outcome = record
                .outcomes
                .iter()
                .find(|outcome| outcome.id == "format:workspace")
                .unwrap();
            assert_eq!(
                outcome.outcome,
                if formatter_fails {
                    Outcome::Failed
                } else {
                    Outcome::Passed
                }
            );
            let (_, directory) = RunStore::open(&root, Some(&cache))
                .unwrap()
                .latest()
                .unwrap();
            let log = fs::read_to_string(directory.join(&outcome.logs[0])).unwrap();
            assert!(log.contains("formatter stdout") && log.contains("formatter stderr"));
            assert!(!String::from_utf8_lossy(&stdout).contains("formatter stdout"));
            assert!(!String::from_utf8_lossy(&stderr).contains("formatter stderr"));
            if formatter_fails {
                assert!(
                    record
                        .outcomes
                        .iter()
                        .filter(|outcome| outcome.id != "format:workspace")
                        .all(|outcome| outcome.outcome == Outcome::NotRun)
                );
                assert!(
                    record
                        .failures
                        .iter()
                        .any(|failure| failure.code == "NixFormatFailed")
                );
            } else if !fail_fast {
                assert!(
                    record
                        .failures
                        .iter()
                        .any(|failure| failure.check == "static:structure")
                );
            }
            script.verify().unwrap();
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-006"))]
fn fixed_output_metadata_uses_the_injected_store_executable() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let data = json!({"derivations": {SHARED: {"outputs": {"out": {}}, "inputDrvs": {}}}});
    plan_calls(&mut script, &[("fixed", SHARED)], data);
    script.expect(
        &strings(&["--query", "--outputs", SHARED]),
        &format!("{OUTPUT}\n"),
    );
    let attributes = ["fixed".to_owned()].into();
    let catalog = SystemCatalog::default();
    let request = PlanRequest {
        catalog: &catalog,
        attributes: &attributes,
    };
    let plan = script
        .backend()
        .plan_checks(&root, "x86_64-linux", &request)
        .unwrap();
    assert_eq!(plan.plans[0].outputs, [OUTPUT]);
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-012"))]
fn missing_nix_is_an_operational_runner_error() {
    let (root, cache) = fixture(true);
    let backend = NixCli::with_executable("/missing/bloomery-nix");
    let (status, stdout, _) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(status, ExitCode::from(2));
    assert!(String::from_utf8_lossy(&stdout).contains("OperationalError"));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-006"))]
fn strict_fixture_rejects_wrong_arguments_input_and_missing_calls_or_data() {
    for wrong_input in [false, true] {
        let (root, _) = fixture(true);
        let mut script = NixFixture::new(&root);
        let call = script.expect(&strings(&["path-info"]), "{}");
        if wrong_input {
            fs::write(call.join("stdin"), "expected").unwrap();
        }
        assert!(script.verify().is_err(), "unexecuted expectation must fail");
        let mut child = Command::new(NixFixture::executable())
            .args(if wrong_input {
                vec!["path-info"]
            } else {
                vec!["wrong"]
            })
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        drop(child.stdin.take());
        assert!(!child.wait().unwrap().success());
        assert!(script.verify().is_err());
    }
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let call = script.expect(&[], "");
    fs::remove_file(call.join("status")).unwrap();
    assert!(
        !Command::new(NixFixture::executable())
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    assert!(script.verify().is_err());
    let (empty, _) = fixture(true);
    assert!(
        !Command::new(NixFixture::executable())
            .current_dir(empty)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-003"))]
fn independent_fixture_scenarios_can_run_concurrently() {
    std::thread::scope(|scope| {
        for index in 0..3 {
            scope.spawn(move || {
                let (root, _) = fixture(true);
                let mut script = NixFixture::new(&root);
                let name = format!("scenario-{index}");
                discover_calls(&mut script, "x86_64-linux", &[&name]);
                assert_eq!(
                    script
                        .backend()
                        .catalog(
                            &root,
                            "x86_64-linux",
                            CancellationToken::new(InterruptFlag::new()),
                        )
                        .unwrap()
                        .attributes,
                    [name]
                );
                script.verify().unwrap();
            });
        }
    });
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-022"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-043"))]
fn fail_fast_batch_omits_keep_going_and_cancels_its_owned_process() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let call = build(&mut script, &[SHARED], true);
    fs::write(call.join("block"), "").unwrap();
    fs::write(call.join("hold-pipes"), "").unwrap();
    let backend = script.backend();
    let cancellation = CancellationToken::new(InterruptFlag::new());
    let (sender, _receiver) = std::sync::mpsc::channel();
    let progress = ProgressSink::new(sender, false).with_run_start(Instant::now());
    let plans = [CheckPlan {
        nested_tests: Default::default(),
        runs_ignored: Default::default(),
        evidence: Default::default(),
        cutoff: None,
        attribute: "one".into(),
        derivation: Some(SHARED.into()),
        eval_error: None,
        outputs: vec![OUTPUT.into()],
    }];
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            backend.realize_batch(
                &root,
                &plans,
                super::super::catalog::BatchOptions {
                    unbuilt: None,
                    fail_fast: true,
                    rebuild: false,
                },
                &root.join("batch.log"),
                cancellation.clone(),
                &progress,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !call.join("blocked").exists() {
            assert!(
                Instant::now() < deadline,
                "fixture never reached the blocked command"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        cancellation.cancel();
        let result = worker.join().unwrap();
        assert!(result.canceled);
        assert!(result.operational_error.is_none());
    });
    assert_group_reaped(&call);
    assert!(!call.join("finished").exists());
    script.verify().unwrap();
}

const FORMAT_CHECK: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-treefmt-check.drv";
const FORMAT_OUTPUT: &str = "/nix/store/treefmt-check-out";

fn recorded_catalog(script: &mut NixFixture, system: &str, formatter: Value) {
    record(
        script,
        "bloomeryStrictCatalog",
        "catalog",
        system,
        &json!({
            "checks": ["core:treefmt-check", "one", "two"],
            "legacy": false,
            "formatCheck": {"success": true, "drvPath": FORMAT_CHECK},
            "formatter": formatter,
            "healthSources": null,
        }),
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-033"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-037"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-039"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-045"))]
fn complete_no_write_selections_retry_collected_plan_once() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let two = "/nix/store/two.drv";
    recorded_catalog(&mut script, "x86_64-linux", Value::Null);
    let stale = script.expect(&record_args("bloomeryStrictPlan", "x86_64-linux"), "");
    fs::write(stale.join("status"), "1").unwrap();
    fs::write(
        stale.join("stderr"),
        "error: don't know how to recreate store derivation '/nix/store/plan.drv'",
    )
    .unwrap();
    record(
        &mut script,
        "bloomeryStrictPlan",
        "plan",
        "x86_64-linux",
        &json!({"legacy": false, "plan": {
            "one": {"success": true, "drvPath": SHARED},
            "two": {"success": true, "drvPath": two},
        }}),
    );
    let data = metadata(&[
        (FORMAT_CHECK, FORMAT_OUTPUT, &[]),
        (SHARED, OUTPUT, &[]),
        (two, "/nix/store/two-out", &[]),
    ]);
    script.expect(
        &strings(&["derivation", "show", FORMAT_CHECK, SHARED, two]),
        &data.to_string(),
    );
    validity(
        &mut script,
        &[
            (FORMAT_OUTPUT, false),
            (OUTPUT, false),
            ("/nix/store/two-out", false),
        ],
    );
    build(&mut script, &[FORMAT_CHECK, SHARED, two], false);
    validity(
        &mut script,
        &[
            (FORMAT_OUTPUT, true),
            (OUTPUT, true),
            ("/nix/store/two-out", true),
        ],
    );
    let mut args = request();
    args.systems = vec!["x86_64-linux".into()];
    // Every Nix check is selected; static checks would race with the fixture
    // writing its call records inside the workspace.
    args.selectors = vec!["nix:*".into()];
    let (status, stdout, stderr) =
        invoke_with_mode(args, &root, &cache, &script.backend(), true, true);
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    let record = latest(&root, &cache);
    for name in ["core:treefmt-check", "one", "two"] {
        assert!(record.outcomes.iter().any(|outcome| {
            outcome.id == format!("nix:x86_64-linux:{name}") && outcome.outcome == Outcome::Passed
        }));
    }
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-038"))]
fn partial_recorded_selections_evaluate_only_selected_attributes() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    recorded_catalog(&mut script, "x86_64-linux", Value::Null);
    // The catalog's formatter check is reused; only `one` is evaluated.
    script.expect(
        &plan_args("x86_64-linux", &["one"]),
        &json!({"legacy": false, "plan": {"one": {"success": true, "drvPath": SHARED}}})
            .to_string(),
    );
    script.expect(
        &strings(&["derivation", "show", FORMAT_CHECK, SHARED]),
        &metadata(&[(FORMAT_CHECK, FORMAT_OUTPUT, &[]), (SHARED, OUTPUT, &[])]).to_string(),
    );
    validity(&mut script, &[(FORMAT_OUTPUT, false), (OUTPUT, false)]);
    build(&mut script, &[FORMAT_CHECK, SHARED], false);
    validity(&mut script, &[(FORMAT_OUTPUT, true), (OUTPUT, true)]);
    let mut args = request();
    args.systems = vec!["x86_64-linux".into()];
    args.selectors = vec!["nix:*:one".into()];
    let (status, _, _) = invoke_with_mode(args, &root, &cache, &script.backend(), true, true);
    assert_eq!(status, ExitCode::SUCCESS);
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-013"))]
fn recorded_formatters_are_realized_and_run_without_nix_fmt() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let formatter = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-treefmt.drv";
    recorded_catalog(
        &mut script,
        &host(),
        json!({"drvPath": formatter, "program": NixFixture::executable()}),
    );
    script.expect(
        &strings(&["build", "--no-link", &format!("{formatter}^out")]),
        "",
    );
    // The fixture executable stands in for the recorded program; it is
    // invoked with no arguments from the workspace root.
    script.expect(&[], "formatted\n");
    let mut args = request();
    args.selectors = vec!["nix:*:core:treefmt-check".into()];
    let (status, _, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_eq!(status, ExitCode::SUCCESS);
    assert!(
        latest(&root, &cache).outcomes.iter().any(|outcome| {
            outcome.id == "format:workspace" && outcome.outcome == Outcome::Passed
        })
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-036"))]
fn catalog_read_failures_other_than_a_missing_attribute_are_operational() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let failed = script.expect(&record_args("bloomeryStrictCatalog", "x86_64-linux"), "");
    fs::write(failed.join("status"), "1").unwrap();
    fs::write(
        failed.join("stderr"),
        "error: outer trace\n       error: syntax error, unexpected '}'\n",
    )
    .unwrap();
    let mut args = request();
    args.systems = vec!["x86_64-linux".into()];
    let (status, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_eq!(status, ExitCode::from(2));
    let error: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(error["error"]["code"], "OperationalError");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("check catalog read failed")
            && error["error"]["message"]
                .as_str()
                .unwrap()
                .ends_with("syntax error, unexpected '}'")
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FORMAT-014"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-034"))]
fn generic_flakes_discover_with_nix_eval_and_format_with_nix_fmt() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    // The missing catalog record selects attribute-name evaluation and `nix fmt`.
    discover_calls(&mut script, &host(), &["core:treefmt-check"]);
    formatter(&mut script);
    let mut args = request();
    args.selectors = vec!["nix:*:core:treefmt-check".into()];
    let (status, _, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_eq!(status, ExitCode::SUCCESS);
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-007"))]
fn duration_failure_survives_details_retrieval() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.testDuration.enable = true\n",
    )
    .unwrap();
    fs::write(
        root.join(".bloomery/test-duration-summary.toml"),
        r#"schema_version = 1
[accepted_ms]
"#,
    )
    .unwrap();
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("web", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    let batch = build(&mut script, &[SHARED], false);
    let test = r#"@bloomery-test {"kind":"playwright","file":"a.ts","title":"checkout","tags":[],"duration_ms":45001,"status":"passed"}"#;
    let log = [
        json!({"action":"start","type":105,"id":1,"fields":[SHARED]}),
        json!({"action":"result","type":101,"id":1,"fields":[test]}),
        json!({"action":"stop","id":1}),
    ]
    .map(|event| format!("@nix {event}\n"))
    .concat();
    fs::write(batch.join("stderr"), log).unwrap();
    validity(&mut script, &[(OUTPUT, true)]);
    let backend = script.backend();
    let (status, _, _) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(status, ExitCode::FAILURE);
    let store = RunStore::open(&root, Some(&cache)).unwrap();
    let (record, directory) = store.latest().unwrap();
    let web = record
        .outcomes
        .iter()
        .find(|check| check.id == "nix:x86_64-linux:web")
        .unwrap();
    assert_eq!(web.outcome, Outcome::Failed);
    let timing = web.timing.as_ref().unwrap();
    assert_eq!(timing.build_outcome, Outcome::Passed);
    assert_eq!(timing.derivation.as_deref(), Some(SHARED));
    let rows = crate::check_command::store::read_test_timings(&directory).unwrap();
    assert_eq!(rows[0]["status"], "passed");
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: "f1".into(),
        run: None,
        offset: None,
        limit: 100,
    }));
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, ExitCode::SUCCESS);
    let details = String::from_utf8(stdout).unwrap();
    for phrase in [
        "checkout",
        "a.ts",
        "45001 ms",
        "limit 10000",
        "baseline none",
        "clock",
        "fixtures",
        "parallel",
        "Share",
        "slow exception",
    ] {
        assert!(details.contains(phrase), "{details}");
    }
    script.verify().unwrap();
}

fn duration_case(
    root: &Path,
    built: Option<u64>,
    rows: &[Value],
    _no_write: bool,
    report: Option<&mut Value>,
) -> Vec<crate::check_command::model::FailureDraft> {
    use crate::check_command::model::{BuildTiming, CheckRecord};
    let raw = toml::from_str(
        "checks.testDuration.enable = true\nchecks.testDuration.maxExceptionsPerCrate = 0\nchecks.slowTests.exceptions.'timers.ts' = 'timer coverage'",
    )
    .unwrap();
    let policy = bloomery_model::slow_tests::DurationPolicy::from_raw(Some(&raw)).unwrap();
    let record = CheckRecord {
        id: "nix:host:demo:test".into(),
        outcome: Outcome::Passed,
        timing: built.map(|duration_ms| BuildTiming {
            derivation: None,
            build_outcome: Outcome::Passed,
            started_ms: 0,
            duration_ms,
        }),
        blocked_by: None,
        logs: Vec::new(),
    };
    bloomery_check_health::duration_findings(
        root,
        &policy,
        &[(record.id.clone(), record)].into(),
        &mut rows.to_vec(),
        report,
        bloomery_check_health::DurationRun {
            inventory: &Default::default(),
            complete: true,
            catalog: Some(&["nix:host:demo:test".into()]),
            adopt: false,
            confirm: &mut |_, _| panic!("unexpected confirmation"),
        },
        &mut Vec::new(),
    )
    .unwrap()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-061"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-052"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-063"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-007"))]
fn duration_preserves_accepted_values() {
    let (root, _) = fixture(true);
    let path = root.join(".bloomery/test-duration-summary.toml");
    let sample = |ms: u64| json!({"check":"nix:host:demo:test","kind":"unit","binary":"demo","test":"test","duration_ms":ms});
    let run = |built, ms, no_write| duration_case(&root, built, &[sample(ms)], no_write, None);
    assert_eq!(run(Some(1), 22501, false).len(), 1);
    assert!(!path.exists());
    let initial = br#"schema_version = 1

[accepted_ms."nix:host:demo:test derivation"]
ms = 300000
"#;
    fs::write(&path, initial).unwrap();
    assert!(run(None, 30000, false).is_empty());
    assert!(run(Some(450001), 22500, true).is_empty());
    assert!(run(Some(1), 1, false).is_empty());
    assert_eq!(fs::read(path).unwrap(), initial);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-062"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-010"))]
fn duration_exceptions_are_scoped_and_counted() {
    let (root, _) = fixture(true);
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "#[cfg(test)] mod tests;").unwrap();
    fs::write(
        root.join("src/tests.rs"),
        r#"#[test] #[cfg_attr(any(), bloomery(slow = "real timer"))] fn allowed(){}
#[test] fn fast(){}"#,
    )
    .unwrap();
    let mut report = json!({"crates":[{"name":"demo","manifest_path":"Cargo.toml"}]});
    let rows = [
        json!({"kind":"playwright","file":"timers.ts","test":"timer","tags":[]}),
        json!({"kind":"unit","binary":"demo","test":"tests::allowed"}),
        json!({"kind":"unit","binary":"demo","test":"tests::fast"}),
        json!({"kind":"integration","binary":"fixture"}),
        json!({"kind":"playwright","file":"web.ts","test":"timer","tags":["@bloomery:slow real time"]}),
        json!({"kind":"playwright","file":"web.ts","test":"fast","tags":["@bloomery:slow"]}),
    ].map(|mut row| {
        row["duration_ms"]=json!(75000);
        row["check"]=json!("nix:host:demo:test");
        row
    });
    assert_eq!(duration_case(&root, Some(1), &[], false, None).len(), 1);
    let failures = duration_case(&root, Some(270001), &rows, true, Some(&mut report));
    assert_eq!(failures.len(), 4);
    assert_eq!(failures.last().unwrap().code, "SlowExceptionLimit");
    let location = failures
        .iter()
        .find_map(|f| f.location.as_ref().filter(|l| l.path == "src/tests.rs"))
        .unwrap();
    assert_eq!(
        (location.path.as_str(), location.line),
        ("src/tests.rs", Some(2))
    );
    let page = crate::check_command::output::health_page(&report, "r1", 0, 10).unwrap();
    assert!(
        crate::check_command::output::health_page_text(&page.value, 0)
            .contains("slow exceptions 1/0")
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-064"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-044"))]
fn build_excesses_are_advisory() {
    let (root, _) = fixture(true);
    let path = root.join(".bloomery/test-duration-summary.toml");
    fs::write(
        &path,
        r#"schema_version = 1

[accepted_ms."nix:other:demo:test derivation"]
ms = 200000
"#,
    )
    .unwrap();
    assert!(duration_case(&root, Some(300000), &[], false, None).is_empty());
    let summary: Value =
        bloomery_check_storage::decisions::parse(&fs::read(&path).unwrap()).unwrap();
    assert!(summary.get("measured_checks").is_none());
    assert_eq!(summary["accepted_ms"].as_object().unwrap().len(), 1);
    assert!(duration_case(&root, Some(300000), &[], true, None).is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-053"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-043"))]
fn first_read_only_measurement_fails() {
    use crate::check_command::model::{BuildTiming, CheckRecord};
    let (root, _) = fixture(true);
    let raw = toml::from_str("checks.testDuration.enable = true").unwrap();
    let policy = bloomery_model::slow_tests::DurationPolicy::from_raw(Some(&raw)).unwrap();
    let record = CheckRecord {
        id: "nix:host:web".into(),
        timing: Some(BuildTiming {
            derivation: None,
            build_outcome: Outcome::Passed,
            started_ms: 0,
            duration_ms: 1,
        }),
        outcome: Outcome::Passed,
        blocked_by: None,
        logs: vec![],
    };
    let mut notices = Vec::new();
    let rows = [
        json!({"check":"nix:host:web","kind":"playwright","file":"web.ts","test":"login","duration_ms":46000}),
    ];
    let failures = bloomery_check_health::duration_findings(
        &root,
        &policy,
        &[(record.id.clone(), record)].into(),
        &mut rows.to_vec(),
        None,
        bloomery_check_health::DurationRun {
            inventory: &Default::default(),
            complete: true,
            catalog: Some(&[]),
            adopt: false,
            confirm: &mut |_, _| panic!(),
        },
        &mut notices,
    )
    .unwrap();
    assert_eq!(failures.len(), 1);
    assert!(notices.is_empty());
    assert!(failures[0].message.contains("login took 46000 ms"));
    assert!(!root.join(policy.baseline).exists());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-013"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-060"))]
fn duration_init_rebuilds_cached_checks() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.testDuration.enable = true\n",
    )
    .unwrap();
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("web", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    build(&mut script, &[SHARED], false);
    let batch = build_mode(&mut script, &[SHARED], false, true);
    let test = r#"@bloomery-test {"kind":"playwright","file":"a.ts","title":"checkout","tags":[],"duration_ms":45001,"status":"passed"}"#;
    let suite =
        r#"@bloomery-test {"kind":"playwright-suite","duration_ms":16000,"workers":1,"tests":1}"#;
    let log = [
        json!({"action":"start","type":105,"id":1,"fields":[SHARED]}),
        json!({"action":"result","type":101,"id":1,"fields":[test]}),
        json!({"action":"result","type":101,"id":1,"fields":[suite]}),
        json!({"action":"stop","id":1}),
    ]
    .map(|event| format!("@nix {event}\n"))
    .concat();
    fs::write(batch.join("stderr"), log).unwrap();
    validity(&mut script, &[(OUTPUT, true)]);
    let mut args = selected();
    args.init_durations = true;
    let (status, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    let summary: Value = bloomery_check_storage::decisions::parse(
        &fs::read(root.join(".bloomery/test-duration-summary.toml")).unwrap(),
    )
    .unwrap();
    assert!(summary.get("measured_checks").is_none());
    assert_eq!(
        summary["accepted_ms"][r#"nix:x86_64-linux:web playwright "a.ts" checkout"#],
        45001
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-051"))]
fn duration_init_requires_write_mode_and_enabled_budgets() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let mut args = selected();
    args.init_durations = true;
    let (status, stdout, _) =
        invoke_with_mode(args.clone(), &root, &cache, &script.backend(), true, true);
    assert_ne!(status, ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&stdout).contains("--no-write"));
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    let (status, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_ne!(status, ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&stdout).contains("checks.testDuration.enable"));
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-008"))]
fn expensive_project_evaluation_survives_cached_build_and_retrieval() {
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\nchecks.evalCost.allocatedBytes = 1000000\n",
    )
    .unwrap();
    let mut script = NixFixture::new(&root);
    let backend = NixCli::with_executables(
        std::env::var_os("BLOOMERY_PROFILE_FIXTURE").unwrap(),
        NixFixture::executable(),
    );
    for (n, force, status) in [
        (0, false, ExitCode::SUCCESS),
        (50000, false, ExitCode::FAILURE),
        (50000, true, ExitCode::SUCCESS),
        (100000, false, ExitCode::FAILURE),
    ] {
        let flake = r#"{ outputs = { self }: {
            checks.x86_64-linux.web = builtins.deepSeq (builtins.genList (i: i + 1) COUNT)
              (derivation { name = "fixture"; system = "x86_64-linux"; builder = "/bin/false"; });
        }; }"#;
        fs::write(
            root.join("flake.nix"),
            flake.replace("COUNT", &n.to_string()),
        )
        .unwrap();
        discover_calls(&mut script, "x86_64-linux", &["web"]);
        formatter(&mut script);
        plan_calls(
            &mut script,
            &[("web", SHARED)],
            metadata(&[(SHARED, OUTPUT, &[])]),
        );
        validity(&mut script, &[(OUTPUT, false)]);
        build(&mut script, &[SHARED], false);
        validity(&mut script, &[(OUTPUT, true)]);
        let mut args = selected();
        args.eval_costs = Some(bloomery_cli_types::EvalCosts::Enforce);
        args.init_eval_costs = force;
        let (result, stdout, stderr) = invoke(args, &root, &cache, &backend, true);
        assert_eq!(
            result,
            status,
            "{} {}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
    }
    assert_eq!(
        fs::read_to_string(root.with_extension("profiles"))
            .unwrap()
            .lines()
            .count(),
        12
    );
    let mut args = request();
    args.operation = Some(CheckOperation::Details(DetailsArgs {
        failure: "f1".into(),
        run: None,
        offset: None,
        limit: 100,
    }));
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, true);
    assert_eq!(status, ExitCode::SUCCESS);
    let details = String::from_utf8(stdout).unwrap();
    for phrase in [
        "nix:x86_64-linux:web",
        "thunks",
        "allocated_bytes",
        "CPU",
        "limit 1000000",
        "baseline",
        "lib.evalModules",
        "Share one",
        "JSON",
        "opt-in",
        "Only then",
    ] {
        assert!(details.contains(phrase), "{details}");
    }
    args = request();
    args.operation = Some(CheckOperation::Timings(bloomery_cli_types::TimingsArgs {
        view: bloomery_cli_types::TimingView::Checks,
        run: None,
        limit: 5,
    }));
    let (status, stdout, _) = invoke(args, &root, &cache, &backend, false);
    assert_eq!(status, ExitCode::SUCCESS);
    let text = String::from_utf8(stdout).unwrap();
    assert!(
        text.contains("Plan evaluation x86_64-linux")
            && text.contains("Evaluation nix:x86_64-linux:web"),
        "{text}"
    );
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-009"))]
fn evaluation_init_requires_write_mode_and_enabled_budgets() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let mut args = selected();
    args.init_eval_costs = true;
    let (status, stdout, _) =
        invoke_with_mode(args.clone(), &root, &cache, &script.backend(), true, true);
    assert_ne!(status, ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&stdout).contains("--no-write"));
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    let (status, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
    assert_ne!(status, ExitCode::SUCCESS);
    assert!(String::from_utf8_lossy(&stdout).contains("checks.evalCost.enable"));
    script.verify().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-006"))]
fn failed_test_then_success_produces_advisory_local_evidence() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let backend = script.backend();
    let store = RunStore::open(&root, Some(&cache)).unwrap();
    let mut ids = Vec::new();
    for failed in [true, false] {
        discover_calls(&mut script, "x86_64-linux", &["example"]);
        formatter(&mut script);
        let data = metadata(&[(SHARED, OUTPUT, &[])]);
        plan_calls(&mut script, &[("example", SHARED)], data.clone());
        validity(&mut script, &[(OUTPUT, false)]);
        let batch = build(&mut script, &[SHARED], false);
        let status = if failed { "failed" } else { "ok" };
        let line = format!(
            "@bloomery-test {}",
            json!({"kind":"unit","binary":"lib","test":"race","exec_time_ms":2,"status":status})
        );
        let mut log = format!(
            "@nix {}\n@nix {}\n",
            json!({"action":"start","type":105,"id":1,"fields":[SHARED]}),
            json!({"action":"result","type":101,"id":1,"fields":[line]}),
        );
        if failed {
            fs::write(batch.join("status"), "1").unwrap();
            log.push_str(&format!("error: Cannot build '{SHARED}'.\n  Reason: builder failed\n  For full logs, run: nix log {SHARED}\n"));
            script.expect(
                &strings(&["derivation", "show", "--recursive", SHARED]),
                &data.to_string(),
            );
        } else {
            log.push_str(&format!("@nix {}\n", json!({"action":"stop","id":1})));
        }
        fs::write(batch.join("stderr"), log).unwrap();
        validity(&mut script, &[(OUTPUT, !failed)]);
        let (exit, stdout, _) = invoke(selected(), &root, &cache, &backend, true);
        assert_eq!(
            exit,
            if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            },
            "{}",
            String::from_utf8_lossy(&stdout)
        );
        let (record, directory) = store.latest().unwrap();
        assert_eq!(
            crate::check_command::store::read_test_timings(&directory).unwrap()[0]["status"],
            status
        );
        assert_eq!(
            record.notices.iter().any(|n| n.code == "FlakeDetected"),
            !failed
        );
        ids.push(record.id);
    }
    let mut args = request();
    args.operation = Some(CheckOperation::Flakes {
        offset: 0,
        limit: 20,
    });
    let (exit, stdout, _) = invoke(args.clone(), &root, &cache, &backend, true);
    assert_eq!(exit, ExitCode::SUCCESS);
    let doc: Value = serde_json::from_slice(&stdout).unwrap();
    let rows = doc["result"]["flakes"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row["test"] == "race"));
    for row in rows {
        assert_eq!(row["check"], "nix:x86_64-linux:example");
        assert_eq!(row["derivation"], SHARED);
        assert_eq!(row["failed_run"], ids[0]);
        assert_eq!(row["passed_run"], ids[1]);
    }
    let (_, stdout, _) = invoke(args, &root, &cache, &backend, false);
    let text = String::from_utf8(stdout).unwrap();
    for value in ["local", "race", SHARED, &ids[0], &ids[1]] {
        assert!(text.contains(value), "{text}");
    }
    script.verify().unwrap();
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-010"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-011"))]
fn hunt_builds_a_batch_and_retains_failed_seeds() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let system = host();
    discover_calls(&mut script, &system, &["example:test", "example:doc"]);
    let expression = crate::check_command::catalog::hunt_expression(&["example:test"], 1, 2);
    let plans = json!([
        ["example:test", 1, "/nix/store/a.drv", "/nix/store/a"],
        ["example:test", 2, "/nix/store/b.drv", "/nix/store/b"]
    ]);
    script.expect(&eval_args(&system, expression), &plans.to_string());
    let batch = script.expect(
        &strings(&[
            "build",
            "--no-link",
            "--no-write-lock-file",
            "--no-update-lock-file",
            "--keep-going",
            "/nix/store/a.drv^*",
            "/nix/store/b.drv^*",
        ]),
        "",
    );
    fs::write(batch.join("status"), "1").unwrap();
    validity(
        &mut script,
        &[("/nix/store/a", false), ("/nix/store/b", true)],
    );
    for (drv, status) in [("/nix/store/a.drv", "failed"), ("/nix/store/b.drv", "ok")] {
        let row = json!({"kind":"unit","binary":"example","test":"race","status":status});
        script.expect(&strings(&["log", drv]), &format!("@bloomery-test {row}\n"));
    }
    let mut args = request();
    args.operation = Some(CheckOperation::Hunt {
        check: "*example:*".into(),
        repeat: 2,
        seed: Some(1),
    });
    let (exit, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
    script.verify().unwrap();
    assert_eq!(
        exit,
        ExitCode::FAILURE,
        "{}",
        String::from_utf8_lossy(&stdout)
    );
    let doc: Value = serde_json::from_slice(&stdout).unwrap();
    let rows = RunStore::open(&root, Some(&cache))
        .unwrap()
        .flakes()
        .unwrap();
    assert_eq!(doc["result"]["tests"], json!(rows));
    assert_eq!(rows[0]["passes"], 1);
    assert_eq!(rows[0]["failed_seeds"], json!([1]));
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

fn timed_binary(check: &str, name: &str, wall: f64, cpu: u64) -> Value {
    json!({"check":check,"kind":"unit","binary":name,"duration_ms":wall,"cpu_time_ms":cpu,"plain_runner":true,"status":"ok"})
}
fn replay_run(
    rows: &mut Vec<Value>,
    limit: u64,
    adopt: bool,
    confirm: &mut bloomery_check_health::Confirm<'_>,
) -> Vec<crate::check_command::model::FailureDraft> {
    use crate::check_command::model::{BuildTiming, CheckRecord};
    let (root, _) = fixture(true);
    let raw = toml::from_str(&format!(
        "checks.testDuration.enable=true\nchecks.testDuration.maxReplays={limit}"
    ))
    .unwrap();
    let policy = bloomery_model::slow_tests::DurationPolicy::from_raw(Some(&raw)).unwrap();
    let outcomes = rows
        .iter()
        .map(|r| {
            let id = r["check"].as_str().unwrap().to_owned();
            (
                id.clone(),
                CheckRecord {
                    id,
                    outcome: Outcome::Passed,
                    blocked_by: None,
                    logs: vec![],
                    timing: Some(BuildTiming {
                        derivation: Some("same".into()),
                        build_outcome: Outcome::Passed,
                        started_ms: 0,
                        duration_ms: 10,
                    }),
                },
            )
        })
        .collect();
    let result = bloomery_check_health::duration_findings(
        &root,
        &policy,
        &outcomes,
        rows,
        None,
        bloomery_check_health::DurationRun {
            inventory: &Default::default(),
            complete: true,
            adopt,
            catalog: Some(&["nix:s:demo".into()]),
            confirm,
        },
        &mut Vec::new(),
    )
    .unwrap();
    fs::remove_dir_all(root).unwrap();
    result
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-016"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-017"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-054"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-055"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-056"))]
fn serial_replay_shares_aliases_and_orders_binaries() {
    let mut rows = vec![];
    for id in ["nix:s:demo", "nix:s:alias"] {
        for name in ["b", "a"] {
            rows.push(timed_binary(id, name, 70000., 1));
        }
    }
    let mut order = Vec::new();
    let failures = replay_run(&mut rows, 3, false, &mut |id, target| {
        order.push(target.to_owned());
        Ok(vec![timed_binary(id, &target[5..], 1., 2)])
    });
    assert!(failures.is_empty());
    assert_eq!(order, ["unit:a", "unit:b"]);
    assert_eq!(rows.len(), 8);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-018"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-019"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-023"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-039"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-048"))]
fn confirmation_clears_only_inclusive_wall_samples() {
    for (wall, count) in [(67500., 0), (67500.01, 1)] {
        let mut rows = vec![timed_binary("nix:s:demo", "a", 68000., 1)];
        let failures = replay_run(&mut rows, 3, false, &mut |id, _| {
            Ok(vec![timed_binary(id, "a", wall, 1)])
        });
        assert_eq!(failures.len(), count);
        assert_eq!(rows[1]["attempt"], 2);
        assert_eq!(rows[1]["duration_ms"], wall);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-020"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-021"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-032"))]
fn missing_changed_or_failed_confirmation_is_final() {
    for evidence in [
        Err("failed".into()),
        Ok(vec![]),
        Ok(vec![timed_binary("nix:s:demo", "other", 10., 1)]),
    ] {
        let mut rows = vec![timed_binary("nix:s:demo", "a", 68000., 1)];
        let failures = replay_run(&mut rows, 3, false, &mut |_, _| evidence.clone());
        assert_eq!(failures[0].code, "DurationReplayFailed");
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-062"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-022"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-037"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-047"))]
fn cpu_and_timeouts_veto_replay() {
    let mut rows = vec![timed_binary("nix:s:demo", "a", 68000., 90001)];
    let failures = replay_run(&mut rows, 3, false, &mut |_, _| panic!());
    assert_eq!(
        duration_errors(&failures),
        [
            ("DurationBudgetExceeded", r#"unit "a" binary cpu"#),
            ("DurationBudgetExceeded", r#"unit "a" binary"#)
        ]
    );
    rows[0]["status"] = json!("timeout");
    rows[0]["cpu_time_ms"] = json!(1);
    let failures = replay_run(&mut rows, 3, false, &mut |_, _| panic!());
    assert_eq!(
        duration_errors(&failures),
        [("DurationBudgetExceeded", r#"unit "a" binary"#)]
    );
}

fn duration_errors(failures: &[crate::check_command::model::FailureDraft]) -> Vec<(&str, &str)> {
    failures
        .iter()
        .map(|f| (f.code.as_str(), f.subject.as_deref().unwrap()))
        .collect()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-041"))]
fn seeded_and_unmarked_binaries_keep_wall_failures_without_replay() {
    for marker in [json!(false), Value::Null] {
        let mut rows = vec![timed_binary("nix:s:demo", "a", 68000., 1)];
        rows[0]["plain_runner"] = marker;
        let failures = replay_run(&mut rows, 3, false, &mut |_, _| panic!());
        assert_eq!(
            duration_errors(&failures),
            [("DurationBudgetExceeded", r#"unit "a" binary"#)]
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-057"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-058"))]
fn exhausted_replay_budget_reports_all_excesses() {
    let mut rows = ["a", "b", "c"]
        .map(|name| timed_binary("nix:s:demo", name, 68000., 90000))
        .to_vec();
    let failures = replay_run(&mut rows, 1, false, &mut |id, _| {
        Ok(vec![timed_binary(id, "a", 1., 1)])
    });
    assert_eq!(
        duration_errors(&failures),
        [
            ("DurationBudgetExceeded", r#"unit "b" binary"#),
            ("DurationBudgetExceeded", r#"unit "c" binary"#)
        ]
    );
    let mut confirmation = timed_binary("nix:s:demo", "a", 1., 1);
    confirmation["attempt"] = json!(2);
    assert_eq!(&rows[3..], [confirmation]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-049"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-050"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-041"))]
fn initialization_confirms_wall_and_keeps_new_waits_diagnostic() {
    let id = "nix:s:demo";
    let case = |ms| json!({"check":id,"kind":"unit","binary":"a","test":"case","status":"ok","duration_ms":ms});
    let mut rows = vec![timed_binary(id, "a", 68000., 1), case(1)];
    let failures = replay_run(&mut rows, 3, true, &mut |check, target| {
        assert_eq!((check, target), (id, "unit:a"));
        Ok(vec![timed_binary(id, "a", 1., 1), case(23000)])
    });
    assert!(failures.is_empty());
    assert_eq!(rows[3]["duration_ms"], 23000);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-024"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-027"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-028"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-031"))]
fn cached_standalone_cases_count_even_without_health() {
    let (root, _) = fixture(true);
    let path = root.join(".bloomery/test-duration-summary.toml");
    fs::write(
        &path,
        r#"schema_version = 1

[accepted_ms."nix:other:demo:test unit \"x\" binary"]
ms = 8

[accepted_ms."nix:other:demo:test unit \"x\" test y"]
ms = 7
"#,
    )
    .unwrap();
    let failures = duration_case(&root, None, &[], false, None);
    assert_eq!(
        failures,
        [crate::check_command::model::finding(
            "static:duration",
            "SlowExceptionLimit",
            "demo",
            r#"demo has 1 slow test exceptions (limit 0): nix:other:demo:test unit "x" test y"#
                .into()
        )]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-025"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-026"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-030"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-045"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-046"))]
fn static_browser_tags_and_file_reasons_expand_on_cache_hits() {
    let (root, _) = fixture(true);
    fs::create_dir_all(root.join("packages/playwright")).unwrap();
    fs::write(
        root.join("packages/playwright/spec.ts"),
        "test('one',{tag:['@bloomery:slow wait']},()=>{});test('two',()=>{});",
    )
    .unwrap();
    let mut report = json!({"crates":[{"name":"packages/playwright"}]});
    let failures = duration_case(&root, None, &[], false, Some(&mut report));
    assert_eq!(failures.len(), 1);
    assert_eq!(report["crates"][0]["slow_exceptions"], 1);
    let index = bloomery_check::slow_tests::TestScan::load(&root)
        .unwrap()
        .durations(
            &[PathBuf::from("packages/playwright/spec.ts")].into(),
            &["packages/playwright".into()],
        )
        .unwrap();
    assert_eq!(index.count("packages/playwright"), 2);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-066"))]
fn recorded_cases_charge_the_crate_without_source_exceptions() {
    let (root, _) = fixture(true);
    fs::write(
        root.join(".bloomery/test-duration-summary.toml"),
        r#"schema_version = 1

[accepted_ms."nix:other:demo:test unit \"x\" test y"]
ms = 7
"#,
    )
    .unwrap();
    let mut report = json!({"crates":[{"name":"demo"}]});
    let failures = duration_case(&root, None, &[], false, Some(&mut report));
    assert_eq!(duration_errors(&failures), [("SlowExceptionLimit", "demo")]);
    assert_eq!(report["crates"][0]["slow_exceptions"], 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-026"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-030"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-043"))]
fn canceled_profile_reaps_its_child_and_removes_partial_stats() {
    use crate::check_command::catalog::EvalBaseline;
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let mut args = plan_args("x86_64-linux", &[]);
    args.push("--no-eval-cache".into());
    let call = script.expect(&args, "");
    fs::write(call.join("block"), "").unwrap();
    fs::write(call.join("hold-pipes"), "").unwrap();
    let stats = root.join("eval-stats-0.json");
    fs::write(&stats, "{").unwrap();
    let token = CancellationToken::new(InterruptFlag::new());
    let backend = script.backend();
    std::thread::scope(|scope| {
        let child = scope.spawn(|| {
            backend.eval_cost(
                &root,
                "x86_64-linux",
                &[],
                EvalBaseline::Discovery,
                &stats,
                &token,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !call.join("blocked").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        token.cancel();
        let canceled = Instant::now();
        assert_eq!(
            child.join().unwrap().unwrap_err(),
            "evaluation profiling canceled"
        );
        assert!(canceled.elapsed() < Duration::from_secs(3));
    });
    assert_group_reaped(&call);
    assert!(!stats.exists());
    script.verify().unwrap();
    fs::remove_dir_all(call.parent().unwrap()).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-027"))]
fn collected_output_does_not_pass_on_stale_poll_evidence() {
    use crate::check_command::test_support::invoke_with_terminal;
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("web", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    let batch = build(&mut script, &[SHARED], false);
    let poll = validity(&mut script, &[(OUTPUT, true)]).join("finished");
    fs::write(batch.join("wait-for"), poll.to_str().unwrap()).unwrap();
    validity(&mut script, &[(OUTPUT, false)]);
    build(&mut script, &[SHARED], false);
    validity(&mut script, &[(OUTPUT, false)]);
    let (status, _, _) = invoke_with_terminal(
        selected(),
        &root,
        &cache,
        &script.backend(),
        false,
        InterruptFlag::new(),
        bloomery_cli_output::TerminalFacts {
            stderr_is_terminal: true,
            ..Default::default()
        },
    );
    script.verify().unwrap();
    assert_eq!(status, ExitCode::FAILURE);
    assert_eq!(
        latest(&root, &cache)
            .outcomes
            .iter()
            .find(|o| o.id.ends_with(":web"))
            .unwrap()
            .outcome,
        Outcome::Failed
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-040"))]
fn first_build_releases_a_blocked_plan() {
    streamed_siblings(false);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-053"))]
fn disconnected_batch_leaves_independent_work_running() {
    streamed_siblings(true);
}

fn streamed_siblings(disconnected: bool) {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["first", "last"]);
    formatter(&mut script);
    let last = "/nix/store/last.drv";
    let output = "/nix/store/last";
    let first = json!({"success":true,"drvPath":SHARED});
    let plan = script.expect(
        &plan_args("x86_64-linux", &["first", "last"]),
        &json!({"plan":{"first":first, "last":{"success":true,"drvPath":last}}}).to_string(),
    );
    let line = json!({"name":"first","entry":first});
    fs::write(
        plan.join("stderr"),
        format!("trace: bloomery-selected {line}\n"),
    )
    .unwrap();
    validity(&mut script, &[(SHARED, true)]);
    script.expect(
        &strings(&["derivation", "show", SHARED]),
        &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    let batch = build(&mut script, &[SHARED], false);
    let release = if disconnected {
        fs::write(batch.join("status"), "17").unwrap();
        fs::write(batch.join("stderr"), "error: connection lost").unwrap();
        let graph = script.expect(
            &strings(&["derivation", "show", "--recursive", SHARED]),
            &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
        );
        graph.join("finished")
    } else {
        batch.join("started")
    };
    fs::write(plan.join("wait-for"), release.to_str().unwrap()).unwrap();
    script.expect(
        &strings(&["derivation", "show", SHARED, last]),
        &metadata(&[(SHARED, OUTPUT, &[]), (last, output, &[])]).to_string(),
    );
    validity(&mut script, &[(output, false)]);
    build(&mut script, &[last], false);
    validity(&mut script, &[(OUTPUT, true), (output, true)]);
    let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
    script.verify().unwrap();
    if disconnected {
        assert_eq!(status, ExitCode::from(2));
        assert!(
            latest(&root, &cache)
                .notices
                .iter()
                .any(|n| n.message.contains("connection lost"))
        );
    } else {
        assert_eq!(status, ExitCode::SUCCESS);
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-043"))]
fn in_flight_output_query_can_be_abandoned() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let call = validity(&mut script, &[(OUTPUT, true)]);
    fs::write(call.join("block"), "").unwrap();
    let backend = script.backend();
    let token = CancellationToken::new(InterruptFlag::new());
    std::thread::scope(|scope| {
        let query = scope.spawn(|| backend.poll_outputs(&root, &[OUTPUT.into()], &token));
        let deadline = Instant::now() + Duration::from_secs(3);
        while !call.join("blocked").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        token.cancel();
        assert!(query.join().unwrap().is_err());
        assert!(Instant::now() < deadline);
    });
    script.verify().unwrap();
    fs::remove_dir_all(call.parent().unwrap()).unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn invocation_counts(trace: &[String]) -> Value {
    let mut counts = json!({"eval":0,"build":0,"derivation":0,"path-info":0,"log":0,"flake":0,"nix-store":0,"fmt":0,"version":0});
    for kind in trace {
        counts[kind] = json!(counts[kind].as_u64().expect("unbudgeted invocation") + 1);
    }
    let first = trace
        .iter()
        .position(|kind| kind == "build")
        .expect("missing batch");
    counts["eval-before-build"] =
        json!(trace[..first].iter().filter(|kind| *kind == "eval").count());
    counts
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-007"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TESTING-008"))]
fn subprocess_invocation_budgets() {
    use bloomery_cli_types::EvalCosts::{Enforce, Off};
    let (root, cache) = fixture(true);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\nchecks.evalCost.enable = true\n",
    )
    .unwrap();
    let mut script = NixFixture::new(&root);
    let mut observed = json!({});
    let mut start = 0;
    let system = "x86_64-linux";
    let fail = "/nix/store/fail.drv";
    let output = "/nix/store/fail-out";
    let data = metadata(&[(fail, output, &[]), (SHARED, OUTPUT, &[])]);
    for case in ["cold", "warm", "off", "mixed"] {
        let mixed = case == "mixed";
        let enforce = matches!(case, "cold" | "warm");
        discover_calls(&mut script, system, &["a", "b", "unused"]);
        formatter(&mut script);
        plan_calls(&mut script, &[("a", fail), ("b", SHARED)], data.clone());
        validity(&mut script, &[(output, false), (OUTPUT, false)]);
        let batch = build(&mut script, &[fail, SHARED], false);
        if mixed {
            fs::write(batch.join("status"), "1").unwrap();
            fs::write(
                batch.join("stderr"),
                format!("error: Cannot build '{fail}'.\n  Reason: builder failed\n"),
            )
            .unwrap();
            script.expect(
                &strings(&["derivation", "show", "--recursive", fail, SHARED]),
                &data.to_string(),
            );
        }
        if enforce {
            script.expect(&strings(&["--version"]), "nix 2.35.6");
        }
        if case == "cold" {
            for attrs in [&["a", "b"][..], &[], &["a"], &["b"]] {
                let mut args = plan_args(system, attrs);
                args.push("--no-eval-cache".into());
                let call = script.expect(
                    &args,
                    r#"{"plan":{"a":{"success":true},"b":{"success":true}}}"#,
                );
                fs::write(
                    call.join("stats"),
                    r#"{"nrThunks":10,"gc":{"totalBytes":100},"cpuTime":0.01}"#,
                )
                .unwrap();
            }
        }
        validity(&mut script, &[(output, !mixed), (OUTPUT, true)]);
        let mut args = selected();
        args.jobs = Some(1);
        args.selectors = strings(&["nix:*:a", "nix:*:b"]);
        args.eval_costs = Some(if enforce { Enforce } else { Off });
        let (status, stdout, _) = invoke(args, &root, &cache, &script.backend(), true);
        script.verify().unwrap();
        assert_eq!(
            status,
            if mixed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            },
            "{}",
            String::from_utf8_lossy(&stdout)
        );
        let calls = script.trace();
        let trace = &calls[start..];
        start = calls.len();
        observed[case] = invocation_counts(trace);
        if case == "cold" {
            let mut early = trace.to_vec();
            let build = early.iter().position(|k| k == "build").unwrap();
            let profile = early.iter().rposition(|k| k == "eval").unwrap();
            early.swap(build, profile);
            let mut changed = invocation_counts(&early);
            assert_ne!(
                changed["eval-before-build"],
                observed[case]["eval-before-build"]
            );
            changed["eval-before-build"] = observed[case]["eval-before-build"].clone();
            assert_eq!(changed, observed[case]);
            for extra in ["build", "path-info"] {
                let mut more = trace.to_vec();
                more.push(extra.into());
                assert_ne!(invocation_counts(&more), observed[case]);
            }
        }
    }
    let counts = |eval: u64, derivation: u64, version: u64| {
        json!({
            "build":1,"eval":eval,"eval-before-build":2,"derivation":derivation,
            "path-info":0,"version":version,"fmt":1,"log":0,"flake":0,"nix-store":2
        })
    };
    assert_eq!(
        observed,
        // A generic flake lacks both the strict and legacy catalog attributes.
        json!({"cold":counts(6,3,1),"warm":counts(2,3,1),"mixed":counts(2,4,0),"off":counts(2,3,0)}),
        "ordered calls {:?}",
        script.trace()
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-002"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-024"))]
fn cutoff_adapter_realizes_inputs_and_reads_their_nar_hashes() {
    let (root, cache) = fixture(true);
    let link = cache.join("cutoff-root");
    let mut script = NixFixture::new(&root);
    let mut compute = |edit: &str, nar: &str| {
        let package = format!("/nix/store/{edit}.drv");
        let check = format!("/nix/store/{edit}-check.drv");
        let graph = json!({"derivations": {
            format!("{edit}.drv"): {"outputs":{"out":{"path":edit}}},
            format!("{edit}-check.drv"): {
                "inputs":{"drvs":{format!("{edit}.drv"):{"outputs":["out"]}}},
                "outputs":{"out":{"path":format!("{edit}-check")}},
                "env":{"script":format!("run /nix/.ro-store/{edit}/bin/server")}
            }
        }});
        script.expect(
            &strings(&["derivation", "show", "--recursive", &check]),
            &graph.to_string(),
        );
        validity(&mut script, &[(&format!("/nix/store/{edit}"), false)]);
        script.expect(
            &strings(&[
                "build",
                "--out-link",
                link.join("built").to_str().unwrap(),
                "--no-write-lock-file",
                "--no-update-lock-file",
                "--keep-going",
                &format!("{package}^*"),
            ]),
            "",
        );
        let path = format!("/nix/store/{edit}");
        script.expect(
            &strings(&["path-info", "--json", "--offline", &path]),
            &json!({path:{"narHash":nar}}).to_string(),
        );
        let plan = CheckPlan {
            nested_tests: Default::default(),
            runs_ignored: Default::default(),
            evidence: Default::default(),
            attribute: "runtime".into(),
            derivation: Some(check),
            cutoff: Some(vec![package]),
            eval_error: None,
            outputs: Vec::new(),
        };
        script
            .backend()
            .cutoff_keys(
                &root,
                &link,
                &[(&"nix:x86_64-linux:runtime".into(), &plan)],
                &CancellationToken::new(InterruptFlag::new()),
            )
            .pop()
            .unwrap()
            .unwrap()
    };
    let initial = compute("00000000000000000000000000000000-server", "sha256-a");
    assert_eq!(
        initial,
        compute("11111111111111111111111111111111-server", "sha256-a")
    );
    assert_ne!(
        initial,
        compute("22222222222222222222222222222222-server", "sha256-b")
    );
    script.verify().unwrap();
    fs::remove_dir_all(root.with_extension("nix-fixture")).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-005"))]
fn absent_executable_emits_one_informational_notice() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    script.expect(
        &strings(&["derivation", "show", "--recursive", SHARED]),
        &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
    );
    push_info(&mut script, &[(OUTPUT, true)]);
    let notice = worker_delivery(&root, &script, &["/missing/cache-client"]);
    assert_eq!(notice.code, "CachePush");
    assert_eq!(
        notice.message,
        "cache push skipped (/missing/cache-client not found)"
    );
    script.verify().unwrap();
}

fn worker_delivery(
    root: &Path,
    script: &NixFixture,
    argv: &[&str],
) -> crate::check_command::model::Notice {
    let job = json!([{"push": argv, "paths": "stdin"}, [SHARED]]);
    bloomery_check_selection::push::deliver(
        root,
        &script.backend(),
        job.to_string().as_bytes(),
        CancellationToken::new(InterruptFlag::new()),
    )
}

fn dependency_selection(entry: Value) -> bool {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let dep = "/nix/store/crate.drv";
    let path = "/nix/store/crate-out";
    script.expect(
        &strings(&["derivation", "show", "--recursive", SHARED]),
        &metadata(&[(SHARED, OUTPUT, &[dep]), (dep, path, &[])]).to_string(),
    );
    let call = script.expect(
        &strings(&["path-info", "--json", "--stdin", "--offline"]),
        &json!({(path):entry,(OUTPUT):{"ultimate":true,"signatures":["builder:sig"]}}).to_string(),
    );
    fs::write(call.join("stdin"), format!("{path}\n{OUTPUT}\n")).unwrap();
    script.expect(
        &strings(&["config", "show", "trusted-public-keys"]),
        "cache:key",
    );
    let budget = bloomery_check_support::client::PushBudget::new(
        Duration::from_secs(5),
        CancellationToken::new(InterruptFlag::new()),
    );
    let outputs = script
        .backend()
        .local_check_outputs(&root, &strings(&[SHARED]), &budget)
        .unwrap();
    script.verify().unwrap();
    assert!(outputs.contains(OUTPUT));
    outputs.contains(path)
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-003"))]
fn substituted_dependency_is_excluded_even_with_a_local_signature() {
    for ultimate in [false, true] {
        assert!(!dependency_selection(
            json!({"ultimate":ultimate,"signatures":["builder:sig","cache:sig"]})
        ));
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-003"))]
fn unsigned_non_ultimate_dependency_is_included() {
    assert!(dependency_selection(
        json!({"ultimate":false,"signatures":[]})
    ));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-003"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-004"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-006"))]
fn cache_client_receives_built_graph_outputs_without_changing_check_status() {
    for passed in [true, false] {
        let (root, cache) = fixture(true);
        let mut script = NixFixture::new(&root);
        let dependency = "/nix/store/crate.drv";
        let local = "/nix/store/crate-out";
        let programs = "/nix/store/crate-bloomery-test-programs.drv";
        let graph = metadata(&[
            (SHARED, OUTPUT, &[dependency, programs]),
            (dependency, local, &[]),
            (programs, "/nix/store/programs", &[]),
        ]);
        discover_calls(&mut script, "x86_64-linux", &["web"]);
        formatter(&mut script);
        plan_calls(
            &mut script,
            &[("web", SHARED)],
            metadata(&[(SHARED, OUTPUT, &[dependency])]),
        );
        validity(&mut script, &[(OUTPUT, false)]);
        let batch = build(&mut script, &[SHARED], false);
        let recursive = strings(&["derivation", "show", "--recursive", SHARED]);
        if !passed {
            fs::write(batch.join("status"), "1").unwrap();
            fs::write(
                batch.join("stderr"),
                format!("error: Cannot build '{SHARED}'.\n  Reason: builder failed\n"),
            )
            .unwrap();
            script.expect(&recursive, &graph.to_string());
        }
        validity(&mut script, &[(OUTPUT, passed)]);
        script.expect(&recursive, &graph.to_string());
        let call = script.expect(
            &strings(&["path-info", "--json", "--stdin", "--offline"]),
            &json!({(local):{"ultimate":true},(OUTPUT):passed.then(|| json!({"ultimate":true}))})
                .to_string(),
        );
        fs::write(call.join("stdin"), format!("{local}\n{OUTPUT}\n")).unwrap();
        let push = script.expect(&strings(&["two words"]), "ignored");
        let input = if passed {
            format!("{local}\n{OUTPUT}\n")
        } else {
            format!("{local}\n")
        };
        fs::write(push.join("stdin"), input).unwrap();
        fs::write(push.join("status"), "17").unwrap();
        fs::write(
            push.join("stderr"),
            format!("denied\n{}tail", "界".repeat(100_000)),
        )
        .unwrap();
        let (status, stdout, stderr) = invoke(selected(), &root, &cache, &script.backend(), passed);
        let client = NixFixture::executable();
        let notice = worker_delivery(&root, &script, &[client.to_str().unwrap(), "two words"]);
        script.verify().unwrap();
        assert_eq!(
            status,
            if passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        );
        let summary = String::from_utf8(stdout).unwrap();
        assert!(!summary.contains("cache push"));
        assert!(!String::from_utf8(stderr).unwrap().contains("denied"));
        let notices = notice.message;
        assert!(notices.contains("exit status: 17 denied"), "{notices}");
        assert!(!notices.contains('�'));
        assert!(!notices.contains("界tail"));
        assert!(!summary.contains("ignored"));
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-007"))]
fn discovery_deadline_covers_derivations_and_path_info() {
    for block_graph in [true, false] {
        let (root, _) = fixture(true);
        let mut script = NixFixture::new(&root);
        let graph = script.expect(
            &strings(&["derivation", "show", "--recursive", SHARED]),
            &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
        );
        let call = if block_graph {
            graph
        } else {
            script.expect(
                &strings(&["path-info", "--json", "--stdin", "--offline"]),
                "{}",
            )
        };
        fs::write(call.join("block"), "").unwrap();
        // The deadline never passes on its own: the budget expires once the
        // blocked call has started, so the calls before it cannot use it up.
        let budget = bloomery_check_support::client::PushBudget::new(
            Duration::from_secs(60),
            CancellationToken::new(InterruptFlag::new()),
        );
        let backend = script.backend();
        let result = std::thread::scope(|scope| {
            let discovery =
                scope.spawn(|| backend.local_check_outputs(&root, &strings(&[SHARED]), &budget));
            while !call.join("blocked").exists() {
                assert!(!discovery.is_finished(), "discovery ended before blocking");
                std::thread::sleep(Duration::from_millis(5));
            }
            budget.expire();
            discovery.join().unwrap()
        });
        assert_eq!(result.unwrap_err(), "timed out");
        script.verify().unwrap();
    }
}

fn assert_group_reaped(call: &Path) {
    // The grandchild holds this lock until exit, even if its parent dies.
    let lock = fs::File::open(call.join("holder-lock")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while lock.try_lock().is_err() {
        assert!(
            Instant::now() < deadline,
            "grandchild survived cancellation"
        );
        std::thread::yield_now();
    }
    fs::remove_file(call.join("block")).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-043"))]
fn canceled_streaming_plan_reaps_pipe_holders() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    let call = script.expect(&plan_args("x86_64-linux", &["web"]), "");
    fs::write(call.join("block"), "").unwrap();
    fs::write(call.join("hold-pipes"), "").unwrap();
    let token = CancellationToken::new(InterruptFlag::new());
    let backend = script
        .backend()
        .streaming(std::sync::Arc::new(|_, _| {}), token.clone())
        .unwrap();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            backend.plan_checks(
                &root,
                "x86_64-linux",
                &PlanRequest {
                    catalog: &SystemCatalog::default(),
                    attributes: &["web".into()].into(),
                },
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !call.join("blocked").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        token.cancel();
        assert!(worker.join().unwrap().is_err());
    });
    assert_group_reaped(&call);
    script.verify().unwrap();
    fs::remove_dir_all(call.parent().unwrap()).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-002"))]
fn evaluations_hold_eval_leases_of_their_kind_until_they_retire() {
    use bloomery_daemon::log::{Decision, Recording};
    use bloomery_daemon::protocol::LeaseKind;
    use bloomery_daemon::{DaemonConfig, Listener, Shutdown};
    use bloomery_daemon_client::{Admission, ClientOptions, Leases};
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["a"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("a", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(OUTPUT, false)]);
    script.expect(&strings(&["config", "show", "cores"]), "0");
    // A shared derivation asks for just one slot.
    let batch = script.expect(&build_args(&[SHARED], false, false, Some("1")), "");
    fs::write(
        batch.join("stderr"),
        format!(
            "@nix {}\n@nix {}\n",
            json!({"action":"start","type":105,"id":1,"fields":[SHARED]}),
            json!({"action":"stop","id":1}),
        ),
    )
    .unwrap();
    validity(&mut script, &[(OUTPUT, true)]);
    let path = std::env::temp_dir().join(format!("bce-{}.sock", std::process::id()));
    let listener = Listener::bind(&path).expect("bind");
    let (log, shutdown) = (Recording::default(), Shutdown::new());
    let server = {
        let (log, shutdown) = (log.clone(), shutdown.clone());
        let config = DaemonConfig {
            max_build_jobs: 1024,
            ..DaemonConfig::default()
        };
        std::thread::spawn(move || {
            bloomery_daemon::serve(
                listener,
                &config,
                &shutdown,
                Box::new(log),
                Box::new(bloomery_daemon::pressure::NoPressure),
            )
        })
    };
    let options = ClientOptions::new(path, "/work run".to_owned());
    let admission = Admission::new(
        options,
        std::sync::Arc::new(|message: &str| panic!("{message}")),
    );
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), None));
    let (status, stdout, stderr) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    script.verify().unwrap();
    admission.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
    let events = log.events();
    let held = |decision| {
        events
            .iter()
            .filter(|event| event.decision == decision && event.lease_kind == Some(LeaseKind::Eval))
            .map(|event| event.units)
            .collect::<Vec<_>>()
    };
    // Discovery weighs one unit and the planner its configured weight, and
    // each releases when its evaluation retires.
    assert_eq!(held(Decision::Admitted), [Some(1), Some(4)]);
    assert_eq!(held(Decision::Released), [Some(1), Some(4)]);
}

/// Serves an in-process admission daemon on `path` and returns its recording
/// log, shutdown handle, and server thread.
fn serve_admission_daemon(
    path: &Path,
    config: DaemonConfig,
) -> (
    Recording,
    Shutdown,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    let listener = Listener::bind(path).expect("bind");
    let (log, shutdown) = (Recording::default(), Shutdown::new());
    let server = {
        let (log, shutdown) = (log.clone(), shutdown.clone());
        std::thread::spawn(move || {
            serve(
                listener,
                &config,
                &shutdown,
                Box::new(log),
                Box::new(bloomery_daemon::pressure::NoPressure),
            )
        })
    };
    (log, shutdown, server)
}

/// A client handle for `identity` on the daemon socket at `path`; any client
/// warning fails the test.
fn coordinated_admission(path: &Path, identity: &str) -> Admission {
    Admission::new(
        ClientOptions::new(path.to_path_buf(), identity.to_owned()),
        std::sync::Arc::new(|message: &str| panic!("{message}")),
    )
}

/// The first recorded event matching `matches`, blocking until the daemon logs it.
fn wait_for_event(log: &Recording, matches: impl Fn(&DecisionEvent) -> bool) -> DecisionEvent {
    log.await_events(|events| events.iter().find(|event| matches(event)).cloned())
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-002"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-012"))]
fn a_planning_eval_is_admitted_at_the_configured_planner_weight() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    plan_calls(
        &mut script,
        &[("a", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    let path = std::env::temp_dir().join(format!("bpl-weight-{}.sock", std::process::id()));
    // The planner weighs six here: the grant must carry the configured weight.
    let (log, shutdown, server) = serve_admission_daemon(
        &path,
        DaemonConfig {
            max_eval_units: 8,
            planner_eval_weight: 6,
            ..DaemonConfig::default()
        },
    );
    let admission = coordinated_admission(&path, "planner run");
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), None));
    let catalog = SystemCatalog::default();
    let attributes: BTreeSet<String> = ["a".to_owned()].into_iter().collect();
    let planned = backend
        .plan_checks(
            &root,
            "x86_64-linux",
            &PlanRequest {
                catalog: &catalog,
                attributes: &attributes,
            },
        )
        .expect("planning admitted");
    assert_eq!(planned.plans.len(), 1);
    assert_eq!(planned.plans[0].attribute, "a");
    script.verify().unwrap();
    // The planning eval was admitted once at the configured planner weight and
    // released when the evaluation retired.
    let admitted = wait_for_event(&log, |event| {
        event.decision == Decision::Admitted && event.lease_kind == Some(LeaseKind::Eval)
    });
    assert_eq!(admitted.units, Some(6));
    let released = wait_for_event(&log, |event| {
        event.decision == Decision::Released && event.lease_id == admitted.lease_id
    });
    assert_eq!(released.units, Some(6));
    admission.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-020"))]
fn a_planning_eval_queues_until_the_eval_cap_frees() {
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    plan_calls(
        &mut script,
        &[("a", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    let path = std::env::temp_dir().join(format!("bpl-queue-{}.sock", std::process::id()));
    // The cap holds exactly the planner's weight, so nothing else can run at once.
    let (log, shutdown, server) = serve_admission_daemon(
        &path,
        DaemonConfig {
            max_eval_units: 4,
            ..DaemonConfig::default()
        },
    );
    // Another connection fills the cap with small evals before planning starts.
    let blocker = coordinated_admission(&path, "blocker");
    let mut held = Vec::new();
    for _ in 0..4 {
        let permit = blocker
            .acquire(
                LeaseRequest::Eval {
                    eval: EvalKind::Catalog,
                },
                &|| false,
            )
            .expect("admitted");
        assert!(permit.admitted());
        held.push(permit);
    }
    let admission = coordinated_admission(&path, "planner run");
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), None));
    let worker_root = root.clone();
    let worker = std::thread::spawn(move || {
        let catalog = SystemCatalog::default();
        let attributes: BTreeSet<String> = ["a".to_owned()].into_iter().collect();
        backend.plan_checks(
            &worker_root,
            "x86_64-linux",
            &PlanRequest {
                catalog: &catalog,
                attributes: &attributes,
            },
        )
    });
    let queued = wait_for_event(&log, |event| {
        event.decision == Decision::Queued
            && event.lease_kind == Some(LeaseKind::Eval)
            && event.identity.as_deref() == Some("planner run")
    });
    assert_eq!(queued.reason, Reason::CapacityExhausted);
    // One freed unit is not headroom for the planner's whole weight: the eval
    // stays queued and its Nix invocation never starts.
    held.remove(0);
    wait_for_event(&log, |event| {
        event.decision == Decision::Released && event.identity.as_deref() == Some("blocker")
    });
    assert!(
        !log.events()
            .iter()
            .any(|event| event.decision == Decision::Admitted
                && event.identity.as_deref() == Some("planner run")),
        "a freed unit must not admit the planner"
    );
    assert!(!worker.is_finished(), "the planning ran without its grant");
    // With the whole cap free again the daemon admits the queued planning eval.
    held.clear();
    let admitted = wait_for_event(&log, |event| {
        event.decision == Decision::Admitted
            && event.lease_kind == Some(LeaseKind::Eval)
            && event.identity.as_deref() == Some("planner run")
    });
    assert_eq!(admitted.units, Some(4));
    let planned = worker
        .join()
        .expect("planning thread")
        .expect("planning succeeded");
    assert_eq!(planned.plans.len(), 1);
    script.verify().unwrap();
    wait_for_event(&log, |event| {
        event.decision == Decision::Released && event.lease_id == admitted.lease_id
    });
    admission.close();
    blocker.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-021"))]
fn cancellation_abandons_a_queued_planning_eval() {
    let (root, _) = fixture(true);
    // No Nix call is scripted: the canceled eval must never reach the backend.
    let script = NixFixture::new(&root);
    let path = std::env::temp_dir().join(format!("bpl-cancel-{}.sock", std::process::id()));
    let (log, shutdown, server) = serve_admission_daemon(
        &path,
        DaemonConfig {
            max_eval_units: 4,
            ..DaemonConfig::default()
        },
    );
    // The cap is full when planning starts, so the eval queues.
    let blocker = coordinated_admission(&path, "blocker");
    let mut held = Vec::new();
    for _ in 0..4 {
        let permit = blocker
            .acquire(
                LeaseRequest::Eval {
                    eval: EvalKind::Catalog,
                },
                &|| false,
            )
            .expect("admitted");
        assert!(permit.admitted());
        held.push(permit);
    }
    let admission = coordinated_admission(&path, "planner run");
    let cancel = CancellationToken::new(InterruptFlag::new());
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), None))
        .streaming(std::sync::Arc::new(|_, _| {}), cancel.clone())
        .expect("streaming planning client");
    let worker_root = root.clone();
    let worker = std::thread::spawn(move || {
        let catalog = SystemCatalog::default();
        let attributes: BTreeSet<String> = ["a".to_owned()].into_iter().collect();
        backend.plan_checks(
            &worker_root,
            "x86_64-linux",
            &PlanRequest {
                catalog: &catalog,
                attributes: &attributes,
            },
        )
    });
    wait_for_event(&log, |event| {
        event.decision == Decision::Queued
            && event.lease_kind == Some(LeaseKind::Eval)
            && event.identity.as_deref() == Some("planner run")
    });
    // The canceled run gives up its queued acquisition at once and reports the
    // planning as canceled without starting the evaluation.
    cancel.cancel();
    let outcome = worker.join().expect("planning thread");
    assert_eq!(outcome.unwrap_err(), "planning canceled");
    // No Nix call is scripted, so any invocation would fail verification.
    script
        .verify()
        .expect("the canceled planning eval must not invoke Nix");
    // The admission that arrives after the give-up is released at once.
    held.clear();
    let admitted = wait_for_event(&log, |event| {
        event.decision == Decision::Admitted
            && event.lease_kind == Some(LeaseKind::Eval)
            && event.identity.as_deref() == Some("planner run")
    });
    assert_eq!(admitted.units, Some(4));
    let released = wait_for_event(&log, |event| {
        event.decision == Decision::Released && event.lease_id == admitted.lease_id
    });
    assert_eq!(released.reason, Reason::ClientRelease);
    admission.close();
    blocker.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-001"))]
fn planning_runs_unchanged_when_no_daemon_socket_is_configured() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["a"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("a", SHARED)],
        metadata(&[(SHARED, OUTPUT, &[])]),
    );
    // Without a grant the batch carries no --max-jobs, as it always has.
    validity(&mut script, &[(OUTPUT, false)]);
    let batch = script.expect(&build_args(&[SHARED], false, false, None), "");
    fs::write(
        batch.join("stderr"),
        format!(
            "@nix {}\n@nix {}\n",
            json!({"action":"start","type":105,"id":1,"fields":[SHARED]}),
            json!({"action":"stop","id":1}),
        ),
    )
    .unwrap();
    validity(&mut script, &[(OUTPUT, true)]);
    // A daemon is serving, but the run configures no socket: it must not connect.
    let path = std::env::temp_dir().join(format!("bpl-nodaemon-{}.sock", std::process::id()));
    let (log, shutdown, server) = serve_admission_daemon(&path, DaemonConfig::default());
    let warnings = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = {
        let warnings = warnings.clone();
        std::sync::Arc::new(move |message: &str| warnings.lock().unwrap().push(message.to_owned()))
    };
    let admission =
        bloomery_daemon_client::discovery::admission(None, None, "planner run".to_owned(), sink);
    assert!(!admission.enabled());
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), None));
    let (status, stdout, stderr) = invoke(selected(), &root, &cache, &backend, true);
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    script.verify().unwrap();
    // The unconfigured run coordinated nothing: the daemon admitted no lease
    // and the run warned about nothing.
    assert!(log.events().is_empty(), "{:#?}", log.events());
    assert!(warnings.lock().unwrap().is_empty());
    admission.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-053"))]
fn unattributed_exit_is_retained_even_with_valid_outputs() {
    for (valid, code) in [(false, "17"), (true, "17"), (true, "0"), (false, "0")] {
        let (root, cache) = fixture(true);
        let mut script = NixFixture::new(&root);
        discover_calls(&mut script, "x86_64-linux", &["web"]);
        formatter(&mut script);
        let data = metadata(&[(SHARED, OUTPUT, &[])]);
        plan_calls(&mut script, &[("web", SHARED)], data.clone());
        validity(&mut script, &[(OUTPUT, false)]);
        let batch = build(&mut script, &[SHARED], false);
        fs::write(batch.join("status"), code).unwrap();
        fs::write(
            batch.join("stderr"),
            r#"@nix {"action":"msg","level":0,"msg":"connection lost"}"#,
        )
        .unwrap();
        if code != "0" {
            script.expect(
                &strings(&["derivation", "show", "--recursive", SHARED]),
                &data.to_string(),
            );
        }
        validity(&mut script, &[(OUTPUT, valid)]);
        if code == "0" && !valid {
            build(&mut script, &[SHARED], false);
            validity(&mut script, &[(OUTPUT, true)]);
        }
        let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
        script.verify().unwrap();
        let record = latest(&root, &cache);
        if code == "0" {
            assert_eq!(status, ExitCode::SUCCESS, "{:?}", record.failures);
            assert!(!record.notices.iter().any(|n| n.code == "NixBatchFailed"));
        } else {
            assert_eq!(status, ExitCode::from(2), "{:?}", record.failures);
            assert!(
                record
                    .notices
                    .iter()
                    .any(|n| n.message.contains("exit code 17")
                        && n.message.contains("connection lost")
                        && n.message.contains("nix-batch.log"))
            );
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-054"))]
fn clean_exit_retries_only_missing_roots_once() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let pass = "/nix/store/pass.drv";
    let out = "/nix/store/pass-out";
    discover_calls(&mut script, "x86_64-linux", &["pass", "web"]);
    formatter(&mut script);
    plan_calls(
        &mut script,
        &[("pass", pass), ("web", SHARED)],
        metadata(&[(pass, out, &[]), (SHARED, OUTPUT, &[])]),
    );
    validity(&mut script, &[(out, false), (OUTPUT, false)]);
    build(&mut script, &[pass, SHARED], false);
    validity(&mut script, &[(out, true), (OUTPUT, false)]);
    build(&mut script, &[SHARED], false);
    validity(&mut script, &[(OUTPUT, true)]);
    let (status, _, stderr) = invoke(selected(), &root, &cache, &script.backend(), false);
    let text = String::from_utf8_lossy(&stderr);
    assert!(
        text.split("progress: finalization")
            .next()
            .unwrap()
            .contains("progress: Retrying missing Nix outputs once"),
        "{text}"
    );
    assert_eq!(
        status,
        ExitCode::SUCCESS,
        "{:?}",
        latest(&root, &cache).failures
    );
    script.verify().unwrap();
    assert!(
        latest(&root, &cache)
            .notices
            .iter()
            .any(|n| n.message.contains(SHARED)
                && n.message.contains("exit code 0")
                && n.message.contains("nix-batch.log"))
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-055"))]
fn traced_derivation_waits_for_registration() {
    registration_during_planning(false);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-055"))]
fn plan_completion_cancels_a_blocked_registration_probe() {
    registration_during_planning(true);
}

fn registration_during_planning(block_probe: bool) {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    formatter(&mut script);
    let entry = json!({"success":true,"drvPath":SHARED});
    let plan = script.expect(
        &plan_args("x86_64-linux", &["web"]),
        &json!({"plan":{"web":entry}}).to_string(),
    );
    let line = json!({"name":"web","entry":entry});
    fs::write(
        plan.join("stderr"),
        format!("trace: bloomery-selected {line}\n"),
    )
    .unwrap();
    let release = if block_probe {
        let probe = validity(&mut script, &[(SHARED, false)]);
        fs::write(probe.join("block"), "").unwrap();
        probe.join("blocked")
    } else {
        validity(&mut script, &[(SHARED, false)]);
        let failed = validity(&mut script, &[(SHARED, false)]);
        fs::write(failed.join("status"), "1").unwrap();
        fs::write(failed.join("stdout"), "").unwrap();
        validity(&mut script, &[(SHARED, true)]);
        script.expect(
            &strings(&["derivation", "show", SHARED]),
            &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
        );
        validity(&mut script, &[(OUTPUT, false)]);
        let batch = build(&mut script, &[SHARED], false);
        batch.join("started")
    };
    fs::write(plan.join("wait-for"), release.to_str().unwrap()).unwrap();
    script.expect(
        &strings(&["derivation", "show", SHARED]),
        &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
    );
    if block_probe {
        validity(&mut script, &[(OUTPUT, false)]);
        build(&mut script, &[SHARED], false);
    }
    validity(&mut script, &[(OUTPUT, true)]);
    let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
    script.verify().unwrap();
    assert_eq!(status, ExitCode::SUCCESS);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-041"))]
fn variant_plans_isolate_ifd_permissions() {
    use crate::check_command::catalog::hunt_expression;
    let (root, _cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\n[checks.allowIFD]\nreport = 'Read schema'\n",
    )
    .unwrap();
    let system = "x86_64-linux";
    for name in ["normal", "report"] {
        let mut args = eval_args(system, hunt_expression(&[name], 1, 1));
        *args.last_mut().unwrap() = (name == "report").to_string();
        script.expect(&args, "[]");
    }
    let mut args = eval_args(
        system,
        crate::check_command::catalog::confirmation_expression("report", "test", "run"),
    );
    args[3] = "--raw".into();
    *args.last_mut().unwrap() = "true".into();
    script.expect(&args, "invalid");
    let backend = script.backend();
    backend
        .hunt(&root, system, &["normal", "report"], 1, 1)
        .unwrap();
    assert_eq!(
        backend
            .confirm(&root, "nix:x86_64-linux:report", "test", "run")
            .err()
            .unwrap(),
        "invalid confirmation derivation"
    );
    script.verify().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-041"))]
fn unmatched_ifd_names_warn_once_across_systems() {
    let (root, _cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    fs::write(
        root.join(".bloomery/config.toml"),
        "version = 4\n[checks.allowIFD]\nreport = 'Read schema'\nstale = 'Old name'\n",
    )
    .unwrap();
    discover_calls(&mut script, "x86_64-linux", &["normal"]);
    discover_calls(&mut script, "aarch64-linux", &["report"]);
    let discovered = crate::check_command::catalog::discover_catalog(
        &root,
        &["x86_64-linux".into(), "aarch64-linux".into()],
        &script.backend(),
        CancellationToken::new(InterruptFlag::new()),
    )
    .unwrap();
    assert_eq!(discovered.notices.len(), 1);
    assert!(discovered.notices[0].message.contains("stale"));
    script.verify().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-046"))]
fn repeated_profiles_on_a_clean_commit_measure_the_same_thunks() {
    use crate::check_command::catalog::EvalBaseline;
    let (root, cache) = fixture(true);
    fs::create_dir(&cache).unwrap();
    fs::write(
        root.join("flake.nix"),
        r#"{ outputs = _: builtins.deepSeq (builtins.genList (i: { value = i + 1; }) 10000) {
            checks.x86_64-linux.web = derivation {
                name = "web"; system = "x86_64-linux"; builder = "/bin/false";
            };
        }; }"#,
    )
    .unwrap();
    let git = std::env::var_os("BLOOMERY_TEST_GIT").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.org",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        let status = Command::new(&git)
            .current_dir(&root)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let backend = NixCli::with_executable(std::env::var_os("BLOOMERY_PROFILE_FIXTURE").unwrap());
    let profile = || {
        backend
            .eval_cost(
                &root,
                "x86_64-linux",
                &["web".into()],
                EvalBaseline::Discovery,
                &cache.join("eval-stats-repeat.json"),
                &CancellationToken::new(InterruptFlag::new()),
            )
            .unwrap()
            .thunks
    };
    let first = profile();
    assert!(first > 0);
    assert_eq!(first, profile());
    fs::remove_file(root.with_extension("profiles")).unwrap();
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-022"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-056"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-009"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-059"))]
fn thousands_of_warm_checks_never_launch_a_build() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let system = "x86_64-linux";
    let names = (0..2048)
        .map(|i| format!("check-{i:04}"))
        .collect::<Vec<_>>();
    let mut plan = json!({});
    let mut shown = json!({"derivations":{}});
    let mut stdin = String::new();
    let mut outputs = Vec::new();
    for name in &names {
        let path = format!("/nix/store/{name}");
        let drv = format!("{path}.drv");
        plan[name] = json!({"success":true,"drvPath":drv});
        shown["derivations"][&drv] = json!({"outputs":{"out":{"path":path}},"inputDrvs":{}});
        stdin.push_str(&format!("{drv}\n"));
        outputs.push(path);
    }
    record(
        &mut script,
        "bloomeryStrictCatalog",
        "catalog",
        system,
        &json!({"checks":names,"legacy":false,"formatCheck":null,"formatter":null,"healthSources":null}),
    );
    formatter(&mut script);
    script.expect(
        &record_args("bloomeryStrictPlan", system),
        &json!({"derivations": {"/nix/store/plan.drv": {"env": {"plan": json!({"legacy":false,"plan":plan}).to_string()}}}}).to_string(),
    );
    let call = script.expect(
        &strings(&["derivation", "show", "--stdin"]),
        &shown.to_string(),
    );
    fs::write(call.join("stdin"), stdin).unwrap();
    for wave in ["admission", "final"] {
        let mut calls = Vec::new();
        for batch in outputs.chunks(1024) {
            let call = validity(
                &mut script,
                &batch.iter().map(|p| (p.as_str(), true)).collect::<Vec<_>>(),
            );
            fs::write(call.join("group"), wave).unwrap();
            calls.push(call);
        }
        for (index, call) in calls.iter().enumerate() {
            let sibling = calls[1 - index].join("started");
            fs::write(call.join("wait-for"), sibling.to_str().unwrap()).unwrap();
        }
    }
    let backend = script
        .backend()
        .with_leases(Leases::new(Admission::disabled(), Some(2)));
    let (status, _, _) = invoke(selected(), &root, &cache, &backend, true);
    script.verify().unwrap();
    assert_eq!(status, ExitCode::SUCCESS);
    let calls = script.trace();
    assert_eq!(calls.iter().filter(|k| *k == "build").count(), 0);
    assert_eq!(calls.iter().filter(|k| *k == "nix-store").count(), 4);
    assert_eq!(calls.len(), 8);
    assert!(
        latest(&root, &cache).wait_ms.contains_key("lookup"),
        "the run records the time spent in store lookups"
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-027"))]
fn garbage_collected_hit_cannot_pass() {
    for restored in [true, false] {
        let (root, cache) = fixture(true);
        let mut script = NixFixture::new(&root);
        discover_calls(&mut script, "x86_64-linux", &["web"]);
        formatter(&mut script);
        plan_calls(
            &mut script,
            &[("web", SHARED)],
            metadata(&[(SHARED, OUTPUT, &[])]),
        );
        validity(&mut script, &[(OUTPUT, true)]);
        validity(&mut script, &[(OUTPUT, false)]);
        build(&mut script, &[SHARED], false);
        validity(&mut script, &[(OUTPUT, restored)]);
        let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
        script.verify().unwrap();
        assert_eq!(
            status,
            if restored {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        );
        assert_eq!(
            latest(&root, &cache)
                .notices
                .iter()
                .filter(|n| n.code == "NixRealizationRetry")
                .count(),
            1
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-056"))]
fn cached_hit_and_partial_miss_share_final_validation() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let system = "x86_64-linux";
    let cold = "/nix/store/cold.drv";
    let out = "/nix/store/cold";
    let dev = "/nix/store/cold-dev";
    discover_calls(&mut script, system, &["a", "b"]);
    formatter(&mut script);
    let mut data = metadata(&[(SHARED, OUTPUT, &[]), (cold, out, &[])]);
    data["derivations"][cold]["outputs"]["dev"] = json!({"path":dev});
    plan_calls(&mut script, &[("a", SHARED), ("b", cold)], data);
    validity(&mut script, &[(out, true), (dev, false), (OUTPUT, true)]);
    build(&mut script, &[cold], false);
    validity(&mut script, &[(out, true), (dev, true), (OUTPUT, true)]);
    let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
    script.verify().unwrap();
    assert_eq!(status, ExitCode::SUCCESS);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-023"))]
fn one_slot_large_batches() {
    let path = std::env::temp_dir().join(format!("bcw-{}.sock", std::process::id()));
    let (_, shutdown, server) = serve_admission_daemon(
        &path,
        DaemonConfig {
            max_build_jobs: 1,
            ..Default::default()
        },
    );
    let admission = coordinated_admission(&path, "waves");
    let leases = Leases::new(admission.clone(), Some(8));
    let mut counts = Vec::new();
    for n in [2048, 4096] {
        for unbuilt in [0, n] {
            let calls = leases.run_waves(n, Some(unbuilt)).execute(
                || false,
                |range, jobs| {
                    assert_eq!(jobs, Some(1));
                    range.len()
                },
                |_| false,
            );
            assert_eq!(calls.iter().map(|(_, len)| len).sum::<usize>(), n);
            counts.push(calls.len());
        }
    }
    admission.close();
    shutdown.request();
    server.join().unwrap().unwrap();
    assert_eq!(counts, [1, 681, 1, 1363]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-018"))]
fn warm_cutoffs_share_processes_and_one_eval_lease() {
    for n in [32, 128] {
        check_cutoff_batch(n, 0, false, false);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-018"))]
fn mixed_cutoffs_build_only_missing_inputs_in_one_lease() {
    check_cutoff_batch(4, 2, false, false);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-026"))]
fn cutoff_adds_a_build_when_a_peer_leaves() {
    check_cutoff_batch(6, 4, true, false);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-CUTOFF-027"))]
fn failed_shared_hash_query_preserves_sibling_keys() {
    check_cutoff_batch(3, 0, false, true);
}

fn check_cutoff_batch(n: usize, missing: usize, partial: bool, fail: bool) {
    let (root, cache) = fixture(true);
    fs::create_dir(&cache).unwrap();
    let mut script = NixFixture::new(&root);
    let socket = std::env::temp_dir().join(format!("bck-{}-{n}.sock", std::process::id()));
    let (log, shutdown, server) = serve_admission_daemon(
        &socket,
        DaemonConfig {
            max_build_jobs: 4,
            ..Default::default()
        },
    );
    let admission = coordinated_admission(&socket, "cutoffs");
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), Some(8)));
    let mut graph = json!({"derivations":{}});
    let mut hashes = json!({});
    let mut paths = Vec::new();
    let mut show = strings(&["derivation", "show", "--recursive"]);
    let mut tasks = Vec::new();
    for i in 0..n {
        let name = format!("{i:032}-pkg");
        let check = format!("{i:032}-check");
        let drv = format!("/nix/store/{check}.drv");
        let path = format!("/nix/store/{name}");
        graph["derivations"][format!("{name}.drv")] = json!({"outputs":{"out":{"path":name}}});
        graph["derivations"][format!("{check}.drv")] = json!({"inputs":{"drvs":{format!("{name}.drv"):{"outputs":["out"]}}},"outputs":{"out":{"path":check}}});
        hashes[&path] = json!({"narHash":"sha256-a"});
        show.push(drv.clone());
        paths.push(path.clone());
        tasks.push((
            format!("nix:x86_64-linux:{i}"),
            CheckPlan {
                nested_tests: Default::default(),
                runs_ignored: Default::default(),
                evidence: Default::default(),
                attribute: check,
                derivation: Some(drv),
                cutoff: Some(vec![format!("{path}.drv")]),
                eval_error: None,
                outputs: vec![],
            },
        ));
    }
    script.expect(&show, &graph.to_string());
    validity(
        &mut script,
        &paths
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_str(), i >= missing))
            .collect::<Vec<_>>(),
    );
    let mut pin = strings(&[
        "--realise",
        "--add-root",
        cache.join("cached-0").to_str().unwrap(),
        "--option",
        "substitute",
        "false",
    ]);
    pin.extend_from_slice(&paths[missing..]);
    script.expect(&pin, "");
    let mut expected = vec!["derivation", "nix-store", "--realise"];
    let mut leases = vec![Some(LeaseKind::Eval)];
    let mut peer = None;
    if missing > 0 {
        script.expect(&strings(&["config", "show", "cores"]), "0");
        let mut expect_build = |link: &str, slots| {
            let mut args = strings(&[
                "build",
                "--out-link",
                cache.join(link).to_str().unwrap(),
                "--no-write-lock-file",
                "--no-update-lock-file",
            ]);
            args.extend(
                crate::check_command::catalog::parallelism_args(slots, 0)
                    .map(|arg| arg.to_string_lossy().into_owned()),
            );
            args.push("--keep-going".into());
            args.extend(paths[..missing].iter().map(|path| format!("{path}.drv^*")));
            script.expect(&args, "")
        };
        expected.extend(["config", "build"]);
        leases.push(Some(LeaseKind::Build));
        if partial {
            let blocker = coordinated_admission(&socket, "peer");
            let held = blocker
                .acquire(LeaseRequest::Build { slots: 3 }, &|| false)
                .unwrap();
            let first = expect_build("built", 1);
            let second = expect_build("extra", 3);
            fs::write(
                first.join("wait-for"),
                second.join("started").to_str().unwrap(),
            )
            .unwrap();
            let events = log.clone();
            peer = Some(std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !first.join("started").exists()
                    || !events.events().iter().any(|e| {
                        e.decision == Decision::Queued && e.identity.as_deref() == Some("cutoffs")
                    })
                {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(5));
                }
                drop(held);
                blocker.close();
            }));
            expected.push("build");
            leases.push(Some(LeaseKind::Build));
        } else {
            expect_build("built", missing as u32);
        }
    }
    expected.push("path-info");
    let mut info = strings(&["path-info", "--json", "--offline"]);
    info.extend_from_slice(&paths);
    let shared = script.expect(&info, &hashes.to_string());
    if fail {
        fs::write(shared.join("status"), "1").unwrap();
        for (i, path) in paths.iter().enumerate() {
            script.expect(
                &strings(&["derivation", "show", "--recursive", &show[i + 3]]),
                &graph.to_string(),
            );
            validity(&mut script, &[(path, true)]);
            let mut root_args = pin[..6].to_vec();
            root_args[2] = cache
                .join(format!("retry-{i}/cached-0"))
                .to_str()
                .unwrap()
                .into();
            root_args.push(path.clone());
            script.expect(&root_args, "");
            let call = script.expect(
                &strings(&["path-info", "--json", "--offline", path]),
                &hashes.to_string(),
            );
            if i == 1 {
                fs::write(call.join("status"), "1").unwrap();
            }
            leases.push(Some(LeaseKind::Eval));
            expected.extend(["derivation", "nix-store", "--realise", "path-info"]);
        }
    }
    let keys = backend.cutoff_keys(
        &root,
        &cache,
        &tasks.iter().map(|(id, p)| (id, p)).collect::<Vec<_>>(),
        &CancellationToken::new(InterruptFlag::new()),
    );
    if let Some(peer) = peer {
        peer.join().unwrap();
    }
    admission.close();
    shutdown.request();
    server.join().unwrap().unwrap();
    let grants = log
        .events()
        .into_iter()
        .filter(|e| e.decision == Decision::Admitted && e.identity.as_deref() == Some("cutoffs"))
        .map(|e| e.lease_kind)
        .collect::<Vec<_>>();
    assert_eq!(grants, leases);
    script.verify().unwrap();
    assert_eq!(script.trace(), expected);
    assert_eq!(keys.len(), n);
    for (i, key) in keys.into_iter().enumerate() {
        if fail && i == 1 {
            assert!(key.is_err());
            continue;
        }
        let boundary = format!("{i:032}-pkg.drv");
        let outputs = [("out".into(), "sha256-a".into())].into();
        let expected = bloomery_check::cutoff::key(
            "x86_64-linux",
            &tasks[i].0,
            &format!("{i:032}-check.drv"),
            &graph["derivations"],
            &[(boundary, outputs)].into(),
        );
        assert_eq!(key.unwrap(), expected.unwrap());
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-055"))]
fn registered_roots_survive_failed_admission_queries() {
    for failure in ["show", "output"] {
        streamed_admission(failure);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-056"))]
fn streamed_hit_skips_build_and_is_verified() {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    let last = "/nix/store/last.drv";
    let output = "/nix/store/last";
    discover_calls(&mut script, "x86_64-linux", &["first", "last"]);
    formatter(&mut script);
    let first = json!({"success":true,"drvPath":SHARED});
    let second = json!({"success":true,"drvPath":last});
    let plan = script.expect(
        &plan_args("x86_64-linux", &["first", "last"]),
        &json!({"plan":{"first":first,"last":second}}).to_string(),
    );
    let mut traces = String::new();
    for (name, entry, drv, out, hit) in [
        ("first", first, SHARED, OUTPUT, true),
        ("last", second, last, output, false),
    ] {
        let line = json!({"name":name,"entry":entry});
        traces.push_str(&format!("trace: bloomery-selected {line}\n"));
        validity(&mut script, &[(drv, true)]);
        script.expect(
            &strings(&["derivation", "show", drv]),
            &metadata(&[(drv, out, &[])]).to_string(),
        );
        validity(&mut script, &[(out, hit)]);
    }
    // The second probe cannot begin until the scheduler has consumed the
    // first hit. Release the plan only after the miss starts building.
    let batch = build(&mut script, &[last], false);
    fs::write(plan.join("stderr"), traces).unwrap();
    fs::write(
        plan.join("wait-for"),
        batch.join("started").to_str().unwrap(),
    )
    .unwrap();
    script.expect(
        &strings(&["derivation", "show", SHARED, last]),
        &metadata(&[(SHARED, OUTPUT, &[]), (last, output, &[])]).to_string(),
    );
    validity(&mut script, &[(OUTPUT, true), (output, true)]);
    let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
    script.verify().unwrap();
    assert_eq!(status, ExitCode::SUCCESS);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}

fn streamed_admission(case: &str) {
    let (root, cache) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["web"]);
    formatter(&mut script);
    let entry = json!({"success":true,"drvPath":SHARED});
    let plan = script.expect(
        &plan_args("x86_64-linux", &["web"]),
        &json!({"plan":{"web":entry}}).to_string(),
    );
    let line = json!({"name":"web","entry":entry});
    fs::write(
        plan.join("stderr"),
        format!("trace: bloomery-selected {line}\n"),
    )
    .unwrap();

    validity(&mut script, &[(SHARED, true)]);
    let show = script.expect(
        &strings(&["derivation", "show", SHARED]),
        &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
    );
    let call = if case == "show" {
        show
    } else {
        validity(&mut script, &[(OUTPUT, true)])
    };
    fs::write(call.join("status"), "1").unwrap();
    let release = build(&mut script, &[SHARED], false).join("started");
    fs::write(plan.join("wait-for"), release.to_str().unwrap()).unwrap();
    script.expect(
        &strings(&["derivation", "show", SHARED]),
        &metadata(&[(SHARED, OUTPUT, &[])]).to_string(),
    );
    validity(&mut script, &[(OUTPUT, true)]);
    let (status, _, _) = invoke(selected(), &root, &cache, &script.backend(), true);
    script.verify().unwrap();
    assert_eq!(status, ExitCode::SUCCESS);
    assert!(
        latest(&root, &cache)
            .notices
            .iter()
            .any(|n| n.code == "NixAdmissionUnavailable")
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(cache).unwrap();
}
