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

/// A sky cap of `radius` degrees around (ra0, dec0) with Gaia-G≤12-like density (≈ 75 stars
/// per square degree) and magnitudes rising in number towards the faint end.
fn sky(r: &mut Lcg, ra0: f64, dec0: f64, radius: f64) -> Vec<CatalogStar> {
    let area = 2.0
        * std::f64::consts::PI
        * (1.0 - radius.to_radians().cos())
        * (180.0f64 / std::f64::consts::PI).powi(2);
    let n = (75.0 * area) as usize;
    (0..n)
        .map(|_| {
            // Uniform on the cap.
            let z = 1.0 - r.next() * (1.0 - radius.to_radians().cos());
            let phi = r.next() * std::f64::consts::TAU;
            let theta = z.acos().to_degrees();
            let [ra, dec] =
                crate::wcs::deproject([ra0, dec0], theta * phi.cos(), theta * phi.sin());
            // More faint stars than bright ones, G 6 to 12.
            let g = 6.0 + 6.0 * r.next().powf(0.3);
            CatalogStar {
                ra,
                dec,
                g: g as f32,
                bp: f32::NAN,
                rp: f32::NAN,
            }
        })
        .collect()
}

/// The image stars of a field: centre, scale ("/px), rotation (degrees), mirror; 20 % of the
/// stars lost, 10 % spurious detections, 0.3 px position noise, fluxes with ±0.3 mag scatter.
#[allow(clippy::too_many_arguments)]
fn image(
    r: &mut Lcg,
    stars: &[CatalogStar],
    ra: f64,
    dec: f64,
    scale: f64,
    rot: f64,
    mirror: bool,
    w: usize,
    h: usize,
) -> Vec<(f64, f64, f64)> {
    let (c, s) = (rot.to_radians().cos(), rot.to_radians().sin());
    let mut out = Vec::new();
    for st in stars {
        let Some([xi, eta]) = crate::wcs::project([ra, dec], st.ra, st.dec) else {
            continue;
        };
        let (u, v) = (xi * 3600.0 / scale, eta * 3600.0 / scale);
        let (x, mut y) = (c * u - s * v, s * u + c * v);
        if mirror {
            y = -y;
        }
        let (x, y) = (x + w as f64 / 2.0, y + h as f64 / 2.0);
        if !(0.0..w as f64).contains(&x) || !(0.0..h as f64).contains(&y) || r.next() < 0.2 {
            continue;
        }
        let mag = f64::from(st.g) + 0.6 * (r.next() - 0.5);
        out.push((
            x + 0.3 * (r.next() - 0.5),
            y + 0.3 * (r.next() - 0.5),
            10f64.powf(-0.4 * mag),
        ));
    }
    let spurious = out.len() / 10;
    for _ in 0..spurious {
        out.push((
            r.next() * w as f64,
            r.next() * h as f64,
            10f64.powf(-0.4 * 11.5),
        ));
    }
    out
}

#[test]
fn quad_codes_ignore_position_rotation_and_scale() {
    let p = [(0.0, 0.0), (10.0, 2.0), (4.0, 3.0), (6.0, -1.0)];
    let (a, _) = code_of(p);
    let k = (0.3, 1.7); // scale ≈ 1.73, rotation ≈ 80°
    let q = p.map(|z| (mul(k, z).0 + 5.0, mul(k, z).1 - 8.0));
    let (b, _) = code_of(q);
    // A and B given in the other order and C, D swapped: same canonical code.
    let (c, _) = code_of([q[1], q[0], q[3], q[2]]);
    for j in 0..4 {
        assert!(
            (a[j] - b[j]).abs() < 1e-12 && (a[j] - c[j]).abs() < 1e-12,
            "{a:?} {b:?} {c:?}"
        );
    }
}

#[test]
fn a_field_is_found_without_any_hint_direct_and_mirrored() {
    let mut r = Lcg(42);
    let (ra0, dec0) = (120.0, 30.0);
    let cat = sky(&mut r, ra0, dec0, 12.0);
    let index = QuadIndex::build(cat.clone());
    assert!(index.len() > 1000, "{} quads", index.len());
    for (k, (ra, dec, scale, rot, mirror)) in [
        (122.0, 33.0, 3.0, 30.0, false),
        (117.5, 27.0, 5.5, -110.0, true),
        (121.0, 29.0, 9.0, 200.0, false),
    ]
    .into_iter()
    .enumerate()
    {
        let (w, h) = (3000, 2000);
        let img = image(&mut r, &cat, ra, dec, scale, rot, mirror, w, h);
        let cands = index.candidates(&img, w, h, (0.3, 60.0));
        let best = cands
            .first()
            .unwrap_or_else(|| panic!("case {k}: no candidate"));
        let off = crate::wcs::separation_deg(best.ra, best.dec, ra, dec);
        assert!(
            off < 0.05 && (best.scale_arcsec / scale - 1.0).abs() < 0.02 && best.mirrored == mirror,
            "case {k}: best {best:?} (true {ra}, {dec}, {scale}\"/px, mirror {mirror}); {} candidates",
            cands.len()
        );
    }
}
