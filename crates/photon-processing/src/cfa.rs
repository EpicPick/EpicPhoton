//! Colour filter arrays and demosaicing.
//!
//! A pattern is given in FITS storage order (row 0 is the first stored row), as the `BAYERPAT`
//! card written by the RAW importer: 4 letters for a 2×2 Bayer tile, 36 for a 6×6 X-Trans tile,
//! each `R`, `G` or `B`, repeated from the image origin.
//!
//! Methods (explicit user choice, ADR-008):
//! - [`DemosaicMethod::Bilinear`]: every output channel of a pixel is its own sample when the
//!   pixel has that colour, otherwise the mean of the finite same-colour samples in its 3×3
//!   neighbourhood (5×5 if the 3×3 has none, which only X-Trans can need). For a Bayer tile this
//!   is exactly classic bilinear interpolation. Full resolution; interpolated values are
//!   estimates.
//! - [`DemosaicMethod::SuperPixel`]: each tile-aligned block (2×2 Bayer, 3×3 X-Trans) becomes one
//!   RGB pixel, the mean of its finite samples of each colour. No interpolation; the output has
//!   half (Bayer) or a third (X-Trans) of the resolution; a trailing partial row or column of
//!   blocks is dropped.
//!
//! Missing (NaN) samples are skipped; an output sample with no finite source is NaN.

use photon_core::{ImageF32, ImageGeometry, PhotonError, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// A repeating colour tile. Colours: 0 = red, 1 = green, 2 = blue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CfaPattern {
    width: usize,
    height: usize,
    colors: Vec<u8>,
}

impl CfaPattern {
    /// Parses a `BAYERPAT`-style string (`RGGB`, or 36 letters for X-Trans), case-insensitive.
    pub fn parse(s: &str) -> Result<CfaPattern> {
        let colors = s
            .trim()
            .bytes()
            .map(|b| match b.to_ascii_uppercase() {
                b'R' => Ok(0),
                b'G' => Ok(1),
                b'B' => Ok(2),
                _ => Err(PhotonError::InvalidParameter(format!(
                    "CFA pattern {s:?} contains {:?}; expected R, G and B only",
                    b as char
                ))),
            })
            .collect::<Result<Vec<u8>>>()?;
        let side = match colors.len() {
            4 => 2,
            36 => 6,
            n => {
                return Err(PhotonError::InvalidParameter(format!(
                    "CFA pattern {s:?} has {n} entries; expected 4 (Bayer 2×2) or 36 (X-Trans 6×6)"
                )));
            }
        };
        for c in 0..3u8 {
            if !colors.contains(&c) {
                return Err(PhotonError::InvalidParameter(format!(
                    "CFA pattern {s:?} lacks {}",
                    ["red", "green", "blue"][c as usize]
                )));
            }
        }
        Ok(CfaPattern {
            width: side,
            height: side,
            colors,
        })
    }

    pub fn is_bayer(&self) -> bool {
        self.width == 2
    }

    /// Colour of the sensor pixel at (`x`, `y`) in storage order.
    #[inline]
    pub fn color(&self, x: usize, y: usize) -> u8 {
        self.colors[(y % self.height) * self.width + (x % self.width)]
    }

    /// The letters of the tile.
    pub fn name(&self) -> String {
        self.colors
            .iter()
            .map(|&c| ['R', 'G', 'B'][c as usize])
            .collect()
    }

    /// Side of the super-pixel block: 2 for Bayer, 3 for X-Trans.
    fn block(&self) -> usize {
        if self.is_bayer() { 2 } else { 3 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DemosaicMethod {
    #[default]
    Bilinear,
    SuperPixel,
}

impl DemosaicMethod {
    pub fn label(self) -> &'static str {
        match self {
            DemosaicMethod::Bilinear => "Bilinear (full resolution)",
            DemosaicMethod::SuperPixel => "Super-pixel (no interpolation, reduced resolution)",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            DemosaicMethod::Bilinear => "bilinear",
            DemosaicMethod::SuperPixel => "superpixel",
        }
    }
}

/// Bytes of the RGB image `demosaic` returns for a mosaic of `g`.
pub fn output_geometry(
    g: ImageGeometry,
    pattern: &CfaPattern,
    method: DemosaicMethod,
) -> Result<ImageGeometry> {
    match method {
        DemosaicMethod::Bilinear => ImageGeometry::new(g.width, g.height, 3),
        DemosaicMethod::SuperPixel => {
            let b = pattern.block() as u64;
            ImageGeometry::new(g.width / b, g.height / b, 3)
        }
    }
}

/// Demosaics a one-channel sensor mosaic into a three-plane RGB image.
pub fn demosaic(img: &ImageF32, pattern: &CfaPattern, method: DemosaicMethod) -> Result<ImageF32> {
    let g = img.geometry;
    if g.channels != 1 {
        return Err(PhotonError::InvalidParameter(format!(
            "demosaicing needs a one-channel mosaic, got {g}"
        )));
    }
    let out_g = output_geometry(g, pattern, method)?;
    if out_g.width == 0 || out_g.height == 0 {
        return Err(PhotonError::InvalidParameter(format!(
            "{g} is too small for {} demosaicing",
            method.id()
        )));
    }
    let mut out = ImageF32::new_nan(out_g)?;
    let (w, h) = (g.width as usize, g.height as usize);
    let src = img.plane(0);
    match method {
        DemosaicMethod::Bilinear => bilinear(src, w, h, pattern, &mut out),
        DemosaicMethod::SuperPixel => superpixel(src, w, pattern, &mut out)?,
    }
    Ok(out)
}

/// Mean of the finite samples of colour `c` within `radius` of (`x`, `y`).
fn neighbour_mean(
    src: &[f32],
    w: usize,
    h: usize,
    p: &CfaPattern,
    x: usize,
    y: usize,
    c: u8,
    radius: usize,
) -> Option<f32> {
    let (mut sum, mut count) = (0.0f64, 0u32);
    let mut any_colour = false;
    for yy in y.saturating_sub(radius)..=(y + radius).min(h - 1) {
        for xx in x.saturating_sub(radius)..=(x + radius).min(w - 1) {
            if p.color(xx, yy) != c {
                continue;
            }
            any_colour = true;
            let v = src[yy * w + xx];
            if v.is_finite() {
                sum += f64::from(v);
                count += 1;
            }
        }
    }
    match (count, any_colour) {
        (0, true) => Some(f32::NAN),
        (0, false) => None,
        _ => Some((sum / f64::from(count)) as f32),
    }
}

fn bilinear(src: &[f32], w: usize, h: usize, p: &CfaPattern, out: &mut ImageF32) {
    let plane = w * h;
    let (r, rest) = out.data.split_at_mut(plane);
    let (gch, b) = rest.split_at_mut(plane);
    r.par_chunks_mut(w)
        .zip(gch.par_chunks_mut(w))
        .zip(b.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, ((rr, gr), br))| {
            for x in 0..w {
                let own = p.color(x, y);
                let rows = [&mut *rr, &mut *gr, &mut *br];
                for (c, row) in rows.into_iter().enumerate() {
                    let c = c as u8;
                    row[x] = if c == own {
                        let v = src[y * w + x];
                        if v.is_finite() { v } else { f32::NAN }
                    } else {
                        neighbour_mean(src, w, h, p, x, y, c, 1)
                            .or_else(|| neighbour_mean(src, w, h, p, x, y, c, 2))
                            .unwrap_or(f32::NAN)
                    };
                }
            }
        });
}

fn superpixel(src: &[f32], w: usize, p: &CfaPattern, out: &mut ImageF32) -> Result<()> {
    let bs = p.block();
    // Every tile-aligned block must contain each colour, otherwise the method is undefined
    // for this pattern phase.
    for by in (0..p.height).step_by(bs) {
        for bx in (0..p.width).step_by(bs) {
            let mut seen = [false; 3];
            for y in by..by + bs {
                for x in bx..bx + bs {
                    seen[p.color(x, y) as usize] = true;
                }
            }
            if seen != [true; 3] {
                return Err(PhotonError::InvalidParameter(format!(
                    "super-pixel demosaicing needs every {bs}×{bs} block of the CFA {} to contain red, green and blue; use bilinear",
                    p.name()
                )));
            }
        }
    }
    let ow = out.geometry.width as usize;
    let oh = out.geometry.height as usize;
    let plane = ow * oh;
    let (r, rest) = out.data.split_at_mut(plane);
    let (gch, b) = rest.split_at_mut(plane);
    r.par_chunks_mut(ow)
        .zip(gch.par_chunks_mut(ow))
        .zip(b.par_chunks_mut(ow))
        .enumerate()
        .for_each(|(oy, ((rr, gr), br))| {
            for ox in 0..ow {
                let mut sum = [0.0f64; 3];
                let mut count = [0u32; 3];
                for y in oy * bs..oy * bs + bs {
                    for x in ox * bs..ox * bs + bs {
                        let v = src[y * w + x];
                        if v.is_finite() {
                            let c = p.color(x, y) as usize;
                            sum[c] += f64::from(v);
                            count[c] += 1;
                        }
                    }
                }
                let mean = |c: usize| {
                    if count[c] == 0 {
                        f32::NAN
                    } else {
                        (sum[c] / f64::from(count[c])) as f32
                    }
                };
                rr[ox] = mean(0);
                gr[ox] = mean(1);
                br[ox] = mean(2);
            }
        });
    Ok(())
}

#[cfg(test)]
#[path = "cfa_tests.rs"]
mod tests;
