//! Dual-band (Hα + OIII) images from a one-shot-colour camera (ADR-013).
//!
//! Behind a dual-band filter (two passbands, around Hα 656.3 nm and OIII 500.7 nm) the Bayer
//! filters of a colour sensor separate the two lines: the red sites see Hα (the green and blue
//! filters pass little at 656 nm), the green and blue sites see OIII (the red filter passes
//! almost nothing at 500 nm). From a stacked, demosaiced RGB image:
//!
//! - `Hα = R`
//! - `OIII = (2·G + B) / 3 − leak·R`
//!
//! `(2·G + B) / 3` is the mean of the three non-red sites of a 2×2 Bayer block, each plane of a
//! bilinear demosaic being interpolated from its own sites only. `leak` removes the share of Hα
//! the green and blue filters pass (the camera's response at 656 nm relative to red's): 0 by
//! default, as the sensor responses are not known here; then OIII keeps that share of Hα.
//!
//! The bands are composed into a picture ([`DualBand`]): HOO (Hα in red, OIII in green and
//! blue: red where Hα dominates, teal where OIII does) or one band alone (mono). Everything is
//! linear, sample by sample; a missing sample (NaN) stays missing.

use photon_core::{ImageF32, ImageGeometry, PhotonError, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// What a dual-band image becomes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DualBand {
    /// Not a dual-band image: the colours as stacked.
    #[default]
    Off,
    /// Hα in red, OIII in green and blue.
    Hoo,
    /// Hα alone (mono).
    Ha,
    /// OIII alone (mono).
    Oiii,
}

impl DualBand {
    pub fn id(self) -> &'static str {
        match self {
            DualBand::Off => "off",
            DualBand::Hoo => "hoo",
            DualBand::Ha => "ha",
            DualBand::Oiii => "oiii",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            DualBand::Off => "Colours as stacked",
            DualBand::Hoo => "HOO (Hα red, OIII teal)",
            DualBand::Ha => "Hα only",
            DualBand::Oiii => "OIII only",
        }
    }
    /// Channels of the composed image.
    pub fn channels(self) -> Option<u32> {
        match self {
            DualBand::Off => None,
            DualBand::Hoo => Some(3),
            DualBand::Ha | DualBand::Oiii => Some(1),
        }
    }
}

/// Largest accepted Hα leak: the green and blue sites cannot pass more of Hα than the red ones.
pub const MAX_LEAK: f32 = 1.0;

/// Hα and OIII planes of an RGB image (see the module documentation).
pub fn extract(img: &ImageF32, leak: f32) -> Result<(Vec<f32>, Vec<f32>)> {
    if img.geometry.channels != 3 {
        return Err(PhotonError::InvalidParameter(format!(
            "dual-band extraction needs the RGB image of a colour camera, got {} channel(s)",
            img.geometry.channels
        )));
    }
    if !(0.0..=MAX_LEAK).contains(&leak) {
        return Err(PhotonError::InvalidParameter(format!(
            "the Hα leak into OIII must be in [0, {MAX_LEAK}], got {leak}"
        )));
    }
    let (r, g, b) = (img.plane(0), img.plane(1), img.plane(2));
    let ha = r.to_vec();
    let oiii = r
        .par_iter()
        .zip(g.par_iter().zip(b.par_iter()))
        .map(|(&r, (&g, &b))| {
            // The sites present (a stack may miss one plane at an edge): their weighted mean.
            let (mut sum, mut weight) = (0.0f64, 0.0f64);
            if g.is_finite() {
                sum += 2.0 * f64::from(g);
                weight += 2.0;
            }
            if b.is_finite() {
                sum += f64::from(b);
                weight += 1.0;
            }
            if weight == 0.0 {
                return f32::NAN;
            }
            let mean = sum / weight;
            if leak == 0.0 {
                mean as f32
            } else if r.is_finite() {
                (mean - f64::from(leak) * f64::from(r)) as f32
            } else {
                f32::NAN
            }
        })
        .collect();
    Ok((ha, oiii))
}

/// The image composed from the bands of `img` as `mode` asks; `Off` returns it unchanged.
pub fn compose(img: &ImageF32, mode: DualBand, leak: f32) -> Result<ImageF32> {
    let Some(channels) = mode.channels() else {
        return Ok(img.clone());
    };
    let (ha, oiii) = extract(img, leak)?;
    let geometry = ImageGeometry::new(img.geometry.width, img.geometry.height, channels)?;
    let data = match mode {
        DualBand::Hoo => {
            let mut d = ha;
            d.extend_from_slice(&oiii);
            d.extend_from_slice(&oiii);
            d
        }
        DualBand::Ha => ha,
        DualBand::Oiii => oiii,
        DualBand::Off => unreachable!("handled above"),
    };
    Ok(ImageF32 { geometry, data })
}

/// Background and noise of one band, measured on its samples (robust: median, MAD σ).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BandLevels {
    pub median: f64,
    pub sigma: f64,
}

/// What the dual-band step did, for the develop report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DualBandReport {
    pub mode: DualBand,
    /// The leak removed from OIII: the given one, or the measured one.
    pub leak: f32,
    /// The measurement, when the leak was measured on the image ([`estimate_leak`]).
    pub leak_estimate: Option<LeakEstimate>,
    pub ha: BandLevels,
    pub oiii: BandLevels,
}

/// Side of the blocks whose medians [`estimate_leak`] compares (stars rejected by the median).
const LEAK_BLOCK: usize = 16;
/// Signal of a block's Hα, in noise of a block median, for it to measure the leak: the ratio
/// then has a noise under 0.01 (at 40 σ it pulled the 5th percentile down by ~0.03 on IC 1805).
const LEAK_MIN_SNR: f64 = 100.0;
/// Bright Hα blocks needed for a measurement.
const LEAK_MIN_BLOCKS: usize = 30;
/// Percentile of the OIII / Hα ratios taken as the leak.
const LEAK_PERCENTILE: f64 = 0.05;

/// The Hα leak measured on an image, and on what.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LeakEstimate {
    pub leak: f32,
    /// Blocks of nebula bright enough in Hα, and the Hα signal (above the sky) they needed.
    pub blocks: usize,
    pub min_signal: f64,
    /// Median OIII / Hα ratio of those blocks (above the leak where OIII is present).
    pub median_ratio: f64,
}

/// Measures the share of Hα the green and blue sites pass, on the nebula of `img` (RGB, sky
/// gradient already removed). In 16 × 16 px blocks (medians: stars rejected), the bands' signals
/// above the sky (median of the darkest fifth of the Hα blocks) are compared where Hα is bright
/// (≥ 100 noise σ of a block median): there `OIII / Hα = leak + OIII_true / Hα`, never below the
/// leak, equal to it where the nebula emits Hα only. The 5th percentile of those ratios is taken:
/// an upper bound of the leak that assumes the brightest Hα areas include some with no OIII
/// (true of the emission nebulae dual-band filters are used for; where it is not, OIII is
/// under-estimated). Fails with fewer than 30 such blocks (no bright nebula).
pub fn estimate_leak(img: &ImageF32) -> Result<LeakEstimate> {
    let (ha, oiii) = extract(img, 0.0)?;
    let (w, h) = (img.geometry.width as usize, img.geometry.height as usize);
    let b = LEAK_BLOCK;
    let blocks: Vec<(f32, f32)> = (0..(h / b) * (w / b))
        .into_par_iter()
        .filter_map(|k| {
            let (bx, by) = (k % (w / b), k / (w / b));
            let take = |v: &[f32]| {
                let mut s: Vec<f32> = (0..b * b)
                    .map(|i| v[(by * b + i / b) * w + bx * b + i % b])
                    .filter(|x| x.is_finite())
                    .collect();
                (s.len() >= b * b / 2).then(|| crate::stats::median_in_place(&mut s) as f32)
            };
            Some((take(&ha)?, take(&oiii)?))
        })
        .collect();
    let mut by_ha: Vec<(f32, f32)> = blocks.clone();
    by_ha.sort_by(|a, b| a.0.total_cmp(&b.0));
    let dark = &by_ha[..by_ha.len() / 5];
    let median = |mut v: Vec<f32>| {
        if v.is_empty() {
            f64::NAN
        } else {
            crate::stats::median_in_place(&mut v)
        }
    };
    let sky_ha = median(dark.iter().map(|p| p.0).collect());
    let sky_o = median(dark.iter().map(|p| p.1).collect());
    // Pixel noise from differences of horizontal neighbours (σ√2, extended structure cancels),
    // then that of a block median: 1.2533 σ / √n for Gaussian samples.
    let diffs: Vec<f32> = ha
        .par_chunks(w)
        .flat_map_iter(|row| row.windows(2).map(|p| p[1] - p[0]))
        .filter(|d| d.is_finite())
        .collect();
    let pixel_noise = crate::robust_stats(&diffs).sigma / std::f64::consts::SQRT_2;
    let noise = pixel_noise * 1.2533 / b as f64;
    let min_signal = LEAK_MIN_SNR * noise;
    let mut ratios: Vec<f32> = blocks
        .iter()
        .filter(|p| f64::from(p.0) - sky_ha >= min_signal)
        .map(|p| ((f64::from(p.1) - sky_o) / (f64::from(p.0) - sky_ha)) as f32)
        .collect();
    if !(sky_ha.is_finite() && sky_o.is_finite()) || ratios.len() < LEAK_MIN_BLOCKS {
        return Err(PhotonError::InvalidParameter(format!(
            "the Hα leak cannot be measured: {} blocks of nebula reach {min_signal:.1} above the sky in Hα, {LEAK_MIN_BLOCKS} are needed; give it by hand",
            ratios.len()
        )));
    }
    ratios.sort_by(f32::total_cmp);
    let at = |q: f64| f64::from(ratios[((ratios.len() - 1) as f64 * q).round() as usize]);
    Ok(LeakEstimate {
        leak: (at(LEAK_PERCENTILE).clamp(0.0, f64::from(MAX_LEAK))) as f32,
        blocks: ratios.len(),
        min_signal,
        median_ratio: at(0.5),
    })
}

/// The dual-band step of the develop chain: the leak measured when `measure` (else `leak`), the
/// bands' levels, and the composed image.
pub fn develop_step(
    img: &ImageF32,
    mode: DualBand,
    leak: f32,
    measure: bool,
) -> Result<(ImageF32, DualBandReport)> {
    let leak_estimate = measure.then(|| estimate_leak(img)).transpose()?;
    let leak = leak_estimate.as_ref().map_or(leak, |e| e.leak);
    let (ha, oiii) = levels(img, leak)?;
    let out = compose(img, mode, leak)?;
    Ok((
        out,
        DualBandReport {
            mode,
            leak,
            leak_estimate,
            ha,
            oiii,
        },
    ))
}

/// Levels of both bands of `img` (an RGB image).
pub fn levels(img: &ImageF32, leak: f32) -> Result<(BandLevels, BandLevels)> {
    let (ha, oiii) = extract(img, leak)?;
    let of = |v: &[f32]| {
        let s = crate::robust_stats(v);
        BandLevels {
            median: s.median,
            sigma: s.sigma,
        }
    };
    Ok((of(&ha), of(&oiii)))
}

/// Filters known to pass Hα and OIII only (names as capture programs write them in `FILTER`),
/// lower case, without spaces, dashes or underscores.
const DUAL_BAND_FILTERS: &[&str] = &[
    "lextreme",  // Optolong L-eXtreme
    "lenhance",  // Optolong L-eNhance (also Hβ, next to OIII)
    "lultimate", // Optolong L-Ultimate
    "alpt",      // Antlia ALP-T
    "nbz",       // IDAS NBZ
    "duoband",   // Radian Triad / generic "Duo-Band"
    "dualband",
    "hao3",
    "haoiii",
];

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Why frames with this `filter`, taken with this `camera` (camera name, or the capture program
/// when it names the instrument, as Seestar does), are dual-band; `None` when nothing says so.
/// Broadband light-pollution filters (`L-Pro`, `UHC`, …) are not dual-band.
pub fn detect(filter: Option<&str>, camera: Option<&str>) -> Option<String> {
    let f = filter?.trim();
    let key = squash(f);
    if DUAL_BAND_FILTERS.contains(&key.as_str()) {
        return Some(format!("filter '{f}' passes Hα and OIII only"));
    }
    // Seestar S50 / S30 / S30 Pro: "LP" is their built-in dual-band filter (Hα and OIII); "IRCUT"
    // the broadband one.
    let cam = camera?.trim();
    if key == "lp" && squash(cam).contains("seestar") {
        return Some(format!(
            "filter 'LP' of a {cam}: its built-in dual-band filter (Hα and OIII)"
        ));
    }
    None
}

#[cfg(test)]
#[path = "narrowband_tests.rs"]
mod tests;
