use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Cooperative cancellation, checked at unit-of-work boundaries (a band, a chunk) so a buffer
/// still used by a kernel is never released early (ADR-001 §7.4).
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    /// `Err(Cancelled)` once cancelled, for `?` at safe points.
    pub fn check(&self) -> crate::Result<()> {
        if self.is_cancelled() {
            Err(crate::PhotonError::Cancelled)
        } else {
            Ok(())
        }
    }
}
