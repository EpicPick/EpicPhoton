//! Star correspondences and the reference → frame transform.
//!
//! 1. Triangles of the `max_stars` brightest stars of each list; each is described by the
//!    ratios of its sorted side lengths (`b/a`, `c/a`), invariant to translation, rotation,
//!    scale and mirror flips. Near-isosceles triangles, whose vertex labelling is ambiguous, and
//!    tiny triangles are skipped.
//! 2. Triangles with invariants within `tolerance` vote for their three vertex pairs; mutual
//!    best-voted pairs are the candidates.
//! 3. RANSAC, exhaustive and therefore deterministic: every pair of candidates defines a
//!    similarity (direct and mirrored); the hypothesis with the most candidates within
//!    `inlier_px` wins.
//! 4. Refinement: every star (up to `refine_stars`) is matched to its mutual nearest neighbour
//!    under the current transform, and the transform of the requested kind is refitted by least
//!    squares, three times with the inlier radius shrinking to `max(3·rms, 0.5) px`.
//!
//! A registration with fewer than `min_matches` stars is an error with its reason.

use crate::stars::Star;
use crate::transform::{Affine, PointPair, TransformKind, rms};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchOptions {
    pub kind: TransformKind,
    pub max_stars: usize,
    pub refine_stars: usize,
    pub tolerance: f64,
    pub inlier_px: f64,
    pub min_matches: usize,
    /// Largest accepted relative scale change (frames of one optical train: ≈ 0).
    pub max_scale_change: f64,
    /// Largest accepted RMS residual of the matched stars (px). Per-star residuals include
    /// centroid noise of faint stars and lens distortion (about 1 px on real DSLR frames); the
    /// transform itself is known to about `rms / √matches`.
    pub max_rms: f64,
}

impl Default for MatchOptions {
    fn default() -> Self {
        MatchOptions {
            kind: TransformKind::Similarity,
            max_stars: 35,
            refine_stars: 800,
            tolerance: 0.004,
            inlier_px: 3.0,
            min_matches: 8,
            max_scale_change: 0.2,
            max_rms: 2.0,
        }
    }
}

/// `transform` maps reference coordinates to frame coordinates (what reprojection samples).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Registration {
    pub transform: Affine,
    pub kind: TransformKind,
    pub matches: usize,
    /// RMS residual of the matched stars (px).
    pub rms: f64,
    /// Median of `frame flux / reference flux` over the matched stars: the photometric ratio
    /// (transparency, exposure) used by normalisation.
    pub flux_ratio: f64,
}

struct Triangle {
    inv: (f64, f64),
    /// Vertices opposite the longest, middle and shortest sides.
    v: [usize; 3],
}

fn triangles(stars: &[Star], k: usize) -> Vec<Triangle> {
    let n = stars.len().min(k);
    let mut out = Vec::with_capacity(n * n * n / 6);
    let d = |i: usize, j: usize| {
        ((stars[i].x - stars[j].x).powi(2) + (stars[i].y - stars[j].y).powi(2)).sqrt()
    };
    for i in 0..n {
        for j in i + 1..n {
            for l in j + 1..n {
                // Side opposite each vertex.
                let mut s = [(d(j, l), i), (d(i, l), j), (d(i, j), l)];
                s.sort_by(|a, b| b.0.total_cmp(&a.0));
                let (a, b, c) = (s[0].0, s[1].0, s[2].0);
                if a < 8.0 || (a - b) / a < 0.03 || (b - c) / a < 0.03 {
                    continue;
                }
                out.push(Triangle {
                    inv: (b / a, c / a),
                    v: [s[0].1, s[1].1, s[2].1],
                });
            }
        }
    }
    out.sort_by(|a, b| a.inv.0.total_cmp(&b.inv.0));
    out
}

/// Candidate (reference, frame) index pairs from triangle votes.
fn candidates(reference: &[Star], frame: &[Star], o: &MatchOptions) -> Vec<(usize, usize)> {
    let rt = triangles(reference, o.max_stars);
    let ft = triangles(frame, o.max_stars);
    let (nr, nf) = (
        reference.len().min(o.max_stars),
        frame.len().min(o.max_stars),
    );
    let mut votes = vec![0u32; nr * nf];
    for t in &ft {
        let lo = rt.partition_point(|r| r.inv.0 < t.inv.0 - o.tolerance);
        for r in &rt[lo..] {
            if r.inv.0 > t.inv.0 + o.tolerance {
                break;
            }
            if (r.inv.1 - t.inv.1).abs() <= o.tolerance {
                for k in 0..3 {
                    votes[r.v[k] * nf + t.v[k]] += 1;
                }
            }
        }
    }
    let mut out = Vec::new();
    for i in 0..nr {
        let row = &votes[i * nf..(i + 1) * nf];
        let Some((j, &best)) = row
            .iter()
            .enumerate()
            .max_by_key(|&(j, v)| (*v, std::cmp::Reverse(j)))
        else {
            continue;
        };
        let column_best = (0..nr).map(|r| votes[r * nf + j]).max().unwrap_or(0);
        if best >= 2 && best == column_best {
            out.push((i, j));
        }
    }
    out
}

fn points(reference: &[Star], frame: &[Star], idx: &[(usize, usize)]) -> Vec<PointPair> {
    idx.iter()
        .map(|&(i, j)| ((reference[i].x, reference[i].y), (frame[j].x, frame[j].y)))
        .collect()
}

/// Mutual nearest-neighbour matches (reference index, frame index) of `T(reference)` in
/// `frame` within `radius` px.
fn match_all(reference: &[Star], frame: &[Star], t: &Affine, radius: f64) -> Vec<(usize, usize)> {
    let cell = radius.max(1.0);
    let mut grid: std::collections::HashMap<(i64, i64), Vec<usize>> =
        std::collections::HashMap::new();
    for (j, s) in frame.iter().enumerate() {
        grid.entry(((s.x / cell).floor() as i64, (s.y / cell).floor() as i64))
            .or_default()
            .push(j);
    }
    let nearest = |x: f64, y: f64| -> Option<(usize, f64)> {
        let (cx, cy) = ((x / cell).floor() as i64, (y / cell).floor() as i64);
        let mut best: Option<(usize, f64)> = None;
        for gy in cy - 1..=cy + 1 {
            for gx in cx - 1..=cx + 1 {
                for &j in grid.get(&(gx, gy)).into_iter().flatten() {
                    let d = (frame[j].x - x).powi(2) + (frame[j].y - y).powi(2);
                    if d <= radius * radius && best.is_none_or(|b| d < b.1) {
                        best = Some((j, d));
                    }
                }
            }
        }
        best
    };
    let mut best_for_frame: std::collections::HashMap<usize, (usize, f64)> =
        std::collections::HashMap::new();
    let mut proposals = Vec::new();
    for (i, s) in reference.iter().enumerate() {
        let (x, y) = t.apply(s.x, s.y);
        if let Some((j, d)) = nearest(x, y) {
            proposals.push((i, j));
            let e = best_for_frame.entry(j).or_insert((i, d));
            if d < e.1 {
                *e = (i, d);
            }
        }
    }
    proposals
        .into_iter()
        .filter(|&(i, j)| best_for_frame.get(&j).is_some_and(|b| b.0 == i))
        .collect()
}

/// Registers `frame` onto `reference` (stars sorted by decreasing flux, as `analyze` returns).
pub fn register(
    reference: &[Star],
    frame: &[Star],
    o: &MatchOptions,
) -> Result<Registration, String> {
    if reference.len() < 3 || frame.len() < 3 {
        return Err(format!(
            "too few stars to register ({} in the reference, {} in the frame)",
            reference.len(),
            frame.len()
        ));
    }
    let cand = candidates(reference, frame, o);
    if cand.len() < 2 {
        return Err("no consistent star pattern found between the frame and the reference".into());
    }
    let pts: Vec<PointPair> = cand
        .iter()
        .map(|&(i, j)| ((reference[i].x, reference[i].y), (frame[j].x, frame[j].y)))
        .collect();
    let flip = Affine {
        d: -1.0,
        ..Affine::IDENTITY
    };
    let flipped = |pair: PointPair| (((pair.0).0, -(pair.0).1), pair.1);
    let mut best: Option<(usize, Affine)> = None;
    for p in 0..pts.len() {
        for q in p + 1..pts.len() {
            let direct = similarity_two(&[pts[p], pts[q]]);
            let mirrored =
                similarity_two(&[flipped(pts[p]), flipped(pts[q])]).map(|t| t.compose(&flip));
            for t in [direct, mirrored].into_iter().flatten() {
                let inliers = pts
                    .iter()
                    .filter(|&&((x, y), (u, v))| {
                        let (px, py) = t.apply(x, y);
                        (px - u).powi(2) + (py - v).powi(2) <= o.inlier_px * o.inlier_px
                    })
                    .count();
                if best.is_none_or(|b| inliers > b.0) {
                    best = Some((inliers, t));
                }
            }
        }
    }
    let Some((_, mut t)) = best.filter(|b| b.0 >= 3) else {
        return Err("star candidates do not agree on any transform".into());
    };
    let r_ref = &reference[..reference.len().min(o.refine_stars)];
    let r_frm = &frame[..frame.len().min(o.refine_stars)];
    let mut radius = o.inlier_px;
    for _ in 0..3 {
        let pairs = points(r_ref, r_frm, &match_all(r_ref, r_frm, &t, radius));
        let Some(f) = Affine::fit(&pairs, o.kind) else {
            break;
        };
        t = f;
        radius = (3.0 * rms(&t, &pairs)).clamp(0.5, o.inlier_px);
    }
    let idx = match_all(r_ref, r_frm, &t, radius.max(o.inlier_px * 0.5));
    let pairs = points(r_ref, r_frm, &idx);
    if pairs.len() < o.min_matches {
        return Err(format!(
            "only {} stars matched (at least {} required)",
            pairs.len(),
            o.min_matches
        ));
    }
    if let Some(f) = Affine::fit(&pairs, o.kind) {
        t = f;
    }
    let (scale, _) = t.scale_rotation();
    let fit = rms(&t, &pairs);
    if (scale - 1.0).abs() > o.max_scale_change || fit.is_nan() || fit > o.max_rms {
        return Err(format!(
            "implausible solution (scale {scale:.3}, residual {fit:.2} px over {} stars); the frame does not show the reference field",
            pairs.len()
        ));
    }
    let mut ratios: Vec<f32> = idx
        .iter()
        .filter(|&&(i, _)| r_ref[i].flux > 0.0)
        .map(|&(i, j)| (r_frm[j].flux / r_ref[i].flux) as f32)
        .filter(|r| r.is_finite() && *r > 0.0)
        .collect();
    Ok(Registration {
        transform: t,
        kind: o.kind,
        matches: pairs.len(),
        rms: fit,
        flux_ratio: photon_processing::stats::median_in_place(&mut ratios),
    })
}

/// The direct similarity through exactly two point pairs.
fn similarity_two(p: &[PointPair; 2]) -> Option<Affine> {
    let ((x0, y0), (u0, v0)) = p[0];
    let ((x1, y1), (u1, v1)) = p[1];
    let (dx, dy, du, dv) = (x1 - x0, y1 - y0, u1 - u0, v1 - v0);
    let n = dx * dx + dy * dy;
    if n < 1e-12 {
        return None;
    }
    let pp = (dx * du + dy * dv) / n;
    let qq = (dx * dv - dy * du) / n;
    Some(Affine {
        a: pp,
        b: -qq,
        c: qq,
        d: pp,
        tx: u0 - (pp * x0 - qq * y0),
        ty: v0 - (qq * x0 + pp * y0),
    })
}

#[cfg(test)]
#[path = "matching_tests.rs"]
mod tests;
