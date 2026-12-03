//! Stacking (ADR-001 §6, §7).
//!
//! The image is cut into bands (rows × columns of one channel plane). For each band, every
//! selected frame contributes the same pixels, so per-pixel statistics over all frames are
//! exact whatever the band size: band size trades memory for I/O granularity, never quality.
//!
//! - Mean: streaming FP64 weighted sums over frame chunks; chunk and band sizes follow budgets.
//! - Sigma clipping: needs every frame of a pixel at once, so a band holds all frames;
//!   the band shrinks as the frame count grows. There is no frame-count limit: the only floor
//!   is `frames × 4 bytes` (one pixel column) fitting in the budget, and a plan below that
//!   floor is refused with a resolution, never silently approximated.
//!
//! [`plan`] computes the preflight (estimated peaks, budgets, strategy, blockers);
//! [`execute`] runs it with decoding prefetched on a bounded pipeline, cooperative
//! cancellation between units of work, and allocations held on the resource ledgers.

#![forbid(unsafe_code)]

mod backend;
pub mod calibrate;
mod exec;
mod export;
mod masters;
mod plan;

pub use backend::BackendTimings;
pub use backend::{BandBackend, BandResult, CpuBackend, CudaBackend};
pub use calibrate::{CalibrationSpec, MasterKind, MasterRef, master_ref};
pub use exec::{BandSource, Progress, RunStats, StackOutput, execute, execute_with_source};
pub use export::{ExportExtra, ExportReport, export_stack, export_stack_with};
pub use masters::{MasterReport, build_master};
pub use plan::{
    Algorithm, BackendKind, InputMode, PINNED_CAP, Plan, PlanInputs, StackParams, TransferMode,
    plan,
};

#[cfg(test)]
mod tests;
