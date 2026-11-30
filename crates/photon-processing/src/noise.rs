//! Visible noise: the fine-scale noise of a linear image converted to display levels at the
//! sky, through the arcsinh stretch that will render it ([`crate::asinh`]).
//!
//! Fine-scale noise is the robust σ (1.4826·MAD) of the first à-trous layer (scale 1 px),
//! divided by 0.8907, that layer's response to white noise of unit σ (B3 spline, Starck &
//! Murtagh 2006, table 2.1): it measures the pixel noise without the stars' and nebulae's
//! larger-scale structure. At the sky level the stretch multiplies luminance changes by the
//! curve's slope, and the colour of a pixel (`channel − L`) by the curve's ratio `y / x`
//! (every channel is scaled by the same factor, [`crate::asinh::stretch_pixel`]).

use crate::asinh::AsinhParams;
use crate::stats::robust_stats;
use photon_core::ImageF32;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Response of the first à-trous (B3 spline) layer to white noise of unit σ.
const LAYER1_NOISE: f64 = 0.8907;

/// Noise at the sky of a rendered image, in 8-bit display levels (1 = 1/255 of full scale).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DisplayNoise {
    /// Luminance grain.
    pub luminance: f64,
    /// Colour grain: the largest of the channels' `channel − L` noise (0 for mono).
    pub chroma: f64,
}

/// Fine-scale noise σ of a plane (data units); NaN samples are skipped.
pub fn fine_noise(plane: &[f32], w: usize, h: usize) -> f64 {
    let fill = robust_stats(plane).median as f32;
    let c: Vec<f32> = plane
        .iter()
        .map(|v| if v.is_finite() { *v } else { fill })
        .collect();
    let smooth = crate::denoise::atrous_smooth(&c, w, h, 1);
    let layer: Vec<f32> = c
        .par_iter()
        .zip(smooth.par_iter())
        .zip(plane.par_iter())
        .map(|((a, s), o)| if o.is_finite() { a - s } else { f32::NAN })
        .collect();
    robust_stats(&layer).sigma / LAYER1_NOISE
}

/// Display noise at the sky of `img` rendered with `p`.
pub fn display_noise(img: &ImageF32, p: &AsinhParams) -> DisplayNoise {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let sky = robust_stats(&lum).median;
    let span = f64::from(p.white - p.black);
    let x = ((sky - f64::from(p.black)) / span).max(1e-9);
    let beta = f64::from(p.beta);
    let y = (beta * x).asinh() / beta.asinh();
    // dy/dL and y/x at the sky, per data unit.
    let slope = beta / (beta.asinh() * (1.0 + (beta * x).powi(2)).sqrt()) / span;
    let ratio = y / x / span;
    let luminance = 255.0 * slope * fine_noise(&lum, w, h);
    let chroma = if g.channels == 3 {
        (0..3u32)
            .map(|c| {
                let diff: Vec<f32> = img
                    .plane(c)
                    .par_iter()
                    .zip(lum.par_iter())
                    .map(|(v, l)| v - l)
                    .collect();
                255.0 * ratio * fine_noise(&diff, w, h)
            })
            .fold(0.0, f64::max)
    } else {
        0.0
    };
    DisplayNoise { luminance, chroma }
}

/// Robust σ of each à-trous layer (scales 1, 2, 4, … px, `layers` of them), data units.
pub fn layer_noise(plane: &[f32], w: usize, h: usize, layers: usize) -> Vec<f64> {
    let fill = robust_stats(plane).median as f32;
    let mut c: Vec<f32> = plane
        .iter()
        .map(|v| if v.is_finite() { *v } else { fill })
        .collect();
    let mut out = Vec::with_capacity(layers);
    for j in 0..layers {
        let next = crate::denoise::atrous_smooth(&c, w, h, 1 << j);
        let layer: Vec<f32> = c.iter().zip(&next).map(|(a, b)| a - b).collect();
        out.push(robust_stats(&layer).sigma);
        c = next;
    }
    out
}

/// Highest colour noise left visible at the sky, per wavelet layer, in 8-bit display levels
/// (RMS). A perceptual limit, the same for every image: colour mottle below it does not show
/// on a smooth background.
pub const CHROMA_VISIBLE: f64 = 0.75;

/// Layers of the colour clean-up: scales 1 to 16 px (colour mottle of stacked one-shot-colour
/// data reaches that far: demosaicing and registration correlate the noise). At 32 px a layer
/// spreads a nebula's real colour over ~64 px of the sky around it, where it cannot be told
/// from noise (a synthetic red patch measured as 3.7 levels of "noise"): not cleaned.
const CHROMA_LAYERS: usize = 5;

/// What [`clean_visible_chroma`] measured and did; display levels (1/255) per layer, the
/// largest over the channels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChromaCleanup {
    /// Colour noise at the sky per layer (1, 2, 4, … px) before the clean-up.
    pub before: Vec<f64>,
    /// The same after it.
    pub after: Vec<f64>,
    /// Soft threshold applied per layer, in units of that layer's sky σ (0: layer untouched).
    pub thresholds: Vec<f64>,
}

/// Standard normal density and upper tail (Abramowitz & Stegun 7.1.26, |error| < 1.5e-7).
fn phi(t: f64) -> f64 {
    (-0.5 * t * t).exp() / (2.0 * std::f64::consts::PI).sqrt()
}
fn upper_tail(t: f64) -> f64 {
    let x = t / std::f64::consts::SQRT_2;
    let k = 1.0 / (1.0 + 0.327_591_1 * x);
    let poly = k
        * (0.254_829_592
            + k * (-0.284_496_736
                + k * (1.421_413_741 + k * (-1.453_152_027 + k * 1.061_405_429))));
    0.5 * poly * (-x * x).exp()
}

/// RMS left by soft thresholding unit Gaussian noise at `t` σ:
/// `√(2[(1 + t²)Q(t) − tφ(t)])`, 1 at t = 0, decreasing.
pub fn soft_residual(t: f64) -> f64 {
    (2.0 * ((1.0 + t * t) * upper_tail(t) - t * phi(t)))
        .max(0.0)
        .sqrt()
}

/// The threshold (σ) leaving `fraction` of the noise RMS, by bisection on [0, 6].
pub fn threshold_for(fraction: f64) -> f64 {
    if fraction >= 1.0 {
        return 0.0;
    }
    let (mut lo, mut hi) = (0.0f64, 6.0f64);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if soft_residual(mid) > fraction {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// Robust σ of `layer` over the `dark` pixels.
/// Robust σ of `layer` over the sky sample `sky` (pixel indices).
fn sky_sigma(layer: &[f32], sky: &[usize]) -> f64 {
    let v: Vec<f32> = sky
        .iter()
        .map(|&i| layer[i])
        .filter(|x| x.is_finite())
        .collect();
    robust_stats(&v).sigma
}

/// Sky pixels sampled for the noise measurements: one in [`SKY_STRIDE`] of the darker half.
/// A noise σ from ~10⁵–10⁶ samples has a relative standard error under 0.3 %; exact medians
/// over every pixel cost seconds per layer on a 10 Mpx image.
const SKY_STRIDE: usize = 7;

/// Most clean-up passes: soft thresholding leaves non-Gaussian residuals, so one pass sized for
/// Gaussian noise falls short of [`CHROMA_VISIBLE`]; each pass re-measures.
const CHROMA_PASSES: usize = 3;

/// What one pass measured: per layer, the sky noise in display levels (largest over the
/// channels) and the thresholds (σ) cleaning would use; per channel, the change cleaning
/// would make (empty when `prepare` was false).
struct ChromaPass {
    shown: Vec<f64>,
    thresholds: Vec<f64>,
    change: Vec<Vec<f32>>,
}

/// One pass over the chrominance layers. The three channels are independent (computed
/// concurrently); with `prepare`, the change is prepared from the very layers just measured,
/// so a separate cleaning pass need not compute them again (it once did: 7 passes of 15
/// à-trous layers became 4). [`commit`] applies it.
fn chroma_pass(
    img: &ImageF32,
    lum: &[f32],
    shown_per_unit: f64,
    sky: &[usize],
    keep: &[f32],
    prepare: bool,
) -> ChromaPass {
    let per_channel: Vec<(Vec<f64>, Vec<f64>, Vec<f32>)> = (0..3u32)
        .into_par_iter()
        .map(|c| channel_pass(img, c, lum, shown_per_unit, sky, keep, prepare))
        .collect();
    let mut out = ChromaPass {
        shown: vec![0.0; CHROMA_LAYERS],
        thresholds: vec![0.0; CHROMA_LAYERS],
        change: Vec::with_capacity(3),
    };
    for (shown, thresholds, delta) in per_channel {
        for j in 0..CHROMA_LAYERS {
            out.shown[j] = f64::max(out.shown[j], shown[j]);
            out.thresholds[j] = f64::max(out.thresholds[j], thresholds[j]);
        }
        if prepare {
            out.change.push(delta);
        }
    }
    out
}

/// Applies a prepared change; the luminance (mean of the channels) stays exactly as it was.
fn commit(img: &mut ImageF32, change: &[Vec<f32>]) {
    let n = change[0].len();
    let mean: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| (change[0][i] + change[1][i] + change[2][i]) / 3.0)
        .collect();
    for (c, delta) in change.iter().enumerate() {
        img.plane_mut(c as u32)
            .par_iter_mut()
            .zip(delta.par_iter().zip(mean.par_iter()))
            .for_each(|(v, (d, m))| {
                if v.is_finite() {
                    *v += d - m;
                }
            });
    }
}

/// One channel of [`chroma_pass`]: its layers' shown noise and thresholds, and its change.
fn channel_pass(
    img: &ImageF32,
    c: u32,
    lum: &[f32],
    shown_per_unit: f64,
    sky: &[usize],
    keep: &[f32],
    apply: bool,
) -> (Vec<f64>, Vec<f64>, Vec<f32>) {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let n = w * h;
    let mut shown_max = vec![0.0; CHROMA_LAYERS];
    let mut thresholds = vec![0.0; CHROMA_LAYERS];
    {
        let mut cur: Vec<f32> = img
            .plane(c)
            .par_iter()
            .zip(lum.par_iter())
            // A pixel missing in any channel (L is NaN there, e.g. the 1 px edge left by the
            // colour-plane alignment) counts as no colour: a NaN would spread over the
            // à-trous support (~60 px at 16 px) and blank a frame around the image.
            .map(|(v, l)| {
                if v.is_finite() && l.is_finite() {
                    v - l
                } else {
                    0.0
                }
            })
            .collect();
        let mut delta = vec![0f32; if apply { n } else { 0 }];
        for j in 0..CHROMA_LAYERS {
            let next = crate::denoise::atrous_smooth(&cur, w, h, 1 << j);
            let layer: Vec<f32> = cur
                .par_iter()
                .zip(next.par_iter())
                .map(|(a, b)| a - b)
                .collect();
            let s = sky_sigma(&layer, sky);
            let shown = shown_per_unit * s;
            shown_max[j] = f64::max(shown_max[j], shown);
            if apply && shown > CHROMA_VISIBLE && s > 0.0 {
                let t = threshold_for(CHROMA_VISIBLE / shown);
                thresholds[j] = f64::max(thresholds[j], t);
                let thr = (t * s) as f32;
                delta
                    .par_iter_mut()
                    .zip(layer.par_iter())
                    .for_each(|(d, v)| {
                        let m = v.abs() - thr;
                        let kept = if m > 0.0 { m.copysign(*v) } else { 0.0 };
                        *d += kept - v;
                    });
            }
            cur = next;
        }
        if apply {
            // Stars and bright structures keep their colour.
            delta
                .par_iter_mut()
                .zip(keep.par_iter())
                .for_each(|(d, k)| *d *= 1.0 - k);
        }
        (shown_max, thresholds, delta)
    }
}

/// Removes the colour noise that the stretch `p` would make visible at the sky: each à-trous
/// layer (1–16 px) of each chrominance plane (`channel − L`) whose noise, measured on the
/// darker half of the image (the sky) and converted to display levels, exceeds
/// [`CHROMA_VISIBLE`] is soft-thresholded at the level that would leave exactly that much of
/// Gaussian noise ([`threshold_for`]); measured again, up to [`CHROMA_PASSES`] passes. Stars
/// and bright structures keep their colour ([`crate::denoise::colour_keep`]); the luminance is
/// unchanged (the three changes sum to zero). `None` for a mono image.
pub fn clean_visible_chroma(img: &mut ImageF32, p: &AsinhParams) -> Option<ChromaCleanup> {
    let g = img.geometry;
    if g.channels != 3 {
        return None;
    }
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let sky_level = robust_stats(&lum).median;
    let span = f64::from(p.white - p.black);
    let x = ((sky_level - f64::from(p.black)) / span).max(1e-9);
    let beta = f64::from(p.beta);
    // Display levels per data unit of colour at the sky: every channel is scaled by y / x.
    let shown_per_unit = 255.0 * (beta * x).asinh() / beta.asinh() / x / span;
    // The sky: the darker half of the smoothed luminance, sampled.
    let smooth = crate::denoise::gaussian(&lum, w, h, 4.0);
    let mid = robust_stats(&smooth).median as f32;
    let sky: Vec<usize> = (0..w * h)
        .step_by(SKY_STRIDE)
        .filter(|&i| smooth[i].is_finite() && smooth[i] < mid)
        .collect();
    let keep = crate::denoise::colour_keep(&lum, w, h);
    let mut report = ChromaCleanup {
        thresholds: vec![0.0; CHROMA_LAYERS],
        ..Default::default()
    };
    let mut previous = f64::INFINITY;
    for pass in 0..=CHROMA_PASSES {
        // The change is prepared with the measurement unless this pass cannot apply it.
        let measured = chroma_pass(img, &lum, shown_per_unit, &sky, &keep, pass < CHROMA_PASSES);
        let shown = measured.shown;
        let worst = shown.iter().copied().fold(0.0, f64::max);
        if pass == 0 {
            report.before = shown.clone();
        }
        report.after = shown;
        // Done when nothing shows, after the last pass, or when a pass no longer helps.
        if worst <= CHROMA_VISIBLE || pass == CHROMA_PASSES || worst > 0.95 * previous {
            break;
        }
        previous = worst;
        commit(img, &measured.change);
        for (a, b) in report.thresholds.iter_mut().zip(&measured.thresholds) {
            *a = a.max(*b);
        }
    }
    Some(report)
}

#[cfg(test)]
#[path = "noise_tests.rs"]
mod tests;
