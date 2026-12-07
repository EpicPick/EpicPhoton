//! Dual-band sessions in the application (ADR-013): the settings automatic develop applies
//! when the filter is dual-band, and small renderings of the four pictures (HOO, Hα, OIII, as
//! stacked) for the Studio's strip under the image.

use photon_core::{ImageF32, ImageGeometry, PhotonError, Result};
use photon_processing::develop::{Crop, DevelopParams};
use photon_processing::narrowband::DualBand;
use rayon::prelude::*;
use std::sync::Arc;

/// Turns automatic develop settings into those of a dual-band session: HOO, the Hα leak
/// measured on the nebula, no Gaia (broadband) calibration.
pub fn apply(p: &mut DevelopParams) {
    p.dual_band = DualBand::Hoo;
    p.dual_band_measure_leak = true;
    p.sky = None;
}

/// The four pictures of a dual-band session, in the order the Studio shows them.
pub const MODES: [DualBand; 4] = [DualBand::Hoo, DualBand::Ha, DualBand::Oiii, DualBand::Off];

/// A small rendering of one picture.
#[derive(Clone, Debug)]
pub struct BandThumb {
    pub mode: DualBand,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// `img` reduced by `step` in each direction (block means of the finite samples; NaN when a
/// block has none).
fn reduce(img: &ImageF32, step: usize) -> Result<ImageF32> {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let (sw, sh) = (w.div_ceil(step), h.div_ceil(step));
    let geometry = ImageGeometry::new(sw as u64, sh as u64, g.channels)?;
    let mut data = vec![f32::NAN; sw * sh * g.channels as usize];
    for c in 0..g.channels as usize {
        let src = img.plane(c as u32);
        data[c * sw * sh..(c + 1) * sw * sh]
            .par_chunks_mut(sw)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, out) in row.iter_mut().enumerate() {
                    let (mut sum, mut n) = (0.0f64, 0u32);
                    for yy in y * step..((y + 1) * step).min(h) {
                        for xx in x * step..((x + 1) * step).min(w) {
                            let v = src[yy * w + xx];
                            if v.is_finite() {
                                sum += f64::from(v);
                                n += 1;
                            }
                        }
                    }
                    if n > 0 {
                        *out = (sum / f64::from(n)) as f32;
                    }
                }
            });
    }
    Ok(ImageF32 { geometry, data })
}

/// Small renderings of the four pictures of `img` with the settings `p`, longest side about
/// `side`. The leak is fixed to `leak` (the one the full rendering measured: the reduced image
/// has too few blocks to measure it); steps that depend on the scale (deconvolution, star
/// reduction, detail) are left out, and colours are balanced on the stars of each picture as
/// the full rendering does. The source is reduced first, so the develop caches of the full
/// preview are not touched.
pub fn thumbnails(
    img: &ImageF32,
    p: &DevelopParams,
    leak: f32,
    side: u32,
) -> Result<Vec<BandThumb>> {
    if img.geometry.channels != 3 {
        return Err(PhotonError::InvalidParameter(
            "dual-band pictures need the RGB stack of a colour camera".into(),
        ));
    }
    let long = img.geometry.width.max(img.geometry.height);
    let step = long.div_ceil(u64::from(side.max(16))).max(1) as usize;
    let small = reduce(img, step)?;
    let g = small.geometry;
    let crop = p.crop.map(|c| {
        let s = step as u64;
        let (x, y) = ((c.x / s).min(g.width - 1), (c.y / s).min(g.height - 1));
        Crop {
            x,
            y,
            width: (c.width / s).clamp(1, g.width - x),
            height: (c.height / s).clamp(1, g.height - y),
        }
    });
    MODES
        .par_iter()
        .map(|&mode| {
            let mut q = DevelopParams {
                crop,
                dual_band: mode,
                dual_band_leak: leak,
                dual_band_measure_leak: false,
                deconvolution: 0,
                psf: Vec::new(),
                star_reduction: 0.0,
                detail: 0.0,
                adaptive_noise: false,
                align_channels: false,
                sky: None,
                color_matrix: if mode == DualBand::Off {
                    p.color_matrix
                } else {
                    None
                },
                ..p.clone()
            };
            let colour = mode.channels().unwrap_or(3) == 3;
            if q.color_calibration && colour {
                let probe = DevelopParams {
                    white_balance: [1.0; 3],
                    scnr: 0.0,
                    noise_reduction: 0.0,
                    ..q.clone()
                };
                let (lin, _) = photon_processing::develop::develop_linear_pre(&small, &probe)?;
                if let Some((k, _)) = crate::develop::star_white_balance(&lin) {
                    for (wb, kc) in q.white_balance.iter_mut().zip(k) {
                        *wb *= kc as f32;
                    }
                }
            }
            q.color_calibration = false;
            let (lin, _) = photon_processing::develop::develop_linear(&small, &q)?;
            let mode_s = crate::develop::resolve_stretch(&lin, q.stretch)?;
            let (mut r, _) =
                photon_processing::develop::render(&lin, mode_s, q.saturation, 0.0, None)?;
            photon_processing::curves::apply(
                &mut r.samples,
                r.channels as usize,
                r.alpha,
                &q.curves,
            )?;
            let (width, height, rgba) = crate::develop::downsample_rgba(&r, 1);
            Ok(BandThumb {
                mode,
                width,
                height,
                rgba: Arc::new(rgba),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "dual_band_tests.rs"]
mod tests;
