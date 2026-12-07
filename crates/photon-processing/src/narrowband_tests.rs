use super::*;

fn rgb(w: u64, h: u64, r: &[f32], g: &[f32], b: &[f32]) -> ImageF32 {
    let mut data = r.to_vec();
    data.extend_from_slice(g);
    data.extend_from_slice(b);
    ImageF32 {
        geometry: ImageGeometry::new(w, h, 3).unwrap(),
        data,
    }
}

/// A synthetic sensor behind a dual-band filter (`SYNTHETI`): known Hα and OIII per pixel, seen
/// through red (Hα only) and green/blue (OIII, plus `leak` of Hα): the extraction gives the
/// bands back.
#[test]
fn bands_are_recovered_from_known_line_fluxes() {
    let ha = [10.0f32, 0.0, 5.0, 2.0];
    let oiii = [0.0f32, 8.0, 5.0, 1.0];
    for leak in [0.0f32, 0.15] {
        let r: Vec<f32> = ha.to_vec();
        // Green and blue see OIII with different gains whose 2:1 mean is 1 (0.9 and 1.2), plus
        // the same share of Hα.
        let g: Vec<f32> = ha
            .iter()
            .zip(&oiii)
            .map(|(h, o)| 0.9 * o + leak * h)
            .collect();
        let b: Vec<f32> = ha
            .iter()
            .zip(&oiii)
            .map(|(h, o)| 1.2 * o + leak * h)
            .collect();
        let (eh, eo) = extract(&rgb(2, 2, &r, &g, &b), leak).unwrap();
        assert_eq!(eh, ha);
        for (e, o) in eo.iter().zip(oiii) {
            assert!((e - o).abs() < 1e-5, "leak {leak}: {e} vs {o}");
        }
    }
}

#[test]
fn missing_samples_stay_missing_and_partial_sites_are_used() {
    let n = f32::NAN;
    let img = rgb(
        4,
        1,
        &[1.0, n, 3.0, 4.0],
        &[2.0, 2.0, n, n],
        &[5.0, 5.0, 6.0, n],
    );
    let (ha, oiii) = extract(&img, 0.0).unwrap();
    assert!(ha[1].is_nan());
    assert_eq!(oiii[0], 3.0); // (2·2 + 5) / 3
    assert_eq!(oiii[2], 6.0); // blue only
    assert!(oiii[3].is_nan()); // neither green nor blue
    // With a leak, OIII needs the red sample too.
    let (_, oiii) = extract(&img, 0.1).unwrap();
    assert!(oiii[1].is_nan());
    assert!((oiii[0] - (3.0 - 0.1)).abs() < 1e-6);
}

#[test]
fn compositions_have_the_right_planes() {
    let img = rgb(2, 1, &[1.0, 2.0], &[3.0, 6.0], &[0.0, 3.0]);
    let hoo = compose(&img, DualBand::Hoo, 0.0).unwrap();
    assert_eq!(hoo.geometry.channels, 3);
    assert_eq!(hoo.data, vec![1.0, 2.0, 2.0, 5.0, 2.0, 5.0]);
    let ha = compose(&img, DualBand::Ha, 0.0).unwrap();
    assert_eq!((ha.geometry.channels, ha.data.clone()), (1, vec![1.0, 2.0]));
    let o = compose(&img, DualBand::Oiii, 0.0).unwrap();
    assert_eq!((o.geometry.channels, o.data.clone()), (1, vec![2.0, 5.0]));
    assert_eq!(compose(&img, DualBand::Off, 0.0).unwrap().data, img.data);
}

#[test]
fn refuses_mono_images_and_bad_leaks() {
    let mono = ImageF32 {
        geometry: ImageGeometry::new(2, 1, 1).unwrap(),
        data: vec![1.0, 2.0],
    };
    assert!(compose(&mono, DualBand::Hoo, 0.0).is_err());
    let img = rgb(1, 1, &[1.0], &[1.0], &[1.0]);
    for leak in [-0.1, 1.1, f32::NAN] {
        assert!(extract(&img, leak).is_err(), "leak {leak}");
    }
}

#[test]
fn detection_knows_dual_band_filters_and_not_broadband_ones() {
    let seestar = Some("ZWO Seestar S30 Pro");
    assert!(detect(Some("LP"), seestar).is_some());
    assert!(detect(Some("LP      "), Some("Seestar S50")).is_some());
    assert!(detect(Some("IRCUT"), seestar).is_none());
    // "LP" alone is a broadband light-pollution filter on other cameras.
    assert!(detect(Some("LP"), Some("ZWO ASI2600MC Pro")).is_none());
    assert!(detect(Some("LP"), None).is_none());
    for f in [
        "L-eXtreme",
        "L-eNhance",
        "ALP-T",
        "NBZ",
        "Duo-Band",
        "Ha/OIII",
    ] {
        assert!(detect(Some(f), None).is_some(), "{f}");
    }
    for f in ["L_Pro", "L-Pro", "UHC", "CLS", "L", "R"] {
        assert!(detect(Some(f), None).is_none(), "{f}");
    }
    assert!(detect(None, seestar).is_none());
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        let (u, v) = (self.next().max(1e-12), self.next());
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// A synthetic dual-band sky (`SYNTHETI`): sky, noise, stars (continuum in every channel), an
/// Hα-only nebula on the left, a mixed Hα + OIII one on the right; green and blue pass `leak`
/// of Hα.
fn dual_band_sky(leak: f32, nebula: f32) -> ImageF32 {
    let (w, h) = (480usize, 320usize);
    let mut rng = Rng(5);
    let mut planes = vec![vec![0f32; w * h]; 3];
    for y in 0..h {
        for x in 0..w {
            let k = y * w + x;
            let (dx, dy) = ((x as f32 - 240.0) / 200.0, (y as f32 - 160.0) / 120.0);
            let shape = (1.0 - dx * dx - dy * dy).max(0.0);
            let ha = nebula * shape;
            let oiii = if x > 240 { 0.4 * ha } else { 0.0 };
            planes[0][k] = 1000.0 + ha;
            planes[1][k] = 1100.0 + oiii + leak * ha;
            planes[2][k] = 900.0 + oiii + leak * ha;
        }
    }
    for _ in 0..600 {
        let (sx, sy, f) = (
            rng.next() * w as f64,
            rng.next() * h as f64,
            500.0 + 4000.0 * rng.next(),
        );
        for y in (sy as usize).saturating_sub(4)..(sy as usize + 5).min(h) {
            for x in (sx as usize).saturating_sub(4)..(sx as usize + 5).min(w) {
                let d2 = (x as f64 - sx).powi(2) + (y as f64 - sy).powi(2);
                let v = (f * (-d2 / 2.0).exp()) as f32;
                for (c, p) in planes.iter_mut().enumerate() {
                    p[y * w + x] += v * [1.0, 0.9, 0.7][c];
                }
            }
        }
    }
    for p in planes.iter_mut() {
        for v in p.iter_mut() {
            *v += (5.0 * rng.gauss()) as f32;
        }
    }
    rgb(w as u64, h as u64, &planes[0], &planes[1], &planes[2])
}

#[test]
fn the_leak_is_measured_on_the_nebula_despite_stars_and_oiii() {
    for leak in [0.0f32, 0.15, 0.3] {
        let e = estimate_leak(&dual_band_sky(leak, 60.0)).unwrap();
        assert!(
            (e.leak - leak).abs() < 0.03,
            "true leak {leak}, measured {} on {} blocks",
            e.leak,
            e.blocks
        );
        // OIII on the right half lifts the median ratio above the leak.
        assert!(e.median_ratio > f64::from(e.leak), "{e:?}");
        // Composed with the measured leak, the Hα-only half has no OIII left.
        // (Mean over 9 × 9 px of OIII in the Hα-only nebula, Hα 38 above the sky there, minus
        // the same on the sky: what is left of Hα in OIII.)
        let (_, oiii) = extract(&dual_band_sky(leak, 60.0), e.leak).unwrap();
        let mean = |cx: usize, cy: usize| {
            let v: Vec<f32> = (0..81)
                .map(|i| oiii[(cy + i / 9 - 4) * 480 + cx + i % 9 - 4])
                .collect();
            v.iter().sum::<f32>() / 81.0
        };
        let residual = mean(120, 160) - mean(12, 12);
        assert!(
            residual.abs() < 2.0,
            "leak {leak}: Hα left in OIII {residual}"
        );
    }
}

#[test]
fn no_nebula_no_leak_measurement() {
    let e = estimate_leak(&dual_band_sky(0.2, 0.0));
    assert!(e.is_err());
    assert!(e.unwrap_err().to_string().contains("Hα leak"));
    let (img, r) = develop_step(&dual_band_sky(0.2, 60.0), DualBand::Oiii, 0.0, true).unwrap();
    assert_eq!(img.geometry.channels, 1);
    assert!(r.leak_estimate.is_some() && r.leak > 0.1);
}
