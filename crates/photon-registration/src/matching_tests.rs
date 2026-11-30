use super::*;
use crate::stars::tests::{Rng, field, random_stars};
use crate::stars::{DetectOptions, analyze};
use crate::warp::{Interpolation, warp};
use photon_core::{ImageF32, ImageGeometry};

fn similarity(scale: f64, deg: f64, tx: f64, ty: f64) -> Affine {
    let th = deg.to_radians();
    Affine {
        a: scale * th.cos(),
        b: -scale * th.sin(),
        c: scale * th.sin(),
        d: scale * th.cos(),
        tx,
        ty,
    }
}

/// Reference stars and the frame stars obtained through `t` (reference → frame), with noise,
/// a few missing stars and a few extra ones.
fn star_lists(t: &Affine, seed: u64) -> (Vec<Star>, Vec<Star>) {
    let mut rng = Rng(seed | 1);
    let star = |x: f64, y: f64, flux: f64| Star {
        x,
        y,
        flux,
        peak: 0.0,
        fwhm: 3.0,
        eccentricity: 0.1,
        snr: 50.0,
    };
    let base = random_stars(150, 2000, 1500, seed);
    let mut reference: Vec<Star> = base.iter().map(|&(x, y, f)| star(x, y, f)).collect();
    let mut frame: Vec<Star> = base
        .iter()
        .skip(5)
        .map(|&(x, y, f)| {
            let (u, v) = t.apply(x, y);
            star(
                u + 0.1 * rng.gauss(),
                v + 0.1 * rng.gauss(),
                f * (0.9 + 0.2 * rng.next()),
            )
        })
        .collect();
    frame.extend((0..6).map(|_| star(rng.next() * 2000.0, rng.next() * 1500.0, 2_000.0)));
    reference.sort_by(|a, b| b.flux.total_cmp(&a.flux));
    frame.sort_by(|a, b| b.flux.total_cmp(&a.flux));
    (reference, frame)
}

#[test]
fn recovers_known_transforms_including_meridian_flips_and_mirrors() {
    let mirror = similarity(1.0, 12.0, 40.0, 1520.0).compose(&Affine {
        d: -1.0,
        ..Affine::IDENTITY
    });
    let cases = [
        (
            "translation",
            similarity(1.0, 0.0, 35.2, -18.7),
            TransformKind::Similarity,
        ),
        (
            "rotation",
            similarity(1.0, 7.5, 120.0, -80.0),
            TransformKind::Similarity,
        ),
        (
            "meridian flip",
            similarity(1.0, 180.0, 2010.0, 1490.0),
            TransformKind::Similarity,
        ),
        (
            "scale",
            similarity(1.03, -3.0, 10.0, 5.0),
            TransformKind::Similarity,
        ),
        ("mirror", mirror, TransformKind::Similarity),
        (
            "affine",
            Affine {
                a: 1.002,
                b: 0.004,
                c: -0.003,
                d: 0.997,
                tx: 15.0,
                ty: 9.0,
            },
            TransformKind::Affine,
        ),
    ];
    for (i, (name, t, kind)) in cases.into_iter().enumerate() {
        let (r, f) = star_lists(&t, 100 + i as u64);
        let reg = register(
            &r,
            &f,
            &MatchOptions {
                kind,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(reg.matches >= 100, "{name}: {} matches", reg.matches);
        assert!(reg.rms < 0.3, "{name}: rms {}", reg.rms);
        assert!(
            (reg.flux_ratio - 1.0).abs() < 0.05,
            "{name}: flux ratio {}",
            reg.flux_ratio
        );
        for (x, y) in [(0.0, 0.0), (1999.0, 0.0), (1000.0, 750.0), (0.0, 1499.0)] {
            let (a, b) = (t.apply(x, y), reg.transform.apply(x, y));
            assert!(
                (a.0 - b.0).hypot(a.1 - b.1) < 0.2,
                "{name} at ({x},{y}): {a:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn unrelated_star_fields_are_refused() {
    let (r, _) = star_lists(&Affine::IDENTITY, 1);
    let (other, _) = star_lists(&Affine::IDENTITY, 999);
    assert!(register(&r, &other, &MatchOptions::default()).is_err());
    assert!(register(&r[..2], &r, &MatchOptions::default()).is_err());
}

/// End to end on pixels: detect stars in two renderings of the same field, register, warp the
/// frame onto the reference and compare with the reference rendering.
#[test]
fn detection_registration_and_warp_align_real_pixels() {
    let (w, h) = (600usize, 450usize);
    let truth = random_stars(120, w, h, 42);
    let t = similarity(1.0, 2.0, 6.3, -4.1); // reference → frame
    let moved: Vec<(f64, f64, f64)> = truth
        .iter()
        .map(|&(x, y, f)| {
            let (u, v) = t.apply(x, y);
            (u, v, f)
        })
        .collect();
    let reference = field(w, h, &truth, 3.2, 3.0, 5);
    let frame = field(w, h, &moved, 3.2, 3.0, 6);
    let o = DetectOptions::default();
    let (rs, _) = analyze(&reference, w, h, &o);
    let (fs, _) = analyze(&frame, w, h, &o);
    let reg = register(&rs, &fs, &MatchOptions::default()).unwrap();
    assert!(reg.rms < 0.15, "rms {}", reg.rms);
    let img = ImageF32 {
        geometry: ImageGeometry::new(w as u64, h as u64, 1).unwrap(),
        data: frame,
    };
    let aligned = warp(
        &img,
        &reg.transform,
        w as u64,
        h as u64,
        Interpolation::Lanczos3,
    )
    .unwrap();
    // After alignment the stars sit where the reference has them.
    let (aligned_stars, _) = analyze(&aligned.data, w, h, &o);
    let mut matched = 0;
    for s in rs.iter().take(40) {
        if aligned_stars
            .iter()
            .any(|a| (a.x - s.x).hypot(a.y - s.y) < 0.25)
        {
            matched += 1;
        }
    }
    assert!(
        matched >= 36,
        "{matched} of 40 bright stars aligned within 0.25 px"
    );
}
