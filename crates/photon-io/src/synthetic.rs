//! Synthetic FITS datasets with known ground truth, for tests, benchmarks and demos.
//!
//! This is a fixture generator: files it writes carry `SYNTHETI = T` and `OBJECT =
//! 'EpicPhoton synthetic'` so they can never be mistaken for observations.
//! Each frame = ground truth (background + Gaussian stars) + Gaussian noise, plus optional
//! artefacts (a satellite trail in some frames, hot pixels), stored as unsigned 16-bit.

use crate::atomic::write_atomic;
use crate::fits::{FitsWriteOptions, write_fits_f32};
use photon_core::{ImageGeometry, PhotonError, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct SynthSpec {
    pub width: u64,
    pub height: u64,
    pub channels: u32,
    pub frames: usize,
    pub stars: usize,
    pub background: f32,
    pub noise_sigma: f32,
    /// Every `trail_every`-th frame gets a bright diagonal trail (0 = none).
    pub trail_every: usize,
    pub seed: u64,
    /// Maximum per-frame pointing offset in pixels (with up to ±0.3° of field rotation), as a
    /// dithered session. Frame 0 is never moved. 0 keeps every frame on the same grid.
    pub dither_px: f32,
}

impl Default for SynthSpec {
    fn default() -> Self {
        SynthSpec {
            width: 512,
            height: 384,
            channels: 1,
            frames: 16,
            stars: 120,
            background: 1200.0,
            noise_sigma: 25.0,
            trail_every: 5,
            seed: 0x5eed,
            dither_px: 0.0,
        }
    }
}

/// SplitMix64: small, deterministic, good enough for fixtures.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        let u1 = self.unit().max(1e-300);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

/// The noise-free scene shared by every frame (planar, `channels` planes).
pub fn ground_truth(spec: &SynthSpec) -> Result<(ImageGeometry, Vec<f32>)> {
    let g = ImageGeometry::new(spec.width, spec.height, spec.channels)?;
    let mut rng = Rng(spec.seed);
    let (w, h) = (spec.width as usize, spec.height as usize);
    let mut plane = vec![spec.background; w * h];
    for _ in 0..spec.stars {
        let cx = rng.unit() * w as f64;
        let cy = rng.unit() * h as f64;
        let flux = 2000.0 + rng.unit().powf(3.0) * 40_000.0;
        let sigma = 1.2 + rng.unit() * 0.8;
        let r = (sigma * 4.0).ceil() as i64;
        for dy in -r..=r {
            for dx in -r..=r {
                let (x, y) = (cx as i64 + dx, cy as i64 + dy);
                if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
                    continue;
                }
                let d2 = (x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2);
                plane[y as usize * w + x as usize] +=
                    (flux / (std::f64::consts::TAU * sigma * sigma)
                        * (-d2 / (2.0 * sigma * sigma)).exp()) as f32;
            }
        }
    }
    let mut data = Vec::with_capacity(g.samples_usize()?);
    for c in 0..spec.channels {
        let gain = [1.0f32, 0.92, 0.78][c as usize % 3];
        data.extend(
            plane
                .iter()
                .map(|v| spec.background + (v - spec.background) * gain),
        );
    }
    Ok((g, data))
}

/// Writes `spec.frames` 16-bit FITS files into `dir` (created if needed); returns their paths.
pub fn write_dataset(dir: &Path, spec: &SynthSpec) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir).map_err(|e| PhotonError::io(dir, e))?;
    let (g, truth) = ground_truth(spec)?;
    let (w, h) = (spec.width as usize, spec.height as usize);
    use rayon::prelude::*;
    (0..spec.frames)
        .into_par_iter()
        .map(|f| -> Result<PathBuf> {
            let mut rng = Rng(spec.seed ^ (f as u64 + 1).wrapping_mul(0xA24B_AED4_963E_E407));
            let base = if spec.dither_px > 0.0 && f > 0 {
                dithered(&truth, spec, f)
            } else {
                truth.clone()
            };
            let mut frame: Vec<f32> = base
                .iter()
                .map(|&v| v + (rng.gauss() as f32) * spec.noise_sigma)
                .collect();
            if spec.trail_every > 0 && f % spec.trail_every == spec.trail_every - 1 {
                let y0 = rng.unit() * h as f64;
                for c in 0..spec.channels as usize {
                    for x in 0..w {
                        let y = (y0 + x as f64 * 0.37) as usize % h;
                        frame[c * w * h + y * w + x] += 20_000.0;
                    }
                }
            }
            let path = dir.join(format!("synthetic_{f:05}.fits"));
            write_u16(&path, g, &frame, f, "Light", 60.0)?;
            Ok(path)
        })
        .collect()
}

/// The truth seen with frame `f`'s pointing offset: frame pixel `(x, y)` shows the scene at
/// `R(−θ)·(x − dx − cx, y − dy − cy) + (cx, cy)`, bilinearly resampled; uncovered pixels show
/// the background.
fn dithered(truth: &[f32], spec: &SynthSpec, f: usize) -> Vec<f32> {
    let mut d = Rng(spec.seed ^ 0xD17E_u64 ^ (f as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let amp = f64::from(spec.dither_px);
    let (dx, dy) = ((d.unit() * 2.0 - 1.0) * amp, (d.unit() * 2.0 - 1.0) * amp);
    let th = ((d.unit() * 2.0 - 1.0) * 0.3).to_radians();
    let (w, h) = (spec.width as usize, spec.height as usize);
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let (s, c) = th.sin_cos();
    let mut out = vec![spec.background; truth.len()];
    for ch in 0..spec.channels as usize {
        let src = &truth[ch * w * h..(ch + 1) * w * h];
        let dst = &mut out[ch * w * h..(ch + 1) * w * h];
        for y in 0..h {
            for x in 0..w {
                let (u, v) = (x as f64 - dx - cx, y as f64 - dy - cy);
                let (sx, sy) = (c * u + s * v + cx, -s * u + c * v + cy);
                if sx < 0.0 || sy < 0.0 || sx >= (w - 1) as f64 || sy >= (h - 1) as f64 {
                    continue;
                }
                let (x0, y0) = (sx as usize, sy as usize);
                let (fx, fy) = (sx - x0 as f64, sy - y0 as f64);
                let p = |i: usize, j: usize| f64::from(src[j * w + i]);
                dst[y * w + x] = ((p(x0, y0) * (1.0 - fx) + p(x0 + 1, y0) * fx) * (1.0 - fy)
                    + (p(x0, y0 + 1) * (1.0 - fx) + p(x0 + 1, y0 + 1) * fx) * fy)
                    as f32;
            }
        }
    }
    out
}

/// Writes the ground truth as a 32-bit float FITS (reference for comparisons).
pub fn write_truth(path: &Path, spec: &SynthSpec) -> Result<()> {
    let (g, truth) = ground_truth(spec)?;
    write_fits_f32(
        path,
        g,
        &truth,
        &FitsWriteOptions {
            overwrite: true,
            ..Default::default()
        }
        .card("SYNTHETI", "T", "synthetic ground truth"),
    )
}

fn write_u16(
    path: &Path,
    g: ImageGeometry,
    data: &[f32],
    index: usize,
    imagetyp: &str,
    exposure_s: f64,
) -> Result<()> {
    let mut cards: Vec<String> = vec![
        "SIMPLE  =                    T".into(),
        "BITPIX  =                   16".into(),
        format!("NAXIS   = {:>20}", if g.channels > 1 { 3 } else { 2 }),
        format!("NAXIS1  = {:>20}", g.width),
        format!("NAXIS2  = {:>20}", g.height),
    ];
    if g.channels > 1 {
        cards.push(format!("NAXIS3  = {:>20}", g.channels));
    }
    cards.extend([
        "BZERO   =                32768".to_string(),
        "BSCALE  =                    1".to_string(),
        format!("IMAGETYP= '{imagetyp:<8}'"),
        "OBJECT  = 'EpicPhoton synthetic'".to_string(),
        format!("EXPTIME = {exposure_s:>20.3} / [s]"),
        "CCD-TEMP=                -10.0 / [C]".to_string(),
        "FILTER  = 'L       '".to_string(),
        "SYNTHETI=                    T / generated fixture, not an observation".to_string(),
        format!("FRAMENUM= {index:>20}"),
        "END".to_string(),
    ]);
    let mut header: Vec<u8> = cards
        .iter()
        .flat_map(|c| format!("{c:<80}").into_bytes())
        .collect();
    header.resize(header.len().div_ceil(2880) * 2880, b' ');
    write_atomic(path, true, |w| {
        w.write_all(&header)?;
        let mut buf = Vec::with_capacity(data.len() * 2);
        for &v in data {
            let u = v.round().clamp(0.0, 65535.0) as i32 - 32768;
            buf.extend_from_slice(&(u as i16).to_be_bytes());
        }
        w.write_all(&buf)?;
        let rem = buf.len() % 2880;
        if rem != 0 {
            w.write_all(&vec![0u8; 2880 - rem])?;
        }
        Ok(())
    })
}

/// A complete calibration session with known physics:
/// `light = bias + dark_rate·t + flat·sky + noise`, `dark = bias + dark_rate·t + noise`,
/// `flat = bias + dark_rate·t_f + flat·level + noise`, `bias = bias + read noise`.
/// The bias has a column pattern, the dark current hot pixels, the flat field radial
/// vignetting (−35 % in the corners), two dust shadows and a per-channel response.
#[derive(Clone, Debug)]
pub struct CalibSpec {
    pub width: u64,
    pub height: u64,
    pub channels: u32,
    pub lights: usize,
    pub bias: usize,
    pub darks: usize,
    pub flats: usize,
    pub darkflats: usize,
    pub light_exposure_s: f64,
    pub flat_exposure_s: f64,
    pub seed: u64,
}

impl Default for CalibSpec {
    fn default() -> Self {
        CalibSpec {
            width: 384,
            height: 256,
            channels: 1,
            lights: 12,
            bias: 16,
            darks: 12,
            flats: 12,
            darkflats: 8,
            light_exposure_s: 120.0,
            flat_exposure_s: 2.0,
            seed: 0xca1b,
        }
    }
}

pub const BIAS_LEVEL: f32 = 500.0;
pub const READ_NOISE: f32 = 6.0;
pub const FLAT_LEVEL: f32 = 22_000.0;

/// Fixed sensor and optics maps of a calibration session.
pub struct SessionModel {
    pub geometry: ImageGeometry,
    /// Bias per pixel (ADU), one plane repeated per channel.
    pub bias: Vec<f32>,
    /// Dark current per pixel (ADU/s).
    pub dark_rate: Vec<f32>,
    /// Flat field response per sample (planar), ≤ 1.
    pub flat: Vec<f32>,
    /// Sky signal per sample (planar), before the optics.
    pub sky: Vec<f32>,
}

pub fn session_model(spec: &CalibSpec) -> Result<SessionModel> {
    let g = ImageGeometry::new(spec.width, spec.height, spec.channels)?;
    let (w, h) = (spec.width as usize, spec.height as usize);
    let plane = w * h;
    let mut rng = Rng(spec.seed);
    let bias: Vec<f32> = (0..plane)
        .map(|i| BIAS_LEVEL + 3.0 * ((i % w) as f32 * 0.7).sin())
        .collect();
    let dark_rate: Vec<f32> = (0..plane)
        .map(|_| if rng.unit() < 0.001 { 20.0 } else { 0.05 })
        .collect();
    let dust = [
        (w as f64 * 0.3, h as f64 * 0.6, w as f64 * 0.05),
        (w as f64 * 0.72, h as f64 * 0.25, w as f64 * 0.035),
    ];
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let rmax = (cx * cx + cy * cy).sqrt();
    let mut flat = Vec::with_capacity(plane * spec.channels as usize);
    for c in 0..spec.channels {
        let response = [1.0, 0.93, 0.81][c as usize % 3];
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f64 + 0.5 - cx, y as f64 + 0.5 - cy);
                let r2 = (dx * dx + dy * dy) / (rmax * rmax);
                let mut f = 1.0 - 0.35 * r2;
                for (mx, my, mr) in dust {
                    let d = ((x as f64 - mx).powi(2) + (y as f64 - my).powi(2)).sqrt();
                    if d < mr {
                        f *= 0.85;
                    }
                }
                flat.push((f * response) as f32);
            }
        }
    }
    let star_spec = SynthSpec {
        width: spec.width,
        height: spec.height,
        channels: spec.channels,
        stars: 90,
        background: 0.0,
        seed: spec.seed ^ 0x51ab,
        ..Default::default()
    };
    let (_, stars) = ground_truth(&star_spec)?;
    let sky: Vec<f32> = stars.iter().map(|s| 300.0 + s).collect();
    Ok(SessionModel {
        geometry: g,
        bias,
        dark_rate,
        flat,
        sky,
    })
}

fn noisy(rng: &mut Rng, mean: f32) -> f32 {
    let sigma = (READ_NOISE * READ_NOISE + mean.max(0.0)).sqrt();
    mean + rng.gauss() as f32 * sigma
}

/// Writes `lights/`, `bias/`, `darks/`, `flats/`, `darkflats/` and `truth/` under `dir`.
/// `truth/calibrated_truth.fits` is what a perfect calibration and stack yields:
/// `sky × mean(flat)` per channel (dividing by the flat normalised to a mean of 1).
pub fn write_calibration_dataset(dir: &Path, spec: &CalibSpec) -> Result<SessionModel> {
    use rayon::prelude::*;
    let m = session_model(spec)?;
    let g = m.geometry;
    let plane = (g.width * g.height) as usize;
    let groups: [(&str, &str, usize, f64, bool, bool); 5] = [
        (
            "lights",
            "Light",
            spec.lights,
            spec.light_exposure_s,
            true,
            false,
        ),
        ("bias", "Bias", spec.bias, 0.0, false, false),
        (
            "darks",
            "Dark",
            spec.darks,
            spec.light_exposure_s,
            false,
            false,
        ),
        (
            "flats",
            "Flat",
            spec.flats,
            spec.flat_exposure_s,
            false,
            true,
        ),
        (
            "darkflats",
            "DarkFlat",
            spec.darkflats,
            spec.flat_exposure_s,
            false,
            false,
        ),
    ];
    for (gi, (folder, typ, count, t, sky, flat_light)) in groups.into_iter().enumerate() {
        let d = dir.join(folder);
        std::fs::create_dir_all(&d).map_err(|e| PhotonError::io(&d, e))?;
        (0..count).into_par_iter().try_for_each(|k| -> Result<()> {
            let mut rng =
                Rng(spec.seed ^ ((gi as u64 + 1) << 40) ^ (k as u64 + 1).wrapping_mul(0x9E37_79B9));
            // Flats vary in brightness (sky flats fading), which the master build normalises.
            let level = FLAT_LEVEL * (1.0 - 0.04 * k as f32);
            let data: Vec<f32> = (0..plane * g.channels as usize)
                .map(|i| {
                    let p = i % plane;
                    let mut mean = m.bias[p] + m.dark_rate[p] * t as f32;
                    if sky {
                        mean += m.flat[i] * m.sky[i];
                    }
                    if flat_light {
                        mean += m.flat[i] * level;
                    }
                    noisy(&mut rng, mean)
                })
                .collect();
            write_u16(
                &d.join(format!("{folder}_{k:04}.fits")),
                g,
                &data,
                k,
                typ,
                t,
            )
        })?;
    }
    let truth_dir = dir.join("truth");
    std::fs::create_dir_all(&truth_dir).map_err(|e| PhotonError::io(&truth_dir, e))?;
    let mut truth = m.sky.clone();
    for c in 0..g.channels as usize {
        let f = &m.flat[c * plane..(c + 1) * plane];
        let mean = f.iter().map(|v| f64::from(*v)).sum::<f64>() / plane as f64;
        truth[c * plane..(c + 1) * plane]
            .iter_mut()
            .for_each(|v| *v = (f64::from(*v) * mean) as f32);
    }
    write_fits_f32(
        &truth_dir.join("calibrated_truth.fits"),
        g,
        &truth,
        &FitsWriteOptions {
            overwrite: true,
            ..Default::default()
        }
        .card("SYNTHETI", "T", "synthetic ground truth"),
    )?;
    Ok(m)
}
