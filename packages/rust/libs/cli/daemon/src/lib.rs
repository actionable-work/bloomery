//! The machine admission daemon: a jobserver that grants eval and build
//! leases over a Unix socket. It runs no user code, evaluates nothing and
//! never touches the Nix store; it only grants and reclaims leases.

pub mod broker;
pub mod config;
pub mod leases;
pub mod log;
mod os;
pub mod pressure;
pub mod protocol;
pub mod server;
pub mod status;

pub use config::{ConfigError, DaemonConfig};
pub use server::{ActivationError, BindError, Listener, Shutdown, activation_descriptor, serve};

/// Environment variable naming the daemon socket for clients and commands.
pub const SOCKET_ENV: &str = "BLOOMERY_DAEMON_SOCKET";

/// The user id the daemon runs as, for comparing against peer credentials.
pub fn current_uid() -> u32 {
    os::current_uid()
}

/// Connect to a Unix socket, waiting at most `timeout` for a full listen
/// backlog; the timeout also bounds every later write on the stream.
pub fn connect_bounded(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> std::io::Result<std::os::unix::net::UnixStream> {
    os::connect_bounded(path, timeout)
}

#[cfg(test)]
mod tests;
