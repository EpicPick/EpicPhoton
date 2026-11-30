use photon_core::{PhotonError, Result};
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// An allocation account with a hard budget. Lock-free; shared by the allocating worker and
/// the telemetry reader.
#[derive(Debug)]
pub struct Ledger {
    resource: &'static str,
    budget: AtomicU64,
    in_use: AtomicU64,
    peak: AtomicU64,
    allocations: AtomicU64,
    live: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LedgerSnapshot {
    pub budget: u64,
    pub in_use: u64,
    pub peak: u64,
    /// Allocations made since creation (or the last `reset_peak`).
    pub allocations: u64,
    /// Reservations currently alive.
    pub live: u64,
}

impl Ledger {
    pub fn new(resource: &'static str, budget: u64) -> Arc<Ledger> {
        Arc::new(Ledger {
            resource,
            budget: AtomicU64::new(budget),
            in_use: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            allocations: AtomicU64::new(0),
            live: AtomicU64::new(0),
        })
    }

    pub fn resource(&self) -> &'static str {
        self.resource
    }

    /// Reserves `bytes` or fails with `OverBudget` without changing anything.
    pub fn reserve(self: &Arc<Self>, bytes: u64) -> Result<Reservation> {
        let budget = self.budget.load(Ordering::Acquire);
        let mut cur = self.in_use.load(Ordering::Acquire);
        loop {
            let next = cur.checked_add(bytes).ok_or(PhotonError::Overflow {
                what: "ledger in-use bytes",
            })?;
            if next > budget {
                return Err(PhotonError::OverBudget {
                    resource: self.resource,
                    requested: bytes,
                    in_use: cur,
                    budget,
                });
            }
            match self
                .in_use
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    self.peak.fetch_max(next, Ordering::AcqRel);
                    self.allocations.fetch_add(1, Ordering::Relaxed);
                    self.live.fetch_add(1, Ordering::Relaxed);
                    return Ok(Reservation {
                        ledger: self.clone(),
                        bytes,
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }

    /// Changes the budget. Existing reservations are kept even if they now exceed it; new
    /// ones fail until usage falls below.
    pub fn set_budget(&self, budget: u64) {
        self.budget.store(budget, Ordering::Release);
    }

    pub fn reset_peak(&self) {
        self.peak
            .store(self.in_use.load(Ordering::Acquire), Ordering::Release);
        self.allocations.store(0, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> LedgerSnapshot {
        LedgerSnapshot {
            budget: self.budget.load(Ordering::Acquire),
            in_use: self.in_use.load(Ordering::Acquire),
            peak: self.peak.load(Ordering::Acquire),
            allocations: self.allocations.load(Ordering::Relaxed),
            live: self.live.load(Ordering::Relaxed),
        }
    }
}

/// Bytes held against a [`Ledger`] until dropped.
#[derive(Debug)]
pub struct Reservation {
    ledger: Arc<Ledger>,
    bytes: u64,
}

impl Reservation {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.ledger.in_use.fetch_sub(self.bytes, Ordering::AcqRel);
        self.ledger.live.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_never_exceed_budget_and_release_on_drop() {
        let l = Ledger::new("vram", 100);
        let a = l.reserve(60).unwrap();
        assert!(matches!(l.reserve(41), Err(PhotonError::OverBudget { .. })));
        let b = l.reserve(40).unwrap();
        assert_eq!(l.snapshot().in_use, 100);
        drop(a);
        drop(b);
        let s = l.snapshot();
        assert_eq!((s.in_use, s.peak, s.live, s.allocations), (0, 100, 0, 2));
    }

    #[test]
    fn concurrent_reservations_respect_the_budget() {
        let l = Ledger::new("vram", 1000);
        let ok = std::sync::atomic::AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let mut held = Vec::new();
                    for _ in 0..100 {
                        if let Ok(r) = l.reserve(7) {
                            ok.fetch_add(1, Ordering::Relaxed);
                            held.push(r);
                        }
                        assert!(l.snapshot().in_use <= 1000);
                    }
                });
            }
        });
        assert_eq!(l.snapshot().in_use, 0);
        assert!(l.snapshot().peak <= 1000);
    }
}
