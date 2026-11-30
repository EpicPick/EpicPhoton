//! Blind plate solving (ADR-011): where an image points without any hint, by geometric hashing
//! of star quadrilaterals (Lang et al. 2010, the astrometry.net method).
//!
//! **Index** ([`QuadIndex::build`]): for each size band (pair distance |AB| from [`BANDS`]`[b]`
//! to twice that), the brightest [`PER_CELL`] stars per sky cell of that size; for each star A
//! and each of its [`NEIGHBOURS`] brightest partners B in the band, the two brightest other
//! stars C, D within the circle of diameter AB form a quad. Its **code** is C and D in the
//! frame where A = (0, 0) and B = (1, 1), made canonical (x_C + x_D ≤ 1, x_C ≤ x_D):
//! invariant under translation, rotation and scale. Codes are hashed on a 4-D grid.
//!
//! **Search** ([`QuadIndex::candidates`]): the same quads among the image's brightest stars,
//! coded directly and mirrored (a mirrored image swaps the two coordinates); every index code
//! within [`TOLERANCE`] gives a similarity from the image to the sky's tangent plane, hence a
//! centre and a scale. Hypotheses are pooled by position and scale; the most voted come first.
//! They are **hypotheses**: the caller verifies each with the hinted solver ([`crate::solve`]),
//! which pairs every catalogue star of the field.
//!
//! The index holds what the catalogue holds: with Gaia to G 12 (≈ 75 stars per square degree)
//! fields from about 0.7° across are solvable; smaller fields need a deeper catalogue.

use crate::solve::CatalogStar;
use crate::wcs::{deproject, project};
use std::collections::HashMap;

/// Pair distances |AB| of the index's size bands: from each value to twice it (degrees).
pub const BANDS: [f64; 5] = [0.5, 1.0, 2.0, 4.0, 8.0];
/// Brightest stars kept per cell (cell side: the band's smallest |AB|).
const PER_CELL: usize = 3;
/// Partners B per star A and band.
const NEIGHBOURS: usize = 4;
/// Largest code distance (each coordinate) for a match.
pub const TOLERANCE: f64 = 0.012;
/// Code grid step for hashing.
const GRID: f64 = 0.025;
/// Image stars used (brightest first).
const IMAGE_STARS: usize = 30;
/// Stars inside the AB circle combined into quads (brightest first): any two of them, so a
/// swap of brightness order between the image and the catalogue still gives a common quad.
const INSIDE: usize = 3;

/// The pairs (i, j), i < j < n.
fn pairs_of(n: usize) -> Vec<(usize, usize)> {
    (0..n)
        .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
        .collect()
}

type Code = [f64; 4];
/// Codes are stored in single precision (the match tolerance is 0.012).
type StoredCode = [f32; 4];

/// A quad of the index: its four stars (A, B, C, D in canonical order) and its code.
struct Quad {
    stars: [u32; 4],
    code: StoredCode,
}

pub struct QuadIndex {
    stars: Vec<CatalogStar>,
    quads: Vec<Quad>,
    grid: HashMap<[i16; 4], Vec<u32>>,
}

/// A pointing hypothesis: image centre, scale and how many quads agree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub ra: f64,
    pub dec: f64,
    pub scale_arcsec: f64,
    pub mirrored: bool,
    pub votes: usize,
}

type C64 = (f64, f64);

fn sub(a: C64, b: C64) -> C64 {
    (a.0 - b.0, a.1 - b.1)
}
fn mul(a: C64, b: C64) -> C64 {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}
fn div(a: C64, b: C64) -> C64 {
    let d = b.0 * b.0 + b.1 * b.1;
    ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
}

/// The canonical code of four points (A, B the pair, C, D inside its circle) and the order of
/// the points it implies.
fn code_of(p: [C64; 4]) -> (Code, [usize; 4]) {
    let frame = |z: C64, a: C64, b: C64| mul(div(sub(z, a), sub(b, a)), (1.0, 1.0));
    let (mut ia, mut ib, mut ic, mut id) = (0, 1, 2, 3);
    let mut c = frame(p[2], p[0], p[1]);
    let mut d = frame(p[3], p[0], p[1]);
    if c.0 + d.0 > 1.0 {
        // Swap A and B: (x, y) → (1 − x, 1 − y).
        std::mem::swap(&mut ia, &mut ib);
        c = (1.0 - c.0, 1.0 - c.1);
        d = (1.0 - d.0, 1.0 - d.1);
    }
    if c.0 > d.0 {
        std::mem::swap(&mut ic, &mut id);
        std::mem::swap(&mut c, &mut d);
    }
    ([c.0, c.1, d.0, d.1], [ia, ib, ic, id])
}

fn cell_key(code: &Code) -> [i16; 4] {
    code.map(|v| (v / GRID).floor() as i16)
}

impl QuadIndex {
    /// Builds the index of `stars` (positions in degrees, G magnitude for brightness).
    pub fn build(stars: Vec<CatalogStar>) -> QuadIndex {
        let mut quads = Vec::new();
        for &band in &BANDS {
            build_band(&stars, band, &mut quads);
        }
        let mut grid: HashMap<[i16; 4], Vec<u32>> = HashMap::new();
        for (i, q) in quads.iter().enumerate() {
            grid.entry(cell_key(&q.code.map(f64::from)))
                .or_default()
                .push(i as u32);
        }
        QuadIndex { stars, quads, grid }
    }

    pub fn len(&self) -> usize {
        self.quads.len()
    }

    pub fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }

    fn matches(&self, code: &Code) -> Vec<u32> {
        let k = cell_key(code);
        let mut out = Vec::new();
        for o in 0..81 {
            let off = [o % 3, (o / 3) % 3, (o / 9) % 3, o / 27].map(|v| v as i16 - 1);
            let key = [k[0] + off[0], k[1] + off[1], k[2] + off[2], k[3] + off[3]];
            if let Some(list) = self.grid.get(&key) {
                for &q in list {
                    let c = &self.quads[q as usize].code;
                    if (0..4).all(|j| (f64::from(c[j]) - code[j]).abs() <= TOLERANCE) {
                        out.push(q);
                    }
                }
            }
        }
        out
    }

    /// Pointing hypotheses for an image of `w × h` px whose stars are `(x, y, flux)`, most
    /// voted first; scales outside `scale_range` ("/px) are dropped.
    pub fn candidates(
        &self,
        image: &[(f64, f64, f64)],
        w: usize,
        h: usize,
        scale_range: (f64, f64),
    ) -> Vec<Candidate> {
        let mut pts: Vec<(f64, f64, f64)> = image.to_vec();
        pts.sort_by(|a, b| b.2.total_cmp(&a.2));
        pts.truncate(IMAGE_STARS);
        let n = pts.len();
        let mut hyps: Vec<Candidate> = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                let (a, b) = ((pts[i].0, pts[i].1), (pts[j].0, pts[j].1));
                let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let r2 = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)) / 4.0;
                // The two brightest other stars inside the circle (pts is brightest first).
                let inside: Vec<usize> = (0..n)
                    .filter(|&k| k != i && k != j)
                    .filter(|&k| (pts[k].0 - mid.0).powi(2) + (pts[k].1 - mid.1).powi(2) < r2)
                    .take(INSIDE)
                    .collect();
                for (ci, di) in pairs_of(inside.len()) {
                    let idx = [i, j, inside[ci], inside[di]];
                    for mirrored in [false, true] {
                        let z = idx.map(|k| {
                            if mirrored {
                                (pts[k].0, -pts[k].1)
                            } else {
                                (pts[k].0, pts[k].1)
                            }
                        });
                        let (code, order) = code_of(z);
                        for q in self.matches(&code) {
                            let quad = &self.quads[q as usize];
                            let img = order.map(|o| z[o]);
                            if let Some(c) = self.hypothesis(quad, img, w, h, mirrored)
                                && (scale_range.0..=scale_range.1).contains(&c.scale_arcsec)
                            {
                                hyps.push(c);
                            }
                        }
                    }
                }
            }
        }
        pool(hyps)
    }

    /// The similarity from the image points (canonical order) to the quad's tangent plane,
    /// applied to the image centre.
    fn hypothesis(
        &self,
        quad: &Quad,
        img: [C64; 4],
        w: usize,
        h: usize,
        mirrored: bool,
    ) -> Option<Candidate> {
        let s = quad.stars.map(|i| &self.stars[i as usize]);
        let tangent = [
            (s[0].ra + angle_mid(s[0].ra, s[1].ra)).rem_euclid(360.0),
            (s[0].dec + s[1].dec) / 2.0,
        ];
        let sky: Vec<C64> = s
            .iter()
            .map(|st| project(tangent, st.ra, st.dec).map(|p| (p[0], p[1])))
            .collect::<Option<_>>()?;
        // Least-squares similarity z_sky = k · z_img + t (complex).
        let mi = img
            .iter()
            .fold((0.0, 0.0), |a, z| (a.0 + z.0 / 4.0, a.1 + z.1 / 4.0));
        let ms = sky
            .iter()
            .fold((0.0, 0.0), |a, z| (a.0 + z.0 / 4.0, a.1 + z.1 / 4.0));
        let (mut num, mut den) = ((0.0, 0.0), 0.0);
        for (zi, zs) in img.iter().zip(&sky) {
            let di = sub(*zi, mi);
            let ds = sub(*zs, ms);
            num = (
                num.0 + ds.0 * di.0 + ds.1 * di.1,
                num.1 + ds.1 * di.0 - ds.0 * di.1,
            );
            den += di.0 * di.0 + di.1 * di.1;
        }
        if den <= 0.0 {
            return None;
        }
        let k = (num.0 / den, num.1 / den);
        let t = sub(ms, mul(k, mi));
        // Residual: a true match fits within a small fraction of the quad's size.
        let size = den.sqrt() * (k.0 * k.0 + k.1 * k.1).sqrt();
        let rms = (img
            .iter()
            .zip(&sky)
            .map(|(zi, zs)| {
                let p = sub(*zs, (mul(k, *zi).0 + t.0, mul(k, *zi).1 + t.1));
                p.0 * p.0 + p.1 * p.1
            })
            .sum::<f64>()
            / 4.0)
            .sqrt();
        if rms > 0.02 * size {
            return None;
        }
        let centre_img = if mirrored {
            (w as f64 / 2.0, -(h as f64) / 2.0)
        } else {
            (w as f64 / 2.0, h as f64 / 2.0)
        };
        let c = mul(k, centre_img);
        let [ra, dec] = deproject(tangent, c.0 + t.0, c.1 + t.1);
        Some(Candidate {
            ra,
            dec,
            scale_arcsec: (k.0 * k.0 + k.1 * k.1).sqrt() * 3600.0,
            mirrored,
            votes: 1,
        })
    }
}

/// Half the signed RA difference from `a` to `b` (wrapping at 0°/360°).
fn angle_mid(a: f64, b: f64) -> f64 {
    ((b - a + 540.0).rem_euclid(360.0) - 180.0) / 2.0
}

/// Hypotheses within 0.1° and 2 % of scale of each other count as one, with their votes.
fn pool(hyps: Vec<Candidate>) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for h in hyps {
        match out.iter_mut().find(|c| {
            c.mirrored == h.mirrored
                && crate::wcs::separation_deg(c.ra, c.dec, h.ra, h.dec) < 0.1
                && (c.scale_arcsec / h.scale_arcsec - 1.0).abs() < 0.02
        }) {
            Some(c) => c.votes += 1,
            None => out.push(h),
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.votes));
    out
}

/// The quads of one size band (module documentation).
fn build_band(stars: &[CatalogStar], band: f64, quads: &mut Vec<Quad>) {
    // Cells of side `band` on the sphere: declination rows, RA bins as wide on the sky.
    let rows = (180.0 / band).ceil() as usize;
    let bins = |row: usize| -> usize {
        let mid = -90.0 + (row as f64 + 0.5) * band;
        ((360.0 * mid.to_radians().cos() / band).floor() as usize).max(1)
    };
    let cell_of = |ra: f64, dec: f64| -> (usize, usize) {
        let row = (((dec + 90.0) / band).floor() as usize).min(rows - 1);
        let n = bins(row);
        (
            row,
            ((ra.rem_euclid(360.0) / 360.0 * n as f64).floor() as usize).min(n - 1),
        )
    };
    let mut cells: HashMap<(usize, usize), Vec<u32>> = HashMap::new();
    for (i, s) in stars.iter().enumerate() {
        if s.g.is_finite() {
            cells
                .entry(cell_of(s.ra, s.dec))
                .or_default()
                .push(i as u32);
        }
    }
    // The brightest few per cell (pairs A, B); C, D come from every star.
    let mut kept: HashMap<(usize, usize), Vec<u32>> = HashMap::new();
    for (k, v) in &mut cells {
        v.sort_by(|a, b| stars[*a as usize].g.total_cmp(&stars[*b as usize].g));
        kept.insert(*k, v.iter().copied().take(PER_CELL).collect());
    }
    // Stars of `set`'s cells around a position, within `radius` degrees.
    let near_in =
        |set: &HashMap<(usize, usize), Vec<u32>>, ra: f64, dec: f64, radius: f64| -> Vec<u32> {
            let mut out = Vec::new();
            let span = (radius / band).ceil() as i64 + 1;
            let (row, _) = cell_of(ra, dec);
            for dr in -span..=span {
                let r = row as i64 + dr;
                if r < 0 || r >= rows as i64 {
                    continue;
                }
                let r = r as usize;
                let n = bins(r);
                let mid = -90.0 + (r as f64 + 0.5) * band;
                let half_ra = if mid.abs() > 89.0 {
                    180.0
                } else {
                    ((radius + band) / mid.to_radians().cos()).min(180.0)
                };
                let lo = ((ra - half_ra).rem_euclid(360.0) / 360.0 * n as f64).floor() as i64;
                let count = ((2.0 * half_ra / 360.0 * n as f64).ceil() as i64 + 2).min(n as i64);
                for k in 0..count {
                    let bin = (lo + k).rem_euclid(n as i64) as usize;
                    if let Some(v) = set.get(&(r, bin)) {
                        out.extend(v.iter().copied().filter(|&i| {
                            let s = &stars[i as usize];
                            crate::wcs::separation_deg(ra, dec, s.ra, s.dec) <= radius
                        }));
                    }
                }
            }
            out.sort_unstable();
            out.dedup();
            out
        };
    let bright =
        |v: &mut Vec<u32>| v.sort_by(|a, b| stars[*a as usize].g.total_cmp(&stars[*b as usize].g));
    let mut all: Vec<u32> = kept.values().flatten().copied().collect();
    all.sort_unstable();
    // Every star A is independent: built concurrently, in a deterministic order.
    use rayon::prelude::*;
    let built: Vec<Vec<Quad>> = all
        .par_iter()
        .map(|&a| {
            let mut out = Vec::new();
            let sa = &stars[a as usize];
            let mut partners: Vec<u32> = near_in(&kept, sa.ra, sa.dec, 2.0 * band)
                .into_iter()
                .filter(|&b| {
                    let sb = &stars[b as usize];
                    let d = crate::wcs::separation_deg(sa.ra, sa.dec, sb.ra, sb.dec);
                    b > a && (band..2.0 * band).contains(&d)
                })
                .collect();
            bright(&mut partners);
            partners.truncate(NEIGHBOURS);
            for b in partners {
                let sb = &stars[b as usize];
                let mid_ra = (sa.ra + angle_mid(sa.ra, sb.ra)).rem_euclid(360.0);
                let mid_dec = (sa.dec + sb.dec) / 2.0;
                let r = crate::wcs::separation_deg(sa.ra, sa.dec, sb.ra, sb.dec) / 2.0;
                let mut inside: Vec<u32> = near_in(&cells, mid_ra, mid_dec, r)
                    .into_iter()
                    .filter(|&c| c != a && c != b)
                    .collect();
                bright(&mut inside);
                inside.truncate(INSIDE);
                for (ci, di) in pairs_of(inside.len()) {
                    let ids = [a, b, inside[ci], inside[di]];
                    let Some(pts) = ids
                        .iter()
                        .map(|&i| {
                            let s = &stars[i as usize];
                            project([mid_ra, mid_dec], s.ra, s.dec).map(|p| (p[0], p[1]))
                        })
                        .collect::<Option<Vec<C64>>>()
                    else {
                        continue;
                    };
                    let (code, order) = code_of([pts[0], pts[1], pts[2], pts[3]]);
                    out.push(Quad {
                        stars: order.map(|o| ids[o]),
                        code: code.map(|v| v as f32),
                    });
                }
            }
            out
        })
        .collect();
    quads.extend(built.into_iter().flatten());
}

#[cfg(test)]
#[path = "blind_tests.rs"]
mod tests;
