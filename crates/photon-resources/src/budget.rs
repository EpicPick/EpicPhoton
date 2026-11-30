use photon_core::units::{GIB, MIB};
use serde::{Deserialize, Serialize};

/// What the machine has right now, as measured by telemetry. `None` = not reported by the
/// platform (shown as "—", never guessed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Availability {
    pub vram_total: Option<u64>,
    pub vram_free: Option<u64>,
    pub ram_total: Option<u64>,
    pub ram_available: Option<u64>,
    /// Free space on the volume receiving outputs and scratch.
    pub disk_free: Option<u64>,
}

/// User-adjustable budget rules (ADR-001 §7.2). Defaults: GPU up to 80 % of capacity, never
/// more than free memory minus a reserve for the UI, the OS and other processes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BudgetPolicy {
    pub gpu_fraction: f64,
    /// Fixed VRAM reserve; the effective reserve is the larger of this and `gpu_reserve_fraction`.
    pub gpu_reserve_bytes: u64,
    pub gpu_reserve_fraction: f64,
    pub user_gpu_cap: Option<u64>,
    pub ram_fraction: f64,
    pub ram_reserve_bytes: u64,
    pub user_ram_cap: Option<u64>,
    pub disk_reserve_bytes: u64,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        BudgetPolicy {
            gpu_fraction: 0.80,
            gpu_reserve_bytes: 768 * MIB,
            gpu_reserve_fraction: 0.05,
            user_gpu_cap: None,
            ram_fraction: 0.60,
            ram_reserve_bytes: 2 * GIB,
            user_ram_cap: None,
            disk_reserve_bytes: 2 * GIB,
        }
    }
}

/// Budgets a job may use. `None` when the underlying quantity is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budgets {
    pub vram: Option<u64>,
    pub vram_cap: Option<u64>,
    pub ram: Option<u64>,
    pub disk: Option<u64>,
}

impl BudgetPolicy {
    /// `attributed_*` are bytes the job already holds (included in "used" by the platform):
    /// they are added back to free memory so re-evaluating mid-job does not count them twice.
    pub fn budgets(&self, a: &Availability, attributed_vram: u64, attributed_ram: u64) -> Budgets {
        let vram_cap = a.vram_total.map(|t| {
            let cap = (t as f64 * self.gpu_fraction.clamp(0.0, 1.0)) as u64;
            self.user_gpu_cap.map_or(cap, |u| u.min(cap))
        });
        let vram = match (a.vram_total, a.vram_free, vram_cap) {
            (Some(t), Some(free), Some(cap)) => {
                let reserve = self
                    .gpu_reserve_bytes
                    .max((t as f64 * self.gpu_reserve_fraction) as u64);
                let usable = (free + attributed_vram).saturating_sub(reserve);
                Some(cap.min(usable))
            }
            _ => None,
        };
        let ram = match (a.ram_total, a.ram_available) {
            (Some(t), Some(avail)) => {
                let cap = (t as f64 * self.ram_fraction.clamp(0.0, 1.0)) as u64;
                let cap = self.user_ram_cap.map_or(cap, |u| u.min(cap));
                Some(cap.min((avail + attributed_ram).saturating_sub(self.ram_reserve_bytes)))
            }
            _ => None,
        };
        let disk = a
            .disk_free
            .map(|f| f.saturating_sub(self.disk_reserve_bytes));
        Budgets {
            vram,
            vram_cap,
            ram,
            disk,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtx3090(free: u64) -> Availability {
        Availability {
            vram_total: Some(24 * GIB),
            vram_free: Some(free),
            ram_total: Some(32 * GIB),
            ram_available: Some(20 * GIB),
            disk_free: Some(500 * GIB),
        }
    }

    #[test]
    fn budget_is_min_of_cap_and_free_minus_reserve() {
        let p = BudgetPolicy::default();
        // Plenty free: the 80 % cap binds.
        let b = p.budgets(&rtx3090(23 * GIB), 0, 0);
        assert_eq!(b.vram_cap, Some((24.0 * GIB as f64 * 0.8) as u64));
        assert_eq!(b.vram, b.vram_cap);
        // Another app holds memory: free minus reserve binds.
        let b = p.budgets(&rtx3090(10 * GIB), 0, 0);
        let reserve = (24.0 * GIB as f64 * 0.05) as u64; // 1.2 GiB > 768 MiB
        assert_eq!(b.vram, Some(10 * GIB - reserve));
        // Nothing free: zero, never negative.
        assert_eq!(p.budgets(&rtx3090(GIB / 2), 0, 0).vram, Some(0));
    }

    #[test]
    fn attributed_bytes_are_not_counted_twice() {
        let p = BudgetPolicy::default();
        let before = p.budgets(&rtx3090(16 * GIB), 0, 0).vram.unwrap();
        // The job allocated 4 GiB: free drops by 4 GiB but the job's budget must not shrink.
        let during = p.budgets(&rtx3090(12 * GIB), 4 * GIB, 0).vram.unwrap();
        assert_eq!(before, during);
    }

    #[test]
    fn unknown_inputs_give_unknown_budgets() {
        let b = BudgetPolicy::default().budgets(&Availability::default(), 0, 0);
        assert_eq!(b, Budgets::default());
    }

    #[test]
    fn user_cap_lowers_the_budget() {
        let p = BudgetPolicy {
            user_gpu_cap: Some(4 * GIB),
            ..Default::default()
        };
        assert_eq!(p.budgets(&rtx3090(23 * GIB), 0, 0).vram, Some(4 * GIB));
    }
}
