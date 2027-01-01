//! The human table: section order, exact lines, and the self label.

use super::render;
use crate::STATUS_IDENTITY;
use bloomery_daemon_protocol::protocol::{Priority, Version};
use bloomery_daemon_protocol::status::{
    CapsReport, CheckRow, Cumulative, DaemonState, KindTotals, PressureState, Snapshot,
    ThresholdsReport, Totals,
};
use std::path::PathBuf;

/// A fully populated snapshot with exact, unambiguous rendered figures.
fn sample() -> Snapshot {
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
                eval: KindTotals::default(),
                build: KindTotals::default(),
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
            requested_slots: Some(4),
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

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-006"))]
fn the_table_orders_the_sections_and_renders_exact_figures() {
    let text = render(&sample());
    let daemon_at = text.find("daemon\n").expect("daemon section");
    let pressure_at = text.find("pressure\n").expect("pressure section");
    let totals_at = text.find("totals\n").expect("totals section");
    let checks_at = text.find("checks\n").expect("checks section");
    assert!(daemon_at < pressure_at && pressure_at < totals_at && totals_at < checks_at);
    for expected in [
        "9.9.9 (protocol 1.1)",
        "/run/bloomery/daemon.sock",
        "uptime       42.0s",
        "caps         build jobs 8, eval units 4, total leases 16, queued requests 256, connections 64",
        "memory some  1.5%   io full 0.5%",
        "mem avail    87.5%",
        "strained (7.0s strained since start)",
        "build jobs   4/8",
        "eval units   4/4",
        "leases       3/16 (eval 2, build 1)",
        "queued       eval 1, build 0",
        "queue        depth 1, longest wait 1.5s",
        "connections  2",
        "ws run  peer 1000  interactive  jobs 4 requested, 4 granted  units 4  leases 2+1  queued 1 (wait 1.5s)  last activity 0.3s ago",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-006"))]
fn an_empty_check_section_says_none_connected() {
    let mut snapshot = sample();
    snapshot.checks.clear();
    let text = render(&snapshot);
    assert!(text.contains("checks\n  (none connected)\n"), "{text}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-006"))]
fn the_readers_own_connection_is_labelled() {
    let mut snapshot = sample();
    snapshot.checks.push(CheckRow {
        identity: STATUS_IDENTITY.to_owned(),
        peer_uid: None,
        priority: Priority::Normal,
        requested_slots: Some(0),
        job_slots: 0,
        eval_units: 0,
        leases_eval: 0,
        leases_build: 0,
        queued: 0,
        queued_wait_ms: 0,
        last_activity_ms: 0,
    });
    let text = render(&snapshot);
    assert!(
        text.contains(&format!(
            "{STATUS_IDENTITY} (this reader)  peer n/a  normal"
        )),
        "{text}"
    );
    // Every other row keeps its plain form.
    assert!(
        text.contains("ws run  peer 1000") && !text.contains("ws run (this reader)"),
        "{text}"
    );
}
