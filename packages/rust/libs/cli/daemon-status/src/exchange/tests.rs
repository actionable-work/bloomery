//! The status exchange against scripted peers on real temp sockets.

use super::{StatusError, exchange};
use bloomery_daemon_protocol::protocol::{
    ClientMessage, LeaseKind, PROTOCOL, Priority, RejectReason, ServerMessage, Version, decode,
    read_frame, write_message,
};
use bloomery_daemon_protocol::status::{
    CapsReport, CheckRow, Cumulative, DaemonState, KindTotals, PressureState, Snapshot,
    ThresholdsReport, Totals,
};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A fresh socket path in the temporary directory.
fn socket_path() -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("bd-status-{}-{suffix}.sock", std::process::id()))
}

/// A fully populated snapshot with exact fields.
fn sample() -> Snapshot {
    Snapshot {
        daemon: DaemonState {
            version: "9.9.9".to_owned(),
            protocol_version: Version { major: 1, minor: 1 },
            socket_path: Some(PathBuf::from("/run/bloomery/daemon.sock")),
            uptime_ms: 42,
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
            memory_some_avg10: Some(1.25),
            io_full_avg60: Some(0.5),
            mem_available_percent: Some(87.5),
            strained: true,
            strained_ms: 7000,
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
            requested_slots: Some(4),
            job_slots: 4,
            eval_units: 4,
            leases_eval: 2,
            leases_build: 1,
            queued: 1,
            queued_wait_ms: 1500,
            last_activity_ms: 250,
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
            queue_wait_ms: 1500,
            connections: 2,
        },
    }
}

/// Serve one scripted exchange on a fresh socket.
fn scripted(
    script: impl Fn(&mut UnixStream) + Send + Sync + 'static,
) -> (PathBuf, std::thread::JoinHandle<()>) {
    let path = socket_path();
    let listener = UnixListener::bind(&path).expect("bind");
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            script(&mut stream);
        }
    });
    (path, handle)
}

/// Read one frame, expecting a hello, and return its protocol version.
fn read_hello(stream: &mut UnixStream) -> Version {
    let body = read_frame(stream).expect("hello frame");
    match decode::<ClientMessage>(&body).expect("hello") {
        ClientMessage::Hello { version, .. } => version,
        other => panic!("expected hello, got {other:?}"),
    }
}

/// The welcome of a daemon speaking `version`.
fn welcome(version: Version) -> ServerMessage {
    ServerMessage::Welcome {
        version,
        lease_kinds: vec![LeaseKind::Eval, LeaseKind::Build],
        heartbeat_interval_ms: 100,
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-001"))]
fn the_exchange_carries_the_snapshot_exactly() {
    let (path, handle) = scripted(|stream| {
        assert_eq!(read_hello(stream), PROTOCOL);
        write_message(stream, &welcome(PROTOCOL)).expect("welcome");
        let status = read_frame(stream).expect("status frame");
        assert_eq!(
            decode::<ClientMessage>(&status).expect("status message"),
            ClientMessage::Status
        );
        write_message(stream, &ServerMessage::Snapshot(Box::new(sample()))).expect("snapshot");
    });
    assert_eq!(super::fetch_snapshot(&path).expect("snapshot"), sample());
    handle.join().expect("script");
    let _ = std::fs::remove_file(&path);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-008"))]
fn an_unreachable_socket_names_the_path_and_the_causes() {
    let path = std::env::temp_dir().join("bd-status-missing-dir/daemon.sock");
    let error = super::fetch_snapshot(&path).expect_err("unreachable");
    assert!(
        matches!(error, StatusError::Unreachable { .. }),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(message.contains("not running"), "{message}");
    assert!(message.contains("path is wrong"), "{message}");
    assert!(message.contains("socket group"), "{message}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-008"))]
fn a_version_rejection_names_the_socket_and_the_causes() {
    let (path, handle) = scripted(|stream| {
        read_hello(stream);
        write_message(
            stream,
            &ServerMessage::Reject {
                reason: RejectReason::Version,
                message:
                    "protocol major version 2 is not supported; this daemon speaks major version 1"
                        .to_owned(),
            },
        )
        .expect("reject");
    });
    let error = super::fetch_snapshot(&path).expect_err("rejected");
    assert!(
        matches!(
            &error,
            StatusError::Rejected {
                reason: RejectReason::Version,
                ..
            }
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(message.contains("major version 2"), "{message}");
    assert!(
        message.contains("incompatible protocol versions"),
        "{message}"
    );
    handle.join().expect("script");
    let _ = std::fs::remove_file(&path);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-008"))]
fn an_old_daemon_fails_as_a_version_error_not_a_closed_connection() {
    let (path, handle) = scripted(|stream| {
        assert_eq!(read_hello(stream), PROTOCOL);
        // The daemon negotiates the lower minor: no status feature there.
        write_message(stream, &welcome(Version { major: 1, minor: 0 })).expect("welcome");
    });
    let error = super::fetch_snapshot(&path).expect_err("too old");
    assert!(
        matches!(
            &error,
            StatusError::Version { negotiated, .. } if *negotiated == Version { major: 1, minor: 0 }
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(message.contains("1.0"), "{message}");
    assert!(message.contains("minor version 1 or higher"), "{message}");
    assert!(message.contains("too old"), "{message}");
    handle.join().expect("script");
    let _ = std::fs::remove_file(&path);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-008"))]
fn a_reject_after_the_status_request_maps_to_a_rejection() {
    let (path, handle) = scripted(|stream| {
        read_hello(stream);
        write_message(stream, &welcome(PROTOCOL)).expect("welcome");
        let status = read_frame(stream).expect("status frame");
        assert_eq!(
            decode::<ClientMessage>(&status).expect("status"),
            ClientMessage::Status
        );
        write_message(
            stream,
            &ServerMessage::Reject {
                reason: RejectReason::Protocol,
                message: "the snapshot request is not allowed here".to_owned(),
            },
        )
        .expect("reject");
    });
    let error = super::fetch_snapshot(&path).expect_err("rejected");
    assert!(
        matches!(
            &error,
            StatusError::Rejected {
                reason: RejectReason::Protocol,
                message,
                ..
            } if message.contains("not allowed")
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(
        message.contains("refused the snapshot request"),
        "{message}"
    );
    handle.join().expect("script");
    let _ = std::fs::remove_file(&path);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-001"))]
fn a_connection_that_closes_early_fails_as_closed() {
    let (path, handle) = scripted(|stream| {
        read_hello(stream);
        // Drop the stream without answering: the exchange ends here.
    });
    let error = super::fetch_snapshot(&path).expect_err("closed");
    assert!(matches!(error, StatusError::Closed { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    handle.join().expect("script");
    let _ = std::fs::remove_file(&path);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-001"))]
fn the_budget_bounds_the_whole_exchange_not_each_read() {
    let (path, handle) = scripted(|stream| {
        read_hello(stream);
        write_message(stream, &welcome(PROTOCOL)).expect("welcome");
        // The daemon stays alive with heartbeats and never answers: only the
        // shared budget can end this exchange.
        while write_message(stream, &ServerMessage::Heartbeat).is_ok() {
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let started = Instant::now();
    let error = exchange(&path, Duration::from_millis(300)).expect_err("budget");
    assert!(matches!(error, StatusError::Io { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains(&path.display().to_string()), "{message}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the exchange hung"
    );
    handle.join().expect("script");
    let _ = std::fs::remove_file(&path);
}
