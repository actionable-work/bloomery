//! The machine admission daemon: a jobserver that grants eval and build
//! leases over a Unix socket. It runs no user code, evaluates nothing and
//! never touches the Nix store; it only grants and reclaims leases.

pub mod broker;
pub mod config;
pub mod leases;
pub mod log;
mod os;
pub mod pressure;
pub mod server;

pub use config::{ConfigError, DaemonConfig};
pub use server::{ActivationError, BindError, Listener, Shutdown, activation_descriptor, serve};

pub use bloomery_daemon_protocol::{SOCKET_ENV, protocol, status};
pub use bloomery_daemon_transport::{connect_bounded, current_uid};

#[cfg(test)]
mod tests;
