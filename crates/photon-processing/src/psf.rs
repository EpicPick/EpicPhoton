//! Point spread function models and their fit on measured stars.
//!
//! Real stacked stars are not Gaussian: seeing, optics and registration give a sharper core and
//! much heavier wings, well described by a Moffat profile (Moffat 1969, A&A 3, 455;
//! Trujillo et al. 2001, MNRAS 328, 977): `I(r) = (1 + r²/α²)^−β`, FWHM `2α√(2^{1/β} − 1)`;
//! β → ∞ is the Gaussian. Deconvolving with a Gaussian of the right FWHM is a mismatch at the
//! shoulders (the Gaussian is wider there than the Moffat core), which Richardson–Lucy can
//! only explain with a negative ring: the dark rim around medium stars seen on real data.
//!
//! [`fit_psf`] fits FWHM and β on pixel samples of isolated, unsaturated stars (the caller
//! detects and selects them), with a free amplitude and background per star (linear least
//! squares inside each trial), every star weighted equally. The Gaussian is fitted too and
//! kept when it is at least as good.

use photon_core::{PhotonError, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// A circular PSF model.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "model", rename_all = "lowercase")]
pub enum Psf {
    Gaussian { fwhm: f32 },
    Moffat { fwhm: f32, beta: f32 },
}

/// Range of β accepted for a Moffat (below 1.2 the profile has no finite flux in practice).
pub const BETA_RANGE: (f32, f32) = (1.2, 20.0);

/// Largest kernel radius, in FWHM (a Moffat of small β has very long wings).
const MAX_RADIUS_FWHM: f64 = 8.0;

impl Psf {
    pub fn fwhm(&self) -> f32 {
        match *self {
            Psf::Gaussian { fwhm } | Psf::Moffat { fwhm, .. } => fwhm,
        }
    }

    /// Checks the parameters (FWHM 0.8–20 px, β within [`BETA_RANGE`]).
    pub fn validate(&self) -> Result<()> {
        let f = self.fwhm();
        if !(0.8..=20.0).contains(&f) {
            return Err(PhotonError::InvalidParameter(format!(
                "PSF FWHM must be in [0.8, 20] px, got {f}"
            )));
        }
        if let Psf::Moffat { beta, .. } = *self
            && !(BETA_RANGE.0..=BETA_RANGE.1).contains(&beta)
        {
            return Err(PhotonError::InvalidParameter(format!(
                "Moffat β must be in [{}, {}], got {beta}",
                BETA_RANGE.0, BETA_RANGE.1
            )));
        }
        Ok(())
    }

    /// Profile at squared radius `r2` (px²), 1 at the centre.
    pub fn value(&self, r2: f64) -> f64 {
        match *self {
            Psf::Gaussian { fwhm } => {
                let s = f64::from(fwhm) / 2.354_820_045;
                (-r2 / (2.0 * s * s)).exp()
            }
            Psf::Moffat { fwhm, beta } => {
                let a = moffat_alpha(f64::from(fwhm), f64::from(beta));
                (1.0 + r2 / (a * a)).powf(-f64::from(beta))
            }
        }
    }

    /// Kernel radius (px): 3.5 σ for a Gaussian; for a Moffat, where 99.5 % of its flux is
    /// enclosed, at most 8 FWHM.
    pub fn radius(&self) -> usize {
        let r = match *self {
            Psf::Gaussian { fwhm } => 3.5 * f64::from(fwhm) / 2.354_820_045,
            Psf::Moffat { fwhm, beta } => {
                let (f, b) = (f64::from(fwhm), f64::from(beta));
                let a = moffat_alpha(f, b);
                let r = a * (0.005f64.powf(1.0 / (1.0 - b)) - 1.0).sqrt();
                r.min(MAX_RADIUS_FWHM * f)
            }
        };
        (r.ceil() as usize).max(1)
    }

    /// The kernel sampled at pixel centres, `(2r + 1)²` values (row-major), sum 1.
    pub fn kernel(&self) -> (usize, Vec<f32>) {
        let r = self.radius() as i64;
        let mut k: Vec<f64> = Vec::with_capacity(((2 * r + 1) * (2 * r + 1)) as usize);
        for dy in -r..=r {
            for dx in -r..=r {
                k.push(self.value((dx * dx + dy * dy) as f64));
            }
        }
        let s: f64 = k.iter().sum();
        (r as usize, k.into_iter().map(|v| (v / s) as f32).collect())
    }
}

/// Moffat α for a FWHM and β.
pub fn moffat_alpha(fwhm: f64, beta: f64) -> f64 {
    fwhm / (2.0 * (2f64.powf(1.0 / beta) - 1.0).sqrt())
}

/// Pixel samples of one star: `(r², value)`, r from its centroid.
pub type StarSamples = Vec<(f32, f32)>;

/// Result of [`fit_psf`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PsfFit {
    pub psf: Psf,
    pub stars: usize,
    /// Mean relative residual (`Σ residual² / Σ (v − v̄)²`) of the chosen model.
    pub residual: f64,
    /// The same for the best Gaussian (for comparison).
    pub gaussian_residual: f64,
}

/// Per-star sums that do not depend on the model.
struct Prepared<'a> {
    samples: &'a [(f32, f32)],
    sv: f64,
    svv: f64,
    n: f64,
}

/// Mean relative residual of `psf` on the stars (free amplitude and background per star).
fn cost(stars: &[Prepared<'_>], psf: &Psf) -> f64 {
    let mut total = 0.0;
    for s in stars {
        let (mut sm, mut smm, mut svm) = (0.0, 0.0, 0.0);
        for &(r2, v) in s.samples {
            let m = psf.value(f64::from(r2));
            sm += m;
            smm += m * m;
            svm += m * f64::from(v);
        }
        // Least squares of v ≈ A·m + b: normal equations of [m 1].
        let det = smm * s.n - sm * sm;
        let var = s.svv - s.sv * s.sv / s.n;
        if det <= 0.0 || var <= 0.0 {
            total += 1.0;
            continue;
        }
        let a = (svm * s.n - sm * s.sv) / det;
        let b = (smm * s.sv - sm * svm) / det;
        // SSE = Σv² − A·Σvm − b·Σv for the least-squares solution.
        let sse = (s.svv - a * svm - b * s.sv).max(0.0);
        total += sse / var;
    }
    total / stars.len() as f64
}

/// Best `(fwhm, cost)` for one β (or the Gaussian) over a FWHM grid around `guess`, refined.
fn best_fwhm(stars: &[Prepared<'_>], guess: f32, make: &(dyn Fn(f32) -> Psf + Sync)) -> (f32, f64) {
    let coarse: Vec<f32> = (0..=40).map(|i| guess * (0.5 + 0.03 * i as f32)).collect();
    let pick = |grid: &[f32]| {
        grid.par_iter()
            .filter(|f| (0.8..=20.0).contains(*f))
            .map(|&f| (f, cost(stars, &make(f))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((guess, f64::INFINITY))
    };
    let (f0, _) = pick(&coarse);
    let fine: Vec<f32> = (-15..=15).map(|i| f0 * (1.0 + 0.002 * i as f32)).collect();
    pick(&fine)
}

/// Fits a Moffat (and a Gaussian) on the stars' samples; `fwhm_guess` is the detector's
/// median FWHM. `None` with fewer than 5 usable stars.
pub fn fit_psf(stars: &[StarSamples], fwhm_guess: f32) -> Option<PsfFit> {
    let prepared: Vec<Prepared<'_>> = stars
        .iter()
        .filter(|s| s.len() >= 9)
        .map(|s| Prepared {
            samples: s,
            sv: s.iter().map(|p| f64::from(p.1)).sum(),
            svv: s.iter().map(|p| f64::from(p.1).powi(2)).sum(),
            n: s.len() as f64,
        })
        .collect();
    if prepared.len() < 5 || !(fwhm_guess.is_finite() && fwhm_guess > 0.0) {
        return None;
    }
    let guess = fwhm_guess.clamp(0.8, 20.0);
    let (gf, gc) = best_fwhm(&prepared, guess, &|f| Psf::Gaussian { fwhm: f });
    // β on a geometric grid, then refined between the neighbours of the best one.
    let betas: Vec<f32> = (0..=24)
        .map(|i| BETA_RANGE.0 * (BETA_RANGE.1 / BETA_RANGE.0).powf(i as f32 / 24.0))
        .collect();
    let trials: Vec<(f32, f32, f64)> = betas
        .iter()
        .map(|&b| {
            let (f, c) = best_fwhm(&prepared, guess, &|f| Psf::Moffat { fwhm: f, beta: b });
            (b, f, c)
        })
        .collect();
    let i = trials
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.2.total_cmp(&b.1.2))
        .map(|(i, _)| i)?;
    let (lo, hi) = (
        betas[i.saturating_sub(1)],
        betas[(i + 1).min(betas.len() - 1)],
    );
    let mut best = trials[i];
    for k in 1..8 {
        let b = lo * (hi / lo).powf(k as f32 / 8.0);
        let (f, c) = best_fwhm(&prepared, best.1, &|f| Psf::Moffat { fwhm: f, beta: b });
        if c < best.2 {
            best = (b, f, c);
        }
    }
    let (psf, residual) = if gc <= best.2 {
        (Psf::Gaussian { fwhm: gf }, gc)
    } else {
        (
            Psf::Moffat {
                fwhm: best.1,
                beta: best.0,
            },
            best.2,
        )
    };
    Some(PsfFit {
        psf,
        stars: prepared.len(),
        residual,
        gaussian_residual: gc,
    })
}
