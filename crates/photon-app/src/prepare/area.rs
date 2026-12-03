//! The area covered by every registered frame, as a convex polygon in reference coordinates.
//!
//! Each frame covers the quadrilateral of its own rectangle mapped into the reference grid by
//! the inverse of its reference → frame transform. The common area is the intersection of the
//! reference rectangle with every quadrilateral (Sutherland–Hodgman clipping of convex
//! polygons). Normalisation statistics are measured there only, so every frame is compared on
//! the same sky (ADR-008).

use photon_registration::Affine;

pub type Polygon = Vec<(f64, f64)>;

fn signed_area(p: &Polygon) -> f64 {
    (0..p.len())
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        * 0.5
}

/// Rectangle `[0, w−1] × [0, h−1]` as a counter-clockwise polygon (pixel centres).
pub fn rect(w: u64, h: u64) -> Polygon {
    let (x1, y1) = ((w.max(1) - 1) as f64, (h.max(1) - 1) as f64);
    vec![(0.0, 0.0), (x1, 0.0), (x1, y1), (0.0, y1)]
}

/// The quadrilateral a frame of `w × h` covers in reference coordinates, counter-clockwise.
pub fn coverage(ref_to_frame: &Affine, w: u64, h: u64) -> Option<Polygon> {
    let inv = ref_to_frame.inverse()?;
    let mut q: Polygon = rect(w, h)
        .into_iter()
        .map(|(x, y)| inv.apply(x, y))
        .collect();
    if signed_area(&q) < 0.0 {
        q.reverse(); // a mirror flip reverses the orientation
    }
    Some(q)
}

/// Intersection of two convex counter-clockwise polygons.
pub fn clip(subject: &Polygon, clipper: &Polygon) -> Polygon {
    let mut out = subject.clone();
    for i in 0..clipper.len() {
        if out.is_empty() {
            break;
        }
        let (a, b) = (clipper[i], clipper[(i + 1) % clipper.len()]);
        let inside = |p: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= -1e-9;
        let cross = |p: (f64, f64), q: (f64, f64)| {
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let (ex, ey) = (b.0 - a.0, b.1 - a.1);
            let den = dx * ey - dy * ex;
            if den.abs() < 1e-15 {
                return p;
            }
            let t = ((a.0 - p.0) * ey - (a.1 - p.1) * ex) / den;
            (p.0 + t * dx, p.1 + t * dy)
        };
        let input = std::mem::take(&mut out);
        for j in 0..input.len() {
            let (p, q) = (input[j], input[(j + 1) % input.len()]);
            match (inside(p), inside(q)) {
                (true, true) => out.push(q),
                (true, false) => out.push(cross(p, q)),
                (false, true) => {
                    out.push(cross(p, q));
                    out.push(q);
                }
                (false, false) => {}
            }
        }
    }
    out
}

/// A polygon in reference coordinates mapped into a frame through its reference → frame
/// transform (an affine map keeps it convex), counter-clockwise.
pub fn map(poly: &Polygon, ref_to_frame: &Affine) -> Polygon {
    let mut q: Polygon = poly
        .iter()
        .map(|&(x, y)| ref_to_frame.apply(x, y))
        .collect();
    if q.len() >= 3 && signed_area(&q) < 0.0 {
        q.reverse();
    }
    q
}

/// Inclusive pixel columns of row `y` inside a convex polygon, if any.
pub fn row_span(poly: &Polygon, y: f64, width: u64) -> Option<(usize, usize)> {
    if poly.len() < 3 {
        return None;
    }
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (ymin, ymax) = (a.1.min(b.1), a.1.max(b.1));
        if y < ymin || y > ymax {
            continue;
        }
        if (b.1 - a.1).abs() < 1e-12 {
            lo = lo.min(a.0.min(b.0));
            hi = hi.max(a.0.max(b.0));
        } else {
            let x = a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0);
            lo = lo.min(x);
            hi = hi.max(x);
        }
    }
    let x0 = lo.ceil().max(0.0);
    let x1 = hi.floor().min(width as f64 - 1.0);
    (x0 <= x1).then_some((x0 as usize, x1 as usize))
}

/// The largest axis-aligned rectangle `(x, y, width, height)` inside a convex polygon among
/// those trimmed symmetrically in rows, shrunk by `margin` px on every side (interpolation
/// and demosaicing borders). `None` when nothing remains.
pub fn inner_rect(poly: &Polygon, width: u64, height: u64, margin: u64) -> Option<[u64; 4]> {
    let spans: Vec<Option<(usize, usize)>> = (0..height)
        .map(|y| row_span(poly, y as f64, width))
        .collect();
    let rows: Vec<usize> = (0..height as usize)
        .filter(|&y| spans[y].is_some())
        .collect();
    let (&first, &last) = (rows.first()?, rows.last()?);
    let mut best: Option<([u64; 4], u64)> = None;
    for k in 0..=(last - first) / 4 {
        let (top, bottom) = (first + k, last - k);
        if top > bottom {
            break;
        }
        let (mut l, mut r) = (0usize, usize::MAX);
        let mut ok = true;
        for s in &spans[top..=bottom] {
            match s {
                Some((a, b)) => {
                    l = l.max(*a);
                    r = r.min(*b);
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || l + 2 * margin as usize >= r || top + 2 * margin as usize >= bottom {
            continue;
        }
        let rect = [
            l as u64 + margin,
            top as u64 + margin,
            (r - l) as u64 + 1 - 2 * margin,
            (bottom - top) as u64 + 1 - 2 * margin,
        ];
        let area = rect[2] * rect[3];
        if best.is_none_or(|b| area > b.1) {
            best = Some((rect, area));
        }
    }
    best.map(|b| b.0)
}

/// The largest axis-aligned rectangle `(x, y, width, height)` of a `width × height` grid where
/// at least `min_frames` of the frame quadrilaterals `polys` overlap, shrunk by `margin` px on
/// every side. Coverage is counted on sample points every `step` px (per row: each convex
/// polygon covers one span, accumulated with a difference array); the rectangle is the
/// maximal one of the thresholded sample grid (largest rectangle in a histogram, row by row).
/// With `min_frames` half of the frames, the noise at the crop's edge is at most √2 times the
/// noise where every frame overlaps; with field rotation (alt-az mounts) this keeps far more
/// of the field than the area every frame covers.
pub fn covered_rect(
    polys: &[Polygon],
    width: u64,
    height: u64,
    min_frames: usize,
    step: u64,
    margin: u64,
) -> Option<[u64; 4]> {
    let step = step.max(1);
    if width == 0 || height == 0 {
        return None;
    }
    // Samples at 0, step, 2·step… and on the last pixel of each axis.
    let cells = |n: u64| ((n - 1).div_ceil(step) + 1) as usize;
    let at = |c: usize, n: u64| (c as u64 * step).min(n - 1);
    let (gw, gh) = (cells(width), cells(height));
    if gw == 0 || gh == 0 || min_frames == 0 {
        return None;
    }
    let mut count = vec![0u32; gw * gh];
    let mut diff = vec![0i64; gw + 1];
    for gy in 0..gh {
        diff.iter_mut().for_each(|d| *d = 0);
        for p in polys {
            if let Some((a, b)) = row_span(p, at(gy, height) as f64, width) {
                let c0 = (a as u64).div_ceil(step) as usize;
                let c1 = if b as u64 == width - 1 {
                    gw - 1
                } else {
                    b / step as usize
                };
                if c0 <= c1 && c1 < gw {
                    diff[c0] += 1;
                    diff[c1 + 1] -= 1;
                }
            }
        }
        let mut acc = 0i64;
        for gx in 0..gw {
            acc += diff[gx];
            count[gy * gw + gx] = acc as u32;
        }
    }
    // Largest rectangle of cells with count ≥ min_frames.
    let mut heights = vec![0usize; gw];
    let mut best: Option<(usize, [usize; 4])> = None; // area in cells, [c0, r0, c1, r1]
    for gy in 0..gh {
        for gx in 0..gw {
            heights[gx] = if count[gy * gw + gx] as usize >= min_frames {
                heights[gx] + 1
            } else {
                0
            };
        }
        let mut stack: Vec<usize> = Vec::new();
        for gx in 0..=gw {
            let hcur = if gx < gw { heights[gx] } else { 0 };
            while let Some(&top) = stack.last() {
                if heights[top] <= hcur {
                    break;
                }
                stack.pop();
                let hgt = heights[top];
                let left = stack.last().map_or(0, |&l| l + 1);
                let wcells = gx - left;
                if hgt > 0 && wcells > 0 && best.is_none_or(|b| hgt * wcells > b.0) {
                    best = Some((hgt * wcells, [left, gy + 1 - hgt, gx - 1, gy]));
                }
            }
            stack.push(gx);
        }
    }
    let [c0, r0, c1, r1] = best?.1;
    let (x0, y0) = (at(c0, width) + margin, at(r0, height) + margin);
    let x1 = at(c1, width).checked_sub(margin)?;
    let y1 = at(r1, height).checked_sub(margin)?;
    (x1 > x0 && y1 > y0).then(|| [x0, y0, x1 - x0 + 1, y1 - y0 + 1])
}

/// Pixel count of a polygon over a `width × height` grid.
pub fn pixels(poly: &Polygon, width: u64, height: u64) -> u64 {
    (0..height)
        .filter_map(|y| row_span(poly, y as f64, width))
        .map(|(a, b)| (b - a + 1) as u64)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_and_flipped_frames_intersect_correctly() {
        let full = rect(100, 80);
        let shift = Affine {
            tx: 10.0,
            ty: -5.0,
            ..Affine::IDENTITY
        };
        // ref → frame shift (+10, −5): the frame covers reference x ∈ [−10, 89], y ∈ [5, 84].
        let c = clip(&full, &coverage(&shift, 100, 80).unwrap());
        assert_eq!(pixels(&c, 100, 80), 90 * 75);
        let flip = Affine {
            a: -1.0,
            d: -1.0,
            tx: 99.0,
            ty: 79.0,
            ..Affine::IDENTITY
        };
        let c = clip(&full, &coverage(&flip, 100, 80).unwrap());
        assert_eq!(
            pixels(&c, 100, 80),
            100 * 80,
            "a meridian flip covers the same field"
        );
        assert_eq!(row_span(&c, 10.0, 100), Some((0, 99)));
        let c = clip(&full, &coverage(&shift, 100, 80).unwrap());
        assert_eq!(inner_rect(&c, 100, 80, 2), Some([2, 7, 86, 71]));
    }

    /// Rotation by `deg` about the centre of a `w × h` frame (reference → frame).
    fn rotation(deg: f64, w: f64, h: f64) -> Affine {
        let (s, c) = deg.to_radians().sin_cos();
        let (cx, cy) = ((w - 1.0) / 2.0, (h - 1.0) / 2.0);
        Affine {
            a: c,
            b: -s,
            c: s,
            d: c,
            tx: cx - c * cx + s * cy,
            ty: cy - s * cx - c * cy,
        }
    }

    #[test]
    fn half_coverage_keeps_more_of_a_rotating_field() {
        let (w, h) = (400u64, 800u64);
        // Field rotation of an alt-az mount: −9° … +9° in 1° steps, 19 frames.
        let polys: Vec<Polygon> = (-9..=9)
            .map(|d| coverage(&rotation(f64::from(d), w as f64, h as f64), w, h).unwrap())
            .collect();
        let mut common = rect(w, h);
        for p in &polys {
            common = clip(&common, p);
        }
        let all = inner_rect(&common, w, h, 8).unwrap();
        let half = covered_rect(&polys, w, h, polys.len().div_ceil(2), 4, 8).unwrap();
        assert!(
            half[2] > all[2] + 40,
            "width: every frame {} px, half {} px",
            all[2],
            half[2]
        );
        // Every corner of the half-coverage rectangle is seen by at least half of the frames.
        for (x, y) in [
            (half[0], half[1]),
            (half[0] + half[2] - 1, half[1]),
            (half[0], half[1] + half[3] - 1),
            (half[0] + half[2] - 1, half[1] + half[3] - 1),
        ] {
            let n = polys
                .iter()
                .filter(|p| {
                    row_span(p, y as f64, w)
                        .is_some_and(|(a, b)| (a as u64..=b as u64).contains(&x))
                })
                .count();
            assert!(
                n >= polys.len().div_ceil(2),
                "corner ({x}, {y}) seen by {n}"
            );
        }
        // Identical frames: the whole frame minus the margin; impossible thresholds: none.
        let same = vec![rect(w, h); 5];
        assert_eq!(covered_rect(&same, w, h, 3, 4, 8), Some([8, 8, 384, 784]));
        assert_eq!(covered_rect(&same, w, h, 6, 4, 8), None);
    }
}
