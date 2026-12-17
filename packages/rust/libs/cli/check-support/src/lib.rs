pub mod context;
pub mod details;
pub mod interrupt;
pub mod model;
pub mod private_file;
pub mod progress;
pub mod scheduler;
pub mod validation;

pub mod client {
    use crate::interrupt::CancellationToken;
    use std::time::{Duration, Instant};
    pub struct PushBudget {
        deadline: Instant,
        cancel: CancellationToken,
    }

    impl PushBudget {
        pub fn new(timeout: Duration, cancel: CancellationToken) -> Self {
            Self {
                deadline: Instant::now() + timeout,
                cancel,
            }
        }

        pub fn check(&self) -> Result<(), String> {
            if self.cancel.is_canceled() {
                Err("canceled".into())
            } else if Instant::now() >= self.deadline {
                Err("timed out".into())
            } else {
                Ok(())
            }
        }
    }
}
