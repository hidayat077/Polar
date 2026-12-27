//! Cooperative cancellation token shared across worker threads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{PolarError, Result};

/// Cooperative cancellation handle backed by `Arc<AtomicBool>`.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    /// Create a fresh, uncancelled token.
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signal cancellation to all holders of this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Return `true` if cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Return `Err(PolarError::Interrupted)` (exit code `130`) if cancelled.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(PolarError::Interrupted)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::EXIT_INTERRUPTED;

    #[test]
    fn cancel_propagates_across_clones_and_returns_exit_130() {
        let token = CancelToken::new();
        let worker_view = token.clone();

        assert!(!worker_view.is_cancelled());
        assert!(worker_view.check().is_ok());

        token.cancel();

        assert!(worker_view.is_cancelled());
        let err = worker_view.check().unwrap_err();
        assert_eq!(err.exit_code(), EXIT_INTERRUPTED);
        assert!(err.is_interrupted());
    }
}
