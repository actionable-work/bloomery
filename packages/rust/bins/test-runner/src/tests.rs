use super::*;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::mpsc;

const LIMIT: Duration = Duration::from_secs(2);

fn run(log: &str, code: Option<i32>) -> Run {
    Run {
        pass_ends: vec![log.len()],
        log: log.as_bytes().to_vec(),
        cpu: Duration::ZERO,
        elapsed: Duration::from_micros(12007),
        exit: code.map(|n| ExitStatus::from_raw(n << 8)),
    }
}

fn report(run: Run) -> String {
    let mut out = Vec::new();
    run.replay(&mut out, "unit", "crate", LIMIT).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-057"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-059"))]
fn pretty_results_stop_at_captured_failures() {
    let log = "running 5 tests
test a::b - should panic ... ok <1.008s>
test c ... FAILED <0.099s>
test d ... ignored, reason
test e ... ignored
test f ... ok <bad>
failures:
---- c stdout ----
thread 'c' panicked
test fake ... ok <2.000s>
test result: FAILED.
";
    let output = report(run(log, Some(101)));
    assert!(output.starts_with(log));
    let records: Vec<_> = output
        .lines()
        .filter_map(|line| line.strip_prefix("@bloomery-test "))
        .collect();
    assert_eq!(
        records,
        [
            r#"{"kind":"unit","binary":"crate","test":"a::b","status":"ok","exec_time_ms":1008}"#,
            r#"{"kind":"unit","binary":"crate","test":"c","status":"failed","exec_time_ms":99}"#,
            r#"{"kind":"unit","binary":"crate","test":"d","status":"ignored","exec_time_ms":0}"#,
            r#"{"kind":"unit","binary":"crate","test":"e","status":"ignored","exec_time_ms":0}"#,
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-057"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-058"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-036"))]
fn names_round_trip_as_json() {
    let name = "quoted\"\\\t\u{1}λ";
    let mut out = Vec::new();
    run(&format!("test {name} ... ok <0.000s>\n"), Some(0))
        .replay(&mut out, "unit", name, LIMIT)
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    let records: Vec<serde_json::Value> = text
        .lines()
        .filter(|line| line.starts_with('@'))
        .map(|line| serde_json::from_str(line.split_once(' ').unwrap().1).unwrap())
        .collect();
    assert_eq!(records[0]["test"], name);
    assert_eq!(records[0]["binary"], name);
    assert_eq!(records[1]["binary"], name);
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-056"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-060"))]
fn kill_preserves_completed_results_and_names_pending_tests_once() {
    let output = report(run(
        "test done has been running for over 60 seconds
test done ... ok <60.123s>
test slow - should panic has been running for over 60 seconds
test slow - should panic has been running for over 120 seconds
test slow - should panic ... FAILED <1.2",
        None,
    ));
    assert_eq!(output.matches("@bloomery-test ").count(), 1);
    assert!(output.contains("Unit test crate timed out after 2s\nStill running: slow\n"));
    assert_eq!(output.matches("Still running:").count(), 1);
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-058"))]
fn only_a_deadline_is_a_timeout() {
    for (code, status) in [
        (Some(0), "ok"),
        (Some(124), "failed"),
        (Some(137), "failed"),
        (None, "timeout"),
    ] {
        let output = report(run("", code));
        assert!(output.ends_with(&format!(
            "\"status\":\"{status}\",\"cpu_time_ms\":0,\"wall_time_ms\":12.007}}\n"
        )));
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-050"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-052"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-054"))]
fn two_workers_drain_the_queue_but_replay_in_file_order() {
    let (send, receive) = mpsc::channel();
    let receive = Mutex::new(receive);
    let results = ordered(&[0, 1, 2], 2, |&id| {
        if id == 0 {
            receive.lock().unwrap().recv_timeout(LIMIT).unwrap();
        } else if id == 2 {
            send.send(()).unwrap();
        }
        (id, thread::current().id())
    });
    let first = results[0].1;
    let second = results[1].1;
    assert_ne!(first, second);
    assert_eq!(results, [(0, first), (1, second), (2, second)]);
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-053"))]
fn serial_execution_and_zero_cores_use_one_worker() {
    for jobs in [0, 1] {
        let order = Mutex::new(Vec::new());
        ordered(&[1, 2, 3], jobs, |&id| {
            order.lock().unwrap().push((thread::current().id(), id))
        });
        let calls = order.into_inner().unwrap();
        let worker = calls[0].0;
        assert_eq!(calls, [(worker, 1), (worker, 2), (worker, 3)]);
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-054"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-055"))]
fn suite_replays_every_binary_and_lists_failures() {
    let mut out = Vec::new();
    let runs = vec![
        Ok(run("first", None)),
        Ok(run("second", Some(0))),
        Ok(run("third", Some(1))),
    ];
    assert_eq!(
        replay_suite(&mut out, &["a", "b", "c"], runs, LIMIT).unwrap(),
        ExitCode::FAILURE
    );
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<_> = text.lines().filter(|line| !line.starts_with('@')).collect();
    assert_eq!(
        lines,
        [
            "Running integration test a...",
            "first",
            "Integration test a timed out after 2s",
            "Running integration test b...",
            "second",
            "Running integration test c...",
            "third",
            "Failed integration tests: a c"
        ]
    );
}
