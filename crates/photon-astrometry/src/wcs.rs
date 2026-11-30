//! World coordinates of an image: gnomonic (TAN) projection about a tangent point, with a
//! linear pixel → plane matrix (FITS WCS paper II, Calabretta & Greisen 2002, A&A 395, 1077).
//! Pixel coordinates are 0-based array coordinates (x along a row, y across rows).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wcs {
    /// Tangent point (RA, Dec) in degrees.
    pub crval: [f64; 2],
    /// Pixel of the tangent point.
    pub crpix: [f64; 2],
    /// Pixel offset → plane (ξ, η) in degrees: `[ξ, η] = cd · [u + f(u, v), v + g(u, v)]` with
    /// `u = x − crpix₀`, `v = y − crpix₁` and `f`, `g` the SIP distortion (zero without it).
    pub cd: [[f64; 2]; 2],
    /// Optical distortion (SIP convention, Shupe et al. 2005), up to order 3.
    #[serde(default)]
    pub sip: Option<Sip>,
}

/// Exponents `(p, q)` of the SIP terms `u^p v^q`, orders 2 and 3.
pub const SIP_TERMS: [(i32, i32); 7] = [(2, 0), (1, 1), (0, 2), (3, 0), (2, 1), (1, 2), (0, 3)];

/// SIP polynomials (FITS `A_p_q`, `B_p_q`): pixel offsets `(u, v)` → their distortion.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sip {
    /// 2 or 3; the order-3 coefficients are zero at order 2.
    pub order: u32,
    pub a: [f64; 7],
    pub b: [f64; 7],
}

impl Sip {
    /// The distortion `(f(u, v), g(u, v))`.
    pub fn apply(&self, u: f64, v: f64) -> [f64; 2] {
        let (mut f, mut g) = (0.0, 0.0);
        for (k, &(p, q)) in SIP_TERMS.iter().enumerate() {
            let m = u.powi(p) * v.powi(q);
            f += self.a[k] * m;
            g += self.b[k] * m;
        }
        [f, g]
    }

    /// `(u, v)` such that `(u + f, v + g) = (u1, v1)`, by Newton's method (numerical Jacobian).
    pub fn invert(&self, u1: f64, v1: f64) -> [f64; 2] {
        let (mut u, mut v) = (u1, v1);
        for _ in 0..20 {
            let [f, g] = self.apply(u, v);
            let (ru, rv) = (u + f - u1, v + g - v1);
            if ru.abs() < 1e-10 && rv.abs() < 1e-10 {
                break;
            }
            let e = 1e-3;
            let [fu, gu] = self.apply(u + e, v);
            let [fv, gv] = self.apply(u, v + e);
            let (j11, j12) = (1.0 + (fu - f) / e, (fv - f) / e);
            let (j21, j22) = ((gu - g) / e, 1.0 + (gv - g) / e);
            let det = j11 * j22 - j12 * j21;
            if det.abs() < 1e-12 {
                break;
            }
            u -= (j22 * ru - j12 * rv) / det;
            v -= (-j21 * ru + j11 * rv) / det;
        }
        [u, v]
    }
}

/// Gnomonic projection of (ra, dec) about `centre` (all degrees): plane (ξ, η) in degrees;
/// `None` for the far hemisphere.
pub fn project(centre: [f64; 2], ra: f64, dec: f64) -> Option<[f64; 2]> {
    let (a0, d0) = (centre[0].to_radians(), centre[1].to_radians());
    let (a, d) = (ra.to_radians(), dec.to_radians());
    let cos_c = d0.sin() * d.sin() + d0.cos() * d.cos() * (a - a0).cos();
    if cos_c <= 1e-6 {
        return None;
    }
    let xi = d.cos() * (a - a0).sin() / cos_c;
    let eta = (d0.cos() * d.sin() - d0.sin() * d.cos() * (a - a0).cos()) / cos_c;
    Some([xi.to_degrees(), eta.to_degrees()])
}

/// Angular distance between two sky positions (degrees; haversine, exact at small angles).
pub fn separation_deg(ra1: f64, dec1: f64, ra2: f64, dec2: f64) -> f64 {
    let (d1, d2) = (dec1.to_radians(), dec2.to_radians());
    let (dd, da) = (d2 - d1, (ra2 - ra1).to_radians());
    let h = (dd / 2.0).sin().powi(2) + d1.cos() * d2.cos() * (da / 2.0).sin().powi(2);
    2.0 * h.sqrt().min(1.0).asin().to_degrees()
}

/// Inverse of [`project`].
pub fn deproject(centre: [f64; 2], xi: f64, eta: f64) -> [f64; 2] {
    let (a0, d0) = (centre[0].to_radians(), centre[1].to_radians());
    let (x, y) = (xi.to_radians(), eta.to_radians());
    let den = d0.cos() - y * d0.sin();
    let a = a0 + x.atan2(den);
    let d = (d0.sin() + y * d0.cos()).atan2((x * x + den * den).sqrt());
    [a.to_degrees().rem_euclid(360.0), d.to_degrees()]
}

impl Wcs {
    /// Sky position (RA, Dec) of a pixel.
    pub fn pixel_to_world(&self, x: f64, y: f64) -> [f64; 2] {
        let (mut dx, mut dy) = (x - self.crpix[0], y - self.crpix[1]);
        if let Some(s) = &self.sip {
            let [f, g] = s.apply(dx, dy);
            (dx, dy) = (dx + f, dy + g);
        }
        let xi = self.cd[0][0] * dx + self.cd[0][1] * dy;
        let eta = self.cd[1][0] * dx + self.cd[1][1] * dy;
        deproject(self.crval, xi, eta)
    }

    /// Pixel of a sky position; `None` behind the tangent plane or for a singular matrix.
    pub fn world_to_pixel(&self, ra: f64, dec: f64) -> Option<[f64; 2]> {
        let [xi, eta] = project(self.crval, ra, dec)?;
        let [[a, b], [c, d]] = self.cd;
        let det = a * d - b * c;
        if det.abs() < 1e-300 {
            return None;
        }
        let (u1, v1) = ((d * xi - b * eta) / det, (-c * xi + a * eta) / det);
        let [u, v] = match &self.sip {
            Some(s) => s.invert(u1, v1),
            None => [u1, v1],
        };
        Some([self.crpix[0] + u, self.crpix[1] + v])
    }

    /// Pixel scale in arcseconds per pixel (geometric mean of the two axes).
    pub fn scale_arcsec(&self) -> f64 {
        let [[a, b], [c, d]] = self.cd;
        (a * d - b * c).abs().sqrt() * 3600.0
    }

    /// Angle (degrees, east of north) of the image's +y axis, and whether the image is
    /// mirrored relative to the sky seen from the ground.
    pub fn rotation_deg(&self) -> (f64, bool) {
        let [[a, b], [c, d]] = self.cd;
        let flipped = a * d - b * c > 0.0;
        (b.atan2(d).to_degrees().rem_euclid(360.0), flipped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_round_trips_and_pixels_map_back() {
        let c = [38.7, 61.6];
        for (ra, dec) in [(38.7, 61.6), (36.1, 60.2), (41.9, 63.4), (359.0, 61.0)] {
            if let Some([xi, eta]) = project(c, ra, dec) {
                let [r, d] = deproject(c, xi, eta);
                let dra = ((r - ra + 540.0) % 360.0 - 180.0).abs();
                assert!(
                    dra < 1e-9 && (d - dec).abs() < 1e-9,
                    "{ra} {dec} -> {r} {d}"
                );
            }
        }
        // Near the pole and across RA 0.
        let w = Wcs {
            crval: [0.5, 89.0],
            crpix: [100.0, 80.0],
            cd: [[-0.001, 0.0002], [0.00015, 0.001]],
            sip: None,
        };
        for (x, y) in [(0.0, 0.0), (199.0, 159.0), (100.0, 80.0), (13.5, 150.25)] {
            let [ra, dec] = w.pixel_to_world(x, y);
            let [px, py] = w.world_to_pixel(ra, dec).unwrap();
            assert!((px - x).abs() < 1e-7 && (py - y).abs() < 1e-7);
        }
        assert!((w.scale_arcsec() - 3.6 * (1.0 + 0.03f64).sqrt()).abs() < 0.2);
    }
}
