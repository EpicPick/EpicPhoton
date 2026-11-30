//! Visible luminance grain at the sky, measured and removed per wavelet scale, the
//! luminance counterpart of [`crate::noise::clean_visible_chroma`].
//!
//! A background lifted by the adaptive stretch (IC 1805: 0.16 of full scale) shows the
//! stack's noise at scales the fixed-strength noise reduction (1–8 px) does not reach. For
//! every à-trous layer (1–32 px) of the luminance, the robust σ over sky pixels is converted
//! to display levels by the slope of the arcsinh curve at the sky (`dy/dL`); a layer above
//! [`LUMA_VISIBLE`] is soft-thresholded at the level that leaves exactly that much of
//! Gaussian noise ([`crate::noise::threshold_for`]), then measured again.
//!
//! The layers come from the luminance **without its stars** (replaced by the local background,
//! [`crate::starmask::without_stars`]): at 16–32 px every star leaves a ring of negative
//! coefficients around it, and thresholding that ring towards zero drew a dark bubble around
//! each star on IC 1805. The change, measured there, is added to every pixel and channel
//! alike (stars included: a few levels of grain under a star change nothing visible).
//!
//! Faint structures are kept by a significance test at the next larger scale: where the
//! smoothed star-free plane the layer is taken from (`c_{j+1}`) stands more than
//! [`KEEP_FROM`] of its own sky σ away from the sky, **above or below** (dust lanes, dark
//! nebulae), the change fades out (fully kept from [`KEEP_FULL`]). Noise smooths away at that
//! scale while an extended structure keeps its amplitude, so a nebula too faint to protect
//! pixel by pixel is significant there.

use crate::asinh::AsinhParams;
use crate::stats::robust_stats;
use photon_core::ImageF32;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Highest luminance grain left visible at the sky, per wavelet layer, in 8-bit display levels
/// (RMS). A perceptual limit, the same for every image.
pub const LUMA_VISIBLE: f64 = 1.0;

/// Layers measured: scales 1 to 32 px.
const LUMA_LAYERS: usize = 6;

/// First layer cleaned (4 px). The 1–2 px grain is the fixed noise reduction's job: holding it
/// to the same limit would leave a plastic sky. The mottle the noise reduction does not reach
/// is at 4–32 px.
const FIRST_CLEANED: usize = 2;

/// Significance (σ of the smoothed plane at the next scale) from which a structure starts to
/// be kept, and from which it is kept entirely.
const KEEP_FROM: f32 = 2.0;
const KEEP_FULL: f32 = 4.0;

/// At most this many measure-and-clean passes (soft thresholding leaves non-Gaussian
/// residuals; each pass re-measures).
const PASSES: usize = 3;

/// One sky pixel in this many is sampled for the σ measurements.
const SKY_STRIDE: usize = 7;

/// What [`clean_visible_luminance`] measured and did; display levels (1/255) per layer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LumaCleanup {
    /// Luminance grain at the sky per layer (1, 2, 4, … px) before the clean-up.
    pub before: Vec<f64>,
    /// The same after it.
    pub after: Vec<f64>,
    /// Soft threshold applied per layer, in units of that layer's sky σ (0: untouched).
    pub thresholds: Vec<f64>,
}

/// Display levels (8-bit) per data unit of luminance at the sky, for the arcsinh curve `p`.
fn slope_at(sky: f64, p: &AsinhParams) -> f64 {
    let span = f64::from(p.white - p.black);
    let x = ((sky - f64::from(p.black)) / span).max(1e-9);
    let beta = f64::from(p.beta);
    255.0 * beta / (beta.asinh() * (1.0 + (beta * x).powi(2)).sqrt()) / span
}

fn sky_sigma(layer: &[f32], sky: &[usize]) -> f64 {
    let v: Vec<f32> = sky
        .iter()
        .map(|&i| layer[i])
        .filter(|x| x.is_finite())
        .collect();
    robust_stats(&v).sigma
}

/// Robust median and σ of `plane` over the sky sample.
fn sky_stats(plane: &[f32], sky: &[usize]) -> (f32, f32) {
    let v: Vec<f32> = sky.iter().map(|&i| plane[i]).collect();
    let s = robust_stats(&v);
    (s.median as f32, s.sigma as f32)
}

/// One pass: the grain per layer (display levels) and, when `apply`, the thresholds cleaning
/// would use and its change, prepared from the very layers just measured (a separate
/// cleaning pass once computed them again); [`commit`] applies it.
fn pass(
    img: &ImageF32,
    slope: f64,
    sky: &[usize],
    stars: &[f32],
    apply: bool,
) -> (Vec<f64>, Vec<f64>, Vec<f32>) {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let free = crate::starmask::without_stars(&lum, w, h, stars);
    // The fill value only matters where samples are missing (an exact median: ~0.1 s).
    let fill = if free.par_iter().all(|v| v.is_finite()) {
        0.0
    } else {
        robust_stats(&free).median as f32
    };
    let mut c: Vec<f32> = free
        .par_iter()
        .map(|v| if v.is_finite() { *v } else { fill })
        .collect();
    let mut shown = vec![0.0; LUMA_LAYERS];
    let mut thresholds = vec![0.0; LUMA_LAYERS];
    let mut delta = vec![0f32; if apply { w * h } else { 0 }];
    for j in 0..LUMA_LAYERS {
        let next = crate::denoise::atrous_smooth(&c, w, h, 1 << j);
        let layer: Vec<f32> = c
            .par_iter()
            .zip(next.par_iter())
            .map(|(a, b)| a - b)
            .collect();
        let s = sky_sigma(&layer, sky);
        shown[j] = slope * s;
        if apply && j >= FIRST_CLEANED && shown[j] > LUMA_VISIBLE && s > 0.0 {
            let t = crate::noise::threshold_for(LUMA_VISIBLE / shown[j]);
            thresholds[j] = t;
            let thr = (t * s) as f32;
            // Significant structure at the next scale is kept.
            let (m, sn) = sky_stats(&next, sky);
            let sn = sn.max(f32::MIN_POSITIVE);
            delta
                .par_iter_mut()
                .zip(layer.par_iter().zip(next.par_iter()))
                .for_each(|(d, (v, n))| {
                    let z = (((n - m) / sn).abs() - KEEP_FROM) / (KEEP_FULL - KEEP_FROM);
                    let k = z.clamp(0.0, 1.0);
                    let keep = k * k * (3.0 - 2.0 * k);
                    let a = v.abs() - thr;
                    let kept = if a > 0.0 { a.copysign(*v) } else { 0.0 };
                    *d += (kept - v) * (1.0 - keep);
                });
        }
        c = next;
    }
    (shown, thresholds, delta)
}

/// Adds a prepared luminance change to every channel alike.
fn commit(img: &mut ImageF32, delta: &[f32]) {
    for ch in 0..img.geometry.channels {
        img.plane_mut(ch)
            .par_iter_mut()
            .zip(delta.par_iter())
            .for_each(|(v, d)| {
                if v.is_finite() {
                    *v += d;
                }
            });
    }
}

/// Removes the luminance grain that the stretch `p` would make visible at the sky (module
/// documentation). Returns what was measured; the image is unchanged when nothing shows.
pub fn clean_visible_luminance(img: &mut ImageF32, p: &AsinhParams) -> LumaCleanup {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let slope = slope_at(robust_stats(&lum).median, p);
    // The sky: the darker half of the smoothed luminance, sampled.
    let smooth = crate::denoise::gaussian(&lum, w, h, 4.0);
    let mid = robust_stats(&smooth).median as f32;
    let sky: Vec<usize> = (0..w * h)
        .step_by(SKY_STRIDE)
        .filter(|&i| smooth[i].is_finite() && smooth[i] < mid)
        .collect();
    // Stars (compact peaks, soft discs), replaced by the local background before measuring.
    let stars = crate::starmask::star_area(&lum, w, h);
    let mut report = LumaCleanup {
        thresholds: vec![0.0; LUMA_LAYERS],
        ..Default::default()
    };
    let mut previous = f64::INFINITY;
    for i in 0..=PASSES {
        let (shown, t, delta) = pass(img, slope, &sky, &stars, i < PASSES);
        let worst = shown[FIRST_CLEANED..].iter().copied().fold(0.0, f64::max);
        if i == 0 {
            report.before = shown.clone();
        }
        report.after = shown;
        if worst <= LUMA_VISIBLE || i == PASSES || worst > 0.95 * previous {
            break;
        }
        previous = worst;
        commit(img, &delta);
        for (a, b) in report.thresholds.iter_mut().zip(&t) {
            *a = a.max(*b);
        }
    }
    report
}

#[cfg(test)]
#[path = "lumnoise_tests.rs"]
mod tests;
