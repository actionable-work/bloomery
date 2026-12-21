use crate::run_args_at;
use bloomery_cli_types::MISSING_FLAKE_MESSAGE;
use bloomery_daemon::protocol::{
    ClientMessage, PROTOCOL, ServerMessage, read_message, write_message,
};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// A fresh directory with no `flake.nix` and no workspace configuration.
fn bare_directory(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bd-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("directory");
    root
}

fn run(root: &std::path::Path, arguments: &[&str]) -> (ExitCode, String) {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_args_at(arguments.iter().copied(), root, &mut stdout, &mut stderr);
    (status, String::from_utf8_lossy(&stderr).into_owned())
}

#[test]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-033"))]
fn daemon_serve_reports_its_own_errors_without_a_flake() {
    let root = bare_directory("config");
    let socket = root.join("d.sock");
    let config = root.join("missing.toml");
    let (status, stderr) = run(
        &root,
        &[
            "bloomery",
            "daemon",
            "serve",
            "--socket",
            socket.to_str().expect("utf-8"),
            "--config",
            config.to_str().expect("utf-8"),
        ],
    );
    assert_eq!(status, ExitCode::from(1));
    assert!(
        stderr.contains("cannot read daemon configuration"),
        "{stderr}"
    );
    assert!(!stderr.contains(MISSING_FLAKE_MESSAGE), "{stderr}");
    assert!(!root.join(".bloomery").exists());
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-032"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-033"))]
fn daemon_serve_answers_clients_and_stops_on_sigterm() {
    let root = bare_directory("serve");
    let socket = root.join("d.sock");
    let server = {
        let (root, socket) = (root.clone(), socket.clone());
        std::thread::spawn(move || {
            let socket = socket.to_str().expect("utf-8").to_owned();
            run(&root, &["bloomery", "daemon", "serve", "--socket", &socket])
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        if let Ok(stream) = UnixStream::connect(&socket) {
            break stream;
        }
        assert!(Instant::now() < deadline, "the daemon never listened");
        std::thread::sleep(Duration::from_millis(5));
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("deadline");
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "cli test".to_owned(),
        priority: None,
    };
    write_message(&mut stream, &hello).expect("hello");
    let welcome: ServerMessage = read_message(&mut stream).expect("welcome");
    assert!(matches!(welcome, ServerMessage::Welcome { .. }));

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // Signalling this test process is safe: `daemon serve` installed its
    // SIGTERM handler before the socket appeared, the handler only sets a
    // flag that nothing but `daemon serve` reads, and no other test in this
    // binary serves or installs a SIGTERM handler.
    // SAFETY: kill has no memory preconditions.
    assert_eq!(unsafe { kill(std::process::id() as i32, 15) }, 0);
    let (status, stderr) = server.join().expect("serve thread");
    assert_eq!(status, ExitCode::SUCCESS, "{stderr}");
    assert!(stderr.contains("serving on"), "{stderr}");
    assert!(!socket.exists(), "the socket is removed on shutdown");
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// Run the CLI and capture both streams.
fn run_both<I, T>(root: &std::path::Path, arguments: I) -> (ExitCode, String, String)
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_args_at(arguments, root, &mut stdout, &mut stderr);
    (
        status,
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-008"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-034"))]
fn daemon_status_names_the_socket_and_causes_when_unreachable() {
    let root = bare_directory("status-unreachable");
    let socket = root.join("nowhere.sock");
    let (status, stdout, stderr) = run_both(
        &root,
        [
            "bloomery",
            "daemon",
            "status",
            "--socket",
            socket.to_str().expect("utf-8"),
        ],
    );
    assert_eq!(status, ExitCode::from(1));
    assert!(stdout.is_empty(), "{stdout}");
    let message = stderr.to_string();
    assert!(
        message.contains(socket.to_str().expect("utf-8")),
        "{message}"
    );
    assert!(message.contains("not running"), "{message}");
    assert!(message.contains("path is wrong"), "{message}");
    assert!(message.contains("socket group"), "{message}");
    assert!(!message.contains(MISSING_FLAKE_MESSAGE), "{message}");
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// A snapshot with exact, unambiguous rendered figures.
fn sample_snapshot() -> bloomery_daemon::status::Snapshot {
    use bloomery_daemon::protocol::{Priority, Version};
    use bloomery_daemon::status::{
        CapsReport, CheckRow, Cumulative, DaemonState, KindTotals, PressureState, Snapshot,
        ThresholdsReport, Totals,
    };
    Snapshot {
        daemon: DaemonState {
            version: "9.9.9".to_owned(),
            protocol_version: Version { major: 1, minor: 1 },
            socket_path: Some(PathBuf::from("/run/bloomery/daemon.sock")),
            uptime_ms: 42_000,
            caps: CapsReport {
                build_jobs: 8,
                eval_units: 4,
                total_leases: 16,
                planner_eval_weight: 4,
                queued_requests: 256,
                connections: 64,
            },
            cumulative: Cumulative {
                eval: KindTotals {
                    admitted: 3,
                    queued: 2,
                    released: 1,
                    reclaimed: 0,
                },
                build: KindTotals {
                    admitted: 5,
                    queued: 0,
                    released: 4,
                    reclaimed: 1,
                },
            },
        },
        pressure: PressureState {
            memory_some_avg10: Some(1.5),
            io_full_avg60: Some(0.5),
            mem_available_percent: Some(87.5),
            strained: true,
            strained_ms: 7_000,
            thresholds: ThresholdsReport {
                memory_high: 20,
                memory_low: 10,
                io_high: 20,
                io_low: 10,
                available_low: 10,
                available_high: 15,
                hold_down_ms: 30_000,
            },
        },
        checks: vec![CheckRow {
            identity: "ws run".to_owned(),
            peer_uid: Some(1000),
            priority: Priority::Interactive,
            requested_slots: Some(7),
            job_slots: 4,
            eval_units: 4,
            leases_eval: 2,
            leases_build: 1,
            queued: 1,
            queued_wait_ms: 1_500,
            last_activity_ms: 300,
        }],
        totals: Totals {
            build_jobs_held: 4,
            build_jobs_cap: 8,
            eval_units_held: 4,
            eval_units_cap: 4,
            leases_eval: 2,
            leases_build: 1,
            leases_held: 3,
            leases_cap: 16,
            queued_eval: Some(1),
            queued_build: Some(0),
            queue_depth: 1,
            queue_wait_ms: 1_500,
            connections: 2,
        },
    }
}

/// Answer `rounds` status exchanges with the sample snapshot.
fn scripted_daemon(path: &std::path::Path, rounds: usize) -> std::thread::JoinHandle<()> {
    use bloomery_daemon::protocol::{
        ClientMessage, LeaseKind, PROTOCOL, ServerMessage, read_message, write_message,
    };
    use std::os::unix::net::UnixListener;
    let listener = UnixListener::bind(path).expect("bind");
    std::thread::spawn(move || {
        for _ in 0..rounds {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let hello: ClientMessage = read_message(&mut stream).expect("hello");
            assert!(matches!(hello, ClientMessage::Hello { .. }));
            write_message(
                &mut stream,
                &ServerMessage::Welcome {
                    version: PROTOCOL,
                    lease_kinds: vec![LeaseKind::Eval, LeaseKind::Build],
                    heartbeat_interval_ms: 100,
                },
            )
            .expect("welcome");
            let status: ClientMessage = read_message(&mut stream).expect("status");
            assert_eq!(status, ClientMessage::Status);
            write_message(
                &mut stream,
                &ServerMessage::Snapshot(Box::new(sample_snapshot())),
            )
            .expect("snapshot");
        }
    })
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-006"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-007"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-034"))]
fn daemon_status_prints_a_table_and_one_json_document() {
    let root = bare_directory("status-print");
    let socket = root.join("d.sock");
    let server = scripted_daemon(&socket, 2);
    let base: Vec<String> = vec![
        "bloomery".to_owned(),
        "daemon".to_owned(),
        "status".to_owned(),
        "--socket".to_owned(),
        socket.to_str().expect("utf-8").to_owned(),
    ];

    // Human mode: the daemon, pressure and totals sections come first.
    let (status, stdout, stderr) = run_both(&root, base.iter().cloned());
    assert_eq!(status, ExitCode::SUCCESS, "{stderr}");
    let daemon_at = stdout.find("daemon\n").expect("daemon section");
    let pressure_at = stdout.find("pressure\n").expect("pressure section");
    let totals_at = stdout.find("totals\n").expect("totals section");
    let checks_at = stdout.find("checks\n").expect("checks section");
    assert!(daemon_at < pressure_at && pressure_at < totals_at && totals_at < checks_at);
    for expected in [
        "9.9.9 (protocol 1.1)",
        "/run/bloomery/daemon.sock",
        "uptime       42.0s",
        "memory some  1.5%",
        "mem avail    87.5%",
        "strained (7.0s strained since start)",
        "build jobs   4/8",
        "eval units   4/4",
        "leases       3/16 (eval 2, build 1)",
        "queue        depth 1, longest wait 1.5s",
        "connections  2",
        "ws run  peer 1000  interactive  jobs 7 requested, 4 granted  units 4  leases 2+1  queued 1 (wait 1.5s)  last activity 0.3s ago",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in {stdout}"
        );
    }

    // JSON mode: one structured document carrying the same snapshot exactly.
    let mut json_args = base.clone();
    json_args.push("--json".to_owned());
    let (status, stdout, stderr) = run_both(&root, json_args.iter().cloned());
    assert_eq!(status, ExitCode::SUCCESS, "{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).expect("one JSON document");
    crate::commands::assert_no_ansi(&document);
    assert_eq!(document["command"], serde_json::json!("daemon"));
    assert_eq!(document["operation"], serde_json::json!("daemon status"));
    assert_eq!(document["status"], serde_json::json!("succeeded"));
    assert_eq!(
        document["result"],
        serde_json::to_value(sample_snapshot()).expect("snapshot")
    );

    server.join().expect("script");
    let _ = std::fs::remove_file(&socket);
    std::fs::remove_dir_all(root).expect("cleanup");
}
