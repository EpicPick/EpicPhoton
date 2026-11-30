//! Masked noise reduction on linear RGB or mono data.
//!
//! Multiscale (à-trous wavelet) noise reduction, as in PixInsight's MultiscaleLinearTransform:
//! the luminance and, for colour images, the chrominance planes (`x − L`) are decomposed into
//! four detail layers (scales 1, 2, 4, 8 px) whose coefficients are soft-thresholded at a
//! multiple of each layer's own measured noise. Noise, which is weak at every scale, vanishes;
//! stars and structures, which are strong, keep their shape. Also banding removal and a
//! NaN-aware Gaussian. Missing (NaN) samples stay missing.

use crate::stats::robust_stats;
use photon_core::{ImageF32, PhotonError, Result};
use rayon::prelude::*;

fn kernel(sigma: f32) -> Vec<f32> {
    let r = (3.0 * sigma).ceil() as i64;
    let k: Vec<f32> = (-r..=r)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let s: f32 = k.iter().sum();
    k.into_iter().map(|v| v / s).collect()
}

/// Separable Gaussian of one plane, ignoring NaN samples (renormalised weights).
pub fn gaussian(plane: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let k = kernel(sigma);
    let r = (k.len() / 2) as i64;
    let pass = |src: &[f32], horizontal: bool| -> Vec<f32> {
        let mut out = vec![f32::NAN; src.len()];
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, o) in row.iter_mut().enumerate() {
                let (mut acc, mut ws) = (0f32, 0f32);
                for (j, kv) in k.iter().enumerate() {
                    let d = j as i64 - r;
                    let (sx, sy) = if horizontal {
                        (x as i64 + d, y as i64)
                    } else {
                        (x as i64, y as i64 + d)
                    };
                    if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                        continue;
                    }
                    let v = src[sy as usize * w + sx as usize];
                    if v.is_finite() {
                        acc += kv * v;
                        ws += kv;
                    }
                }
                if ws > 0.0 && src[y * w + x].is_finite() {
                    *o = acc / ws;
                }
            }
        });
        out
    };
    pass(&pass(plane, true), false)
}

/// One à-trous smoothing step: separable B3-spline `[1, 4, 6, 4, 1] / 16` with holes of `step`
/// px, mirrored at the borders.
pub(crate) fn atrous_smooth(src: &[f32], w: usize, h: usize, step: usize) -> Vec<f32> {
    const K: [f32; 5] = [1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0];
    let mirror = |i: i64, n: usize| -> usize {
        let n = n as i64;
        let mut i = i;
        if i < 0 {
            i = -i;
        }
        if i >= n {
            i = 2 * (n - 1) - i;
        }
        i.clamp(0, n - 1) as usize
    };
    let mut tmp = vec![0f32; src.len()];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = K
                .iter()
                .enumerate()
                .map(|(k, kv)| kv * src[y * w + mirror(x as i64 + (k as i64 - 2) * step as i64, w)])
                .sum();
        }
    });
    let mut out = vec![0f32; src.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = K
                .iter()
                .enumerate()
                .map(|(k, kv)| kv * tmp[mirror(y as i64 + (k as i64 - 2) * step as i64, h) * w + x])
                .sum();
        }
    });
    out
}

/// Thresholds of the wavelet layers, in noise σ of each layer, at strength 1. The finest layer
/// carries star profiles and fine detail as well as noise: it is thresholded the most gently
/// relative to its noise so stars keep their sharpness.
const LAYER_K: [f32; 4] = [2.2, 1.8, 1.3, 0.9];

/// Gains of the detail layers (scales 1, 2, 4, 8, 16 px) at amount 1: fine and mid scales are
/// raised (sharpness, nebula texture); the 16 px layer is left alone, as raising it dims the
/// faint glow around nebulae.
const DETAIL_GAIN: [f32; 5] = [0.3, 0.9, 0.8, 0.35, 0.0];

/// Deringing floor of [`enhance_detail`]: the smallest fraction of a pixel's signal above the
/// sky that sharpening may leave (no dark rings, no dimmed nebula cores).
const MIN_RATIO: f64 = 0.75;

/// Multiscale detail and local-contrast enhancement of the luminance (MLT sharpening).
///
/// Works on the compressed luminance `T = asinh((L − sky) / s)` with `s = 3 σ_sky`, where a
/// bright star and faint nebulosity have comparable amplitudes. Each à-trous detail layer `j`
/// is raised by `amount · DETAIL_GAIN[j]` where the signal is a structure (mask rising from
/// sky + 5 σ to sky + 25 σ), never on the sky. **Stars** (`stars`, a mask in [0, 1], normally
/// the measured stars' discs; `None` finds compact peaks itself) are kept out of it: off the
/// stars the layers come from the luminance with its stars replaced by the local background,
/// because a compact star's ring of negative layers dug a moat into the nebula around it
/// (more so around sharp, deconvolved stars); on the stars only the positive part of their
/// own layers is applied (cores brightened, nothing darkened). Deringing: a pixel keeps at
/// least 75 % of its signal above the sky. Each channel's signal above its own sky is scaled
/// by the luminance ratio, so hues are kept.
pub fn enhance_detail(img: &mut ImageF32, amount: f32, stars: Option<&[f32]>) -> Result<()> {
    if !(0.0..=2.0).contains(&amount) {
        return Err(PhotonError::InvalidParameter(
            "detail enhancement must be in [0, 2]".into(),
        ));
    }
    if amount == 0.0 {
        return Ok(());
    }
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let sky = robust_stats(&lum);
    if sky.sigma.is_nan() || sky.sigma <= 0.0 {
        return Ok(());
    }
    let (bg, s) = (sky.median, 3.0 * sky.sigma);
    let compress = |l: &f32| -> f32 {
        if l.is_finite() {
            ((f64::from(*l) - bg) / s).asinh() as f32
        } else {
            0.0
        }
    };
    let tr: Vec<f32> = lum.par_iter().map(compress).collect();
    let (lo, hi) = (bg + 5.0 * sky.sigma, bg + 25.0 * sky.sigma);
    // The layers are measured on the luminance without its stars (replaced by the local
    // background): a compact star has strongly negative fine layers on a ring around it, and
    // raising them dug a dark moat into the nebula there (more so around sharp, deconvolved
    // stars). On the stars themselves only the positive part of the full luminance's layers is
    // kept: their cores are brightened, nothing around them is darkened.
    let area = match stars {
        Some(m) if m.len() == lum.len() => m.to_vec(),
        _ => crate::starmask::star_area(&lum, w, h),
    };
    let free = crate::starmask::without_stars(&lum, w, h, &area);
    let layers = |start: Vec<f32>| -> Vec<f32> {
        let mut c = start;
        let mut boost = vec![0f32; c.len()];
        for (j, gain) in DETAIL_GAIN.iter().enumerate() {
            let next = atrous_smooth(&c, w, h, 1 << j);
            let k = amount * gain;
            boost
                .par_iter_mut()
                .zip(c.par_iter().zip(next.par_iter()))
                .for_each(|(b, (a, n))| *b += k * (a - n));
            c = next;
        }
        boost
    };
    let boost = layers(free.par_iter().map(compress).collect());
    let star_boost = layers(tr.clone());
    let smoothstep = |l: f64| {
        let m = ((l - lo) / (hi - lo)).clamp(0.0, 1.0);
        m * m * (3.0 - 2.0 * m)
    };
    let delta: Vec<f32> = (0..lum.len())
        .into_par_iter()
        .map(|i| {
            if !lum[i].is_finite() {
                return 0.0;
            }
            // Structures of the star-free luminance off the stars; on the stars, their own
            // positive layers only.
            let a = f64::from(area[i]);
            let b = smoothstep(f64::from(free[i])) * (1.0 - a) * f64::from(boost[i])
                + smoothstep(f64::from(lum[i])) * a * f64::from(star_boost[i].max(0.0));
            let t0 = f64::from(tr[i]);
            let t1 = t0 + b;
            // Ratio of the signal above the sky, applied to every channel (hue kept).
            // Deringing: a pixel keeps at least 75 % of its signal above the sky.
            if t0 > 0.0 {
                (t1.sinh() / t0.sinh()).max(MIN_RATIO) as f32
            } else {
                1.0
            }
        })
        .collect();
    let backgrounds: Vec<f32> = (0..g.channels)
        .map(|ch| robust_stats(img.plane(ch)).median as f32)
        .collect();
    for (ch, b) in backgrounds.iter().enumerate() {
        img.plane_mut(ch as u32)
            .par_iter_mut()
            .zip(delta.par_iter())
            .for_each(|(v, r)| {
                if v.is_finite() && *v > *b {
                    *v = b + (*v - b) * r;
                }
            });
    }
    Ok(())
}
/// À-trous wavelet noise reduction of one plane (4 layers, scales 1–8 px). Each detail layer
/// is soft-thresholded at `strength · k_j · σ_j`, σ_j being that layer's own noise
/// (1.4826 · MAD, exact): small coefficients (noise) shrink, large ones (stars, structures)
/// keep their amplitude minus the threshold. Missing samples stay missing.
pub fn wavelet_denoise(plane: &[f32], w: usize, h: usize, strength: f32) -> Vec<f32> {
    // Missing samples are filled with the median for the transform (an exact median of the
    // whole plane costs ~0.1 s on 10 Mpx: skipped when nothing is missing).
    let fill = if plane.par_iter().all(|v| v.is_finite()) {
        0.0
    } else {
        robust_stats(plane).median as f32
    };
    let mut c: Vec<f32> = plane
        .par_iter()
        .map(|v| if v.is_finite() { *v } else { fill })
        .collect();
    let mut acc = vec![0f32; c.len()];
    for (j, k) in LAYER_K.iter().enumerate() {
        let next = atrous_smooth(&c, w, h, 1 << j);
        let mut layer: Vec<f32> = c.par_iter().zip(&next).map(|(a, b)| a - b).collect();
        let sigma = robust_stats(&layer).sigma as f32;
        let t = strength * k * sigma;
        layer.par_iter_mut().for_each(|d| {
            let m = d.abs() - t;
            *d = if m > 0.0 { m.copysign(*d) } else { 0.0 };
        });
        acc.par_iter_mut()
            .zip(layer.par_iter())
            .for_each(|(a, d)| *a += d);
        c = next;
    }
    c.par_iter()
        .zip(&acc)
        .zip(plane)
        .map(|((r, d), orig)| if orig.is_finite() { r + d } else { f32::NAN })
        .collect()
}

/// Noise reduction of `strength` in [0, 1]: wavelet thresholding of the luminance, applied to
/// every channel as the same additive change (colours kept), and, for colour images, of each
/// chrominance plane (`x − L`) at 1.5× the strength (colour noise is the most visible) on the
/// sky and faint signal only: stars and bright structures keep their colour.
pub fn reduce_noise(img: &mut ImageF32, strength: f32) -> Result<()> {
    if !(0.0..=1.0).contains(&strength) {
        return Err(PhotonError::InvalidParameter(
            "noise reduction strength must be in [0, 1]".into(),
        ));
    }
    if strength == 0.0 {
        return Ok(());
    }
    fill_cold_pixels(img);
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let c = g.channels as usize;
    let lum = crate::asinh::luminance(img);
    // Stars and bright structures keep their own colour: chrominance noise reduction fades out
    // from 3 to 10 σ above the sky of the lightly smoothed luminance (σ of that same plane).
    // Without this, faint stars, a few pixels wide, lose their colour to the coarse layers.
    // The luminance and the chrominance planes are independent: denoised concurrently (each
    // layer's exact noise median is a sequential pass; the results are the same).
    let src: &ImageF32 = img;
    let (clean, chromas) = rayon::join(
        || wavelet_denoise(&lum, w, h, strength),
        || {
            let keep: Option<Vec<f32>> = (c == 3).then(|| colour_keep(&lum, w, h));
            (0..c)
                .into_par_iter()
                .map(|ch| {
                    keep.as_ref().map(|keep| {
                        let diff: Vec<f32> = src
                            .plane(ch as u32)
                            .par_iter()
                            .zip(&lum)
                            .map(|(v, l)| v - l)
                            .collect();
                        let den = wavelet_denoise(&diff, w, h, (1.5 * strength).min(1.5));
                        den.par_iter()
                            .zip(&diff)
                            .zip(keep)
                            .map(|((d, o), k)| if d.is_finite() { d + k * (o - d) } else { *d })
                            .collect::<Vec<f32>>()
                    })
                })
                .collect::<Vec<_>>()
        },
    );
    for (ch, chroma) in chromas.into_iter().enumerate() {
        let plane = img.plane_mut(ch as u32);
        plane.par_iter_mut().enumerate().for_each(|(i, v)| {
            if !v.is_finite() || !clean[i].is_finite() {
                return;
            }
            *v = match &chroma {
                Some(cr) if cr[i].is_finite() => clean[i] + cr[i],
                _ => *v + (clean[i] - lum[i]),
            };
        });
    }
    // Soft thresholding keeps the rare strong negative noise coefficients: after the noise
    // around them is gone they stand out as dark single pixels. Fill those dips against the
    // residual noise (peaks, i.e. stars, are never touched).
    fill_cold_pixels(img);
    Ok(())
}
/// Half-width of the running median that separates banding (narrow) from real large-scale
/// structure (wide): a column's offset is its sky median minus the median of its neighbours.
const BAND_WINDOW: usize = 15;

/// High-pass part of a profile: each value minus the median of its ±`BAND_WINDOW` neighbours
/// (missing values, NaN, are skipped and give 0).
fn narrow_offsets(profile: &[f32]) -> Vec<f32> {
    (0..profile.len())
        .map(|i| {
            if !profile[i].is_finite() {
                return 0.0;
            }
            let lo = i.saturating_sub(BAND_WINDOW);
            let hi = (i + BAND_WINDOW + 1).min(profile.len());
            let mut v: Vec<f32> = profile[lo..hi]
                .iter()
                .copied()
                .filter(|x| x.is_finite())
                .collect();
            profile[i] - crate::stats::median_in_place(&mut v) as f32
        })
        .collect()
}

/// Removes sensor banding: narrow row and column offsets. For every column (then every row)
/// the median of its samples below sky + 20 σ (stars excluded) is
/// compared with the medians of its ±15 neighbours, and only that difference is subtracted.
/// Gradients and nebulae, wider than the window, are never touched.
pub fn remove_banding(img: &mut ImageF32) -> Result<()> {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let sky = robust_stats(&lum);
    if sky.sigma.is_nan() || sky.sigma <= 0.0 {
        return Ok(());
    }
    // Stars only are excluded (20 σ): the high-pass step makes wide structure harmless, and
    // a strict mask would also exclude strongly banded columns.
    let limit = (sky.median + 20.0 * sky.sigma) as f32;
    let is_sky: Vec<bool> = lum.iter().map(|l| l.is_finite() && *l < limit).collect();
    for ch in 0..g.channels {
        let plane = img.plane_mut(ch);
        let cols: Vec<f32> = (0..w)
            .into_par_iter()
            .map(|x| {
                let mut v: Vec<f32> = (0..h)
                    .filter(|&y| is_sky[y * w + x])
                    .map(|y| plane[y * w + x])
                    .collect();
                if v.len() < h / 10 {
                    f32::NAN
                } else {
                    crate::stats::median_in_place(&mut v) as f32
                }
            })
            .collect();
        let co = narrow_offsets(&cols);
        plane.par_chunks_mut(w).for_each(|row| {
            for (v, o) in row.iter_mut().zip(&co) {
                *v -= o;
            }
        });
        let rows: Vec<f32> = plane
            .par_chunks(w)
            .enumerate()
            .map(|(y, row)| {
                let mut v: Vec<f32> = row
                    .iter()
                    .enumerate()
                    .filter(|(x, _)| is_sky[y * w + x])
                    .map(|(_, v)| *v)
                    .collect();
                if v.len() < w / 10 {
                    f32::NAN
                } else {
                    crate::stats::median_in_place(&mut v) as f32
                }
            })
            .collect();
        let ro = narrow_offsets(&rows);
        plane
            .par_chunks_mut(w)
            .zip(ro.par_iter())
            .for_each(|(row, o)| {
                row.iter_mut().for_each(|v| *v -= o);
            });
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;

    #[test]
    fn sky_noise_drops_and_a_star_keeps_its_peak_and_colour() {
        let (w, h) = (96usize, 96usize);
        let mut img =
            ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 3).unwrap()).unwrap();
        let n = w * h;
        let mut s = 7u64;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f32 / (1u64 << 53) as f32 - 0.5
        };
        for i in 0..n {
            for c in 0..3 {
                img.data[c * n + i] = 100.0 + 10.0 * rnd();
            }
        }
        // A red star, FWHM ≈ 4.7 px.
        for (c, a) in [3000.0f32, 1500.0, 1000.0].into_iter().enumerate() {
            for y in 40..57usize {
                for x in 40..57usize {
                    let d2 = ((x as f32 - 48.0).powi(2) + (y as f32 - 48.0).powi(2)) / (2.0 * 4.0);
                    img.data[c * n + y * w + x] += a * (-d2).exp();
                }
            }
        }
        let sky_before = robust_stats(&img.plane(1)[..w * 20]).sigma;
        reduce_noise(&mut img, 0.8).unwrap();
        let sky_after = robust_stats(&img.plane(1)[..w * 20]).sigma;
        assert!(sky_after < 0.6 * sky_before, "{sky_before} → {sky_after}");
        let i = 48 * w + 48;
        let (r, g) = (img.data[i] - 100.0, img.data[n + i] - 100.0);
        assert!(r > g * 1.3, "star stays red: R {r} G {g}");
        assert!(img.data[n + i] > 1000.0, "star peak kept");
    }

    #[test]
    fn column_banding_is_removed_without_touching_stars() {
        let (w, h) = (64usize, 48usize);
        let mut img =
            ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
        for y in 0..h {
            for x in 0..w {
                let band = if x % 7 == 0 { 6.0 } else { 0.0 };
                img.data[y * w + x] = 100.0 + band + ((x * 31 + y * 17) % 5) as f32 * 0.3;
            }
        }
        img.data[20 * w + 21] += 5000.0;
        // A wide, real brightness change (nebula-like) on the right half must survive.
        for y in 0..h {
            for x in 40..w {
                img.data[y * w + x] += 1.5;
            }
        }
        remove_banding(&mut img).unwrap();
        let col0 = |x: usize| (0..h).map(|y| img.data[y * w + x]).sum::<f32>() / h as f32;
        assert!(
            col0(55) - col0(20) > 1.0,
            "wide structure kept: {} vs {}",
            col0(55),
            col0(20)
        );
        let col = |x: usize| (0..h).map(|y| img.data[y * w + x]).sum::<f32>() / h as f32;
        assert!(
            (col(7) - col(8)).abs() < 1.0,
            "band removed: {} vs {}",
            col(7),
            col(8)
        );
        assert!(img.data[20 * w + 21] > 5000.0, "star kept");
    }
}

#[cfg(test)]
mod detail_tests {
    use super::*;
    use photon_core::ImageGeometry;

    #[test]
    fn structures_gain_contrast_and_the_sky_is_untouched() {
        let (w, h) = (96usize, 96usize);
        let mut img =
            ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
        for y in 0..h {
            for x in 0..w {
                let noise = ((x * 7919 + y * 104_729) % 11) as f32 * 0.2;
                // A bright nebula band with fine ripples on the right; sky on the left.
                let neb = if x > 48 {
                    400.0 + 60.0 * ((y as f32) * 0.8).sin()
                } else {
                    0.0
                };
                img.data[y * w + x] = 100.0 + noise + neb;
            }
        }
        let before = img.data.clone();
        enhance_detail(&mut img, 1.0, None).unwrap();
        let ripple = |d: &[f32]| {
            (0..h).map(|y| d[y * w + 72]).fold(f32::MIN, f32::max)
                - (0..h).map(|y| d[y * w + 72]).fold(f32::MAX, f32::min)
        };
        assert!(
            ripple(&img.data) > 1.2 * ripple(&before),
            "nebula texture enhanced"
        );
        let sky_delta = (0..h)
            .map(|y| (img.data[y * w + 10] - before[y * w + 10]).abs())
            .fold(0.0f32, f32::max);
        assert!(sky_delta < 1e-3, "sky untouched: {sky_delta}");
    }

    #[test]
    fn bright_stars_get_no_dark_rings() {
        let (w, h) = (96usize, 96usize);
        let mut img =
            ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
        for y in 0..h {
            for x in 0..w {
                let d2 = ((x as f32 - 48.0).powi(2) + (y as f32 - 48.0).powi(2)) / (2.0 * 4.0);
                // Nebula 300 above the sky everywhere, a 60 000 star in the middle.
                img.data[y * w + x] =
                    100.0 + 300.0 + 60_000.0 * (-d2).exp() + ((x * 7 + y * 13) % 5) as f32 * 0.2;
            }
        }
        let before = img.data.clone();
        enhance_detail(&mut img, 1.2, None).unwrap();
        for (a, b) in img.data.iter().zip(&before) {
            assert!(
                *a >= 100.0 + 0.75 * (b - 100.0) - 1.0,
                "no pixel loses more than a quarter of its signal: {b} → {a}"
            );
        }
    }

    #[test]
    fn a_masked_star_does_not_change_the_detail_around_it() {
        use crate::starmask::{StarDisc, star_mask};
        let (w, h) = (128usize, 128usize);
        // Sky 100 on the left, a rippled nebula on the right, with and without a sharp star
        // (a deconvolved one, FWHM 2.4 px) in the nebula.
        let field = |star: f32| {
            let mut img =
                ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
            for y in 0..h {
                for x in 0..w {
                    let noise = ((x * 7919 + y * 104_729) % 11) as f32 * 0.2;
                    let neb = if x > 84 {
                        60.0 + 15.0 * ((y as f32) * 0.5).sin()
                    } else {
                        0.0
                    };
                    let r2 = (x as f32 - 104.0).powi(2) + (y as f32 - 64.0).powi(2);
                    img.data[y * w + x] = 100.0 + noise + neb + star * (-r2 / 2.0).exp();
                }
            }
            img
        };
        let disc = StarDisc {
            x: 104.0,
            y: 64.0,
            peak: 20000.0,
            flux: 20000.0 * std::f64::consts::TAU,
            fwhm: 2.4,
        };
        let mask = star_mask(w, h, &[disc], 0.6);
        let (mut with, mut without) = (field(20000.0), field(0.0));
        enhance_detail(&mut with, 1.2, Some(&mask)).unwrap();
        enhance_detail(&mut without, 1.2, Some(&mask)).unwrap();
        // Outside the star's disc, the result is the one without the star, within 2 % of the
        // signal above the sky (measured 0.85 %; without the mask the star changes its
        // surroundings by up to 21 %: the moat seen around sharp stars on IC 1805).
        let mut outside = 0;
        for (i, m) in mask.iter().enumerate() {
            if *m == 0.0 {
                outside += 1;
                let (a, b) = (with.data[i], without.data[i]);
                assert!(
                    (a - b).abs() <= 0.02 * (b - 100.0).abs().max(1.0),
                    "pixel {i}: {a} vs {b}"
                );
            }
        }
        assert!(outside > w * h / 2);
        // The star is still brightened, never dimmed.
        let core = 64 * w + 104;
        assert!(with.data[core] >= field(20000.0).data[core]);
    }
}

/// How far (in the plane's noise σ) below the median of its 8 neighbours a pixel must be to be
/// a cold pixel.
const COLD_SIGMA: f64 = 5.0;

/// Replaces isolated dips up to 3 px wide (dead photosites, dark outliers of uncalibrated data
/// or left by noise reduction) by the median of the 16 pixels 2 px around them, in every
/// channel. Only dips are touched: a star or any real structure is a peak or a smooth slope,
/// never a few pixels far below everything around them, and dark nebular lanes are wider.
/// Without this, noise reduction removes the noise around such a pixel and leaves it as a
/// visible black dot. Missing samples stay missing. Returns the number of pixels filled.
pub fn fill_cold_pixels(img: &mut ImageF32) -> usize {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    if w < 5 || h < 5 {
        return 0;
    }
    // The border of the 5 × 5 square: 16 pixels 2 px away.
    let ring: Vec<(usize, usize)> = (0..5usize)
        .flat_map(|dy| (0..5usize).map(move |dx| (dx, dy)))
        .filter(|&(dx, dy)| dx == 0 || dx == 4 || dy == 0 || dy == 4)
        .collect();
    let mut filled = 0usize;
    for c in 0..g.channels {
        let plane = img.plane(c).to_vec();
        let (plane, ring) = (&plane, &ring);
        // Ring median of every pixel; the noise is the spread of `pixel − ring median` (local,
        // so nebulae and gradients do not inflate it).
        let ring_median: Vec<f32> = (0..w * h)
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i % w, i / w);
                if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h || !plane[i].is_finite() {
                    return f32::NAN;
                }
                let mut n: Vec<f32> = ring
                    .iter()
                    .map(|&(dx, dy)| plane[(y + dy - 2) * w + x + dx - 2])
                    .filter(|v| v.is_finite())
                    .collect();
                if n.len() < 12 {
                    return f32::NAN;
                }
                crate::stats::median_in_place(&mut n) as f32
            })
            .collect();
        let resid: Vec<f32> = plane.iter().zip(&ring_median).map(|(v, m)| v - m).collect();
        let sigma = robust_stats(&resid).sigma;
        if sigma.is_nan() || sigma <= 0.0 {
            continue;
        }
        let limit = (COLD_SIGMA * sigma) as f32;
        let fixes: Vec<(usize, f32)> = resid
            .iter()
            .enumerate()
            .filter(|(_, r)| -**r > limit)
            .map(|(i, _)| (i, ring_median[i]))
            .collect();
        filled += fixes.len();
        let p = img.plane_mut(c);
        for (i, m) in fixes {
            p[i] = m;
        }
    }
    filled
}

#[cfg(test)]
mod cold_tests {
    use super::*;
    use photon_core::ImageGeometry;

    #[test]
    fn isolated_dips_are_filled_and_stars_are_kept() {
        let (w, h) = (64usize, 64usize);
        let mut s = 1u64;
        let mut data: Vec<f32> = (0..w * h)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
                100.0 + ((s >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 4.0
            })
            .collect();
        data[20 * w + 20] = 20.0; // a dead pixel
        data[40 * w + 40] = 5000.0; // a one-pixel star (a peak, never touched)
        data[10 * w + 50] = f32::NAN;
        let mut img = ImageF32 {
            geometry: ImageGeometry::new(w as u64, h as u64, 1).unwrap(),
            data,
        };
        let src = img.clone();
        assert_eq!(fill_cold_pixels(&mut img), 1);
        assert!((img.data[20 * w + 20] - 100.0).abs() < 3.0);
        assert_eq!(img.data[40 * w + 40], 5000.0);
        assert!(img.data[10 * w + 50].is_nan());
        let changed = img
            .data
            .iter()
            .zip(&src.data)
            .filter(|(a, b)| a.to_bits() != b.to_bits())
            .count();
        assert_eq!(changed, 1);
    }
}

/// Where colour must be kept, in [0, 1]: 0 on the sky and faint signal, rising from 3 to 10 σ
/// above the sky of the lightly smoothed luminance (σ of that same plane) to 1 on stars and
/// bright structures. Chrominance noise reduction is faded out by it.
pub(crate) fn colour_keep(lum: &[f32], w: usize, h: usize) -> Vec<f32> {
    let smooth = gaussian(lum, w, h, 1.0);
    let s = robust_stats(&smooth);
    let (lo, hi) = (
        (s.median + 3.0 * s.sigma) as f32,
        (s.median + 10.0 * s.sigma) as f32,
    );
    smooth
        .iter()
        .map(|v| {
            let m = if v.is_finite() && hi > lo {
                ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            m * m * (3.0 - 2.0 * m)
        })
        .collect()
}
