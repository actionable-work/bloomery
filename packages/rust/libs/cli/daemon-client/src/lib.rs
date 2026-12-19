//! The client half of machine admission: how `bloomery check` and
//! `bloomery build` discover the admission daemon and hold its leases. A run
//! never hangs on the daemon; without one it proceeds under local limits.

pub mod client;
pub mod discovery;

use bloomery_daemon::connect_bounded;
pub use bloomery_daemon::protocol;
pub use client::{Admission, Builds, ClientOptions, Permit, local_jobs};
pub use discovery::{PRIORITY_ENV, SOCKET_ENV};
