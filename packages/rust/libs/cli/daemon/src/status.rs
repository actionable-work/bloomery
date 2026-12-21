//! The status snapshot: the daemon's read-only machine state. The client
//! exchange that fetches one lives in `bloomery-daemon-status`. The snapshot
//! carries counters, identities, grants and pressure figures only — never
//! work payloads.

use crate::config::PressureThresholds;
use crate::protocol::{Priority, Version};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// One read-only view of the daemon's live state, answering `Status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub daemon: DaemonState,
    pub pressure: PressureState,
    pub checks: Vec<CheckRow>,
    pub totals: Totals,
}

/// The daemon itself: what it is, how long it has run, and its bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonState {
    pub version: String,
    pub protocol_version: Version,
    pub socket_path: Option<PathBuf>,
    pub uptime_ms: u64,
    pub caps: CapsReport,
    /// Cumulative decisions per lease kind since start. Counters only, in
    /// bounded memory: the daemon keeps no per-lease history.
    pub cumulative: Cumulative,
}

/// The configured machine caps and bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapsReport {
    pub build_jobs: u32,
    pub eval_units: u32,
    pub total_leases: usize,
    pub planner_eval_weight: u32,
    pub queued_requests: usize,
    pub connections: usize,
}

/// Cumulative counts per lease kind since start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cumulative {
    pub eval: KindTotals,
    pub build: KindTotals,
}

/// What happened to one lease kind since start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KindTotals {
    pub admitted: u64,
    pub queued: u64,
    pub released: u64,
    pub reclaimed: u64,
}

/// The latest pressure reading, the strain state, and the thresholds that
/// drive it. `strained_ms` is the time spent strained since start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PressureState {
    pub memory_some_avg10: Option<f64>,
    pub io_full_avg60: Option<f64>,
    pub mem_available_percent: Option<f64>,
    pub strained: bool,
    pub strained_ms: u64,
    pub thresholds: ThresholdsReport,
}

/// The strain thresholds, in percent and milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThresholdsReport {
    pub memory_high: u32,
    pub memory_low: u32,
    pub io_high: u32,
    pub io_low: u32,
    pub available_low: u32,
    pub available_high: u32,
    pub hold_down_ms: u64,
}

/// One connected check identity and what it holds and waits for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckRow {
    pub identity: String,
    pub peer_uid: Option<u32>,
    pub priority: Priority,
    /// Held and queued build requests. Older daemons omit this field.
    pub requested_slots: Option<u64>,
    pub job_slots: u32,
    pub eval_units: u32,
    pub leases_eval: usize,
    pub leases_build: usize,
    pub queued: usize,
    /// The longest wait among this identity's queued requests, in ms.
    pub queued_wait_ms: u64,
    /// How long ago this identity was last active, in ms.
    pub last_activity_ms: u64,
}

/// What the machine holds right now, against its caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub build_jobs_held: u32,
    pub build_jobs_cap: u32,
    pub eval_units_held: u32,
    pub eval_units_cap: u32,
    pub leases_eval: usize,
    pub leases_build: usize,
    pub leases_held: usize,
    pub leases_cap: usize,
    pub queue_depth: usize,
    pub queued_eval: Option<usize>,
    pub queued_build: Option<usize>,
    /// The longest wait among the currently queued requests, in ms.
    pub queue_wait_ms: u64,
    pub connections: usize,
}

impl PressureState {
    /// The report of the configured thresholds.
    pub fn thresholds_of(limits: &PressureThresholds) -> ThresholdsReport {
        ThresholdsReport {
            memory_high: limits.memory_high,
            memory_low: limits.memory_low,
            io_high: limits.io_high,
            io_low: limits.io_low,
            available_low: limits.available_low,
            available_high: limits.available_high,
            hold_down_ms: limits.hold_down.as_millis() as u64,
        }
    }
}
