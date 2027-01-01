//! The client half of machine admission: how `bloomery check` and
//! `bloomery build` discover the admission daemon and hold its leases. A run
//! never hangs on the daemon; without one it proceeds under local limits.

pub mod client;
pub mod discovery;

pub use bloomery_daemon_protocol::protocol;
use bloomery_daemon_transport::connect_bounded;
pub use client::{Admission, ClientOptions, Leases, Permit, local_jobs};
pub use discovery::{PRIORITY_ENV, SOCKET_ENV};
