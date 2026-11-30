//! Display rendering of linear data. Never modifies the scientific image (ADR-001 §5): it
//! reads a linear plane set and produces 8-bit sRGB pixels for the screen or a PNG.
//!
//! Auto-stretch: per channel, black point `c0 = median − 2.8·σ` with `σ = 1.4826·MAD`, then a
//! midtones transfer function placing the median at a 0.25 target background. Statistics are
//! estimated on a regular subsample of at most `STATS_SAMPLES` finite values per channel; the
//! subsample is a display approximation only and is never used for science.

use crate::atomic::write_atomic;
use photon_core::{ImageF32, PhotonError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

const STATS_SAMPLES: usize = 1 << 20;

/// Per-channel display parameters on data normalised to [0, 1] by `lo..hi`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelStretch {
    pub lo: f32,
    pub hi: f32,
    pub shadows: f32,
    pub midtones: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    pub channels: Vec<ChannelStretch>,
    /// Same parameters for every channel (keeps colour balance of a linear stack).
    pub linked: bool,
}

/// Midtones transfer function: maps `m` to 0.5, 0 to 0, 1 to 1.
pub fn mtf(m: f32, x: f32) -> f32 {
    if x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else if (m - 0.5).abs() < f32::EPSILON {
        x
    } else {
        ((m - 1.0) * x) / ((2.0 * m - 1.0) * x - m)
    }
}

fn subsample(plane: &[f32]) -> Vec<f32> {
    let step = (plane.len() / STATS_SAMPLES).max(1);
    plane
        .iter()
        .step_by(step)
        .copied()
        .filter(|v| v.is_finite())
        .collect()
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, f32::total_cmp).1
}

fn channel_stretch(plane: &[f32]) -> ChannelStretch {
    let mut s = subsample(plane);
    if s.is_empty() {
        return ChannelStretch {
            lo: 0.0,
            hi: 1.0,
            shadows: 0.0,
            midtones: 0.5,
        };
    }
    let (lo, hi) = s
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &v| {
            (a.min(v), b.max(v))
        });
    let span = if hi > lo { hi - lo } else { 1.0 };
    s.iter_mut().for_each(|v| *v = (*v - lo) / span);
    let med = median(&mut s);
    let mut dev: Vec<f32> = s.iter().map(|v| (v - med).abs()).collect();
    let mad = median(&mut dev) * 1.4826;
    let shadows = (med - 2.8 * mad).clamp(0.0, 1.0);
    let target = 0.25f32;
    let x = ((med - shadows) / (1.0 - shadows)).clamp(1e-6, 1.0);
    // Solve mtf(m, x) = target for m.
    let midtones = (x * (target - 1.0) / (2.0 * x * target - x - target)).clamp(1e-4, 0.9999);
    ChannelStretch {
        lo,
        hi,
        shadows,
        midtones,
    }
}

impl Stretch {
    pub fn auto(img: &ImageF32, linked: bool) -> Stretch {
        let c = img.geometry.channels;
        if linked && c > 1 {
            // Linked: statistics over all channels together.
            let all = subsample(&img.data);
            let one = channel_stretch(&all);
            Stretch {
                channels: vec![one; c as usize],
                linked,
            }
        } else {
            Stretch {
                channels: (0..c).map(|i| channel_stretch(img.plane(i))).collect(),
                linked,
            }
        }
    }

    fn apply(&self, c: usize, v: f32) -> f32 {
        let s = &self.channels[c.min(self.channels.len() - 1)];
        if !v.is_finite() {
            return f32::NAN;
        }
        let span = if s.hi > s.lo { s.hi - s.lo } else { 1.0 };
        let x = ((v - s.lo) / span - s.shadows) / (1.0 - s.shadows);
        mtf(s.midtones, x.clamp(0.0, 1.0))
    }
}

/// Renders to straight-alpha sRGB RGBA8, downsampled by an integer box factor so neither side
/// exceeds `max_side`, with rows flipped so FITS row 0 is at the bottom. Missing samples draw
/// as a neutral dark grey, distinct from black data. Returns `(width, height, rgba, factor)`.
pub fn render_rgba(img: &ImageF32, stretch: &Stretch, max_side: u64) -> (u32, u32, Vec<u8>, u64) {
    let g = img.geometry;
    let factor = g.width.max(g.height).div_ceil(max_side.max(1)).max(1);
    let (w, h) = (g.width / factor, g.height / factor);
    let (w, h) = (w.max(1), h.max(1));
    let mut out = vec![0u8; (w * h * 4) as usize];
    let chans = g.channels.min(3) as usize;
    let gw = g.width as usize;
    for oy in 0..h as usize {
        let src_y0 = (h as usize - 1 - oy) * factor as usize;
        for ox in 0..w as usize {
            let src_x0 = ox * factor as usize;
            let mut rgb = [0f32; 3];
            let mut missing = false;
            for (c, slot) in rgb.iter_mut().enumerate().take(chans) {
                let plane = img.plane(c as u32);
                let (mut acc, mut n) = (0f32, 0u32);
                for dy in 0..factor as usize {
                    let row = &plane[(src_y0 + dy) * gw..];
                    for dx in 0..factor as usize {
                        let v = row[src_x0 + dx];
                        if v.is_finite() {
                            acc += v;
                            n += 1;
                        }
                    }
                }
                if n == 0 {
                    missing = true;
                } else {
                    *slot = stretch.apply(c, acc / n as f32);
                }
            }
            if chans == 1 {
                rgb = [rgb[0]; 3];
            }
            let o = (oy * w as usize + ox) * 4;
            if missing {
                out[o..o + 4].copy_from_slice(&[38, 40, 46, 255]);
            } else {
                for c in 0..3 {
                    out[o + c] = (rgb[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
                out[o + 3] = 255;
            }
        }
    }
    (w as u32, h as u32, out, factor)
}

/// Writes the stretched rendering as an 8-bit sRGB PNG (display export, not scientific data).
pub fn write_png(path: &Path, img: &ImageF32, stretch: &Stretch, overwrite: bool) -> Result<()> {
    let (w, h, rgba, _) = render_rgba(img, stretch, u64::MAX);
    write_atomic(path, overwrite, |out| {
        let mut enc = png::Encoder::new(out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut writer = enc.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(&rgba)
            .map_err(std::io::Error::other)?;
        writer.finish().map_err(std::io::Error::other)
    })
    .map_err(|e| match e {
        PhotonError::Io { path, source } => PhotonError::Io { path, source },
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;

    #[test]
    fn mtf_fixes_endpoints_and_maps_m_to_half() {
        assert_eq!(mtf(0.2, 0.0), 0.0);
        assert_eq!(mtf(0.2, 1.0), 1.0);
        assert!((mtf(0.2, 0.2) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn auto_stretch_puts_background_near_target_and_keeps_missing_distinct() {
        let g = ImageGeometry::new(64, 64, 1).unwrap();
        let mut data: Vec<f32> = (0..64 * 64)
            .map(|i| 1000.0 + ((i * 7919) % 97) as f32)
            .collect();
        data[0] = f32::NAN;
        data[100] = 60000.0; // a star
        let img = ImageF32 { geometry: g, data };
        let st = Stretch::auto(&img, true);
        let (w, h, rgba, f) = render_rgba(&img, &st, 4096);
        assert_eq!((w, h, f), (64, 64, 1));
        // Bottom-left on screen is FITS row 0, column 0: the NaN.
        let o = ((63 * 64) * 4) as usize;
        assert_eq!(&rgba[o..o + 4], &[38, 40, 46, 255]);
        let mean: f32 = rgba.chunks(4).map(|p| p[0] as f32).sum::<f32>() / (64.0 * 64.0);
        assert!(
            (30.0..110.0).contains(&mean),
            "background around 0.25: {mean}"
        );
    }
}
