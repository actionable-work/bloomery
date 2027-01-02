//! A stand-in Nix program: `/bin/sh` runs the script named `build` in the
//! workspace, which counts its runs and replays the errors of each failing one.
use super::*;
use serde_json::json;
use std::path::PathBuf;

const DRV: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-check.drv";

struct Fake {
    root: PathBuf,
}

impl Fake {
    /// Run `n` up to `failing` writes `errors`, with `RUN` replaced by `n`,
    /// and exits 1; later ones succeed. An entry that is a whole `@nix` record
    /// is written as it is, any other one as an error message.
    fn new(name: &str, failing: usize, errors: &[&str]) -> Self {
        let root =
            std::env::temp_dir().join(format!("bloomery-waves-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for run in 1..=failing {
            let output = errors
                .iter()
                .map(|error| {
                    let message = error.replace("RUN", &run.to_string());
                    if message.starts_with("@nix ") {
                        return format!("{message}\n");
                    }
                    format!("@nix {}\n", json!({"action":"msg","level":0,"msg":message}))
                })
                .collect::<String>();
            fs::write(root.join(format!("errors.{run}")), output).unwrap();
        }
        let script = r#"echo run >> runs
n=0
while read -r _; do n=$((n+1)); done < runs
if [ -e "errors.$n" ]; then
  while IFS= read -r line; do printf '%s\n' "$line" >&2; done < "errors.$n"
  exit 1
fi
echo "succeeded on run $n"
"#;
        fs::write(root.join("build"), script).unwrap();
        Self { root }
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.root.join("runs")).map_or(0, |runs| runs.lines().count())
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("batch.log")).unwrap()
    }

    fn realize(&self, rebuild: bool) -> BatchRealization {
        NixCli::with_executable("/bin/sh").run_waves(
            &self.root,
            &[DRV.to_owned()],
            BatchOptions {
                rebuild,
                ..BatchOptions::default()
            },
            &self.root.join("batch.log"),
            CancellationToken::new(InterruptFlag::new()),
            None,
        )
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn codes(batch: &BatchRealization) -> Vec<&str> {
    batch.notices.iter().map(|n| n.code.as_str()).collect()
}

const TIMEOUT: &str = "error: unable to download 'https://cache.example/RUN.narinfo': Timeout was reached (28) Operation too slow";

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-061"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-062"))]
fn a_transfer_failure_followed_by_success_passes_with_the_cause() {
    let fake = Fake::new("once", 1, &[TIMEOUT]);
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 2);
    assert_eq!(batch.operational_error, None);
    assert!(batch.failures.is_empty() && !batch.canceled);
    assert_eq!(batch.successful_batches[DRV], "batch.log");
    assert_eq!(codes(&batch), ["NixBatchRetried"]);
    let message = &batch.notices[0].message;
    assert!(
        message.contains("1.narinfo") && message.contains("retry 1 of 2"),
        "{message}"
    );
    // Both attempts stay in the one retained log, under a heading.
    let log = fake.log();
    let (first, second) = log.split_once("--- attempt 2 of 3 ---").expect("heading");
    assert!(first.contains("1.narinfo"), "{log}");
    assert!(second.contains("succeeded on run 2"), "{log}");
    assert!(!fake.root.join("batch.retry-1.log").exists());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-061"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-063"))]
fn a_persistent_transfer_failure_stops_after_two_retries_with_the_last_message() {
    let fake = Fake::new("always", 3, &[TIMEOUT]);
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 3);
    let error = batch.operational_error.as_deref().unwrap();
    assert!(
        error.contains("3.narinfo") && !error.contains("2.narinfo"),
        "{error}"
    );
    assert!(batch.successful_batches.is_empty());
    assert_eq!(
        codes(&batch),
        ["NixBatchRetried", "NixBatchRetried", "NixBatchFailed"]
    );
    let log = fake.log();
    for part in ["1.narinfo", "2.narinfo", "3.narinfo", "attempt 3 of 3"] {
        assert!(log.contains(part), "{log}");
    }
}

/// Runs the batch once and reports it without a pass.
fn assert_final(name: &str, errors: &[&str]) {
    let fake = Fake::new(name, 1, errors);
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 1, "{errors:?}");
    assert!(batch.successful_batches.is_empty(), "{errors:?}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-064"))]
fn a_blamed_derivation_is_not_retried() {
    let fake = Fake::new("blamed", 1, &[TIMEOUT, &format!("Cannot build '{DRV}'.")]);
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 1);
    assert!(batch.failures.contains_key(DRV));
    assert_eq!(batch.operational_error, None);
}

/// Failures Nix reports without a derivation, or in wording not listed as a
/// transfer error.
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-064"))]
fn other_failures_are_not_retried() {
    // Both `timeout` and `max-silent-time` end a build with this text.
    assert_final(
        "timeout",
        &["timed out after \u{1b}[35;1m3\u{1b}[0m seconds"],
    );
    assert_final(
        "refs",
        &[
            "output '/nix/store/y38v06f5y9v7cwgzz7v56y0anf9lx05y-refs' is not allowed to refer to the following paths:\n  /nix/store/na6c0c3asn9hika51zmvbyh8l7402skj-dep",
        ],
    );
    assert_final("disk", &["error: writing to file: No space left on device"]);
    assert_final(
        "builder",
        &["error: Nix daemon disconnected unexpectedly (maybe it crashed?)"],
    );
    assert_final(
        "ssh",
        &["error: failed to start SSH connection to 'builder.example'"],
    );
    assert_final(
        "named",
        &[&format!(
            "error: builder for '{DRV}' failed with exit code 1"
        )],
    );
    assert_final("silent", &[]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-064"))]
fn a_transfer_error_beside_an_unknown_one_is_not_retried() {
    assert_final("mixed", &[TIMEOUT, "timed out after 3 seconds"]);
    assert_final("mixed-after", &["error: something new", TIMEOUT]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-064"))]
fn a_cut_off_record_is_not_retried() {
    let fake = Fake::new("cut", 1, &[TIMEOUT]);
    let path = fake.root.join("errors.1");
    let mut errors = fs::read_to_string(&path).unwrap();
    errors.push_str("@nix {\"action\":\"msg\",\"level\":0,\"msg\":\"timed\n");
    fs::write(path, errors).unwrap();
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 1);
    assert!(batch.operational_error.is_some());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-065"))]
fn a_rebuild_is_not_retried() {
    let fake = Fake::new("rebuild", 1, &[TIMEOUT]);
    // `sh build` ignores the extra arguments.
    let batch = fake.realize(true);
    assert_eq!(fake.runs(), 1);
    assert!(batch.operational_error.is_some());
    assert_eq!(codes(&batch), ["NixBatchFailed"]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-066"))]
fn cancellation_between_attempts_stops_the_retries() {
    let fake = Fake::new("canceled", 3, &[TIMEOUT]);
    let cancellation = CancellationToken::new(InterruptFlag::new());
    let derivations = [DRV.to_owned()];
    let log_path = fake.root.join("batch.log");
    let wave = Wave {
        root: &fake.root,
        derivations: &derivations,
        options: BatchOptions::default(),
        jobs: None,
        log_path: &log_path,
        cancellation: &cancellation,
        progress: None,
    };
    // The cancellation arrives once the first attempt has ended.
    let (batch, retries) = NixCli::with_executable("/bin/sh").run_wave(&wave, &|| fake.runs() == 1);
    assert_eq!((fake.runs(), retries), (1, 0));
    assert!(batch.canceled);
    assert_eq!(batch.operational_error, None);
}

// Records as Nix 2.35.6 and Determinate Nix 3.26.0 (2.36.1) both wrote them,
// with ids shortened: the counter of builds, a started build and the counter's
// `[done, expected, running, failed]`.
const BUILDS: &str = r#"@nix {"action":"start","id":1,"level":0,"parent":0,"text":"","type":104}"#;
const STARTED: &str = r#"@nix {"action":"start","fields":["/nix/store/hlqqd61gfhywzkv4d6hjn5n7b1vjpc51-bad.drv","",1,1],"id":2,"level":3,"parent":0,"text":"building","type":105}"#;
const RUNNING: &str = r#"@nix {"action":"result","fields":[0,2,1,0],"id":1,"type":105}"#;
const ONE_FAILED: &str = r#"@nix {"action":"result","fields":[0,2,0,1],"id":1,"type":105}"#;
const NONE_FAILED: &str = r#"@nix {"action":"result","fields":[1,2,0,0],"id":1,"type":105}"#;

/// A root fails, then a cache query aborts Nix before it names the root.
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-068"))]
fn a_counted_build_failure_missing_from_the_errors_is_not_retried() {
    assert_final("hidden", &[BUILDS, STARTED, RUNNING, ONE_FAILED, TIMEOUT]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-068"))]
fn started_builds_without_a_readable_count_are_not_retried() {
    assert_final("uncounted", &[BUILDS, STARTED, TIMEOUT]);
    assert_final(
        "short-count",
        &[
            BUILDS,
            r#"@nix {"action":"result","fields":[0,1],"id":1,"type":105}"#,
            TIMEOUT,
        ],
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-068"))]
fn a_cache_failure_beside_builds_that_did_not_fail_is_retried() {
    let fake = Fake::new(
        "unfailed",
        1,
        &[BUILDS, STARTED, RUNNING, NONE_FAILED, TIMEOUT],
    );
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 2);
    assert_eq!(batch.operational_error, None);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-069"))]
fn a_killed_nix_is_not_retried() {
    let fake = Fake::new("killed", 1, &[TIMEOUT]);
    let path = fake.root.join("build");
    let script = fs::read_to_string(&path).unwrap();
    fs::write(path, script.replace("exit 1", "kill -KILL $$")).unwrap();
    let batch = fake.realize(false);
    assert_eq!(fake.runs(), 1);
    assert!(batch.successful_batches.is_empty());
    assert!(batch.operational_error.is_some());
}

/// A hidden run, the first attempt cut off and the second downloading.
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-067"))]
fn a_cut_off_check_that_is_then_downloaded_keeps_no_timings() {
    const OUTPUT: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-check";
    let report = r#"@nix {"action":"result","fields":["@bloomery-test {\"kind\":\"unit\",\"binary\":\"b\",\"test\":\"t\",\"status\":\"ok\",\"exec_time_ms\":1}"],"id":2,"type":101}"#;
    let started = STARTED.replace("/nix/store/hlqqd61gfhywzkv4d6hjn5n7b1vjpc51-bad.drv", DRV);
    let fake = Fake::new(
        "downloaded",
        1,
        &[BUILDS, &started, report, NONE_FAILED, TIMEOUT],
    );
    let downloaded = format!(
        r#"@nix {{"action":"start","fields":["{OUTPUT}","https://cache.example"],"id":3,"level":0,"parent":0,"text":"","type":108}}"#
    );
    let script = fs::read_to_string(fake.root.join("build")).unwrap();
    fs::write(
        fake.root.join("build"),
        script.replace(
            "echo \"succeeded",
            &format!("printf '%s\\n' '{downloaded}' >&2\necho \"succeeded"),
        ),
    )
    .unwrap();
    let (sender, _receiver) = std::sync::mpsc::channel();
    let sink = ProgressSink::new(sender, false)
        .with_run_start(std::time::Instant::now())
        .with_metadata(
            BTreeMap::from([(DRV.to_owned(), vec!["check".to_owned()])]),
            BTreeMap::new(),
        );
    let plan = CheckPlan {
        nested_tests: Default::default(),
        runs_ignored: Default::default(),
        evidence: Default::default(),
        cutoff: None,
        attribute: "check".into(),
        derivation: Some(DRV.into()),
        eval_error: None,
        outputs: vec![OUTPUT.into()],
    };
    let batch = NixCli::with_executable("/bin/sh").realize_batch(
        &fake.root,
        &[plan],
        BatchOptions::default(),
        &fake.root.join("batch.log"),
        CancellationToken::new(InterruptFlag::new()),
        &sink,
    );
    assert_eq!(fake.runs(), 2, "{batch:?}");
    assert!(sink.take_test_timings().by_derivation.is_empty());
}
