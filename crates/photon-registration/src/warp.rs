//! Reprojection onto the reference grid.
//!
//! Output pixel `(x, y)` takes the source value at `t(x, y)` (pixel centres at integer
//! coordinates, as star centroids). Outside the source frame, the output is NaN: no coverage,
//! never black. A missing source sample within the interpolation support makes the output
//! missing (bilinear), or falls back to bilinear (Lanczos).
//!
//! - Bilinear: 2×2 support, smooth, slightly softens noise and stars.
//! - Lanczos-3: 6×6 separable windowed sinc with normalised weights, clamped to the range of
//!   the 2×2 nearest samples so bright stars do not ring into dark halos. Within 2 px of the
//!   border, bilinear is used.
//!
//! Interpolated values are not rescaled by the Jacobian: frames registered with near-unit scale
//! keep their surface brightness, which is what stacking averages.

use crate::transform::Affine;
use photon_core::{Band, ImageF32, ImageGeometry, PhotonError, PlaneWindow, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interpolation {
    Bilinear,
    #[default]
    Lanczos3,
}

impl Interpolation {
    pub fn label(self) -> &'static str {
        match self {
            Interpolation::Bilinear => "Bilinear",
            Interpolation::Lanczos3 => "Lanczos-3 (clamped)",
        }
    }
}

fn lanczos3(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let px = std::f64::consts::PI * x;
    3.0 * px.sin() * (px / 3.0).sin() / (px * px)
}

#[inline]
fn bilinear(src: &PlaneWindow, sx: f64, sy: f64) -> (f32, f32, f32) {
    let (w, h) = (src.width(), src.height());
    // Returns (value, min, max) of the 2×2 support.
    let (x0, y0) = (sx.floor() as usize, sy.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (sx - x0 as f64, sy - y0 as f64);
    let s = [
        src.at(x0, y0),
        src.at(x1, y0),
        src.at(x0, y1),
        src.at(x1, y1),
    ];
    if s.iter().any(|v| !v.is_finite()) {
        return (f32::NAN, f32::NAN, f32::NAN);
    }
    let v = (f64::from(s[0]) * (1.0 - fx) + f64::from(s[1]) * fx) * (1.0 - fy)
        + (f64::from(s[2]) * (1.0 - fx) + f64::from(s[3]) * fx) * fy;
    let (lo, hi) = s
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &v| {
            (a.min(v), b.max(v))
        });
    (v as f32, lo, hi)
}

fn sample(src: &PlaneWindow, sx: f64, sy: f64, interp: Interpolation) -> f32 {
    let (w, h) = (src.width(), src.height());
    if !(sx >= 0.0 && sy >= 0.0 && sx <= (w - 1) as f64 && sy <= (h - 1) as f64) {
        return f32::NAN;
    }
    let (b, lo, hi) = bilinear(src, sx, sy);
    if interp == Interpolation::Bilinear {
        return b;
    }
    let (ix, iy) = (sx.floor() as i64, sy.floor() as i64);
    if ix < 2 || iy < 2 || ix + 3 >= w as i64 || iy + 3 >= h as i64 {
        return b;
    }
    let (fx, fy) = (sx - ix as f64, sy - iy as f64);
    let mut wx = [0.0f64; 6];
    let mut wy = [0.0f64; 6];
    for k in 0..6 {
        wx[k] = lanczos3(fx - (k as f64 - 2.0));
        wy[k] = lanczos3(fy - (k as f64 - 2.0));
    }
    let (mut acc, mut wsum) = (0.0f64, 0.0f64);
    for (j, wyj) in wy.iter().enumerate() {
        let yy = (iy - 2 + j as i64) as usize;
        for (i, wxi) in wx.iter().enumerate() {
            let v = src.at((ix - 2 + i as i64) as usize, yy);
            if !v.is_finite() {
                return b;
            }
            let wgt = wxi * wyj;
            acc += wgt * f64::from(v);
            wsum += wgt;
        }
    }
    if wsum.abs() < 1e-12 || !b.is_finite() {
        return b;
    }
    ((acc / wsum) as f32).clamp(lo, hi)
}

/// Reprojects every plane of `img` onto a `width × height` grid through `t` (output → source).
pub fn warp(
    img: &ImageF32,
    t: &Affine,
    width: u64,
    height: u64,
    interp: Interpolation,
) -> Result<ImageF32> {
    if !t.is_finite() {
        return Err(PhotonError::InvalidParameter(
            "registration transform is not finite".into(),
        ));
    }
    let g = img.geometry;
    let mut out = ImageF32::new_nan(ImageGeometry::new(width, height, g.channels)?)?;
    let ow = width as usize;
    for c in 0..g.channels {
        let src = PlaneWindow::whole(img.plane(c), g.width, g.height)?;
        out.plane_mut(c)
            .par_chunks_mut(ow)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, o) in row.iter_mut().enumerate() {
                    let (sx, sy) = t.apply(x as f64, y as f64);
                    *o = sample(&src, sx, sy, interp);
                }
            });
    }
    Ok(out)
}

/// The source rectangle (in a `width × height` plane) that [`warp_window`] reads for the output
/// rectangle `out` through `t`, or `None` when the output is entirely missing
/// ([`photon_core::warp_source_rect`]).
pub fn warp_source_rect(t: &Affine, out: &Band, width: u64, height: u64) -> Option<Band> {
    photon_core::warp_source_rect([t.a, t.b, t.c, t.d, t.tx, t.ty], out, width, height)
}

/// The output rectangle `out` of the reprojection of one plane through `t`, row-major into
/// `dst`: bit-identical to the same samples of [`warp`] of the whole plane. `src` is a window of
/// the source plane containing [`warp_source_rect`] of `out` (or any window when that is
/// `None`: every sample is then missing).
pub fn warp_window(
    src: &PlaneWindow,
    t: &Affine,
    out: &Band,
    interp: Interpolation,
    dst: &mut [f32],
) -> Result<()> {
    if !t.is_finite() {
        return Err(PhotonError::InvalidParameter(
            "registration transform is not finite".into(),
        ));
    }
    if out.pixels()? != dst.len() as u64 {
        return Err(PhotonError::InvalidParameter(format!(
            "warp window {out:?} does not match {} samples",
            dst.len()
        )));
    }
    let Some(need) = warp_source_rect(t, out, src.width() as u64, src.height() as u64) else {
        dst.fill(f32::NAN);
        return Ok(());
    };
    let r = src.rect();
    if need.x0 < r.x0
        || need.y0 < r.y0
        || need.x0 + need.cols > r.x0 + r.cols
        || need.y0 + need.rows > r.y0 + r.rows
    {
        return Err(PhotonError::InvalidParameter(format!(
            "warp window: source {r:?} does not contain the needed {need:?}"
        )));
    }
    let (x0, y0, cols) = (out.x0 as usize, out.y0 as usize, out.cols as usize);
    dst.par_chunks_mut(cols.max(1))
        .enumerate()
        .for_each(|(row, d)| {
            for (i, o) in d.iter_mut().enumerate() {
                let (sx, sy) = t.apply((x0 + i) as f64, (y0 + row) as f64);
                *o = sample(src, sx, sy, interp);
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: u64, h: u64) -> ImageF32 {
        let mut img = ImageF32::new_nan(ImageGeometry::new(w, h, 1).unwrap()).unwrap();
        for y in 0..h as usize {
            for x in 0..w as usize {
                img.data[y * w as usize + x] = (3 * x + 5 * y) as f32;
            }
        }
        img
    }

    #[test]
    fn translation_moves_pixels_and_marks_uncovered_areas_missing() {
        let img = ramp(40, 30);
        let t = Affine {
            tx: 2.5,
            ty: -1.0,
            ..Affine::IDENTITY
        };
        for interp in [Interpolation::Bilinear, Interpolation::Lanczos3] {
            let out = warp(&img, &t, 40, 30, interp).unwrap();
            // Output (10, 10) reads source (12.5, 9): a linear ramp is reproduced exactly.
            let v = out.data[10 * 40 + 10];
            assert!(
                (v - (3.0 * 12.5 + 5.0 * 9.0)).abs() < 1e-3,
                "{interp:?}: {v}"
            );
            assert!(out.data[0].is_nan(), "row 0 reads y = −1: no coverage");
            assert!(out.data[5 * 40 + 39].is_nan(), "x = 41.5 is outside");
        }
    }

    #[test]
    fn missing_source_samples_do_not_become_black() {
        let mut img = ramp(20, 20);
        img.data[10 * 20 + 10] = f32::NAN;
        let out = warp(
            &img,
            &Affine {
                tx: 0.5,
                ..Affine::IDENTITY
            },
            20,
            20,
            Interpolation::Bilinear,
        )
        .unwrap();
        assert!(out.data[10 * 20 + 10].is_nan() && out.data[10 * 20 + 9].is_nan());
        assert!(out.data[10 * 20 + 11].is_finite());
    }

    fn cut(plane: &[f32], w: u64, r: &Band) -> Vec<f32> {
        let mut v = Vec::new();
        for y in r.y0..r.y0 + r.rows {
            let s = (y * w + r.x0) as usize;
            v.extend_from_slice(&plane[s..s + r.cols as usize]);
        }
        v
    }

    #[test]
    fn a_window_is_bit_identical_to_the_whole_plane() {
        let (w, h) = (64u64, 48u64);
        let mut img = ramp(w, h);
        for (i, v) in img.data.iter_mut().enumerate() {
            *v = ((i * 7919) % 211) as f32 * 0.37 + if i % 97 == 0 { f32::NAN } else { 0.0 };
        }
        // Dither, 30° field rotation and a meridian flip, partly outside the frame.
        let (s, c) = (30f64.to_radians().sin(), 30f64.to_radians().cos());
        let transforms = [
            Affine {
                tx: 3.37,
                ty: -2.11,
                ..Affine::IDENTITY
            },
            Affine {
                a: c,
                b: -s,
                c: s,
                d: c,
                tx: 12.4,
                ty: -9.8,
            },
            Affine {
                a: -1.0,
                b: 0.0,
                c: 0.0,
                d: -1.0,
                tx: 63.25,
                ty: 47.5,
            },
        ];
        let rects = [
            (0, 0, w, h),
            (0, 0, w, 7),
            (0, 20, w, 9),
            (10, 40, 30, 8),
            (60, 0, 4, h),
        ];
        for t in transforms {
            for interp in [Interpolation::Bilinear, Interpolation::Lanczos3] {
                let full = warp(&img, &t, w, h, interp).unwrap();
                for (x0, y0, cols, rows) in rects {
                    let out = Band {
                        channel: 0,
                        x0,
                        y0,
                        cols,
                        rows,
                    };
                    let need = warp_source_rect(&t, &out, w, h).unwrap_or(out);
                    let data = cut(&img.data, w, &need);
                    let win = PlaneWindow::new(&data, need, w, h).unwrap();
                    let mut dst = vec![0f32; out.pixels_usize().unwrap()];
                    warp_window(&win, &t, &out, interp, &mut dst).unwrap();
                    let want = cut(&full.data, w, &out);
                    assert!(
                        dst.iter()
                            .zip(&want)
                            .all(|(a, b)| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())),
                        "{t:?} {interp:?} {out:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_window_missing_needed_samples_is_refused() {
        let img = ramp(40, 30);
        let t = Affine {
            tx: 5.0,
            ..Affine::IDENTITY
        };
        let out = Band {
            channel: 0,
            x0: 0,
            y0: 10,
            cols: 40,
            rows: 5,
        };
        let short = Band {
            channel: 0,
            x0: 0,
            y0: 10,
            cols: 40,
            rows: 5,
        };
        let data = cut(&img.data, 40, &short);
        let win = PlaneWindow::new(&data, short, 40, 30).unwrap();
        let mut dst = vec![0f32; 200];
        assert!(warp_window(&win, &t, &out, Interpolation::Lanczos3, &mut dst).is_err());
    }
}
