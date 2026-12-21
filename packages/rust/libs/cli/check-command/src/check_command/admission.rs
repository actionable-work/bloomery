//! The run's admission lifecycle: register at start, release and close on
//! every exit path.

use bloomery_daemon_client::{Admission, discovery};
use std::path::Path;

/// Owns the run's admission handle and closes it when the run ends, whether
/// it completes, fails or is canceled.
pub(super) struct RunAdmission {
    admission: Admission,
}

impl RunAdmission {
    /// Coordinate through the daemon named by the environment, if any.
    /// `register` connects now so the daemon sees the run from its start.
    pub(super) fn from_environment(root: &Path, register: bool) -> Self {
        Self::with(
            discovery::from_environment(discovery::run_identity(root)),
            register,
        )
    }

    pub(super) fn with(admission: Admission, register: bool) -> Self {
        if register {
            admission.register();
        }
        Self { admission }
    }

    pub(super) fn handle(&self) -> &Admission {
        &self.admission
    }
}

impl Drop for RunAdmission {
    fn drop(&mut self) {
        self.admission.close();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod throughput;
