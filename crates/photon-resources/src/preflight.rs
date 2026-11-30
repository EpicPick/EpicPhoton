use crate::{Availability, Budgets};
use serde::Serialize;

/// A byte range. `low == high` for exact figures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Estimate {
    pub low: u64,
    pub high: u64,
}

impl Estimate {
    pub fn exact(v: u64) -> Self {
        Estimate { low: v, high: v }
    }
    pub fn range(low: u64, high: u64) -> Self {
        Estimate {
            low: low.min(high),
            high: low.max(high),
        }
    }
    pub fn plus(self, o: Estimate) -> Estimate {
        Estimate {
            low: self.low.saturating_add(o.low),
            high: self.high.saturating_add(o.high),
        }
    }
}

/// How a figure was obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Confidence {
    /// Computed from known sizes (buffers the plan allocates).
    Exact,
    /// Measured on this machine (e.g. CUDA context overhead at worker start).
    Measured,
    /// An assumption with a documented range.
    Assumed,
}

#[derive(Clone, Debug, Serialize)]
pub struct EstimateLine {
    pub label: String,
    pub value: Estimate,
    pub confidence: Confidence,
    pub source: String,
}

/// A reason the plan cannot run, and what the user can do about it.
#[derive(Clone, Debug, Serialize)]
pub struct Blocker {
    pub message: String,
    pub resolution: String,
}

/// Everything shown before a run: estimated peaks per resource with their breakdown, what is
/// available now, the budgets, the strategy, and blockers. Re-evaluated whenever inputs change.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Preflight {
    pub strategy: String,
    pub backend: String,
    /// Sum of width × height × channels × 4 over selected frames (decoded f32 volume).
    pub decoded_input_bytes: u64,
    /// Bytes read from source files over all passes.
    pub io_read_bytes: u64,
    pub vram_peak: Estimate,
    pub ram_peak: Estimate,
    pub disk_temp: Estimate,
    pub disk_output: Estimate,
    pub vram_lines: Vec<EstimateLine>,
    pub ram_lines: Vec<EstimateLine>,
    pub disk_lines: Vec<EstimateLine>,
    pub availability: Availability,
    pub budgets: Budgets,
    pub units_of_work: u64,
    pub passes: u32,
    pub tile_description: String,
    pub assumptions: Vec<String>,
    pub warnings: Vec<String>,
    pub blockers: Vec<Blocker>,
}

impl Preflight {
    pub fn viable(&self) -> bool {
        self.blockers.is_empty()
    }
}
