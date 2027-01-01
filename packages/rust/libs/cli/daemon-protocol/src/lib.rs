//! Shared daemon wire contract and status data.

pub mod protocol;
pub mod status;

/// Environment variable naming the daemon socket for clients and commands.
pub const SOCKET_ENV: &str = "BLOOMERY_DAEMON_SOCKET";
