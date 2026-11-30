//! Background model: a smooth polynomial surface fitted to robust background samples.
//!
//! The image is cut into a grid of cells. Each cell's background is the exact median of its
//! finite samples. Cells covered by bright structures (stars, nebulae, galaxies) are excluded:
//! first cells whose median is far above the median of all cells, then, iteratively, cells whose
//! residual to the fitted surface exceeds `REJECT_SIGMA` robust σ. The surface (degree 1 or 2 in
//! normalised coordinates) is fitted by least squares in f64 on the remaining cells.
//!
//! Used to remove additive gradients (light pollution, moon) by subtraction, or multiplicative
//! vignetting without flats by division (ADR-008). The model is an estimate: the report states
//! how many cells were used and the residual dispersion, and the operation is opt-in.

use crate::stats::{median_in_place, robust_stats_owned};
use photon_core::{PhotonError, Result};
use serde::{Deserialize, Serialize};

const REJECT_SIGMA: f64 = 2.5;
const BRIGHT_SIGMA: f64 = 3.0;
const MAX_ITER: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SurfaceDegree {
    /// `a + b·x + c·y`: a tilted plane (typical light-pollution gradient).
    #[default]
    Linear,
    /// Adds `x², x·y, y²`: curved gradients and vignetting.
    Quadratic,
}

impl SurfaceDegree {
    fn terms(self) -> usize {
        match self {
            SurfaceDegree::Linear => 3,
            SurfaceDegree::Quadratic => 6,
        }
    }
}

/// A fitted surface on normalised coordinates `u = x / width`, `v = y / height`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    pub coefficients: Vec<f64>,
    pub width: u64,
    pub height: u64,
    pub cells_used: usize,
    pub cells_total: usize,
    /// Robust σ of the residuals of the cells used, in data units.
    pub residual_sigma: f64,
}

fn basis(u: f64, v: f64, terms: usize, out: &mut [f64; 6]) {
    *out = [1.0, u, v, u * u, u * v, v * v];
    for x in out.iter_mut().skip(terms) {
        *x = 0.0;
    }
}

impl Surface {
    pub fn at(&self, x: f64, y: f64) -> f64 {
        let mut b = [0.0; 6];
        basis(
            x / self.width as f64,
            y / self.height as f64,
            self.coefficients.len(),
            &mut b,
        );
        self.coefficients.iter().zip(b).map(|(c, b)| c * b).sum()
    }

    /// Mean of the surface over the image (sampled at cell centres of a 32×32 grid).
    pub fn mean(&self) -> f64 {
        let n = 32;
        let mut s = 0.0;
        for j in 0..n {
            for i in 0..n {
                s += self.at(
                    (i as f64 + 0.5) / n as f64 * self.width as f64,
                    (j as f64 + 0.5) / n as f64 * self.height as f64,
                );
            }
        }
        s / (n * n) as f64
    }
}

/// Solves the normal equations `A x = b` (`n ≤ 6`) by Gaussian elimination with pivoting.
fn solve(mut a: [[f64; 6]; 6], mut b: [f64; 6], n: usize) -> Option<Vec<f64>> {
    for col in 0..n {
        let pivot = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..n {
            let f = a[row][col] / a[col][col];
            let pivot_row = a[col];
            for (k, v) in a[row].iter_mut().enumerate().take(n).skip(col) {
                *v -= f * pivot_row[k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    Some(x)
}

/// Fits a background surface to one plane of `width × height` samples with a `grid × grid`
/// cell layout (cells at least 8 px wide).
pub fn fit_surface(
    plane: &[f32],
    width: usize,
    height: usize,
    grid: usize,
    degree: SurfaceDegree,
) -> Result<Surface> {
    if plane.len() != width * height || width == 0 || height == 0 {
        return Err(PhotonError::InvalidParameter(
            "background plane size does not match its geometry".into(),
        ));
    }
    let gx = grid.min(width / 8).max(2);
    let gy = grid.min(height / 8).max(2);
    // (u, v, median) per cell with enough finite samples.
    let mut cells = Vec::with_capacity(gx * gy);
    let mut scratch = Vec::new();
    for cy in 0..gy {
        for cx in 0..gx {
            let (x0, x1) = (cx * width / gx, (cx + 1) * width / gx);
            let (y0, y1) = (cy * height / gy, (cy + 1) * height / gy);
            scratch.clear();
            for y in y0..y1 {
                scratch.extend(
                    plane[y * width + x0..y * width + x1]
                        .iter()
                        .filter(|v| v.is_finite()),
                );
            }
            if scratch.len() * 2 < (x1 - x0) * (y1 - y0) {
                continue; // mostly missing (outside coverage): not background evidence
            }
            let m = median_in_place(&mut scratch);
            let u = (x0 + x1) as f64 * 0.5 / width as f64;
            let v = (y0 + y1) as f64 * 0.5 / height as f64;
            cells.push((u, v, m));
        }
    }
    let total = gx * gy;
    let terms = degree.terms();
    // Drop bright cells (structures) relative to the distribution of cell medians.
    let mut meds: Vec<f32> = cells.iter().map(|c| c.2 as f32).collect();
    let s = robust_stats_owned(&mut meds);
    let mut keep: Vec<bool> = cells
        .iter()
        .map(|c| !(s.sigma > 0.0 && c.2 > s.median + BRIGHT_SIGMA * s.sigma))
        .collect();
    let mut coefficients = Vec::new();
    let mut residual_sigma = f64::NAN;
    for _ in 0..MAX_ITER {
        let used = keep.iter().filter(|&&k| k).count();
        if used < terms + 2 {
            return Err(PhotonError::InvalidParameter(format!(
                "only {used} background cells of {total} are usable; the image has too little empty sky for a {degree:?} background model"
            )));
        }
        let (mut a, mut b) = ([[0.0f64; 6]; 6], [0.0f64; 6]);
        let mut row = [0.0; 6];
        for (c, _) in cells.iter().zip(&keep).filter(|(_, k)| **k) {
            basis(c.0, c.1, terms, &mut row);
            for i in 0..terms {
                for j in 0..terms {
                    a[i][j] += row[i] * row[j];
                }
                b[i] += row[i] * c.2;
            }
        }
        coefficients = solve(a, b, terms).ok_or_else(|| {
            PhotonError::InvalidParameter("background cells are degenerate (collinear)".into())
        })?;
        let eval = |u: f64, v: f64| {
            let mut r = [0.0; 6];
            basis(u, v, terms, &mut r);
            coefficients.iter().zip(r).map(|(c, b)| c * b).sum::<f64>()
        };
        let mut res: Vec<f32> = cells
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(c, _)| (c.2 - eval(c.0, c.1)) as f32)
            .collect();
        let rs = robust_stats_owned(&mut res);
        residual_sigma = rs.sigma;
        let next: Vec<bool> = cells
            .iter()
            .zip(&keep)
            .map(|(c, &k)| {
                k && (rs.sigma <= 0.0 || (c.2 - eval(c.0, c.1)).abs() <= REJECT_SIGMA * rs.sigma)
            })
            .collect();
        if next == keep {
            break;
        }
        keep = next;
    }
    Ok(Surface {
        coefficients,
        width: width as u64,
        height: height as u64,
        cells_used: keep.iter().filter(|&&k| k).count(),
        cells_total: total,
        residual_sigma,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_a_plane_under_stars_and_a_bright_object() {
        let (w, h) = (240usize, 160usize);
        let truth = |x: f64, y: f64| 100.0 + 30.0 * x / w as f64 - 12.0 * y / h as f64;
        let mut plane = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut v = truth(x as f64, y as f64) + ((x * 31 + y * 17) % 7) as f64 * 0.2;
                if (x * 7 + y * 13) % 97 == 0 {
                    v += 5000.0; // stars
                }
                let (dx, dy) = (x as f64 - 120.0, y as f64 - 80.0);
                if dx * dx + dy * dy < 900.0 {
                    v += 400.0; // a galaxy in the middle
                }
                plane[y * w + x] = v as f32;
            }
        }
        plane[5] = f32::NAN;
        let s = fit_surface(&plane, w, h, 16, SurfaceDegree::Linear).unwrap();
        for (x, y) in [(0.0, 0.0), (239.0, 0.0), (120.0, 80.0), (239.0, 159.0)] {
            let err = s.at(x, y) - truth(x, y);
            assert!(err.abs() < 1.0, "({x},{y}) error {err}");
        }
        assert!(
            s.cells_used < s.cells_total,
            "the galaxy cells were excluded"
        );
    }

    #[test]
    fn refuses_images_without_sky() {
        assert!(fit_surface(&[f32::NAN; 64 * 64], 64, 64, 8, SurfaceDegree::Quadratic).is_err());
    }
}
