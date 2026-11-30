//! Star detection and per-frame metrics.
//!
//! 1. Background: a mesh of cells (`mesh` px) whose exact medians are bilinearly interpolated,
//!    so gradients do not create or hide detections. Noise σ: 1.4826 × MAD of the
//!    background-subtracted plane (exact, on every finite sample).
//! 2. Candidates: pixels above `background + k·σ` that are strict local maxima of their 3×3
//!    neighbourhood (ties broken by position).
//! 3. Measurement in a window of radius `r`: background-subtracted intensity-weighted centroid
//!    (two refinements), second moments → FWHM = 2.3548·√((λ₁+λ₂)/2) and eccentricity
//!    √(1 − λ₂/λ₁), flux (sum above background), peak.
//! 4. Rejections, counted in the metrics: windows touching the border or missing samples,
//!    FWHM below `min_fwhm` (hot pixels, cosmic rays), eccentricity above `max_eccentricity`
//!    (satellite and plane trails, edge-on artefacts), saturated peaks (≥ `saturation`), and
//!    candidates inside a brighter star's window.
//!
//! SNR is background-limited, `flux / (σ·√npix)` in data units: no camera gain is assumed.

use photon_processing::stats::{median_in_place, robust_stats_owned};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DetectOptions {
    /// Detection threshold in background σ.
    pub k_sigma: f32,
    /// Measurement window radius (px).
    pub radius: usize,
    /// Background mesh cell size (px).
    pub mesh: usize,
    /// Smallest accepted FWHM (px).
    pub min_fwhm: f32,
    /// Largest accepted eccentricity: trails are lines (≈ 1), stars are round (< 0.6).
    pub max_eccentricity: f32,
    /// Samples at or above this value are saturated (`f32::INFINITY` disables the test).
    pub saturation: f32,
}

impl Default for DetectOptions {
    fn default() -> Self {
        DetectOptions {
            k_sigma: 5.0,
            radius: 6,
            mesh: 64,
            min_fwhm: 1.0,
            max_eccentricity: 0.8,
            saturation: f32::INFINITY,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Star {
    pub x: f64,
    pub y: f64,
    pub flux: f64,
    pub peak: f32,
    pub fwhm: f64,
    pub eccentricity: f64,
    pub snr: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameMetrics {
    pub stars: usize,
    pub background: f64,
    pub noise: f64,
    pub median_fwhm: f64,
    pub median_eccentricity: f64,
    pub median_snr: f64,
    pub rejected_small: usize,
    pub rejected_elongated: usize,
    pub rejected_saturated: usize,
    pub rejected_edge: usize,
}

/// Bilinearly interpolated mesh of exact cell medians.
struct Mesh {
    gx: usize,
    gy: usize,
    cell_w: f64,
    cell_h: f64,
    values: Vec<f64>,
}

impl Mesh {
    fn new(plane: &[f32], w: usize, h: usize, size: usize) -> Mesh {
        let gx = (w / size.max(8)).max(1);
        let gy = (h / size.max(8)).max(1);
        let mut values: Vec<f64> = (0..gx * gy)
            .into_par_iter()
            .map(|k| {
                let (cx, cy) = (k % gx, k / gx);
                let (x0, x1) = (cx * w / gx, (cx + 1) * w / gx);
                let (y0, y1) = (cy * h / gy, (cy + 1) * h / gy);
                let mut v: Vec<f32> = (y0..y1)
                    .flat_map(|y| plane[y * w + x0..y * w + x1].iter().copied())
                    .filter(|v| v.is_finite())
                    .collect();
                median_in_place(&mut v)
            })
            .collect();
        // Cells without data take the median of the others.
        let mut finite: Vec<f32> = values
            .iter()
            .filter(|v| v.is_finite())
            .map(|&v| v as f32)
            .collect();
        let fill = median_in_place(&mut finite);
        for v in &mut values {
            if !v.is_finite() {
                *v = fill;
            }
        }
        Mesh {
            gx,
            gy,
            cell_w: w as f64 / gx as f64,
            cell_h: h as f64 / gy as f64,
            values,
        }
    }

    fn at(&self, x: usize, y: usize) -> f64 {
        let fx = ((x as f64 + 0.5) / self.cell_w - 0.5).clamp(0.0, (self.gx - 1) as f64);
        let fy = ((y as f64 + 0.5) / self.cell_h - 0.5).clamp(0.0, (self.gy - 1) as f64);
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.gx - 1), (y0 + 1).min(self.gy - 1));
        let (tx, ty) = (fx - x0 as f64, fy - y0 as f64);
        let v = |i: usize, j: usize| self.values[j * self.gx + i];
        (v(x0, y0) * (1.0 - tx) + v(x1, y0) * tx) * (1.0 - ty)
            + (v(x0, y1) * (1.0 - tx) + v(x1, y1) * tx) * ty
    }
}

/// Detects and measures the stars of one plane (`w × h`). Stars are sorted by decreasing flux.
pub fn analyze(plane: &[f32], w: usize, h: usize, o: &DetectOptions) -> (Vec<Star>, FrameMetrics) {
    assert_eq!(plane.len(), w * h, "plane size matches its geometry");
    let mesh = Mesh::new(plane, w, h, o.mesh);
    let resid: Vec<f32> = plane
        .par_chunks(w)
        .enumerate()
        .flat_map_iter(|(y, row)| {
            let mesh = &mesh;
            row.iter().enumerate().map(move |(x, &v)| {
                if v.is_finite() {
                    (f64::from(v) - mesh.at(x, y)) as f32
                } else {
                    f32::NAN
                }
            })
        })
        .collect();
    let mut finite: Vec<f32> = resid.iter().copied().filter(|v| v.is_finite()).collect();
    let noise_stats = robust_stats_owned(&mut finite);
    let sigma = noise_stats.sigma.max(f64::MIN_POSITIVE);
    let mut bg_all: Vec<f32> = mesh.values.iter().map(|&v| v as f32).collect();
    let mut metrics = FrameMetrics {
        background: median_in_place(&mut bg_all),
        noise: noise_stats.sigma,
        ..Default::default()
    };
    let thr = (f64::from(o.k_sigma) * sigma) as f32;
    let r = o.radius.max(2);
    // Candidates: strict local maxima above the threshold.
    let mut cands: Vec<(usize, usize, f32)> = (1..h.saturating_sub(1))
        .into_par_iter()
        .flat_map_iter(|y| {
            let resid = &resid;
            (1..w - 1).filter_map(move |x| {
                let v = resid[y * w + x];
                // NaN (missing) never passes.
                if v.is_nan() || v <= thr {
                    return None;
                }
                for dy in 0..3 {
                    for dx in 0..3 {
                        if (dx, dy) == (1, 1) {
                            continue;
                        }
                        let n = resid[(y + dy - 1) * w + x + dx - 1];
                        // Strict maximum; equal neighbours win when they come first.
                        if n > v || (n == v && (dy, dx) < (1, 1)) {
                            return None;
                        }
                    }
                }
                Some((x, y, v))
            })
        })
        .collect();
    cands.sort_by(|a, b| b.2.total_cmp(&a.2).then((a.1, a.0).cmp(&(b.1, b.0))));
    let mut stars: Vec<Star> = Vec::new();
    // Accepted positions bucketed in r × r cells: a candidate checks the 3×3 cells around it.
    let (bw, bh) = (w / r + 1, h / r + 1);
    let mut buckets: Vec<Vec<(f64, f64)>> = vec![Vec::new(); bw * bh];
    let near = |buckets: &[Vec<(f64, f64)>], x: f64, y: f64| {
        let (bx, by) = (
            (x.max(0.0) as usize / r).min(bw - 1),
            (y.max(0.0) as usize / r).min(bh - 1),
        );
        (by.saturating_sub(1)..=(by + 1).min(bh - 1)).any(|j| {
            (bx.saturating_sub(1)..=(bx + 1).min(bw - 1)).any(|i| {
                buckets[j * bw + i]
                    .iter()
                    .any(|&(sx, sy)| (sx - x).powi(2) + (sy - y).powi(2) < (r * r) as f64)
            })
        })
    };
    let take = |buckets: &mut Vec<Vec<(f64, f64)>>, x: f64, y: f64| {
        let (bx, by) = (
            (x.max(0.0) as usize / r).min(bw - 1),
            (y.max(0.0) as usize / r).min(bh - 1),
        );
        buckets[by * bw + bx].push((x, y));
    };
    for (cx, cy, _) in cands {
        if near(&buckets, cx as f64, cy as f64) {
            continue;
        }
        if cx < r || cy < r || cx + r >= w || cy + r >= h {
            metrics.rejected_edge += 1;
            continue;
        }
        match measure(plane, &resid, w, cx, cy, r, sigma) {
            // A single-pixel spike is not a star, whatever its level: test the size first.
            Measure::Star(s) if s.fwhm < f64::from(o.min_fwhm) => metrics.rejected_small += 1,
            Measure::Star(s) if s.eccentricity > f64::from(o.max_eccentricity) => {
                metrics.rejected_elongated += 1;
                take(&mut buckets, s.x, s.y);
            }
            Measure::Star(s) if s.peak >= o.saturation => {
                metrics.rejected_saturated += 1;
                take(&mut buckets, s.x, s.y);
            }
            Measure::Star(s) => {
                take(&mut buckets, s.x, s.y);
                stars.push(s);
            }
            Measure::Missing => metrics.rejected_edge += 1,
        }
    }
    stars.sort_by(|a, b| b.flux.total_cmp(&a.flux));
    metrics.stars = stars.len();
    let med = |f: fn(&Star) -> f64| {
        let mut v: Vec<f32> = stars.iter().map(|s| f(s) as f32).collect();
        median_in_place(&mut v)
    };
    metrics.median_fwhm = med(|s| s.fwhm);
    metrics.median_eccentricity = med(|s| s.eccentricity);
    metrics.median_snr = med(|s| s.snr);
    (stars, metrics)
}

enum Measure {
    Star(Star),
    Missing,
}

fn measure(
    plane: &[f32],
    resid: &[f32],
    w: usize,
    cx: usize,
    cy: usize,
    r: usize,
    sigma: f64,
) -> Measure {
    let ri = r as i64;
    let (mut x, mut y) = (cx as f64, cy as f64);
    let mut out = None;
    for _ in 0..3 {
        let (ix, iy) = (x.round() as i64, y.round() as i64);
        let (mut s, mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0.0f64, 0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut peak, mut npix) = (f32::NEG_INFINITY, 0u32);
        for dy in -ri..=ri {
            for dx in -ri..=ri {
                if dx * dx + dy * dy > ri * ri {
                    continue;
                }
                let (px, py) = (ix + dx, iy + dy);
                if px < 0 || py < 0 || px as usize >= w || py as usize * w >= resid.len() {
                    return Measure::Missing;
                }
                let k = py as usize * w + px as usize;
                let v = resid[k];
                if !v.is_finite() {
                    return Measure::Missing;
                }
                peak = peak.max(plane[k]);
                npix += 1;
                let v = f64::from(v);
                if v <= 0.0 {
                    continue;
                }
                let (fx, fy) = (px as f64, py as f64);
                s += v;
                sx += v * fx;
                sy += v * fy;
                sxx += v * fx * fx;
                syy += v * fy * fy;
                sxy += v * fx * fy;
            }
        }
        if s <= 0.0 {
            return Measure::Missing;
        }
        x = sx / s;
        y = sy / s;
        let vxx = (sxx / s - x * x).max(0.0);
        let vyy = (syy / s - y * y).max(0.0);
        let vxy = sxy / s - x * y;
        let tr = vxx + vyy;
        let det = (vxx * vyy - vxy * vxy).max(0.0);
        let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
        let (l1, l2) = (tr / 2.0 + disc, (tr / 2.0 - disc).max(0.0));
        out = Some(Star {
            x,
            y,
            flux: s,
            peak,
            fwhm: 2.354_820_045 * ((l1 + l2) / 2.0).sqrt(),
            eccentricity: if l1 > 0.0 {
                (1.0 - l2 / l1).max(0.0).sqrt()
            } else {
                0.0
            },
            snr: s / (sigma * f64::from(npix).sqrt()),
        });
    }
    out.map_or(Measure::Missing, Measure::Star)
}

#[cfg(test)]
#[path = "stars_tests.rs"]
pub(crate) mod tests;
