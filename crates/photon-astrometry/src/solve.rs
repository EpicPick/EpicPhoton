//! Plate solving guided by the header pointing (ADR-010).
//!
//! The catalogue stars around the hinted centre are projected on the tangent plane and scaled
//! to pseudo-pixels at the hinted image scale; the brightest image and catalogue stars are
//! matched by triangle invariants and RANSAC (the registration code: direct and mirrored
//! similarities, scale within ±30 % of the hint). The similarity gives a first WCS; then, three
//! times, every catalogue star is projected into the image, paired with the nearest detected
//! star within 2 px, and the tangent point and the full linear matrix are refitted by least
//! squares on those pairs. A solution needs at least 12 pairs and an RMS under 1.5 px.

use crate::wcs::{Sip, Wcs, deproject, project};
use photon_registration::{MatchOptions, Star, TransformKind, register};
use serde::{Deserialize, Serialize};

/// A catalogue star: position (degrees) and Gaia magnitudes (NaN when absent).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogStar {
    pub ra: f64,
    pub dec: f64,
    pub g: f32,
    pub bp: f32,
    pub rp: f32,
}

/// What the header says about the image's position and scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hint {
    pub ra: f64,
    pub dec: f64,
    pub scale_arcsec: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Solution {
    pub wcs: Wcs,
    /// Pairs (index in the image stars, index in the catalogue).
    pub pairs: Vec<(usize, usize)>,
    pub rms_px: f64,
    pub scale_arcsec: f64,
    /// Distance between the hinted and the solved image centre (degrees).
    pub hint_offset_deg: f64,
}

/// Fewest pairs for a solution, and the largest RMS (px).
const MIN_PAIRS: usize = 12;
const MAX_RMS_PX: f64 = 1.5;
/// Pairing radius (px) of the refinement.
const PAIR_PX: f64 = 2.0;

/// Fewest pairs for fitting the 7 + 7 SIP coefficients (about 4 pairs per coefficient).
const SIP_MIN_PAIRS: usize = 60;
/// Pairing radii (px) of the successive refinement passes: wider first, while the distortion
/// is not modelled yet.
const PASS_RADII: [f64; 5] = [4.0, 3.0, 2.0, PAIR_PX, PAIR_PX];

/// Catalogue stars that land in the image paired with the nearest detected star within `r` px.
fn pair_up(
    wcs: &Wcs,
    stars: &[(f64, f64, f64)],
    catalog: &[CatalogStar],
    w: usize,
    h: usize,
    r: f64,
) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for (ci, s) in catalog.iter().enumerate() {
        let Some([x, y]) = wcs.world_to_pixel(s.ra, s.dec) else {
            continue;
        };
        if x < 0.0 || y < 0.0 || x > w as f64 || y > h as f64 {
            continue;
        }
        let near = stars
            .iter()
            .enumerate()
            .map(|(i, &(sx, sy, _))| (i, (sx - x).powi(2) + (sy - y).powi(2)))
            .filter(|(_, d2)| *d2 <= r * r)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((ii, _)) = near {
            pairs.push((ii, ci));
        }
    }
    pairs
}

/// Least squares `m · x = b` (normal equations, Gaussian elimination with partial pivoting).
fn least_squares<const N: usize>(rows: &[[f64; N]], b: &[f64]) -> Option<[f64; N]> {
    let mut a = vec![vec![0f64; N + 1]; N];
    for (r, y) in rows.iter().zip(b) {
        for i in 0..N {
            for j in 0..N {
                a[i][j] += r[i] * r[j];
            }
            a[i][N] += r[i] * y;
        }
    }
    for col in 0..N {
        let piv = (col..N).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        for row in 0..N {
            if row != col {
                let k = a[row][col] / a[col][col];
                let pivot = a[col].clone();
                for (v, p) in a[row].iter_mut().zip(pivot).skip(col) {
                    *v -= k * p;
                }
            }
        }
    }
    Some(std::array::from_fn(|i| a[i][N] / a[i][i]))
}

/// Refines `wcs` on the catalogue: per pass, pairs, then the linear part (on the pixel
/// positions corrected by the current distortion), then, with `sip`, the distortion from the
/// residuals. Returns the final pairs and their RMS (px).
fn refine(
    wcs: &mut Wcs,
    stars: &[(f64, f64, f64)],
    catalog: &[CatalogStar],
    w: usize,
    h: usize,
    sip: bool,
) -> Result<(Vec<(usize, usize)>, f64), String> {
    let c = wcs.crpix;
    // Monomials are fitted on offsets scaled to about 1 (conditioning).
    let l = 0.5 * w.max(h) as f64;
    for r in PASS_RADII {
        let pairs = pair_up(wcs, stars, catalog, w, h, r);
        if pairs.len() < MIN_PAIRS {
            return Err(format!(
                "only {} catalogue stars matched the image (need {MIN_PAIRS})",
                pairs.len()
            ));
        }
        let corrected = |x: f64, y: f64| -> [f64; 2] {
            let (u, v) = (x - c[0], y - c[1]);
            let [f, g] = wcs.sip.map_or([0.0, 0.0], |s| s.apply(u, v));
            [c[0] + u + f, c[1] + v + g]
        };
        let pts: Vec<([f64; 2], [f64; 2])> = pairs
            .iter()
            .filter_map(|&(ii, ci)| {
                let s = &catalog[ci];
                let q = project(wcs.crval, s.ra, s.dec)?;
                Some((corrected(stars[ii].0, stars[ii].1), q))
            })
            .collect();
        if sip && pairs.len() >= SIP_MIN_PAIRS {
            // Joint fit in the plane's pixel units (fixed CD): u₁ = t + M·u + P(u), with P the
            // order-2–3 polynomial; then CD ← CD·M, the tangent point moves by CD·t and the SIP
            // distortion is M⁻¹·P, so that u₁ − t = M·(u + f).
            let cd0 = wcs.cd;
            let [[a, b], [cc, d]] = cd0;
            let det = a * d - b * cc;
            let (mut rows, mut fu, mut fv) = (Vec::new(), Vec::new(), Vec::new());
            for &(ii, ci) in &pairs {
                let s = &catalog[ci];
                let Some([xi, eta]) = project(wcs.crval, s.ra, s.dec) else {
                    continue;
                };
                let (u, v) = (stars[ii].0 - c[0], stars[ii].1 - c[1]);
                let mut row = [0f64; 10];
                row[0] = 1.0;
                row[1] = u / l;
                row[2] = v / l;
                for (k, &(p, q)) in crate::wcs::SIP_TERMS.iter().enumerate() {
                    row[3 + k] = (u / l).powi(p) * (v / l).powi(q);
                }
                rows.push(row);
                fu.push((d * xi - b * eta) / det);
                fv.push((-cc * xi + a * eta) / det);
            }
            let (ku, kv) = (
                least_squares(&rows, &fu).ok_or("degenerate distortion fit")?,
                least_squares(&rows, &fv).ok_or("degenerate distortion fit")?,
            );
            let m = [[ku[1] / l, ku[2] / l], [kv[1] / l, kv[2] / l]];
            let mdet = m[0][0] * m[1][1] - m[0][1] * m[1][0];
            if mdet.abs() < 1e-12 {
                return Err("degenerate distortion fit".into());
            }
            let minv = [
                [m[1][1] / mdet, -m[0][1] / mdet],
                [-m[1][0] / mdet, m[0][0] / mdet],
            ];
            let (mut sa, mut sb) = ([0f64; 7], [0f64; 7]);
            for (k, &(p, q)) in crate::wcs::SIP_TERMS.iter().enumerate() {
                let (pu, pv) = (ku[3 + k] / l.powi(p + q), kv[3 + k] / l.powi(p + q));
                sa[k] = minv[0][0] * pu + minv[0][1] * pv;
                sb[k] = minv[1][0] * pu + minv[1][1] * pv;
            }
            let (tu, tv) = (ku[0], kv[0]);
            let shift = [a * tu + b * tv, cc * tu + d * tv];
            wcs.crval = deproject(wcs.crval, shift[0], shift[1]);
            wcs.cd = [
                [a * m[0][0] + b * m[1][0], a * m[0][1] + b * m[1][1]],
                [cc * m[0][0] + d * m[1][0], cc * m[0][1] + d * m[1][1]],
            ];
            wcs.sip = Some(Sip {
                order: 3,
                a: sa,
                b: sb,
            });
            continue;
        }
        let (cd, off) = fit_linear(&pts, c).ok_or("degenerate star positions")?;
        wcs.crval = deproject(wcs.crval, off[0], off[1]);
        wcs.cd = cd;
    }
    let pairs = pair_up(wcs, stars, catalog, w, h, PAIR_PX);
    if pairs.len() < MIN_PAIRS {
        return Err(format!(
            "only {} catalogue stars matched the image (need {MIN_PAIRS})",
            pairs.len()
        ));
    }
    let sum: f64 = pairs
        .iter()
        .map(|&(ii, ci)| {
            let s = &catalog[ci];
            wcs.world_to_pixel(s.ra, s.dec)
                .map_or(f64::INFINITY, |[x, y]| {
                    (x - stars[ii].0).powi(2) + (y - stars[ii].1).powi(2)
                })
        })
        .sum();
    Ok((pairs.clone(), (sum / pairs.len() as f64).sqrt()))
}

fn as_star(x: f64, y: f64, flux: f64) -> Star {
    Star {
        x,
        y,
        flux,
        peak: 0.0,
        fwhm: 2.0,
        eccentricity: 0.0,
        snr: 100.0,
    }
}

/// Least-squares fit of `[ξ, η] = cd · [x − cx, y − cy] + [ξ₀, η₀]` on the pairs; returns the
/// matrix and the plane offset of the pixel (cx, cy).
fn fit_linear(pts: &[([f64; 2], [f64; 2])], c: [f64; 2]) -> Option<([[f64; 2]; 2], [f64; 2])> {
    // Normal equations of [dx dy 1] for each of ξ and η.
    let mut m = [[0f64; 3]; 3];
    let (mut bx, mut by) = ([0f64; 3], [0f64; 3]);
    for (p, q) in pts {
        let v = [p[0] - c[0], p[1] - c[1], 1.0];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += v[i] * v[j];
            }
            bx[i] += v[i] * q[0];
            by[i] += v[i] * q[1];
        }
    }
    let solve = |b: [f64; 3]| -> Option<[f64; 3]> {
        // Cramer's rule on the 3 × 3 system.
        let det = |a: [[f64; 3]; 3]| {
            a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
                - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
                + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
        };
        let d = det(m);
        if d.abs() < 1e-300 {
            return None;
        }
        let mut out = [0f64; 3];
        for (k, o) in out.iter_mut().enumerate() {
            let mut a = m;
            for (row, bv) in a.iter_mut().zip(b) {
                row[k] = bv;
            }
            *o = det(a) / d;
        }
        Some(out)
    };
    let (sx, sy) = (solve(bx)?, solve(by)?);
    Some(([[sx[0], sx[1]], [sy[0], sy[1]]], [sx[2], sy[2]]))
}

/// Solves the image (`stars` in pixels, brightest first, `w × h`) against `catalog` near
/// `hint`.
pub fn solve(
    stars: &[(f64, f64, f64)],
    w: usize,
    h: usize,
    catalog: &[CatalogStar],
    hint: Hint,
) -> Result<Solution, String> {
    if hint.scale_arcsec.is_nan() || hint.scale_arcsec <= 0.0 {
        return Err("no image scale in the headers (focal length and pixel size)".into());
    }
    let centre = [hint.ra, hint.dec];
    // Catalogue in pseudo-pixels at the hinted scale, brightest first.
    let deg_per_px = hint.scale_arcsec / 3600.0;
    let mut cat: Vec<(usize, [f64; 2])> = catalog
        .iter()
        .enumerate()
        .filter_map(|(i, s)| project(centre, s.ra, s.dec).map(|p| (i, p)))
        .collect();
    cat.sort_by(|a, b| catalog[a.0].g.total_cmp(&catalog[b.0].g));
    let reference: Vec<Star> = cat
        .iter()
        .map(|(i, p)| {
            as_star(
                p[0] / deg_per_px,
                p[1] / deg_per_px,
                10f64.powf(-0.4 * f64::from(catalog[*i].g)),
            )
        })
        .collect();
    let frame: Vec<Star> = stars.iter().map(|&(x, y, f)| as_star(x, y, f)).collect();
    let reg = register(
        &reference,
        &frame,
        &MatchOptions {
            kind: TransformKind::Similarity,
            max_stars: 40,
            refine_stars: 400,
            max_scale_change: 0.3,
            max_rms: 3.0,
            inlier_px: 4.0,
            ..MatchOptions::default()
        },
    )?;
    // reference (pseudo px) → frame (px); its inverse maps pixels to the plane.
    let inv = reg
        .transform
        .inverse()
        .ok_or("singular transform between catalogue and image")?;
    let c = [(w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0];
    let plane = |x: f64, y: f64| {
        let (u, v) = inv.apply(x, y);
        [u * deg_per_px, v * deg_per_px]
    };
    let [xi0, eta0] = plane(c[0], c[1]);
    let (px, py) = (plane(c[0] + 1.0, c[1]), plane(c[0], c[1] + 1.0));
    let linear = Wcs {
        crval: deproject(centre, xi0, eta0),
        crpix: c,
        cd: [[px[0] - xi0, py[0] - xi0], [px[1] - eta0, py[1] - eta0]],
        sip: None,
    };
    // Refinement on all catalogue stars that land in the image: linear first; then, with
    // enough pairs, linear + SIP distortion, kept when it lowers the RMS by 10 % (wide fields).
    let mut wcs = linear;
    let lin = refine(&mut wcs, stars, catalog, w, h, false);
    let mut best = lin.as_ref().ok().map(|(p, r)| (wcs, p.clone(), *r));
    if lin.as_ref().map_or(true, |(p, _)| p.len() >= SIP_MIN_PAIRS) {
        let mut trial = Wcs {
            sip: Some(Sip {
                order: 3,
                a: [0.0; 7],
                b: [0.0; 7],
            }),
            ..best.as_ref().map_or(linear, |b| b.0)
        };
        if let Ok((p, r)) = refine(&mut trial, stars, catalog, w, h, true)
            && p.len() >= SIP_MIN_PAIRS
            && best.as_ref().is_none_or(|b| r < 0.9 * b.2)
        {
            best = Some((trial, p, r));
        }
    }
    let (wcs, pairs, rms) = match (best, lin) {
        (Some(b), _) => b,
        (None, Err(e)) => return Err(e),
        (None, Ok(_)) => unreachable!("a linear result is always kept"),
    };
    if rms > MAX_RMS_PX {
        return Err(format!("solution too loose: RMS {rms:.2} px"));
    }
    let [ra, dec] = wcs.pixel_to_world(c[0], c[1]);
    let off = project([hint.ra, hint.dec], ra, dec).map_or(180.0, |p| p[0].hypot(p[1]));
    Ok(Solution {
        scale_arcsec: wcs.scale_arcsec(),
        wcs,
        pairs,
        rms_px: rms,
        hint_offset_deg: off,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic uniform numbers.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    #[test]
    fn solves_a_rotated_mirrored_field_from_a_rough_hint() {
        // A true WCS: 3.7"/px, rotated 30°, mirrored, centre (38.7, 61.6).
        let (w, h) = (1800usize, 1200usize);
        let s = 3.7 / 3600.0;
        let (cr, sr) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let truth = Wcs {
            crval: [38.7, 61.6],
            crpix: [899.5, 599.5],
            cd: [[-s * cr, s * sr], [s * sr, s * cr]],
            sip: None,
        };
        // A catalogue over a 2° cone; the image sees the stars in its frame.
        let mut r = Lcg(42);
        let catalog: Vec<CatalogStar> = (0..1500)
            .map(|_| {
                let xi = (r.next() - 0.5) * 3.0;
                let eta = (r.next() - 0.5) * 3.0;
                let [ra, dec] = deproject(truth.crval, xi, eta);
                CatalogStar {
                    ra,
                    dec,
                    g: (7.0 + 5.0 * r.next()) as f32,
                    bp: f32::NAN,
                    rp: f32::NAN,
                }
            })
            .collect();
        let mut stars: Vec<(f64, f64, f64)> = catalog
            .iter()
            .filter_map(|c| {
                let [x, y] = truth.world_to_pixel(c.ra, c.dec)?;
                ((0.0..w as f64).contains(&x) && (0.0..h as f64).contains(&y)).then(|| {
                    (
                        x + (r.next() - 0.5) * 0.3,
                        y + (r.next() - 0.5) * 0.3,
                        10f64.powf(-0.4 * f64::from(c.g)),
                    )
                })
            })
            .collect();
        stars.sort_by(|a, b| b.2.total_cmp(&a.2));
        // The header is 0.2° off and its scale 8 % wrong.
        let sol = solve(
            &stars,
            w,
            h,
            &catalog,
            Hint {
                ra: 38.95,
                dec: 61.75,
                scale_arcsec: 4.0,
            },
        )
        .unwrap();
        assert!(sol.pairs.len() > 100, "{} pairs", sol.pairs.len());
        assert!(sol.rms_px < 0.3, "rms {}", sol.rms_px);
        assert!((sol.scale_arcsec - 3.7).abs() < 0.01);
        for (x, y) in [(0.0, 0.0), (1799.0, 1199.0), (900.0, 100.0)] {
            let a = truth.pixel_to_world(x, y);
            let b = sol.wcs.pixel_to_world(x, y);
            let d = project(a, b[0], b[1]).unwrap();
            assert!(d[0].hypot(d[1]) * 3600.0 < 1.0, "{x} {y}: {d:?}");
        }
        assert_eq!(truth.rotation_deg().1, sol.wcs.rotation_deg().1);
        // No scale: refused with the reason.
        let bad = Hint {
            scale_arcsec: 0.0,
            ..Hint {
                ra: 38.7,
                dec: 61.6,
                scale_arcsec: 1.0,
            }
        };
        assert!(solve(&stars, w, h, &catalog, bad).is_err());
    }

    /// A wide field (8"/px, 4000 × 2600 px, 9° × 6°) with barrel distortion of about 6 px in
    /// the corners: a linear WCS cannot reach 1.5 px; with SIP terms the solution is within
    /// an arcsecond everywhere.
    #[test]
    fn a_distorted_wide_field_is_solved_with_sip_terms() {
        let (w, h) = (4000usize, 2600usize);
        let s = 8.0 / 3600.0;
        let k = -1.0e-9; // f = k·u·r², g = k·v·r²: -6 px at the corners
        let truth = Wcs {
            crval: [83.8, -5.4],
            crpix: [1999.5, 1299.5],
            cd: [[-s, 0.0], [0.0, s]],
            sip: Some(Sip {
                order: 3,
                a: [0.0, 0.0, 0.0, k, 0.0, k, 0.0],
                b: [0.0, 0.0, 0.0, 0.0, k, 0.0, k],
            }),
        };
        let mut r = Lcg(5);
        let catalog: Vec<CatalogStar> = (0..6000)
            .map(|_| {
                let xi = (r.next() - 0.5) * 12.0;
                let eta = (r.next() - 0.5) * 9.0;
                let [ra, dec] = deproject(truth.crval, xi, eta);
                CatalogStar {
                    ra,
                    dec,
                    g: (5.0 + 7.0 * r.next()) as f32,
                    bp: f32::NAN,
                    rp: f32::NAN,
                }
            })
            .collect();
        let mut stars: Vec<(f64, f64, f64)> = catalog
            .iter()
            .filter_map(|c| {
                let [x, y] = truth.world_to_pixel(c.ra, c.dec)?;
                ((0.0..w as f64).contains(&x) && (0.0..h as f64).contains(&y)).then(|| {
                    (
                        x + (r.next() - 0.5) * 0.3,
                        y + (r.next() - 0.5) * 0.3,
                        10f64.powf(-0.4 * f64::from(c.g)),
                    )
                })
            })
            .collect();
        stars.sort_by(|a, b| b.2.total_cmp(&a.2));
        let corner = truth.sip.unwrap().apply(2000.0, 1300.0);
        assert!(corner[0].hypot(corner[1]) > 5.0, "{corner:?}");
        let sol = solve(
            &stars,
            w,
            h,
            &catalog,
            Hint {
                ra: 84.0,
                dec: -5.2,
                scale_arcsec: 8.3,
            },
        )
        .unwrap();
        assert!(sol.wcs.sip.is_some(), "no distortion model");
        assert!(sol.rms_px < 0.3, "rms {}", sol.rms_px);
        for (x, y) in [
            (0.0, 0.0),
            (3999.0, 2599.0),
            (3999.0, 0.0),
            (2000.0, 1300.0),
        ] {
            let a = truth.pixel_to_world(x, y);
            let b = sol.wcs.pixel_to_world(x, y);
            let d = project(a, b[0], b[1]).unwrap();
            assert!(
                d[0].hypot(d[1]) * 3600.0 < 1.0,
                "{x} {y}: {:.2}\"",
                d[0].hypot(d[1]) * 3600.0
            );
        }
    }
}
