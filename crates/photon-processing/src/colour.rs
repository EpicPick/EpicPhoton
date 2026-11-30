//! Camera colour: from the sensor's RGB to linear sRGB with a daylight (D65) white.
//!
//! A camera's colour matrix (`XYZ → camera`, as in Adobe DNG `ColorMatrix` tables, which
//! Rawler ships per model) defines how the sensor sees colours. As dcraw and every raw
//! converter do, `camera ← sRGB` is `xyz_to_cam · sRGB_to_XYZ`; normalising its rows to sum to 1
//! gives the daylight white balance (a white, D65 object then reads `(1, 1, 1)` in camera
//! units), and its inverse maps camera RGB to linear sRGB. The result is the photographer's
//! "daylight" rendering: the Sun is white, cooler stars are orange, hotter stars blue,
//! H-alpha nebulae red, independent of the field's average star colour.

use photon_core::{ImageF32, PhotonError, Result};
use rayon::prelude::*;

/// Linear sRGB (D65) → CIE XYZ.
const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.412_453, 0.357_580, 0.180_423],
    [0.212_671, 0.715_160, 0.072_169],
    [0.019_334, 0.119_193, 0.950_227],
];

fn mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

fn invert(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let c = |r: usize, s: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (s1, s2) = ((s + 1) % 3, (s + 2) % 3);
        m[r1][s1] * m[r2][s2] - m[r1][s2] * m[r2][s1]
    };
    let mut inv = [[0.0; 3]; 3];
    for (i, row) in inv.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = c(j, i) / det;
        }
    }
    Some(inv)
}

/// Camera RGB → linear sRGB matrix (row-major) with the daylight white balance folded in,
/// from a camera's `XYZ → camera RGB` matrix (any overall scale). `None` when the matrix is
/// degenerate or yields a non-positive white balance.
pub fn camera_to_srgb(xyz_to_cam: [[f64; 3]; 3]) -> Option<[f64; 9]> {
    let mut cam_rgb = mul(&xyz_to_cam, &SRGB_TO_XYZ);
    // Daylight white balance: rows normalised so that sRGB white reads (1, 1, 1).
    let mut wb = [0.0; 3];
    for (row, w) in cam_rgb.iter_mut().zip(&mut wb) {
        let s: f64 = row.iter().sum();
        if !(s.is_finite() && s > 0.0) {
            return None;
        }
        *w = 1.0 / s;
        row.iter_mut().for_each(|v| *v /= s);
    }
    let rgb_cam = invert(&cam_rgb)?;
    // Combined: sRGB = rgb_cam · diag(wb / wb_g) · camera (green multiplier 1).
    let mut m = [0.0; 9];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 3 + j] = rgb_cam[i][j] * wb[j] / wb[1];
        }
    }
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// Applies a row-major 3×3 colour matrix to an RGB image in place. A pixel with a missing
/// channel becomes missing in all three.
pub fn apply_matrix(img: &mut ImageF32, m: &[f64; 9]) -> Result<()> {
    if img.geometry.channels != 3 {
        return Err(PhotonError::InvalidParameter(
            "a colour matrix needs an RGB image".into(),
        ));
    }
    if !m.iter().all(|v| v.is_finite()) {
        return Err(PhotonError::InvalidParameter(
            "the colour matrix is not finite".into(),
        ));
    }
    let n = img.data.len() / 3;
    let (r, rest) = img.data.split_at_mut(n);
    let (g, b) = rest.split_at_mut(n);
    r.par_iter_mut()
        .zip(g.par_iter_mut().zip(b.par_iter_mut()))
        .for_each(|(r, (g, b))| {
            let x = [f64::from(*r), f64::from(*g), f64::from(*b)];
            let y = |i: usize| (m[i * 3] * x[0] + m[i * 3 + 1] * x[1] + m[i * 3 + 2] * x[2]) as f32;
            (*r, *g, *b) = (y(0), y(1), y(2));
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::ImageGeometry;

    /// Canon EOS 40D `XYZ → camera` (Adobe DNG ColorMatrix2 / dcraw, ×10⁻⁴).
    const CANON_40D: [[f64; 3]; 3] = [
        [0.6071, -0.0747, -0.0856],
        [-0.7653, 1.5365, 0.2441],
        [-0.2025, 0.2553, 0.7315],
    ];

    fn apply(m: &[f64; 9], x: [f64; 3]) -> [f64; 3] {
        [0, 1, 2].map(|i| m[i * 3] * x[0] + m[i * 3 + 1] * x[1] + m[i * 3 + 2] * x[2])
    }

    #[test]
    fn daylight_white_maps_to_neutral_and_green_gain_is_one() {
        let m = camera_to_srgb(CANON_40D).unwrap();
        // The sensor's response to D65 white: (camera ← sRGB) · (1, 1, 1), before balance.
        let cam = mul(&CANON_40D, &SRGB_TO_XYZ);
        let white: [f64; 3] = [0, 1, 2].map(|i| cam[i].iter().sum());
        let out = apply(&m, white.map(|v| v / white[1]));
        for v in out {
            assert!((v - out[1]).abs() < 1e-9, "white not neutral: {out:?}");
        }
        // A camera daylight balance boosts red and blue relative to green.
        let wb = [white[1] / white[0], 1.0, white[1] / white[2]];
        assert!(wb[0] > 1.2 && wb[2] > 1.1, "{wb:?}");
        // Scale invariance: the DNG ×10⁴ integers give the same matrix.
        let big = CANON_40D.map(|r| r.map(|v| v * 1e4));
        let m2 = camera_to_srgb(big).unwrap();
        assert!(m.iter().zip(&m2).all(|(a, b)| (a - b).abs() < 1e-9));
    }

    #[test]
    fn degenerate_matrices_are_refused_and_nan_propagates() {
        assert!(camera_to_srgb([[1.0, 1.0, 1.0]; 3]).is_none());
        assert!(camera_to_srgb([[0.0; 3]; 3]).is_none());
        let mut img = ImageF32 {
            geometry: ImageGeometry::new(2, 1, 3).unwrap(),
            data: vec![1.0, f32::NAN, 1.0, 1.0, 1.0, 1.0],
        };
        let id = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        apply_matrix(&mut img, &id).unwrap();
        assert_eq!(img.data[0], 1.0);
        let m = [0.5; 9];
        apply_matrix(&mut img, &m).unwrap();
        assert!(img.data[1].is_nan() && img.data[3].is_nan() && img.data[5].is_nan());
    }
}
