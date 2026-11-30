//! Colour-preserving arcsinh stretch (Lupton et al. 2004, PASP 116, 133).
//!
//! One curve for all channels, driven by the luminance `L` (mean of the channels after the
//! black point): every channel of a pixel is multiplied by `asinh(β·L) / (asinh(β)·L)`, so hues
//! and star colours survive the stretch, faint signal is lifted almost linearly and highlights
//! are compressed logarithmically instead of clipping. A pixel whose stretched channel would
//! exceed 1 is scaled down as a whole (hue kept) rather than clipped per channel.
//!
//! Parameters from the data: black point `median(L) + shadows·σ(L)` (σ = 1.4826·MAD, exact),
//! white point the 99.99th percentile of `L`, and `β` solved by bisection so the median background lands on
//! `target`.
//!
//! Highlight protection: where a channel approaches its saturation plateau (the level at which
//! clipped star cores pile up, found per channel), the pixel blends towards neutral white.
//! A clipped core has lost its colour; balancing its channels would paint it magenta or blue.

use crate::stats::robust_stats;
use photon_core::{ImageF32, PhotonError, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AsinhParams {
    pub black: f32,
    pub white: f32,
    pub beta: f32,
    /// Saturation plateau of each channel (`∞` when none was found).
    #[serde(default = "no_clip")]
    pub clip: [f32; 3],
}

fn no_clip() -> [f32; 3] {
    [f32::INFINITY; 3]
}

/// The level where clipped pixels pile up: the highest value with at least `MIN_CLIPPED`
/// samples within 1 % below it, among the top 0.1 % of the channel, and far above the sky
/// (more than 100 σ over the median). `∞` when there is none.
pub fn saturation_plateau(plane: &[f32]) -> f32 {
    const MIN_CLIPPED: usize = 25;
    let mut v: Vec<f32> = plane.iter().copied().filter(|x| x.is_finite()).collect();
    if v.len() < 1000 {
        return f32::INFINITY;
    }
    let sky = robust_stats(&v);
    let floor = (sky.median + 100.0 * sky.sigma.max(1e-6)) as f32;
    let top = (v.len() / 1000).max(MIN_CLIPPED * 4);
    let cut = v.len() - top;
    v.select_nth_unstable_by(cut, f32::total_cmp);
    let mut hi: Vec<f32> = v[cut..].to_vec();
    hi.sort_by(|a, b| b.total_cmp(a));
    for (i, &x) in hi.iter().enumerate() {
        if x <= floor {
            break;
        }
        let below = hi[i..].partition_point(|&y| y >= 0.99 * x);
        if below >= MIN_CLIPPED {
            return 0.99 * x;
        }
    }
    f32::INFINITY
}

/// Luminance: mean of the channels; NaN where any channel is missing.
pub fn luminance(img: &ImageF32) -> Vec<f32> {
    let c = img.geometry.channels as usize;
    let n = img.data.len() / c.max(1);
    (0..n)
        .into_par_iter()
        .map(|i| (0..c).map(|ch| img.data[ch * n + i]).sum::<f32>() / c as f32)
        .collect()
}

fn curve(beta: f64, x: f64) -> f64 {
    (beta * x).asinh() / beta.asinh()
}

/// β such that `curve(β, x) = t`: `curve` grows from `x` (β → 0) to 1 (β → ∞), so a bisection
/// on log β.
fn solve_beta(x: f64, t: f64) -> f64 {
    if t <= x {
        return 1e-3;
    }
    let (mut lo, mut hi) = (-3.0f64, 9.0f64);
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if curve(10f64.powf(mid), x) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    10f64.powf(0.5 * (lo + hi))
}

/// Highest background level the adaptive stretch may choose: above it the sky noise becomes a
/// visible grain (about 1/2.8 of the level, ≈ 15/255 here, before noise reduction).
pub const ADAPTIVE_MAX_TARGET: f32 = 0.16;

/// Display contrast (fraction of full scale) the extended signal must reach above the sky for
/// the adaptive stretch to stop raising the background.
pub const ADAPTIVE_CONTRAST: f64 = 0.10;

/// What the arcsinh stretch measures on an image, whatever the background level asked for:
/// the luminance's median and σ, the black and white points and the channels' saturation
/// plateaux. [`AsinhBasis::params`] gives the parameters for a level (only β depends on it).
/// Measured once per image: the develop chain once measured it four times per preview (13
/// exact selections on the full image each time).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AsinhBasis {
    pub median: f64,
    pub sigma: f64,
    pub black: f32,
    pub white: f32,
    pub clip: [f32; 3],
}

/// The [`AsinhBasis`] of `img` for a black point `shadows_sigma` sky σ from the median.
pub fn asinh_basis(img: &ImageF32, shadows_sigma: f32) -> Result<AsinhBasis> {
    let lum = luminance(img);
    let s = robust_stats(&lum);
    // White point: the 99.99th percentile, not the maximum, so a few star cores (made brighter
    // by sharpening, or hot pixels) do not dim the whole picture.
    let max = {
        let mut v: Vec<f32> = lum.iter().copied().filter(|v| v.is_finite()).collect();
        if v.is_empty() {
            f32::NAN
        } else {
            let k = ((v.len() as f64) * 0.9999) as usize;
            let k = k.min(v.len() - 1);
            *v.select_nth_unstable_by(k, f32::total_cmp).1
        }
    };
    if !s.median.is_finite() || !max.is_finite() {
        return Err(PhotonError::InvalidParameter(
            "image has no finite samples".into(),
        ));
    }
    // Black point: `shadows` sky σ from the median, but never clipping more than 0.1 % of the
    // pixels. After strong noise reduction σ is small while the residual noise keeps a few
    // outliers, which a σ-only black point would turn into black dots.
    let low = {
        let mut v: Vec<f32> = lum.iter().copied().filter(|v| v.is_finite()).collect();
        if v.is_empty() {
            f32::INFINITY
        } else {
            let k = (((v.len() as f64) * 1e-3) as usize).min(v.len() - 1);
            *v.select_nth_unstable_by(k, f32::total_cmp).1
        }
    };
    let black = ((s.median + f64::from(shadows_sigma) * s.sigma) as f32).min(low);
    let white = if max > black { max } else { black + 1.0 };
    let mut clip = no_clip();
    let c = (img.geometry.channels as usize).min(3);
    // The channels' plateaux are independent: measured concurrently.
    let plateaux: Vec<f32> = (0..c)
        .into_par_iter()
        .map(|ch| saturation_plateau(img.plane(ch as u32)))
        .collect();
    clip[..c].copy_from_slice(&plateaux);
    Ok(AsinhBasis {
        median: s.median,
        sigma: s.sigma,
        black,
        white,
        clip,
    })
}

impl AsinhBasis {
    /// Black, white and β such that the median luminance renders at `target`.
    pub fn params(&self, target: f32) -> Result<AsinhParams> {
        if !(target > 0.0 && target < 1.0) {
            return Err(PhotonError::InvalidParameter(
                "asinh target must be in (0, 1)".into(),
            ));
        }
        let x =
            ((self.median - f64::from(self.black)) / f64::from(self.white - self.black)).max(1e-9);
        let beta = solve_beta(x, f64::from(target));
        Ok(AsinhParams {
            black: self.black,
            white: self.white,
            beta: beta as f32,
            clip: self.clip,
        })
    }
}

/// The background level for an image whose faint extended signal should be visible: the
/// lowest level ≥ `base` (in steps of 0.005, at most [`ADAPTIVE_MAX_TARGET`]) at which the
/// extended signal renders at least [`ADAPTIVE_CONTRAST`] above the sky.
///
/// The extended signal is the 95th percentile of 8 × 8 px block medians (the medians reject
/// stars and most noise) above their median, the sky; when it is under 3 standard errors of
/// a block median there is nothing to lift and `base` is kept. A bright target (an emission
/// nebula core, a galaxy) already stands out at `base`; a faint one gets a brighter
/// background, never past the noise limit.
pub fn adaptive_target(img: &ImageF32, base: f32, shadows_sigma: f32) -> Result<f32> {
    if !(base > 0.0 && base < 1.0) {
        return Err(PhotonError::InvalidParameter(
            "asinh target must be in (0, 1)".into(),
        ));
    }
    // An image without finite samples keeps `base`, as it always did.
    Ok(match asinh_basis(img, shadows_sigma) {
        Ok(basis) => adaptive_target_with(img, base, &basis),
        Err(_) => base,
    })
}

/// [`adaptive_target`] with the image's [`AsinhBasis`] already measured.
pub fn adaptive_target_with(img: &ImageF32, base: f32, basis: &AsinhBasis) -> f32 {
    const B: usize = 8;
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = luminance(img);
    let mut blocks: Vec<f32> = (0..h / B)
        .into_par_iter()
        .flat_map_iter(|by| {
            let lum = &lum;
            (0..w / B).filter_map(move |bx| {
                let mut v: Vec<f32> = (0..B * B)
                    .map(|k| lum[(by * B + k / B) * w + bx * B + k % B])
                    .filter(|v| v.is_finite())
                    .collect();
                (v.len() * 2 > B * B).then(|| crate::stats::median_in_place(&mut v) as f32)
            })
        })
        .collect();
    if blocks.len() < 100 || basis.sigma.is_nan() || basis.sigma <= 0.0 {
        return base;
    }
    let sky = robust_stats(&blocks).median;
    let k = ((blocks.len() as f64) * 0.95) as usize;
    let k = k.min(blocks.len() - 1);
    let p95 = f64::from(*blocks.select_nth_unstable_by(k, f32::total_cmp).1);
    let block_se = 1.2533 * basis.sigma / B as f64;
    if p95 - sky < 3.0 * block_se {
        return base;
    }
    let span = f64::from(basis.white - basis.black);
    let x_sky = ((basis.median - f64::from(basis.black)) / span).max(1e-9);
    let x_sig = ((p95 - sky + basis.median - f64::from(basis.black)) / span).max(x_sky);
    let mut t = base;
    while t < ADAPTIVE_MAX_TARGET {
        let beta = solve_beta(x_sky, f64::from(t));
        if curve(beta, x_sig) - f64::from(t) >= ADAPTIVE_CONTRAST {
            return t;
        }
        t = (t + 0.005).min(ADAPTIVE_MAX_TARGET);
    }
    ADAPTIVE_MAX_TARGET
}

/// Black, white and β such that the median luminance renders at `target`.
pub fn asinh_params(img: &ImageF32, target: f32, shadows_sigma: f32) -> Result<AsinhParams> {
    if !(target > 0.0 && target < 1.0) {
        return Err(PhotonError::InvalidParameter(
            "asinh target must be in (0, 1)".into(),
        ));
    }
    asinh_basis(img, shadows_sigma)?.params(target)
}

/// Radius (px) of the neutral halo around clipped pixels: each channel clips over a different
/// area around a bright star, so the plateau's rim carries false colour too.
pub const PROTECTION_RADIUS: usize = 5;

/// Highlight-protection weight of every pixel (0 = untouched, 1 = neutral): 0 below 85 % of a
/// channel's plateau, 1 at the plateau, spread to a halo of `radius` px with a linear falloff.
pub fn protection_map(img: &ImageF32, clip: &[f32; 3], radius: usize) -> Vec<f32> {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let c = (g.channels as usize).min(3);
    let n = w * h;
    let base: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| {
            let near = (0..c)
                .map(|ch| img.data[ch * n + i] / clip[ch])
                .filter(|x| x.is_finite())
                .fold(0.0f32, f32::max);
            ((near - 0.85) / 0.15).clamp(0.0, 1.0)
        })
        .collect();
    let mut out = base.clone();
    let r = radius as i64;
    for (i, &b) in base.iter().enumerate() {
        if b <= 0.0 {
            continue;
        }
        let (x, y) = ((i % w) as i64, (i / w) as i64);
        for dy in -r..=r {
            for dx in -r..=r {
                let (px, py) = (x + dx, y + dy);
                if px < 0 || py < 0 || px >= w as i64 || py >= h as i64 {
                    continue;
                }
                let d = ((dx * dx + dy * dy) as f32).sqrt();
                let wgt = b * (1.0 - d / (r as f32 + 1.0)).max(0.0);
                let o = &mut out[py as usize * w + px as usize];
                if wgt > *o {
                    *o = wgt;
                }
            }
        }
    }
    out
}

/// Stretched values in [0, 1] of one pixel (`v` holds `channels` linear values).
#[inline]
pub fn stretch_pixel(p: &AsinhParams, v: &mut [f32], saturation: f32) {
    stretch_pixel_protected(p, v, saturation, 0.0);
}

/// As [`stretch_pixel`], with at least `protect` (from [`protection_map`]) of neutral blend.
#[inline]
pub fn stretch_pixel_protected(p: &AsinhParams, v: &mut [f32], saturation: f32, protect: f32) {
    let span = f64::from(p.white - p.black);
    let c = v.len();
    let mut n = [0f64; 3];
    for (k, x) in v.iter().enumerate() {
        n[k] = (f64::from(*x) - f64::from(p.black)) / span;
    }
    let l = n[..c].iter().sum::<f64>() / c as f64;
    if l <= 0.0 {
        v.iter_mut().for_each(|x| *x = 0.0);
        return;
    }
    let k = curve(f64::from(p.beta), l) / l;
    let mut out = [0f64; 3];
    for i in 0..c {
        out[i] = (n[i] * k).max(0.0);
    }
    if c == 3 {
        // Bright areas (star cores and halos) are desaturated progressively above 0.3 of the
        // stretched range, down to half their colour at the top: a colour-preserving curve
        // otherwise paints hot stars an unnatural deep blue. Mid-tones (nebulae) keep theirs.
        let mean = (out[0] + out[1] + out[2]) / 3.0;
        let bright = ((mean - 0.3) / 0.5).clamp(0.0, 1.0);
        let s = f64::from(saturation) * (1.0 - 0.5 * bright);
        for x in &mut out[..3] {
            *x = (mean + (*x - mean) * s).max(0.0);
        }
    }
    // Highlight protection: 0 below 85 % of a channel's plateau, 1 (neutral) at the plateau.
    let near = v[..c]
        .iter()
        .zip(&p.clip)
        .map(|(x, cl)| f64::from(*x) / f64::from(*cl))
        .fold(0.0, f64::max);
    let w = ((near - 0.85) / 0.15)
        .clamp(0.0, 1.0)
        .max(f64::from(protect));
    if w > 0.0 {
        let neutral = out[..c].iter().copied().fold(0.0, f64::max);
        for x in &mut out[..c] {
            *x = *x * (1.0 - w) + neutral * w;
        }
    }
    let peak = out[..c].iter().copied().fold(0.0, f64::max);
    let scale = if peak > 1.0 { 1.0 / peak } else { 1.0 };
    for i in 0..c {
        v[i] = (out[i] * scale) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;

    #[test]
    fn background_lands_on_target_and_colours_are_preserved() {
        let g = ImageGeometry::new(64, 64, 3).unwrap();
        let mut img = ImageF32::new_nan(g).unwrap();
        let n = 64 * 64;
        for i in 0..n {
            let noise = ((i * 7919) % 13) as f32;
            for c in 0..3 {
                img.data[c * n + i] = 100.0 + noise;
            }
        }
        // A bright star sets the white point; a faint orange one (mid-tones, R:G:B = 4:2:1
        // above the background) is where colours must be kept exactly.
        for (c, f) in [4000.0f32, 2000.0, 1000.0].into_iter().enumerate() {
            img.data[c * n + 10 * 64 + 10] += f;
        }
        for (c, f) in [60.0f32, 30.0, 15.0].into_iter().enumerate() {
            img.data[c * n + 32 * 64 + 32] += f;
        }
        let p = asinh_params(&img, 0.1, -2.8).unwrap();
        let mut bg = [img.data[5], img.data[n + 5], img.data[2 * n + 5]];
        stretch_pixel(&p, &mut bg, 1.0);
        let s = robust_stats(&luminance(&img)).median as f32;
        let mut probe = [s, s, s];
        stretch_pixel(&p, &mut probe, 1.0);
        assert!(
            (probe[0] - 0.1).abs() < 1e-3,
            "median renders at {}",
            probe[0]
        );
        let i = 32 * 64 + 32;
        let mut star = [img.data[i], img.data[n + i], img.data[2 * n + i]];
        let lin: Vec<f32> = star.iter().map(|v| v - p.black).collect();
        stretch_pixel(&p, &mut star, 1.0);
        let mean = (star[0] + star[1] + star[2]) / 3.0;
        assert!(mean < 0.3, "faint star stays in the mid-tones: {mean}");
        // Ratios between channels are those of the linear data (no per-channel clipping).
        let r = |a: f32, b: f32| a / b;
        assert!((r(star[0], star[1]) - r(lin[0], lin[1])).abs() < 1e-3);
        assert!((r(star[1], star[2]) - r(lin[1], lin[2])).abs() < 1e-3);
        assert!(star.iter().all(|&v| v <= 1.0) && bg.iter().all(|&v| v >= 0.0));
    }
}

#[cfg(test)]
mod protection_tests {
    use super::*;

    #[test]
    fn clipped_cores_render_neutral_and_the_plateau_is_found() {
        // 10 000 sky samples, 40 clipped at 17 400 (with a magenta-making balance applied:
        // red and blue scaled by 1.18), one hot pixel far above.
        let mut plane: Vec<f32> = (0..10_000).map(|i| 100.0 + (i % 17) as f32).collect();
        plane.extend(std::iter::repeat_n(17_400.0f32, 40));
        plane.push(60_000.0);
        let p = saturation_plateau(&plane);
        assert!((p - 0.99 * 17_400.0).abs() < 1.0, "plateau {p}");
        let params = AsinhParams {
            black: 100.0,
            white: 20_600.0,
            beta: 50.0,
            clip: [20_500.0, 17_300.0, 20_400.0],
        };
        let mut core = [20_550.0f32, 17_400.0, 20_450.0];
        stretch_pixel(&params, &mut core, 1.3);
        assert!(
            (core[0] - core[1]).abs() < 1e-6 && (core[1] - core[2]).abs() < 1e-6,
            "clipped core is neutral: {core:?}"
        );
        let mut faint = [600.0f32, 400.0, 300.0];
        stretch_pixel(&params, &mut faint, 1.0);
        assert!(
            faint[0] > faint[1] && faint[1] > faint[2],
            "unclipped colours untouched"
        );
    }
}
