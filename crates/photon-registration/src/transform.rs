//! 2-D affine transforms `(x, y) → (a·x + b·y + tx, c·x + d·y + ty)`.

use serde::{Deserialize, Serialize};

/// A correspondence `(source point, destination point)`.
pub type PointPair = ((f64, f64), (f64, f64));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransformKind {
    /// Rotation, uniform scale, translation, optionally a mirror flip (4 parameters + flip).
    #[default]
    Similarity,
    /// General linear map + translation (6 parameters): also shear and anisotropic scale.
    Affine,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    #[inline]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.b * y + self.tx,
            self.c * x + self.d * y + self.ty,
        )
    }

    pub fn determinant(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    pub fn inverse(&self) -> Option<Affine> {
        let det = self.determinant();
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Affine {
            a,
            b,
            c,
            d,
            tx: -(a * self.tx + b * self.ty),
            ty: -(c * self.tx + d * self.ty),
        })
    }

    /// `self ∘ other`: applies `other` first.
    pub fn compose(&self, other: &Affine) -> Affine {
        Affine {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
            tx: self.a * other.tx + self.b * other.ty + self.tx,
            ty: self.c * other.tx + self.d * other.ty + self.ty,
        }
    }

    /// Scale and rotation (degrees) of the linear part, for reports.
    pub fn scale_rotation(&self) -> (f64, f64) {
        let scale = self.determinant().abs().sqrt();
        (scale, self.c.atan2(self.a).to_degrees())
    }

    pub fn is_finite(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.tx, self.ty]
            .iter()
            .all(|v| v.is_finite())
    }

    /// Least-squares fit of `dst ≈ T(src)` over point pairs. A similarity fit tries the direct
    /// and the mirrored model and keeps the smaller residual. `None` for degenerate inputs.
    pub fn fit(pairs: &[PointPair], kind: TransformKind) -> Option<Affine> {
        match kind {
            TransformKind::Similarity => {
                let direct = fit_similarity(pairs, false);
                let mirror = fit_similarity(pairs, true);
                match (direct, mirror) {
                    (Some(a), Some(b)) => Some(if rms(&a, pairs) <= rms(&b, pairs) {
                        a
                    } else {
                        b
                    }),
                    (a, b) => a.or(b),
                }
            }
            TransformKind::Affine => fit_affine(pairs),
        }
    }
}

/// Root-mean-square distance between `T(src)` and `dst`.
pub fn rms(t: &Affine, pairs: &[PointPair]) -> f64 {
    if pairs.is_empty() {
        return f64::NAN;
    }
    let s: f64 = pairs
        .iter()
        .map(|&((x, y), (u, v))| {
            let (px, py) = t.apply(x, y);
            (px - u).powi(2) + (py - v).powi(2)
        })
        .sum();
    (s / pairs.len() as f64).sqrt()
}

/// `u = p·x − q·y + tx`, `v = q·x + p·y + ty` (or with `y` negated for a mirror), solved in
/// closed form around the centroids.
fn fit_similarity(pairs: &[PointPair], mirror: bool) -> Option<Affine> {
    if pairs.len() < 2 {
        return None;
    }
    let n = pairs.len() as f64;
    let sgn = if mirror { -1.0 } else { 1.0 };
    let (mut mx, mut my, mut mu, mut mv) = (0.0, 0.0, 0.0, 0.0);
    for &((x, y), (u, v)) in pairs {
        mx += x;
        my += sgn * y;
        mu += u;
        mv += v;
    }
    (mx, my, mu, mv) = (mx / n, my / n, mu / n, mv / n);
    let (mut sxx, mut sp, mut sq) = (0.0, 0.0, 0.0);
    for &((x, y), (u, v)) in pairs {
        let (dx, dy, du, dv) = (x - mx, sgn * y - my, u - mu, v - mv);
        sxx += dx * dx + dy * dy;
        sp += dx * du + dy * dv;
        sq += dx * dv - dy * du;
    }
    if sxx < 1e-12 {
        return None;
    }
    let (p, q) = (sp / sxx, sq / sxx);
    // Linear part on (x, sgn·y).
    let t = Affine {
        a: p,
        b: -q * sgn,
        c: q,
        d: p * sgn,
        tx: mu - (p * mx - q * my),
        ty: mv - (q * mx + p * my),
    };
    t.is_finite().then_some(t)
}

fn fit_affine(pairs: &[PointPair]) -> Option<Affine> {
    if pairs.len() < 3 {
        return None;
    }
    // Normal equations for [x y 1] · [a b tx]ᵀ = u (and likewise for v), centred for stability.
    let n = pairs.len() as f64;
    let (mut mx, mut my, mut mu, mut mv) = (0.0, 0.0, 0.0, 0.0);
    for &((x, y), (u, v)) in pairs {
        mx += x;
        my += y;
        mu += u;
        mv += v;
    }
    (mx, my, mu, mv) = (mx / n, my / n, mu / n, mv / n);
    let (mut sxx, mut sxy, mut syy, mut sxu, mut syu, mut sxv, mut syv) =
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for &((x, y), (u, v)) in pairs {
        let (dx, dy, du, dv) = (x - mx, y - my, u - mu, v - mv);
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
        sxu += dx * du;
        syu += dy * du;
        sxv += dx * dv;
        syv += dy * dv;
    }
    let det = sxx * syy - sxy * sxy;
    if det.abs() < 1e-9 * (sxx * syy).max(1e-300) {
        return None;
    }
    let a = (sxu * syy - syu * sxy) / det;
    let b = (syu * sxx - sxu * sxy) / det;
    let c = (sxv * syy - syv * sxy) / det;
    let d = (syv * sxx - sxv * sxy) / det;
    let t = Affine {
        a,
        b,
        c,
        d,
        tx: mu - a * mx - b * my,
        ty: mv - c * mx - d * my,
    };
    t.is_finite().then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(t: &Affine) -> Vec<PointPair> {
        [
            (10.0, 20.0),
            (500.0, 40.0),
            (250.0, 380.0),
            (90.0, 300.0),
            (420.0, 260.0),
        ]
        .iter()
        .map(|&(x, y)| ((x, y), t.apply(x, y)))
        .collect()
    }

    #[test]
    fn fits_recover_known_transforms_including_mirrors() {
        let (s, th) = (1.02f64, 33.0f64.to_radians());
        let sim = Affine {
            a: s * th.cos(),
            b: -s * th.sin(),
            c: s * th.sin(),
            d: s * th.cos(),
            tx: 12.5,
            ty: -7.25,
        };
        let mirror = sim.compose(&Affine {
            d: -1.0,
            ..Affine::IDENTITY
        });
        let aff = Affine {
            a: 1.01,
            b: 0.02,
            c: -0.015,
            d: 0.98,
            tx: 3.0,
            ty: 4.0,
        };
        for (t, kind) in [
            (sim, TransformKind::Similarity),
            (mirror, TransformKind::Similarity),
            (aff, TransformKind::Affine),
        ] {
            let p = pairs(&t);
            let f = Affine::fit(&p, kind).unwrap();
            assert!(rms(&f, &p) < 1e-9, "{kind:?}: {f:?} vs {t:?}");
        }
        let inv = sim.inverse().unwrap();
        let (x, y) = inv.apply(sim.apply(3.0, 4.0).0, sim.apply(3.0, 4.0).1);
        assert!((x - 3.0).abs() < 1e-12 && (y - 4.0).abs() < 1e-12);
        let (scale, rot) = sim.scale_rotation();
        assert!((scale - 1.02).abs() < 1e-12 && (rot - 33.0).abs() < 1e-9);
        assert!(Affine::fit(&[((1.0, 1.0), (2.0, 2.0))], TransformKind::Affine).is_none());
    }
}
