//! The run's admission lifecycle: register at start, release and close on
//! every exit path.

use bloomery_daemon_client::{Admission, discovery};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Owns the run's admission handle and closes it when the run ends, whether
/// it completes, fails or is canceled.
pub(super) struct RunAdmission {
    admission: Admission,
}

impl RunAdmission {
    /// Coordinate through the daemon named by the environment, if any.
    /// `register` connects now so the daemon sees the run from its start.
    pub(super) fn from_environment(root: &Path, register: bool) -> Self {
        Self::with(discovery::from_environment(run_identity(root)), register)
    }

    pub(super) fn with(admission: Admission, register: bool) -> Self {
        if register {
            admission.register();
        }
        Self { admission }
    }

    #[cfg(test)]
    pub(super) fn handle(&self) -> &Admission {
        &self.admission
    }
}

impl Drop for RunAdmission {
    fn drop(&mut self) {
        self.admission.close();
    }
}

/// The workspace root plus an identifier unique to this run.
pub(super) fn run_identity(root: &Path) -> String {
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    discovery::bounded_identity(root, &format!("run-{}-{started:x}", std::process::id()))
}

#[cfg(test)]
mod tests;
