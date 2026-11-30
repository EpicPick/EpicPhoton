use super::*;

fn star(ra: f64, dec: f64, g: f32) -> CatalogStar {
    CatalogStar {
        ra,
        dec,
        g,
        bp: g + 0.4,
        rp: f32::NAN,
    }
}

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
fn a_pack_returns_exactly_the_stars_of_a_cone_anywhere_on_the_sky() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.epgaia");
    let mut r = Lcg(7);
    // Uniform on the sphere, plus stars on the poles and across RA 0.
    let mut stars: Vec<CatalogStar> = (0..60_000)
        .map(|_| {
            let ra = 360.0 * r.next();
            let dec = (2.0 * r.next() - 1.0).asin().to_degrees();
            star(ra, dec, (4.0 + 8.0 * r.next()) as f32)
        })
        .collect();
    stars.extend([
        star(0.0, 90.0, 5.0),
        star(123.0, -90.0, 6.0),
        star(359.999, 10.0, 7.0),
        star(0.001, 10.0, 7.5),
    ]);
    write_pack(&path, 12.0, &stars).unwrap();
    let pack = Pack::open(&path).unwrap();
    assert_eq!(pack.stars as usize, stars.len());
    for (ra, dec, rad, gmax) in [
        (0.0, 10.0, 1.0, 12.0),
        (180.0, 0.0, 5.0, 9.0),
        (83.8, -5.4, 2.5, 12.0),
        (10.0, 88.5, 3.0, 12.0),
        (200.0, -89.0, 2.0, 12.0),
        (38.7, 61.6, 10.0, 11.0),
    ] {
        let cone = Cone {
            ra,
            dec,
            radius_deg: rad,
            g_max: gmax,
        };
        let mut got: Vec<(i64, i64)> = pack
            .stars_in(&cone)
            .unwrap()
            .iter()
            .map(|s| ((s.ra * 1e5).round() as i64, (s.dec * 1e5).round() as i64))
            .collect();
        let mut want: Vec<(i64, i64)> = stars
            .iter()
            .filter(|s| {
                f64::from(s.g) <= gmax
                    && photon_astrometry::wcs::separation_deg(ra, dec, s.ra, s.dec) <= rad
            })
            .map(|s| {
                (
                    (s.ra.rem_euclid(360.0) * 1e5).round() as i64,
                    (s.dec * 1e5).round() as i64,
                )
            })
            .collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got.len(), want.len(), "cone {ra} {dec} {rad}");
        for (a, b) in got.iter().zip(&want) {
            assert!(
                (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1,
                "{a:?} {b:?}"
            );
        }
    }
    // Magnitudes survive, missing ones stay missing.
    let one = pack
        .stars_in(&Cone {
            ra: 0.0,
            dec: 90.0,
            radius_deg: 0.01,
            g_max: 12.0,
        })
        .unwrap();
    assert_eq!(one.len(), 1);
    assert!((one[0].g - 5.0).abs() < 1e-3 && (one[0].bp - 5.4).abs() < 1e-3);
    assert!(one[0].rp.is_nan());
}

#[test]
fn damaged_packs_are_refused_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.epgaia");
    write_pack(&path, 12.0, &[star(10.0, 10.0, 8.0)]).unwrap();
    let good = std::fs::read(&path).unwrap();
    // Truncated.
    std::fs::write(&path, &good[..good.len() - 3]).unwrap();
    assert!(Pack::open(&path).is_err());
    // Wrong magic.
    let mut bad = good.clone();
    bad[0] = b'X';
    std::fs::write(&path, &bad).unwrap();
    assert!(Pack::open(&path).is_err());
    // A star count larger than the file.
    let mut bad = good.clone();
    bad[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
    std::fs::write(&path, &bad).unwrap();
    assert!(Pack::open(&path).is_err());
    // A zone pointing past the records.
    let mut bad = good.clone();
    bad[HEADER..HEADER + 4].copy_from_slice(&5u32.to_le_bytes());
    bad[HEADER + 4..HEADER + 8].copy_from_slice(&3u32.to_le_bytes());
    std::fs::write(&path, &bad).unwrap();
    assert!(Pack::open(&path).is_err());
    std::fs::write(&path, &good).unwrap();
    assert!(Pack::open(&path).is_ok());
}
