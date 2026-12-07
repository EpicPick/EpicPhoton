use super::*;

fn rgb(w: u64, h: u64, f: impl Fn(u32, usize, usize) -> f32) -> ImageF32 {
    let mut img = ImageF32::new_nan(ImageGeometry::new(w, h, 3).unwrap()).unwrap();
    for c in 0..3 {
        let plane = img.plane_mut(c);
        for y in 0..h as usize {
            for x in 0..w as usize {
                plane[y * w as usize + x] = f(c, x, y);
            }
        }
    }
    img
}

#[test]
fn source_is_untouched_and_crop_selects_the_rectangle() {
    let img = rgb(20, 10, |c, x, y| {
        (c * 1000 + y as u32 * 20 + x as u32) as f32
    });
    let before = img.data.clone();
    let p = DevelopParams {
        crop: Some(Crop {
            x: 2,
            y: 3,
            width: 5,
            height: 4,
        }),
        ..Default::default()
    };
    let (out, _) = develop_linear(&img, &p).unwrap();
    assert_eq!(img.data, before, "linear source never modified");
    assert_eq!((out.geometry.width, out.geometry.height), (5, 4));
    assert_eq!(out.plane(1)[0], (1000 + 3 * 20 + 2) as f32);
    let bad = DevelopParams {
        crop: Some(Crop {
            x: 18,
            y: 0,
            width: 5,
            height: 1,
        }),
        ..Default::default()
    };
    assert!(develop_linear(&img, &bad).is_err());
}

#[test]
fn gradient_removal_and_neutralisation_flatten_and_equalise_the_sky() {
    let (w, h) = (200u64, 120u64);
    let img = rgb(w, h, |c, x, y| {
        let pedestal = [300.0, 200.0, 100.0][c as usize];
        pedestal + x as f32 * 0.5 + y as f32 * 0.2 + ((x * 7 + y * 3) % 5) as f32 * 0.1
    });
    let p = DevelopParams {
        background: BackgroundModel::SubtractGradient(SurfaceDegree::Linear),
        neutralize_background: true,
        ..Default::default()
    };
    let (out, report) = develop_linear(&img, &p).unwrap();
    assert_eq!(report.surfaces.len(), 3);
    for c in 0..3 {
        let plane = out.plane(c);
        let left = plane[60 * w as usize + 5];
        let right = plane[60 * w as usize + 195];
        assert!(
            (left - right).abs() < 1.0,
            "gradient removed: {left} vs {right}"
        );
    }
    let mean = |c: u32| out.plane(c).iter().map(|&v| f64::from(v)).sum::<f64>() / (w * h) as f64;
    assert!((mean(0) - mean(2)).abs() < 1.0, "backgrounds equalised");
}

#[test]
fn scnr_reduces_excess_green_only() {
    let img = rgb(4, 4, |c, x, _| match (c, x) {
        (1, 0) => 300.0, // green cast
        (1, _) => 50.0,
        _ => 100.0,
    });
    let p = DevelopParams {
        scnr: 1.0,
        ..Default::default()
    };
    let (out, _) = develop_linear(&img, &p).unwrap();
    assert_eq!(out.plane(1)[0], 100.0, "green capped to (R + B) / 2");
    assert_eq!(out.plane(1)[1], 50.0, "green below neutral untouched");
}

#[test]
fn auto_stretch_places_the_background_and_missing_is_transparent() {
    let mut img = rgb(64, 64, |_, x, y| 1000.0 + ((x * 13 + y * 7) % 17) as f32);
    img.data[0] = f32::NAN;
    let s = stretch_params(
        &img,
        StretchMode::Auto {
            target: 0.25,
            shadows_sigma: -2.8,
            linked: false,
        },
    );
    let r = render16(&img, &s, 1.0).unwrap();
    assert!(r.alpha);
    // Data pixel (0, 0) is FITS row 1: the bottom-left pixel of the rendering.
    let bottom_left = 63 * 64 * 4;
    assert_eq!(
        &r.samples[bottom_left..bottom_left + 4],
        &[0, 0, 0, 0],
        "missing pixel transparent, not black"
    );
    assert_eq!(r.samples[3], u16::MAX, "valid pixel opaque");
    // The median background lands near the 0.25 target.
    let mut greens: Vec<u16> = r.samples.chunks(4).skip(1).map(|p| p[1]).collect();
    greens.sort_unstable();
    let med = f32::from(greens[greens.len() / 2]) / 65535.0;
    assert!((med - 0.25).abs() < 0.08, "median rendered at {med}");
    assert!((mtf(0.3, 0.3) - 0.5).abs() < 1e-6);
}

/// A white balance pivots on the sky, not on the plane's median: with a nebula over most of
/// the frame (Orion) the median lies above the sky, and `k < 1` used to lift the dark sky of
/// that channel (the photometric ×0.445 R turned it red).
#[test]
fn white_balance_keeps_the_dark_sky_neutral_beside_a_large_nebula() {
    let (w, h) = (200u64, 150u64);
    // Deterministic noise of σ ≈ 1 around a sky of 100; a neutral nebula (+40) over 60 % of
    // the width.
    let noise = |c: u32, x: usize, y: usize| {
        let mut s = (x as u64 * 7_919 + y as u64 * 104_729 + u64::from(c) * 1_299_709)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        s ^= s >> 29;
        ((s % 2001) as f32 / 1000.0 - 1.0) * 1.7
    };
    let img = rgb(w, h, |c, x, y| {
        100.0 + noise(c, x, y) + if x < 120 { 40.0 } else { 0.0 }
    });
    let p = DevelopParams {
        white_balance: [0.445, 1.0, 0.84],
        ..Default::default()
    };
    let (out, _) = develop_linear_pre(&img, &p).unwrap();
    let sky = |c: u32| {
        let plane = out.plane(c);
        let v: Vec<f32> = (0..h as usize)
            .flat_map(|y| (150..w as usize).map(move |x| (x, y)))
            .map(|(x, y)| plane[y * w as usize + x])
            .collect();
        crate::stats::robust_stats(&v).median
    };
    let (r, g, b) = (sky(0), sky(1), sky(2));
    assert!(
        (r - g).abs() < 0.3 && (b - g).abs() < 0.3,
        "sky R {r:.2} G {g:.2} B {b:.2}"
    );
}

/// Neutralisation equalises the sky, not the frame's mean: a red nebula over 60 % of the frame
/// must not leave the dark sky cyan.
#[test]
fn neutralisation_equalises_the_sky_beside_a_large_red_nebula() {
    let (w, h) = (200u64, 150u64);
    let offsets = [130.0f32, 100.0, 90.0];
    let img = rgb(w, h, |c, x, y| {
        let n = ((x * 31 + y * 17 + c as usize * 7) % 13) as f32 / 6.0 - 1.0;
        let nebula = if x < 120 && c == 0 {
            60.0
        } else if x < 120 {
            15.0
        } else {
            0.0
        };
        offsets[c as usize] + n + nebula
    });
    let p = DevelopParams {
        neutralize_background: true,
        ..Default::default()
    };
    let (out, _) = develop_linear_pre(&img, &p).unwrap();
    let sky = |c: u32| {
        let plane = out.plane(c);
        let v: Vec<f32> = (0..h as usize)
            .flat_map(|y| (150..w as usize).map(move |x| (x, y)))
            .map(|(x, y)| plane[y * w as usize + x])
            .collect();
        crate::stats::robust_stats(&v).median
    };
    let (r, g, b) = (sky(0), sky(1), sky(2));
    assert!(
        (r - g).abs() < 0.3 && (b - g).abs() < 0.3,
        "sky R {r:.2} G {g:.2} B {b:.2}"
    );
}

/// Dual-band (ADR-013): composed before the colour steps, after the background; a mono band
/// gives a mono image; the camera colour matrix (broadband) is not applied.
#[test]
fn dual_band_composes_and_skips_the_camera_matrix() {
    let img = rgb(16, 8, |c, x, _| [10.0, 4.0, 1.0][c as usize] + x as f32);
    let swap = [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0];
    for (mode, channels) in [
        (crate::narrowband::DualBand::Hoo, 3),
        (crate::narrowband::DualBand::Ha, 1),
        (crate::narrowband::DualBand::Oiii, 1),
    ] {
        let p = DevelopParams {
            dual_band: mode,
            color_matrix: Some(swap),
            ..Default::default()
        };
        let (out, report) = develop_linear_pre(&img, &p).unwrap();
        assert_eq!(out.geometry.channels, channels, "{mode:?}");
        let expected = crate::narrowband::compose(&img, mode, 0.0).unwrap();
        assert_eq!(out.data, expected.data, "{mode:?}: matrix not applied");
        assert_eq!(report.dual_band.unwrap().mode, mode);
    }
    let off = DevelopParams {
        color_matrix: Some(swap),
        ..Default::default()
    };
    assert_eq!(
        develop_linear_pre(&img, &off).unwrap().0.plane(0),
        img.plane(2)
    );
}
