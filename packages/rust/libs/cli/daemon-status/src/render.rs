//! The compact human table of a snapshot: daemon, pressure and totals first,
//! then one row per connected check. Each section renders through its own
//! function, and the status client's own connection is labelled so the reader
//! sees itself instead of a phantom check.

use crate::STATUS_IDENTITY;
use bloomery_daemon_protocol::protocol::Priority;
use bloomery_daemon_protocol::status::{CheckRow, DaemonState, PressureState, Snapshot, Totals};
use std::fmt::Write as _;

/// One second in seconds-with-one-decimal form, for the human table.
fn seconds(millis: u64) -> String {
    format!("{:.1}s", millis as f64 / 1000.0)
}

/// One percentage in percent form, or `n/a` without a sample.
fn percent(value: Option<f64>) -> String {
    value.map_or("n/a".to_owned(), |value| format!("{value:.1}%"))
}

/// The priority class in table words.
fn priority_name(priority: Priority) -> &'static str {
    match priority {
        Priority::Interactive => "interactive",
        Priority::Normal => "normal",
    }
}

/// The compact human table of one snapshot.
pub fn render(snapshot: &Snapshot) -> String {
    let mut text = String::new();
    write_daemon_section(&mut text, &snapshot.daemon);
    write_pressure_section(&mut text, &snapshot.pressure);
    write_totals_section(&mut text, &snapshot.totals);
    write_checks_section(&mut text, &snapshot.checks);
    text
}

fn write_daemon_section(out: &mut String, daemon: &DaemonState) {
    let _ = writeln!(out, "daemon");
    let _ = writeln!(
        out,
        "  version      {} (protocol {}.{})",
        daemon.version, daemon.protocol_version.major, daemon.protocol_version.minor
    );
    let socket = daemon
        .socket_path
        .as_ref()
        .map_or("unknown".to_owned(), |path| path.display().to_string());
    let _ = writeln!(out, "  socket       {socket}");
    let _ = writeln!(out, "  uptime       {}", seconds(daemon.uptime_ms));
    let caps = daemon.caps;
    let _ = writeln!(
        out,
        "  caps         build jobs {}, eval units {}, total leases {}, queued requests {}, connections {}",
        caps.build_jobs, caps.eval_units, caps.total_leases, caps.queued_requests, caps.connections
    );
}

fn write_pressure_section(out: &mut String, pressure: &PressureState) {
    let _ = writeln!(out, "pressure");
    let _ = writeln!(
        out,
        "  memory some  {}   io full {}",
        percent(pressure.memory_some_avg10),
        percent(pressure.io_full_avg60)
    );
    let _ = writeln!(
        out,
        "  mem avail    {}",
        percent(pressure.mem_available_percent)
    );
    let strain = if pressure.strained {
        format!(
            "strained ({} strained since start)",
            seconds(pressure.strained_ms)
        )
    } else {
        format!(
            "clear ({} strained since start)",
            seconds(pressure.strained_ms)
        )
    };
    let _ = writeln!(out, "  strain       {strain}");
}

fn write_totals_section(out: &mut String, totals: &Totals) {
    let _ = writeln!(out, "totals");
    let _ = writeln!(
        out,
        "  build jobs   {}/{}",
        totals.build_jobs_held, totals.build_jobs_cap
    );
    let _ = writeln!(
        out,
        "  eval units   {}/{}",
        totals.eval_units_held, totals.eval_units_cap
    );
    let _ = writeln!(
        out,
        "  leases       {}/{} (eval {}, build {})",
        totals.leases_held, totals.leases_cap, totals.leases_eval, totals.leases_build
    );
    let _ = writeln!(
        out,
        "  queue        depth {}, longest wait {}",
        totals.queue_depth,
        seconds(totals.queue_wait_ms)
    );
    if let (Some(eval), Some(build)) = (totals.queued_eval, totals.queued_build) {
        let _ = writeln!(out, "  queued       eval {eval}, build {build}");
    }
    let _ = writeln!(out, "  connections  {}", totals.connections);
}

fn write_checks_section(out: &mut String, checks: &[CheckRow]) {
    let _ = writeln!(out, "checks");
    if checks.is_empty() {
        let _ = writeln!(out, "  (none connected)");
    }
    for row in checks {
        write_check_row(out, row);
    }
}

fn write_check_row(out: &mut String, row: &CheckRow) {
    // The status client's own connection shows up as a check; label it so
    // the reader knows which row is itself.
    let self_label = if row.identity == STATUS_IDENTITY {
        " (this reader)"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "  {}{self_label}  peer {}  {}  jobs {} requested, {} granted  units {}  leases {}+{}  queued {} (wait {})  last activity {} ago",
        row.identity,
        row.peer_uid.map_or("n/a".to_owned(), |uid| uid.to_string()),
        priority_name(row.priority),
        row.requested_slots
            .map_or_else(|| "n/a".to_owned(), |slots| slots.to_string()),
        row.job_slots,
        row.eval_units,
        row.leases_eval,
        row.leases_build,
        row.queued,
        seconds(row.queued_wait_ms),
        seconds(row.last_activity_ms),
    );
}

#[cfg(test)]
mod tests;
