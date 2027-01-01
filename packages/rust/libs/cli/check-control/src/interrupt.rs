use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

static USER_INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
pub struct InterruptFlag {
    local: Arc<AtomicBool>,
    include_user_signal: bool,
}

impl Default for InterruptFlag {
    fn default() -> Self {
        Self::new()
    }
}

impl InterruptFlag {
    /// Create an interrupt flag that is controlled explicitly by its caller.
    pub fn new() -> Self {
        Self {
            local: Arc::new(AtomicBool::new(false)),
            include_user_signal: false,
        }
    }

    pub fn install() -> Self {
        USER_INTERRUPTED.store(false, Ordering::SeqCst);
        #[cfg(unix)]
        unsafe {
            let _ = signal(2, Some(handle_sigint));
        }
        Self {
            local: Arc::new(AtomicBool::new(false)),
            include_user_signal: true,
        }
    }

    pub fn interrupt(&self) {
        self.local.store(true, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.local.load(Ordering::SeqCst)
            || (self.include_user_signal && USER_INTERRUPTED.load(Ordering::SeqCst))
    }
}

#[cfg(unix)]
type SignalHandler = Option<extern "C" fn(i32)>;

#[cfg(unix)]
unsafe extern "C" {
    fn signal(signal: i32, handler: SignalHandler) -> SignalHandler;
}

#[cfg(unix)]
extern "C" fn handle_sigint(_signal: i32) {
    USER_INTERRUPTED.store(true, Ordering::SeqCst);
}

#[derive(Clone)]
pub struct CancellationToken {
    requested: Arc<AtomicBool>,
    parent: Option<Arc<Self>>,
    interrupt: InterruptFlag,
}

impl CancellationToken {
    pub fn new(interrupt: InterruptFlag) -> Self {
        Self {
            requested: Arc::new(AtomicBool::new(false)),
            parent: None,
            interrupt,
        }
    }

    /// A child observes parent cancellation without stopping unrelated work.
    pub fn child(&self) -> Self {
        Self {
            parent: Some(Arc::new(self.clone())),
            ..Self::new(self.interrupt.clone())
        }
    }

    pub fn is_canceled(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
            || self.interrupt.is_set()
            || self.parent.as_ref().is_some_and(|p| p.is_canceled())
    }

    pub fn cancel(&self) {
        self.requested.store(true, Ordering::SeqCst);
    }

    pub fn interrupted(&self) -> bool {
        self.interrupt.is_set()
    }
}

#[cfg(test)]
mod tests {
    use super::{CancellationToken, InterruptFlag};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-RUN-012"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-RUN-013"))]
    fn user_interruption_is_distinct_from_task_cancellation() {
        let interrupt = InterruptFlag::new();
        let token = CancellationToken::new(interrupt.clone());
        assert!(!token.is_canceled());
        interrupt.interrupt();
        assert!(token.is_canceled());
        assert!(token.interrupted());
    }
}
