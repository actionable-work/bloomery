//! Crate-wide properties: the daemon's reach and its protocol surface.

use crate::protocol::{
    BusyReason, ClientMessage, EvalKind, GoodbyeReason, LeaseKind, LeaseRequest, PROTOCOL,
    Priority, RejectReason, ServerMessage, decode, encode,
};
use crate::status::{
    CapsReport, CheckRow, Cumulative, DaemonState, KindTotals, PressureState, Snapshot,
    ThresholdsReport, Totals,
};
use std::collections::BTreeSet;
use std::path::PathBuf;

const MANIFEST: &str = include_str!("../Cargo.toml");
const SOURCES: &[(&str, &str)] = &[
    ("lib.rs", include_str!("lib.rs")),
    ("broker.rs", include_str!("broker.rs")),
    ("config.rs", include_str!("config.rs")),
    ("log.rs", include_str!("log.rs")),
    ("os.rs", include_str!("os.rs")),
    ("protocol.rs", include_str!("protocol.rs")),
    ("server.rs", include_str!("server.rs")),
    ("leases.rs", include_str!("leases.rs")),
    ("pressure.rs", include_str!("pressure.rs")),
    ("status.rs", include_str!("status.rs")),
];

fn dependencies(section: &str) -> BTreeSet<String> {
    let manifest: toml::Table = toml::from_str(MANIFEST).expect("manifest");
    manifest
        .get(section)
        .and_then(toml::Value::as_table)
        .map(|table| table.keys().cloned().collect())
        .unwrap_or_default()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-001"))]
fn the_daemon_depends_on_nothing_that_builds_evaluates_or_runs() {
    let allowed: BTreeSet<String> = ["bloomery-daemon-config", "serde", "serde_json"]
        .map(String::from)
        .into();
    assert_eq!(dependencies("dependencies"), allowed);
    assert_eq!(dependencies("build-dependencies"), BTreeSet::new());

    let modules = SOURCES[0]
        .1
        .lines()
        .filter(|line| line.trim_start_matches("pub ").starts_with("mod "))
        .filter(|line| !line.contains("tests"))
        .count();
    assert_eq!(modules + 1, SOURCES.len(), "scan every production module");

    // Assembled at run time so this test's own text never matches.
    let forbidden = [
        ["/nix", "/store"].concat(),
        ["nix", "-store"].concat(),
        ["nix", "-instantiate"].concat(),
        ["std::", "process"].concat(),
        ["Command", "::new"].concat(),
        ["bloomery", "_nix"].concat(),
        ["fs::", "write"].concat(),
        ["File", "::create"].concat(),
        ["Open", "Options"].concat(),
    ];
    for (name, source) in SOURCES {
        for token in &forbidden {
            assert!(!source.contains(token.as_str()), "{name} mentions {token}");
        }
    }
}

fn client_messages() -> Vec<ClientMessage> {
    vec![
        ClientMessage::Hello {
            version: PROTOCOL,
            identity: "ws run".to_owned(),
            priority: Some(Priority::Interactive),
        },
        ClientMessage::Acquire {
            request_id: 1,
            lease: LeaseRequest::Eval {
                eval: EvalKind::Planner,
            },
            record_key: None,
            estimated_memory_bytes: Some(1),
        },
        ClientMessage::Acquire {
            request_id: 2,
            lease: LeaseRequest::Build { slots: 2 },
            record_key: None,
            estimated_memory_bytes: None,
        },
        ClientMessage::Release { lease_id: 1 },
        ClientMessage::Status,
    ]
}

/// A fully populated snapshot, so the payload scan sees every field name.
fn sample_snapshot() -> Snapshot {
    let totals = KindTotals {
        admitted: 1,
        queued: 2,
        released: 3,
        reclaimed: 4,
    };
    Snapshot {
        daemon: DaemonState {
            version: "0.1.0".to_owned(),
            protocol_version: PROTOCOL,
            socket_path: Some(PathBuf::from("/run/bloomery/daemon.sock")),
            uptime_ms: 5,
            caps: CapsReport {
                build_jobs: 8,
                eval_units: 8,
                total_leases: 32,
                planner_eval_weight: 4,
                queued_requests: 256,
                connections: 64,
            },
            cumulative: Cumulative {
                eval: totals,
                build: totals,
            },
        },
        pressure: PressureState {
            memory_some_avg10: Some(1.5),
            io_full_avg60: Some(0.5),
            mem_available_percent: Some(87.5),
            strained: false,
            strained_ms: 6,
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
            priority: Priority::Normal,
            requested_slots: Some(4),
            job_slots: 4,
            eval_units: 1,
            leases_eval: 1,
            leases_build: 1,
            queued: 1,
            queued_wait_ms: 7,
            last_activity_ms: 8,
        }],
        totals: Totals {
            build_jobs_held: 4,
            build_jobs_cap: 8,
            eval_units_held: 1,
            eval_units_cap: 8,
            leases_eval: 1,
            leases_build: 1,
            leases_held: 2,
            leases_cap: 32,
            queued_eval: Some(1),
            queued_build: Some(0),
            queue_depth: 1,
            queue_wait_ms: 7,
            connections: 1,
        },
    }
}

fn server_messages() -> Vec<ServerMessage> {
    vec![
        ServerMessage::Welcome {
            version: PROTOCOL,
            lease_kinds: vec![LeaseKind::Eval, LeaseKind::Build],
            heartbeat_interval_ms: 1,
        },
        ServerMessage::Reject {
            reason: RejectReason::Version,
            message: "text".to_owned(),
        },
        ServerMessage::Admitted {
            request_id: 1,
            lease_id: 1,
            slots: Some(1),
        },
        ServerMessage::Busy {
            request_id: 1,
            reason: BusyReason::QueueFull,
        },
        ServerMessage::Heartbeat,
        ServerMessage::Goodbye {
            reason: GoodbyeReason::Shutdown,
        },
        ServerMessage::Snapshot(Box::new(sample_snapshot())),
    ]
}

/// Fails to compile when a message is added without extending the samples.
fn sampled(client: &ClientMessage, server: &ServerMessage) {
    match client {
        ClientMessage::Hello { .. }
        | ClientMessage::Acquire { .. }
        | ClientMessage::Release { .. }
        | ClientMessage::Status => {}
    }
    match server {
        ServerMessage::Welcome { .. }
        | ServerMessage::Reject { .. }
        | ServerMessage::Admitted { .. }
        | ServerMessage::Busy { .. }
        | ServerMessage::Heartbeat
        | ServerMessage::Goodbye { .. }
        | ServerMessage::Snapshot(..) => {}
    }
}

fn keys(value: &serde_json::Value, out: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                out.insert(key.clone());
                keys(child, out);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| keys(item, out)),
        _ => {}
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-008"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-001"))]
fn messages_carry_counters_identities_and_grants_only() {
    sampled(&client_messages()[0], &server_messages()[0]);
    let mut seen = BTreeSet::new();
    for message in client_messages() {
        keys(&serde_json::to_value(&message).expect("json"), &mut seen);
    }
    for message in server_messages() {
        keys(&serde_json::to_value(&message).expect("json"), &mut seen);
    }
    let allowed: BTreeSet<String> = [
        "type",
        "version",
        "major",
        "minor",
        "identity",
        "priority",
        "requestId",
        "lease",
        "kind",
        "eval",
        "slots",
        "estimatedMemoryBytes",
        "leaseId",
        "leaseKinds",
        "heartbeatIntervalMs",
        "reason",
        "message",
        "daemon",
        "pressure",
        "checks",
        "totals",
        "protocolVersion",
        "socketPath",
        "uptimeMs",
        "caps",
        "cumulative",
        "buildJobs",
        "evalUnits",
        "totalLeases",
        "plannerEvalWeight",
        "queuedRequests",
        "connections",
        "build",
        "admitted",
        "queued",
        "released",
        "reclaimed",
        "memorySomeAvg10",
        "ioFullAvg60",
        "memAvailablePercent",
        "strained",
        "strainedMs",
        "thresholds",
        "memoryHigh",
        "memoryLow",
        "ioHigh",
        "ioLow",
        "availableLow",
        "availableHigh",
        "holdDownMs",
        "peerUid",
        "requestedSlots",
        "queuedEval",
        "queuedBuild",
        "jobSlots",
        "leasesEval",
        "leasesBuild",
        "queuedWaitMs",
        "lastActivityMs",
        "buildJobsHeld",
        "buildJobsCap",
        "evalUnitsHeld",
        "evalUnitsCap",
        "leasesHeld",
        "leasesCap",
        "queueDepth",
        "queueWaitMs",
    ]
    .map(String::from)
    .into();
    assert_eq!(seen, allowed);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-008"))]
fn smuggled_payload_fields_never_reach_the_daemon() {
    let body = br#"{"type":"acquire","requestId":4,"lease":{"kind":"build","slots":2,"drv":"x.drv"},"inputs":["src"],"script":"echo"}"#;
    let parsed: ClientMessage = decode(body).expect("unknown fields are ignored");
    assert_eq!(
        parsed,
        ClientMessage::Acquire {
            request_id: 4,
            lease: LeaseRequest::Build { slots: 2 },
            record_key: None,
            estimated_memory_bytes: None,
        }
    );
    let reencoded = encode(&parsed);
    let text = String::from_utf8_lossy(&reencoded[4..]);
    assert!(!text.contains("drv") && !text.contains("inputs") && !text.contains("script"));
}
