//! The read-only status client: the `bloomery daemon status` command fetches
//! one snapshot from the admission daemon and prints it. The exchange is
//! bounded end to end, checks the negotiated protocol version before asking,
//! and never admits, reclaims or modifies admission state.

mod exchange;
mod render;

pub use exchange::{StatusError, fetch_snapshot};
pub use render::render;

use bloomery_daemon_protocol::status::Snapshot;
use std::io::Write;
use std::process::ExitCode;

/// The hello identity of a status connection. It holds no leases, and the
/// table labels the row carrying it so the reader sees itself.
pub(crate) const STATUS_IDENTITY: &str = "bloomery daemon status";

/// Print one snapshot as the command's output: the human table, or one JSON
/// document following the shared CLI output contract.
pub fn report(
    snapshot: &Snapshot,
    json_mode: bool,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    if !json_mode {
        let _ = stdout.write_all(render(snapshot).as_bytes());
        return ExitCode::SUCCESS;
    }
    let value = serde_json::to_value(snapshot).expect("snapshots serialize");
    let document = bloomery_cli_output::success_envelope(
        "daemon",
        Some("daemon status"),
        bloomery_cli_output::Status::Succeeded,
        value,
        Vec::new(),
    );
    let written = serde_json::to_writer_pretty(&mut *stdout, &document)
        .map_err(std::io::Error::other)
        .and_then(|()| stdout.write_all(b"\n"));
    if written.is_err() {
        let _ = writeln!(stderr, "bloomery: unable to render JSON daemon status");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
