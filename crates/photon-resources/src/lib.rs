//! EpicPhoton resource manager (ADR-001 §7).
//!
//! - [`Ledger`]: an instrumented allocation account. Every tracked allocation (GPU buffers,
//!   large host staging buffers) reserves its bytes atomically *before* allocating and releases
//!   them on drop (RAII). A reservation that would exceed the budget fails, so an accepted plan
//!   can never allocate past its budget.
//! - [`BudgetPolicy`]/[`Budgets`]: compute budget = min(user cap, free now − reserve), with the
//!   job's own attributed bytes added back so a re-evaluation never counts them twice.
//! - [`Preflight`]: what a job will need (low/high ranges, sources, confidence) against what is
//!   available, with blockers and their resolutions. No N-frame threshold exists anywhere.

#![forbid(unsafe_code)]

mod budget;
mod ledger;
mod preflight;

pub use budget::{Availability, BudgetPolicy, Budgets};
pub use ledger::{Ledger, LedgerSnapshot, Reservation};
pub use preflight::{Blocker, Confidence, Estimate, EstimateLine, Preflight};
