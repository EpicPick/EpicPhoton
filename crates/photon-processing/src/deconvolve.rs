//! Richardson–Lucy deconvolution (Richardson 1972, JOSA 62, 55; Lucy 1974, AJ 79, 745), damped
//! (White 1994, ASP Conf. Ser. 61, 292), with a background term (Snyder et al. 1993, JOSA A
//! 10, 1014), for linear stacks. Each channel is deconvolved with **its own PSF**.
//!
//! The PSFs ([`Psf`]) are **measured on the image's stars** by the caller, one per channel: a
//! Moffat profile (FWHM and β fitted: optics, seeing, guiding, registration) or a Gaussian
//! when it fits as well. The iteration `u ← u · Kᵀ ⊛ (d / (K ⊛ u + b))` runs by FFT. Its known
//! failure modes on real data are handled explicitly:
//!
//! - **PSF mismatch**: a Gaussian is wider than real stars at the shoulders, which RL can only
//!   explain with a negative ring; the measured Moffat removes the cause. Chromatic blur (a
//!   star wider in blue than in red) is a mismatch too when one PSF serves all channels: a
//!   luminance deconvolution left a blue ring with a gap inside it, hence one PSF per channel.
//! - **Sky theft**: without the background term `b`, RL treats the sky around a star as part of
//!   it and moves that sky into the core, digging a dark ring (measured: −2.5 σ on synthetic
//!   Moffat stars). `b` is the local background (the Gaussian mean of the pixels outside every
//!   star area, as in [`crate::starmask`]), or the pixel itself where it is lower, so RL
//!   starts at 0 there instead of a rectified, biased value.
//! - **Noise amplification**: damping on the PSF-filtered residual in its own noise units
//!   (`U(x) = x^{N−1}(N − (N − 1)x)`, `x = (K⊛(d − model))² / (T σ‖K‖₂)²`, T = 2, N = 10):
//!   pure noise is left alone while systematic residuals (a star's wings) are still corrected.
//!   The change is applied only on structures (the PSF-filtered plane from 4 to 12 of its own
//!   σ above the sky) and over the PSF's whole support around every star (so the flux RL
//!   gathers into a core is taken from its wings: a smaller area adds flux).
//! - **Ringing**: anti-ringing floor, a pixel is never lowered below its local background (nor
//!   below its own value when that is already lower).
//! - **Clipped star cores** carry no PSF information: pixels within two FWHM of a value near
//!   any channel's saturation plateau are left unchanged in every channel, softly beyond.
//!
//! RL's *change* `u − u₀` is added to the data. Missing (NaN) samples stay missing.

use crate::fft::Convolver;
pub use crate::psf::{Psf, PsfFit};
use crate::stats::robust_stats;
use photon_core::{ImageF32, PhotonError, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Bounds of the per-pixel ratio above the pedestal: RL may concentrate a star's flux, but a
/// pixel never loses more than 90 % of it nor gains more than 10×.
const MIN_RATIO: f32 = 0.1;
const MAX_RATIO: f32 = 10.0;
/// Damping threshold (noise σ) and order (White 1994).
const DAMPING_T: f32 = 2.0;
const DAMPING_N: i32 = 10;
/// Share of the image left as it was: RL's change is applied at `1 − WING_KEEP`.
/// Bright stars have halos (scattering, a PSF varying over the field) wider than the
/// measured PSF: RL removes the inner wing but not that outer halo, and a fully removed inner
/// wing reads as a dark gap between core and halo. Keeping 30 % of every wing keeps every
/// originally decreasing profile decreasing in practice (measured on Orion, 3 channels).
const WING_KEEP: f32 = 0.3;

/// What the deconvolution did on one channel.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelDeconvolution {
    pub psf: Psf,
    /// The PSF measurement, when the caller measured it.
    pub fit: Option<PsfFit>,
    /// Noise σ of the channel used by the damping.
    pub noise_sigma: f64,
    /// Fraction of pixels whose value was changed.
    pub changed_fraction: f64,
    /// Fraction of the changed pixels held up by the anti-ringing floor.
    pub floored_fraction: f64,
}

/// What the deconvolution used and touched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeconvolutionReport {
    pub iterations: u32,
    /// Fraction of pixels protected as clipped star cores and their surroundings.
    pub protected_fraction: f64,
    pub channels: Vec<ChannelDeconvolution>,
}

pub(crate) fn mirror(i: i64, n: usize) -> usize {
    let n = n as i64;
    let mut i = i.abs();
    if i >= n {
        i = 2 * (n - 1) - i;
    }
    i.clamp(0, n - 1) as usize
}

pub(crate) fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let r = (3.5 * sigma).ceil().max(1.0) as i64;
    let k: Vec<f32> = (-r..=r)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let s: f32 = k.iter().sum();
    k.into_iter().map(|v| v / s).collect()
}

/// Separable convolution with a symmetric kernel, mirrored borders (finite input only).
pub fn convolve(src: &[f32], w: usize, h: usize, k: &[f32]) -> Vec<f32> {
    let r = (k.len() / 2) as i64;
    let mut tmp = vec![0f32; src.len()];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let line = &src[y * w..(y + 1) * w];
        for (x, o) in row.iter_mut().enumerate() {
            *o = k
                .iter()
                .enumerate()
                .map(|(j, kv)| kv * line[mirror(x as i64 + j as i64 - r, w)])
                .sum();
        }
    });
    let mut out = vec![0f32; src.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (j, kv) in k.iter().enumerate() {
            let sy = mirror(y as i64 + j as i64 - r, h);
            let line = &tmp[sy * w..(sy + 1) * w];
            for (o, v) in row.iter_mut().zip(line) {
                *o += kv * v;
            }
        }
    });
    out
}

/// Separable min (`max = false`) or max filter over a `(2r + 1)²` square, mirrored borders.
pub(crate) fn extremum_filter(src: &[f32], w: usize, h: usize, r: usize, max: bool) -> Vec<f32> {
    let pick = |a: f32, b: f32| if max { a.max(b) } else { a.min(b) };
    let r = r as i64;
    let mut tmp = vec![0f32; src.len()];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let line = &src[y * w..(y + 1) * w];
        for (x, o) in row.iter_mut().enumerate() {
            *o = (-r..=r)
                .map(|d| line[mirror(x as i64 + d, w)])
                .fold(line[x], pick);
        }
    });
    let mut out = vec![0f32; src.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = (-r..=r)
                .map(|d| tmp[mirror(y as i64 + d, h) * w + x])
                .fold(tmp[y * w + x], pick);
        }
    });
    out
}

fn smoothstep(x: f32) -> f32 {
    let m = x.clamp(0.0, 1.0);
    m * m * (3.0 - 2.0 * m)
}

/// Fraction of values above `t`.
fn fraction(v: &[f32], t: f32) -> f64 {
    v.iter().filter(|x| **x > t).count() as f64 / v.len().max(1) as f64
}

/// Deconvolves `img` in place over `iterations` damped RL steps; `psfs` holds one PSF per
/// channel, or one for all of them.
pub fn deconvolve(
    img: &mut ImageF32,
    psfs: &[Psf],
    iterations: u32,
) -> Result<DeconvolutionReport> {
    let g = img.geometry;
    let nc = g.channels as usize;
    if !(psfs.len() == 1 || psfs.len() == nc) {
        return Err(PhotonError::InvalidParameter(format!(
            "deconvolution needs one PSF or one per channel ({nc}), got {}",
            psfs.len()
        )));
    }
    for p in psfs {
        p.validate()?;
    }
    if iterations > 200 {
        return Err(PhotonError::InvalidParameter(
            "deconvolution iterations must be at most 200".into(),
        ));
    }
    let psf_of = |c: usize| psfs[if psfs.len() == 1 { 0 } else { c }];
    let mut report = DeconvolutionReport {
        iterations,
        protected_fraction: 0.0,
        channels: (0..nc)
            .map(|c| ChannelDeconvolution {
                psf: psf_of(c),
                fit: None,
                noise_sigma: 0.0,
                changed_fraction: 0.0,
                floored_fraction: 0.0,
            })
            .collect(),
    };
    if iterations == 0 {
        return Ok(report);
    }
    let (w, h) = (g.width as usize, g.height as usize);
    // Protection of clipped cores: any channel near its saturation plateau, dilated by two of
    // the widest FWHM, softened; the same in every channel.
    let fmax = psfs.iter().map(Psf::fwhm).fold(0.0, f32::max);
    let mut core = vec![0f32; w * h];
    for c in 0..g.channels {
        let clip = crate::asinh::saturation_plateau(img.plane(c));
        if clip.is_finite() {
            core.par_iter_mut()
                .zip(img.plane(c).par_iter())
                .for_each(|(m, v)| {
                    if *v >= 0.95 * clip {
                        *m = 1.0;
                    }
                });
        }
    }
    let dilated = extremum_filter(&core, w, h, (2.0 * fmax).ceil() as usize, true);
    let protect: Vec<f32> = convolve(&dilated, w, h, &gaussian_kernel(fmax))
        .into_iter()
        .zip(&dilated)
        .map(|(s, d)| s.max(*d).clamp(0.0, 1.0))
        .collect();
    drop((core, dilated));
    // Stars, detected once on the luminance and shared by every channel: a noise peak in one
    // channel is not a star (per-channel detection sharpened such peaks into coloured dots).
    let peaks = star_peaks(&crate::asinh::luminance(img), w, h, fmax);
    report.protected_fraction = fraction(&protect, 0.01);
    for (c, ch) in report.channels.iter_mut().enumerate() {
        deconvolve_plane(
            img.plane_mut(c as u32),
            w,
            h,
            ch,
            iterations,
            &protect,
            &peaks,
        );
    }
    Ok(report)
}

/// Compact peaks (stars) of a plane: what an opening (min then max filter over 2 FWHM) removes
/// from the PSF-filtered plane, i.e. peaks above nebulae and gradients, 6 σ above that lower
/// envelope (itself ~2 σ under the mean, so a ~4 σ local peak). 1 on a star, 0 elsewhere.
pub(crate) fn star_peaks(plane: &[f32], w: usize, h: usize, fwhm: f32) -> Vec<f32> {
    let med = robust_stats(plane).median as f32;
    let finite: Vec<f32> = plane
        .iter()
        .map(|v| if v.is_finite() { *v } else { med })
        .collect();
    let smooth = convolve(&finite, w, h, &gaussian_kernel(fwhm / 2.354_82));
    let sig = (robust_stats(&smooth).sigma as f32).max(f32::MIN_POSITIVE);
    let ro = (2.0 * fwhm).ceil() as usize;
    let opened = extremum_filter(&extremum_filter(&smooth, w, h, ro, false), w, h, ro, true);
    smooth
        .par_iter()
        .zip(opened.par_iter())
        .map(|(s, o)| if s - o > 6.0 * sig { 1.0 } else { 0.0 })
        .collect()
}

/// Star areas: `peaks` grown by `radius`, with a soft edge of half a FWHM.
pub(crate) fn soft_grow(peaks: &[f32], w: usize, h: usize, radius: usize, fwhm: f32) -> Vec<f32> {
    let grown = extremum_filter(peaks, w, h, radius, true);
    convolve(&grown, w, h, &gaussian_kernel((0.5 * fwhm).max(0.5)))
        .into_iter()
        .zip(&grown)
        .map(|(s, g)| s.max(*g).clamp(0.0, 1.0))
        .collect()
}

/// One channel: damped RL with a background term, change applied on structures and stars.
fn deconvolve_plane(
    plane: &mut [f32],
    w: usize,
    h: usize,
    rep: &mut ChannelDeconvolution,
    iterations: u32,
    protect: &[f32],
    peaks: &[f32],
) {
    let n = w * h;
    let psf = rep.psf;
    let fwhm = psf.fwhm();
    let sky = robust_stats(plane);
    if sky.sigma.is_nan() || sky.sigma <= 0.0 {
        return;
    }
    let (bg, sigma) = (sky.median as f32, sky.sigma as f32);
    rep.noise_sigma = sky.sigma;
    // Positive pedestal: the sky sits 5 σ above zero, so RL's ratios stay defined.
    let floor = bg - 5.0 * sigma;
    let eps = 1e-3 * sigma;
    let d: Vec<f32> = plane
        .par_iter()
        .map(|l| {
            if l.is_finite() {
                (l - floor).max(eps)
            } else {
                bg - floor
            }
        })
        .collect();
    let (r, kernel) = psf.kernel();
    let conv = Convolver::new(w, h, r, &kernel);
    let dp = conv.pad(&d);
    // PSF-matched (filtered) plane: structure and star detection in its own noise units.
    let smooth = conv.crop(&conv.convolve(&dp));
    let ss = robust_stats(&smooth);
    let (sky_s, sig_s) = (ss.median as f32, (ss.sigma as f32).max(f32::MIN_POSITIVE));
    // Lower envelope (opening: min then max filter over 2 FWHM), the local background where a
    // large star area leaves no free pixel nearby.
    let ro = (2.0 * fwhm).ceil() as usize;
    let opened = extremum_filter(&extremum_filter(&smooth, w, h, ro, false), w, h, ro, true);
    // Star areas grown by one FWHM (their faint wings), excluded from the local background.
    let zone = soft_grow(peaks, w, h, fwhm.ceil() as usize, fwhm);
    // Where RL's change is applied: the PSF's whole support around every star (99.5 % of its
    // flux), so the flux RL gathers from the far wings into the core is taken from those wings.
    let reach = soft_grow(peaks, w, h, r, fwhm);
    // Local background from the pixels outside every star area (masked normalised Gaussian
    // mean); inside large star areas without free pixels nearby, the opening (a lower envelope).
    let free: Vec<f32> = zone.iter().map(|z| 1.0 - z).collect();
    let weighted: Vec<f32> = d.iter().zip(&free).map(|(v, f)| v * f).collect();
    let bk = gaussian_kernel((2.0 * fwhm).max(3.0));
    let (num, den) = (convolve(&weighted, w, h, &bk), convolve(&free, w, h, &bk));
    let local: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| {
            if den[i] > 0.05 {
                num[i] / den[i]
            } else {
                opened[i]
            }
        })
        .collect();
    drop((num, den, weighted, free, opened, zone));

    let bp = conv.pad(
        &local
            .iter()
            .zip(&d)
            .map(|(l, dv)| l.min(*dv))
            .collect::<Vec<f32>>(),
    );
    let u0: Vec<f32> = dp
        .par_iter()
        .zip(bp.par_iter())
        .map(|(dv, b)| (dv - b).max(eps))
        .collect();
    let k_norm = kernel.iter().map(|k| k * k).sum::<f32>().sqrt();
    let inv_t2 = 1.0 / (DAMPING_T * sigma * k_norm).powi(2);
    let mut u = u0.clone();
    for _ in 0..iterations {
        let model: Vec<f32> = conv
            .convolve(&u)
            .into_par_iter()
            .zip(bp.par_iter())
            .map(|(bl, b)| (bl + b).max(eps))
            .collect();
        let resid: Vec<f32> = dp.par_iter().zip(&model).map(|(dv, m)| dv - m).collect();
        let filtered = conv.convolve(&resid);
        let ratio: Vec<f32> = resid
            .par_iter()
            .zip(model.par_iter().zip(filtered.par_iter()))
            .map(|(r, (m, fr))| {
                let x = fr * fr * inv_t2;
                let damp = if x < 1.0 {
                    x.powi(DAMPING_N - 1) * (DAMPING_N as f32 - (DAMPING_N - 1) as f32 * x)
                } else {
                    1.0
                };
                1.0 + damp * r / m
            })
            .collect();
        let corr = conv.convolve(&ratio);
        u.par_iter_mut()
            .zip(corr.par_iter())
            .for_each(|(uv, c)| *uv = (*uv * c).max(eps));
    }
    let change: Vec<f32> = conv
        .crop(&u)
        .into_iter()
        .zip(conv.crop(&u0))
        .map(|(a, b)| a - b)
        .collect();
    drop((u, u0, bp, dp));

    let (lo, hi) = (sky_s + 4.0 * sig_s, sky_s + 12.0 * sig_s);
    let results: Vec<(bool, bool)> = plane
        .par_iter_mut()
        .enumerate()
        .map(|(i, v)| {
            if !v.is_finite() {
                return (false, false);
            }
            let m = smoothstep((smooth[i] - lo) / (hi - lo)).max(reach[i]) * (1.0 - protect[i]);
            if m <= 0.0 {
                return (false, false);
            }
            // RL's change at (1 − WING_KEEP): a blend of two flux-conserving images, so flux is
            // kept while a wing RL emptied keeps WING_KEEP of its excess over the background.
            let new = d[i] + m * (1.0 - WING_KEEP) * change[i];
            // Anti-ringing floor: never under the local background (nor under the pixel's own
            // value when that is already lower).
            let low = d[i].min(local[i]);
            let out = new.max(low).clamp(MIN_RATIO * d[i], MAX_RATIO * d[i]);
            if out == d[i] {
                return (false, false);
            }
            *v = floor + out;
            (true, new < low)
        })
        .collect();
    let changed = results.iter().filter(|r| r.0).count();
    rep.changed_fraction = changed as f64 / n as f64;
    rep.floored_fraction = results.iter().filter(|r| r.1).count() as f64 / changed.max(1) as f64;
}

#[cfg(test)]
#[path = "deconvolve_tests.rs"]
mod tests;
