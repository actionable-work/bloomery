//! Discovery: whether and how a run coordinates, from its environment.

use crate::client::{Admission, ClientOptions, Warn};
use crate::protocol::{MAX_IDENTITY_BYTES, Priority};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Names the daemon socket; unset means the run does not coordinate.
pub use bloomery_daemon_protocol::SOCKET_ENV;
/// Selects the priority class: `interactive` or `normal`.
pub const PRIORITY_ENV: &str = "BLOOMERY_DAEMON_PRIORITY";

/// The priority class a run asks for; an invalid value warns and is normal.
pub fn priority(value: Option<&str>, warn: &Warn) -> Priority {
    match value {
        None | Some("normal") => Priority::Normal,
        Some("interactive") => Priority::Interactive,
        Some(other) => {
            warn(&format!(
                "{PRIORITY_ENV}={other} is not interactive or normal; using normal"
            ));
            Priority::Normal
        }
    }
}

/// An admission handle for `identity` from explicit environment values.
pub fn admission(
    socket: Option<OsString>,
    priority_value: Option<OsString>,
    identity: String,
    warn: Warn,
) -> Admission {
    let Some(socket) = socket.filter(|socket| !socket.is_empty()) else {
        return Admission::disabled();
    };
    let mut options = ClientOptions::new(PathBuf::from(socket), identity);
    let value = priority_value.map(|value| value.to_string_lossy().into_owned());
    options.priority = priority(value.as_deref(), &warn);
    Admission::new(options, warn)
}

/// An admission handle from the process environment, warning through `tracing`.
pub fn from_environment(identity: String) -> Admission {
    admission(
        std::env::var_os(SOCKET_ENV),
        std::env::var_os(PRIORITY_ENV),
        identity,
        tracing_warn(),
    )
}

pub fn tracing_warn() -> Warn {
    Arc::new(|message: &str| tracing::warn!("{message}"))
}

/// A run's identity: the workspace root plus an identifier unique to the run.
pub fn run_identity(root: &Path) -> String {
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    bounded_identity(root, &format!("run-{started:x}"))
}

/// The identity of a run of the workspace at `root`: its path and `run`. A
/// path too long for a hello keeps only its end, after a hash of the whole
/// path, so the run still coordinates under a distinct identity.
pub fn bounded_identity(root: &Path, run: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let path = root.display().to_string();
    let identity = format!("{path} {run}");
    if identity.len() <= MAX_IDENTITY_BYTES {
        return identity;
    }
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    let hash = format!("{:016x}", hasher.finish());
    // "{hash}…{tail} {run}", where the ellipsis takes three bytes.
    let budget = MAX_IDENTITY_BYTES.saturating_sub(hash.len() + 3 + 1 + run.len());
    let mut start = path.len().saturating_sub(budget);
    while !path.is_char_boundary(start) {
        start += 1;
    }
    format!("{hash}…{} {run}", &path[start..])
}

#[cfg(test)]
mod tests {
    use super::{MAX_IDENTITY_BYTES, bounded_identity};
    use std::path::Path;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-014"))]
    fn an_overlong_workspace_path_gets_a_bounded_distinct_identity() {
        let short = bounded_identity(Path::new("/work/space"), "run-1");
        assert_eq!(short, "/work/space run-1");
        let tail = "é/".repeat(150);
        let first = bounded_identity(Path::new(&format!("/a/{tail}end")), "run-1");
        let second = bounded_identity(Path::new(&format!("/b/{tail}end")), "run-1");
        for identity in [&first, &second] {
            assert!(identity.len() <= MAX_IDENTITY_BYTES, "{identity}");
            assert!(identity.ends_with("é/end run-1"), "{identity}");
        }
        assert_ne!(first, second, "a hash of the whole path keeps them apart");
    }
}
