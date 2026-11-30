//! PSF measurement for the deconvolution (ADR-008 §Develop): stars detected on the luminance,
//! the isolated, round, unsaturated ones sampled out to 4 FWHM **in each channel** and fitted
//! with a Moffat profile per channel (chromatic blur makes a star wider in blue or red) ([`photon_processing::psf::fit_psf`]).

use photon_core::{ImageF32, PhotonError, Result};
use photon_processing::psf::{PsfFit, StarSamples, fit_psf};

/// Stars used at most (the highest SNR among the eligible ones).
const MAX_STARS: usize = 200;
/// Fewest eligible stars for a measurement.
const MIN_STARS: usize = 10;

/// Measures the PSF of each channel of `img` (mono or RGB) on its stars.
pub fn measure_psfs(img: &ImageF32) -> Result<Vec<PsfFit>> {
    use photon_registration::{DetectOptions, analyze};
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = photon_processing::asinh::luminance(img);
    let (stars, m) = analyze(&lum, w, h, &DetectOptions::default());
    if m.stars < MIN_STARS || !(m.median_fwhm.is_finite() && m.median_fwhm > 0.0) {
        return Err(PhotonError::InvalidParameter(format!(
            "deconvolution needs at least {MIN_STARS} measurable stars to measure the PSF, found {}",
            m.stars
        )));
    }
    let fwhm = (m.median_fwhm as f32).clamp(0.8, 20.0);
    let radius = (4.0 * f64::from(fwhm)).clamp(4.0, 40.0);
    let ri = radius.ceil() as i64;
    // Saturation: a star whose core reaches 90 % of a channel's plateau has lost its profile.
    let plateaus: Vec<f32> = (0..g.channels)
        .map(|c| photon_processing::asinh::saturation_plateau(img.plane(c)))
        .collect();
    // Isolation: no other star brighter than 5 % of this one within the fit radius + 2 FWHM.
    let mut order: Vec<usize> = (0..stars.len()).collect();
    order.sort_by(|&a, &b| stars[b].snr.total_cmp(&stars[a].snr));
    let near = radius + 2.0 * f64::from(fwhm);
    let mut picked: Vec<Vec<(f32, usize)>> = Vec::new();
    'star: for &i in &order {
        if picked.len() >= MAX_STARS {
            break;
        }
        let s = &stars[i];
        if s.eccentricity > 0.5 {
            continue;
        }
        let (cx, cy) = (s.x.round() as i64, s.y.round() as i64);
        if cx < ri || cy < ri || cx + ri >= w as i64 || cy + ri >= h as i64 {
            continue;
        }
        for (j, o) in stars.iter().enumerate() {
            if j != i
                && (o.x - s.x).abs() < near
                && (o.y - s.y).abs() < near
                && o.flux > 0.05 * s.flux
            {
                continue 'star;
            }
        }
        let mut samples = Vec::with_capacity(((2 * ri + 1) * (2 * ri + 1)) as usize);
        for y in cy - ri..=cy + ri {
            for x in cx - ri..=cx + ri {
                let r2 = (x as f64 - s.x).powi(2) + (y as f64 - s.y).powi(2);
                if r2 > radius * radius {
                    continue;
                }
                let k = y as usize * w + x as usize;
                if !lum[k].is_finite() {
                    continue 'star;
                }
                if r2 <= 4.0
                    && plateaus
                        .iter()
                        .enumerate()
                        .any(|(c, p)| p.is_finite() && img.plane(c as u32)[k] >= 0.9 * p)
                {
                    continue 'star;
                }
                samples.push((r2 as f32, k));
            }
        }
        picked.push(samples);
    }
    if picked.len() < MIN_STARS {
        return Err(PhotonError::InvalidParameter(format!(
            "deconvolution needs at least {MIN_STARS} isolated, unsaturated stars to measure the PSF, found {}",
            picked.len()
        )));
    }
    (0..g.channels)
        .map(|c| {
            let plane = img.plane(c);
            let samples: Vec<StarSamples> = picked
                .iter()
                .map(|s| s.iter().map(|&(r2, k)| (r2, plane[k])).collect())
                .collect();
            fit_psf(&samples, fwhm).ok_or_else(|| {
                PhotonError::InvalidParameter(format!(
                    "deconvolution: the PSF fit on the stars of channel {c} did not converge"
                ))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;
    use photon_processing::psf::Psf;

    /// Mono field of Moffat stars on a sky of 100 with σ = 1 noise.
    fn field(psf: &Psf) -> ImageF32 {
        let (w, h) = (400usize, 400usize);
        let mut img =
            ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
        let mut state = 11u64;
        let mut gauss = || {
            let mut u = || {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
            };
            let (a, b) = (u(), u());
            ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
        };
        let mut stars = Vec::new();
        for j in 0..6 {
            for i in 0..6 {
                stars.push((
                    40.0 + 64.0 * i as f64 + 0.3 * j as f64,
                    40.0 + 64.0 * j as f64 + 0.2 * i as f64,
                    300.0 + 150.0 * ((i + j) % 5) as f64,
                ));
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut v = 100.0 + f64::from(gauss());
                for &(sx, sy, a) in &stars {
                    let r2 = (x as f64 - sx).powi(2) + (y as f64 - sy).powi(2);
                    if r2 < 900.0 {
                        v += a * psf.value(r2);
                    }
                }
                img.data[y * w + x] = v as f32;
            }
        }
        img
    }

    #[test]
    fn recovers_moffat_and_gaussian_profiles() {
        let m = Psf::Moffat {
            fwhm: 4.0,
            beta: 2.5,
        };
        let fit = measure_psfs(&field(&m)).unwrap()[0];
        let Psf::Moffat { fwhm, beta } = fit.psf else {
            panic!("expected a Moffat, got {:?}", fit.psf);
        };
        assert!((fwhm - 4.0).abs() < 0.2, "FWHM {fwhm}");
        assert!((beta - 2.5).abs() < 0.4, "β {beta}");
        assert!(fit.residual < fit.gaussian_residual);
        let g = Psf::Gaussian { fwhm: 3.5 };
        let fit = measure_psfs(&field(&g)).unwrap()[0];
        assert!((fit.psf.fwhm() - 3.5).abs() < 0.2, "{:?}", fit.psf);
        if let Psf::Moffat { beta, .. } = fit.psf {
            assert!(beta > 8.0, "a Gaussian field fitted with β {beta}");
        }
    }
}
