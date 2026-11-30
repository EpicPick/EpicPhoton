//! Star mask and star reduction (roadmap P4-4).
//!
//! The mask is drawn from measured stars (position, peak, flux, FWHM; the caller detects them):
//! each star is a disc out to where its Gaussian profile falls to 2 σ of the sky, plus a soft
//! 1.5 px edge, so faint stars get small discs and bright, saturated ones large ones. A
//! saturated star's peak is clipped, so its true peak is taken from its flux
//! (`flux / 2πs²`, `s = FWHM / 2.355`).
//!
//! Star reduction is a grey-scale erosion (minimum filter) applied inside the mask only, never
//! below the local background (a Gaussian mean of the star-free pixels around): each
//! pass shrinks every star by one pixel and dims its halo, while nebulae, smooth at that
//! scale, are left almost untouched and everything outside the mask is untouched. A minimum
//! filter commutes with any increasing tone curve, so doing it on linear data gives the same
//! picture as on the stretched one. Missing (NaN) samples stay missing.

use crate::deconvolve::{convolve, extremum_filter, gaussian_kernel};
use photon_core::{ImageF32, PhotonError, Result};
use rayon::prelude::*;

/// A measured star, in pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StarDisc {
    pub x: f64,
    pub y: f64,
    /// Peak above the sky (data units).
    pub peak: f64,
    pub flux: f64,
    pub fwhm: f64,
}

/// Radius (px) where a star's profile falls to `2 · sky_sigma`, at least 1.5 px.
pub fn star_radius(s: &StarDisc, sky_sigma: f64) -> f64 {
    let sigma = (s.fwhm / 2.354_82).max(0.5);
    let peak = s.peak.max(s.flux / (std::f64::consts::TAU * sigma * sigma));
    let floor = (2.0 * sky_sigma).max(f64::MIN_POSITIVE);
    let r = if peak > floor {
        sigma * (2.0 * (peak / floor).ln()).sqrt()
    } else {
        0.0
    };
    (r + 1.0).clamp(1.5, 8.0 * s.fwhm.max(1.0))
}

/// Mask in [0, 1] of a `w × h` image: 1 on every star disc, a 1.5 px soft edge around it.
pub fn star_mask(w: usize, h: usize, stars: &[StarDisc], sky_sigma: f64) -> Vec<f32> {
    draw_discs(w, h, stars, |s| star_radius(s, sky_sigma))
}

/// Radius (px) where the star's measured azimuthal profile on `lum` ends: where it first falls
/// to `0.5 · sky_sigma` above its local background (the median of the 4 px band at the outer
/// radius, 8 FWHM, at most 48 px), or where it stops decreasing (less than `0.1 · sky_sigma`
/// over the next 2 px: a nebula or a gradient under the star, flat at that scale, whose level
/// the outer band does not reach). Real profiles have wings a Gaussian of the same FWHM does
/// not: a deconvolved star (narrow core, kept wing) or a scattering halo. An annulus mean is
/// far less noisy than a pixel, hence the low thresholds.
pub fn measured_radius(lum: &[f32], w: usize, h: usize, s: &StarDisc, sky_sigma: f64) -> f64 {
    let rmax = (8.0 * s.fwhm.max(1.0)).min(48.0).ceil() as i64;
    let (cx, cy) = (s.x.round() as i64, s.y.round() as i64);
    let n = rmax as usize + 1;
    let (mut sum, mut cnt) = (vec![0f64; n], vec![0usize; n]);
    let mut band = Vec::new();
    for y in (cy - rmax).max(0)..=(cy + rmax).min(h as i64 - 1) {
        for x in (cx - rmax).max(0)..=(cx + rmax).min(w as i64 - 1) {
            let v = lum[y as usize * w + x as usize];
            let d = ((x as f64 - s.x).powi(2) + (y as f64 - s.y).powi(2)).sqrt();
            if !v.is_finite() || d > rmax as f64 {
                continue;
            }
            let k = d as usize;
            sum[k] += f64::from(v);
            cnt[k] += 1;
            if d >= (rmax - 4) as f64 {
                band.push(v);
            }
        }
    }
    if band.is_empty() {
        return 0.0;
    }
    let bg = crate::stats::median_in_place(&mut band);
    let mean = |k: usize| sum[k] / cnt[k].max(1) as f64;
    for k in 1..n {
        if cnt[k] == 0 {
            continue;
        }
        let low = mean(k) - bg <= 0.5 * sky_sigma;
        let flat = k + 2 < n && cnt[k + 2] > 0 && mean(k) - mean(k + 2) <= 0.1 * sky_sigma;
        if low || flat {
            return k as f64 + 0.5;
        }
    }
    rmax as f64
}

/// [`star_mask`] with each disc out to the larger of the model radius ([`star_radius`]) and
/// the measured one ([`measured_radius`] on `lum`), the latter at most 3 model radii (a
/// neighbour or a nebula edge must not grow a disc over a whole region).
pub fn star_mask_measured(
    lum: &[f32],
    w: usize,
    h: usize,
    stars: &[StarDisc],
    sky_sigma: f64,
) -> Vec<f32> {
    draw_discs(w, h, stars, |s| {
        let model = star_radius(s, sky_sigma);
        model.max(measured_radius(lum, w, h, s, sky_sigma).min(3.0 * model))
    })
}

fn draw_discs(
    w: usize,
    h: usize,
    stars: &[StarDisc],
    radius: impl Fn(&StarDisc) -> f64,
) -> Vec<f32> {
    let mut m = vec![0f32; w * h];
    for s in stars {
        let r = radius(s);
        let edge = r + 1.5;
        let (x0, x1) = (
            (s.x - edge).floor().max(0.0) as usize,
            ((s.x + edge).ceil() as usize).min(w.saturating_sub(1)),
        );
        let (y0, y1) = (
            (s.y - edge).floor().max(0.0) as usize,
            ((s.y + edge).ceil() as usize).min(h.saturating_sub(1)),
        );
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f64 - s.x).powi(2) + (y as f64 - s.y).powi(2)).sqrt();
                let v = ((edge - d) / 1.5).clamp(0.0, 1.0) as f32;
                let cell = &mut m[y * w + x];
                *cell = cell.max(v);
            }
        }
    }
    m
}

/// Gaussian σ (px) of the local background estimate under a reduced star.
const BACKGROUND_SIGMA: f32 = 3.0;

/// Reduces stars in place: `passes` erosions (1 px each), blended in by `mask · amount`.
/// `amount` in [0, 1], `passes` in 1..=4.
pub fn reduce_stars(img: &mut ImageF32, mask: &[f32], amount: f32, passes: usize) -> Result<()> {
    if !(0.0..=1.0).contains(&amount) || !(1..=4).contains(&passes) {
        return Err(PhotonError::InvalidParameter(
            "star reduction: amount in [0, 1], 1 to 4 passes".into(),
        ));
    }
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    if mask.len() != w * h {
        return Err(PhotonError::InvalidParameter(
            "star mask size differs from the image".into(),
        ));
    }
    if amount == 0.0 {
        return Ok(());
    }
    // Soften the mask once more so the eroded and original pixels meet without a seam.
    let soft = convolve(mask, w, h, &gaussian_kernel(0.8));
    // Weight of the star-free pixels for the local background (masked normalised convolution).
    let free: Vec<f32> = mask.iter().map(|m| (1.0 - m).clamp(0.0, 1.0)).collect();
    let bg_kernel = gaussian_kernel(BACKGROUND_SIGMA);
    for c in 0..g.channels {
        let plane = img.plane(c);
        // NaN never wins a minimum (f32::min returns the other operand), so gaps do not grow.
        let mut eroded = plane.to_vec();
        for _ in 0..passes {
            eroded = extremum_filter(&eroded, w, h, 1, false);
        }
        // Local background around each star from the pixels outside every disc: the erosion
        // never goes below it, so a removed star leaves the surrounding sky or nebula, not the
        // darkest noise sample of its neighbourhood (a dark hole).
        let (wv, ww): (Vec<f32>, Vec<f32>) = plane
            .iter()
            .zip(&free)
            .map(|(v, f)| {
                if v.is_finite() {
                    (v * f, *f)
                } else {
                    (0.0, 0.0)
                }
            })
            .unzip();
        let (num, den) = (
            convolve(&wv, w, h, &bg_kernel),
            convolve(&ww, w, h, &bg_kernel),
        );
        img.plane_mut(c)
            .par_iter_mut()
            .enumerate()
            .for_each(|(i, v)| {
                let (e, m) = (eroded[i], soft[i]);
                if !(v.is_finite() && e.is_finite() && m > 0.0) {
                    return;
                }
                let floor = if den[i] > 0.05 { num[i] / den[i] } else { e };
                let k = (m * amount).min(1.0);
                *v += k * (e.max(floor).min(*v) - *v);
            });
    }
    Ok(())
}

/// Compact peaks (stars) of a plane, found without a detector at two sizes (FWHM-like scales
/// of 3 and 5 px: opening radii 6 and 10 px; a 16 px opening took the core of a galaxy for a
/// star and left the straight edges of its square window in the mask), grown by 4 px with a soft edge so their faint
/// wings are inside: in [0, 1], 1 on a star.
pub(crate) fn star_area(plane: &[f32], w: usize, h: usize) -> Vec<f32> {
    use crate::deconvolve::{soft_grow, star_peaks};
    let small = star_peaks(plane, w, h, 3.0);
    let large = star_peaks(plane, w, h, 5.0);
    let peaks: Vec<f32> = small.iter().zip(&large).map(|(a, b)| a.max(*b)).collect();
    soft_grow(&peaks, w, h, 4, 3.0)
}

/// `plane` with its stars (`area`, from [`star_area`]) replaced by the local background: the
/// Gaussian mean (σ 6 px, then 24 px where a large star leaves no free pixel nearby) of the
/// pixels outside every star, blended by the soft mask. Missing samples stay missing.
pub(crate) fn without_stars(plane: &[f32], w: usize, h: usize, area: &[f32]) -> Vec<f32> {
    let free: Vec<f32> = plane
        .iter()
        .zip(area)
        .map(|(v, a)| if v.is_finite() { 1.0 - a } else { 0.0 })
        .collect();
    let weighted: Vec<f32> = plane
        .iter()
        .zip(&free)
        .map(|(v, f)| if v.is_finite() { v * f } else { 0.0 })
        .collect();
    let near = (
        convolve(&weighted, w, h, &gaussian_kernel(6.0)),
        convolve(&free, w, h, &gaussian_kernel(6.0)),
    );
    let far = (
        convolve(&weighted, w, h, &gaussian_kernel(24.0)),
        convolve(&free, w, h, &gaussian_kernel(24.0)),
    );
    (0..plane.len())
        .into_par_iter()
        .map(|i| {
            let v = plane[i];
            if !v.is_finite() || area[i] <= 0.0 {
                return v;
            }
            let local = if near.1[i] > 0.05 {
                near.0[i] / near.1[i]
            } else if far.1[i] > 1e-3 {
                far.0[i] / far.1[i]
            } else {
                v
            };
            v + area[i] * (local.min(v) - v)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;

    fn field(stars: &[(f64, f64, f64)], sigma: f64) -> ImageF32 {
        let (w, h) = (96usize, 96usize);
        let mut data = vec![100.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                // A smooth "nebula" gradient across the field.
                data[y * w + x] += 0.2 * x as f32;
                for &(sx, sy, peak) in stars {
                    let r2 = (x as f64 - sx).powi(2) + (y as f64 - sy).powi(2);
                    data[y * w + x] += (peak * (-r2 / (2.0 * sigma * sigma)).exp()) as f32;
                }
            }
        }
        ImageF32 {
            geometry: ImageGeometry::new(w as u64, h as u64, 1).unwrap(),
            data,
        }
    }

    #[test]
    fn bright_stars_get_larger_discs() {
        let faint = StarDisc {
            x: 0.0,
            y: 0.0,
            peak: 20.0,
            flux: 0.0,
            fwhm: 3.0,
        };
        let bright = StarDisc {
            peak: 20_000.0,
            ..faint
        };
        assert!(star_radius(&bright, 2.0) > star_radius(&faint, 2.0) + 2.0);
        // A clipped peak: the flux gives the true size.
        let clipped = StarDisc {
            peak: 1000.0,
            flux: 1.0e6,
            ..faint
        };
        assert!(
            star_radius(&clipped, 2.0)
                > star_radius(
                    &StarDisc {
                        flux: 0.0,
                        ..clipped
                    },
                    2.0
                )
        );
    }

    #[test]
    fn stars_shrink_and_the_background_is_untouched() {
        let stars = [(30.0, 30.0, 2000.0), (64.0, 60.0, 500.0)];
        let src = field(&stars, 1.6);
        let discs: Vec<StarDisc> = stars
            .iter()
            .map(|&(x, y, p)| StarDisc {
                x,
                y,
                peak: p,
                flux: 0.0,
                fwhm: 1.6 * 2.354_82,
            })
            .collect();
        let mask = star_mask(96, 96, &discs, 1.0);
        let mut out = src.clone();
        reduce_stars(&mut out, &mask, 1.0, 2).unwrap();
        // Flux above the local background inside a 7 px radius drops.
        let flux = |img: &ImageF32, sx: f64, sy: f64| -> f64 {
            let mut f = 0.0;
            for y in 0..96 {
                for x in 0..96 {
                    let d = ((x as f64 - sx).powi(2) + (y as f64 - sy).powi(2)).sqrt();
                    if d <= 7.0 {
                        f += f64::from(img.data[y * 96 + x]) - (100.0 + 0.2 * x as f64);
                    }
                }
            }
            f
        };
        for &(x, y, _) in &stars {
            assert!(
                flux(&out, x, y) < 0.6 * flux(&src, x, y),
                "star at ({x}, {y}) not reduced"
            );
        }
        // Far from the stars: bit-identical; never brighter anywhere.
        for i in 0..96 {
            assert_eq!(out.data[90 * 96 + i], src.data[90 * 96 + i]);
        }
        assert!(out.data.iter().zip(&src.data).all(|(o, s)| o <= s));
        assert!(reduce_stars(&mut out, &mask, 1.5, 2).is_err());
    }

    #[test]
    fn measured_radius_stops_at_a_nebula_under_the_star() {
        // A star (σ 1.5 px, peak 400) at the centre of a small, flat nebula (+40 within 20 px):
        // the 8-FWHM band lies outside the nebula, so the profile never falls to it; the radius
        // must stop where the profile flattens, at the star's edge, not at the band.
        let (w, h) = (128usize, 128usize);
        let mut lum = vec![100f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let r2 = (x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2);
                let neb = if r2 < 400.0 { 40.0 } else { 0.0 };
                lum[y * w + x] += neb + 400.0 * (-r2 / 4.5).exp();
            }
        }
        let s = StarDisc {
            x: 64.0,
            y: 64.0,
            peak: 400.0,
            flux: 400.0 * std::f64::consts::TAU * 2.25,
            fwhm: 3.53,
        };
        let r = measured_radius(&lum, w, h, &s, 1.0);
        assert!((4.0..=9.0).contains(&r), "radius {r}");
        // And on an empty sky it follows the profile down to 0.5 σ (≈ 5.4 px here).
        let mut sky = vec![100f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let r2 = (x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2);
                sky[y * w + x] += 400.0 * (-r2 / 4.5).exp();
            }
        }
        let r = measured_radius(&sky, w, h, &s, 1.0);
        assert!((5.0..=7.0).contains(&r), "radius {r}");
    }
}
