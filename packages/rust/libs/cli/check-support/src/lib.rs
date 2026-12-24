pub mod context;
pub mod details;
pub use bloomery_check_scheduler::interrupt;
pub mod model;
pub mod private_file;
pub mod progress;
pub mod task_log;
pub use bloomery_check_scheduler::scheduler;
pub mod validation;

pub mod client {
    use crate::interrupt::CancellationToken;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    pub struct PushBudget {
        deadline: Instant,
        expired: AtomicBool,
        cancel: CancellationToken,
    }

    impl PushBudget {
        pub fn new(timeout: Duration, cancel: CancellationToken) -> Self {
            Self {
                deadline: Instant::now() + timeout,
                expired: AtomicBool::new(false),
                cancel,
            }
        }

        /// End the budget now, as if its deadline had passed, so tests can
        /// time out a blocked call without racing the wall clock.
        pub fn expire(&self) {
            self.expired.store(true, Ordering::SeqCst);
        }

        pub fn check(&self) -> Result<(), String> {
            if self.cancel.is_canceled() {
                Err("canceled".into())
            } else if self.expired.load(Ordering::SeqCst) || Instant::now() >= self.deadline {
                Err("timed out".into())
            } else {
                Ok(())
            }
        }
    }
}
