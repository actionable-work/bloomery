//! The status client: one bounded exchange that fetches a single snapshot.
//!
//! The exchange checks the version `Welcome` negotiated before sending
//! `Status`, so a daemon below the status minor fails as a version error
//! instead of a closed connection, and every read and write is bounded by
//! what remains of one shared budget.

use crate::STATUS_IDENTITY;
use bloomery_daemon_protocol::protocol::{
    ClientMessage, PROTOCOL, RejectReason, STATUS_MINOR, ServerMessage, Version, read_message,
    write_message,
};
use bloomery_daemon_protocol::status::Snapshot;
use bloomery_daemon_transport::connect_bounded;
use std::fmt;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the whole status exchange may take before it fails. Every read
/// and write is bounded by what remains of this budget, so heartbeats alone
/// cannot stretch the exchange.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a status exchange failed. Every variant names the socket path, and
/// the unreachable, version and rejection variants also name the likely
/// causes.
#[derive(Debug)]
pub enum StatusError {
    /// The socket could not be connected at all.
    Unreachable { path: PathBuf, error: io::Error },
    /// The daemon rejected the exchange, for example a version mismatch.
    Rejected {
        path: PathBuf,
        reason: RejectReason,
        message: String,
    },
    /// The welcome negotiated a minor version below the status feature.
    Version { path: PathBuf, negotiated: Version },
    /// The connection ended before a snapshot arrived.
    Closed { path: PathBuf },
    /// A frame could not be read or written mid-exchange.
    Io { path: PathBuf, error: io::Error },
}

impl fmt::Display for StatusError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable { path, error } => write!(
                formatter,
                "cannot reach the daemon socket {}: {error}; \
                 the daemon is not running, the path is wrong, or you are outside the socket group",
                path.display()
            ),
            Self::Rejected {
                path,
                reason: RejectReason::Version,
                message,
            } => write!(
                formatter,
                "the daemon at {} refused the snapshot request: {message}; \
                 the client and the daemon speak incompatible protocol versions",
                path.display()
            ),
            Self::Rejected { path, message, .. } => write!(
                formatter,
                "the daemon at {} refused the snapshot request: {message}",
                path.display()
            ),
            Self::Version { path, negotiated } => write!(
                formatter,
                "the daemon at {} negotiated protocol version {}.{}; \
                 the status snapshot needs protocol minor version {STATUS_MINOR} or higher, \
                 so this daemon is too old",
                path.display(),
                negotiated.major,
                negotiated.minor
            ),
            Self::Closed { path } => write!(
                formatter,
                "the daemon at {} closed the connection before sending a snapshot",
                path.display()
            ),
            Self::Io { path, error } => write!(
                formatter,
                "cannot exchange status with the daemon at {}: {error}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for StatusError {}

/// Fetch one snapshot from the daemon at `path`, within the bounded
/// `EXCHANGE_TIMEOUT`.
pub fn fetch_snapshot(path: &Path) -> Result<Snapshot, StatusError> {
    exchange(path, EXCHANGE_TIMEOUT)
}

/// The bounded exchange: hello, welcome, one status request, one snapshot.
/// One budget covers the whole exchange; a heartbeat only proves the daemon
/// is alive and never extends it.
fn exchange(path: &Path, timeout: Duration) -> Result<Snapshot, StatusError> {
    let deadline = Instant::now() + timeout;
    let mut stream = connect_bounded(path, timeout).map_err(|error| StatusError::Unreachable {
        path: path.to_path_buf(),
        error,
    })?;
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: STATUS_IDENTITY.to_owned(),
        priority: None,
    };
    write_bounded(path, &mut stream, &hello, deadline)?;
    match read_bounded(path, &mut stream, deadline)? {
        ServerMessage::Welcome { version, .. } => {
            // The snapshot exchange exists only from `STATUS_MINOR` on: an
            // older daemon is a version error, not a closed connection.
            if version.minor < STATUS_MINOR {
                return Err(StatusError::Version {
                    path: path.to_path_buf(),
                    negotiated: version,
                });
            }
        }
        ServerMessage::Reject { reason, message } => {
            return Err(StatusError::Rejected {
                path: path.to_path_buf(),
                reason,
                message,
            });
        }
        _ => {
            return Err(StatusError::Closed {
                path: path.to_path_buf(),
            });
        }
    }
    write_bounded(path, &mut stream, &ClientMessage::Status, deadline)?;
    loop {
        match read_bounded(path, &mut stream, deadline)? {
            ServerMessage::Snapshot(snapshot) => return Ok(*snapshot),
            // A heartbeat only proves the daemon is alive; keep waiting.
            ServerMessage::Heartbeat => continue,
            // The daemon may refuse the request itself; that refusal carries
            // its reason like any other rejection.
            ServerMessage::Reject { reason, message } => {
                return Err(StatusError::Rejected {
                    path: path.to_path_buf(),
                    reason,
                    message,
                });
            }
            _ => {
                return Err(StatusError::Closed {
                    path: path.to_path_buf(),
                });
            }
        }
    }
}

/// What remains of the exchange budget, or a timeout once it is spent.
fn remaining(path: &Path, deadline: Instant) -> Result<Duration, StatusError> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| StatusError::Io {
            path: path.to_path_buf(),
            error: io::Error::new(
                io::ErrorKind::TimedOut,
                "the status exchange ran past its budget",
            ),
        })
}

/// One write bounded by what remains of the exchange budget.
fn write_bounded(
    path: &Path,
    stream: &mut UnixStream,
    message: &ClientMessage,
    deadline: Instant,
) -> Result<(), StatusError> {
    let stalled = |error| StatusError::Io {
        path: path.to_path_buf(),
        error,
    };
    stream
        .set_write_timeout(Some(remaining(path, deadline)?))
        .map_err(stalled)?;
    write_message(stream, message).map_err(stalled)
}

/// One read bounded by what remains of the exchange budget. A clean end of
/// file is a closed connection; any other failure is an I/O error.
fn read_bounded(
    path: &Path,
    stream: &mut UnixStream,
    deadline: Instant,
) -> Result<ServerMessage, StatusError> {
    stream
        .set_read_timeout(Some(remaining(path, deadline)?))
        .map_err(|error| StatusError::Io {
            path: path.to_path_buf(),
            error,
        })?;
    match read_message::<ServerMessage>(stream) {
        Ok(message) => Ok(message),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Err(StatusError::Closed {
            path: path.to_path_buf(),
        }),
        Err(error) => Err(StatusError::Io {
            path: path.to_path_buf(),
            error,
        }),
    }
}

#[cfg(test)]
mod tests;
