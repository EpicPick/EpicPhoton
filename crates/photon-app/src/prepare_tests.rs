use super::*;
use photon_io::scan::{ScanOutcome, scan_folder};
use photon_registration::{DetectOptions, analyze};

pub(super) struct Rng(pub(super) u64);
impl Rng {
    pub(super) fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    pub(super) fn gauss(&mut self) -> f64 {
        let (u, v) = (self.next().max(1e-12), self.next());
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

pub(super) const W: usize = 360;
pub(super) const H: usize = 270;

pub(super) fn sky(seed: u64) -> Vec<(f64, f64, f64)> {
    let mut rng = Rng(seed | 1);
    (0..90)
        .map(|_| {
            (
                rng.next() * W as f64,
                rng.next() * H as f64,
                4_000.0 + rng.next() * 50_000.0,
            )
        })
        .collect()
}

/// Renders the sky seen through `t` (reference → frame) with a transparency factor and a sky
/// background level.
pub(super) fn render(
    stars: &[(f64, f64, f64)],
    t: &Affine,
    transparency: f64,
    background: f64,
    seed: u64,
) -> Vec<f32> {
    let s = 3.0 / 2.354_820_045;
    let mut rng = Rng(seed | 1);
    let mut img: Vec<f64> = (0..W * H).map(|_| background + 4.0 * rng.gauss()).collect();
    for &(x, y, flux) in stars {
        let (u, v) = t.apply(x, y);
        let amp = flux * transparency / (std::f64::consts::TAU * s * s);
        for py in (v as i64 - 9).max(0)..=(v as i64 + 9).min(H as i64 - 1) {
            for px in (u as i64 - 9).max(0)..=(u as i64 + 9).min(W as i64 - 1) {
                let d2 = (px as f64 - u).powi(2) + (py as f64 - v).powi(2);
                img[py as usize * W + px as usize] += amp * (-d2 / (2.0 * s * s)).exp();
            }
        }
    }
    img.into_iter().map(|v| v as f32).collect()
}

pub(super) fn write(dir: &Path, name: &str, data: &[f32], channels: u32, bayer: Option<&str>) {
    let g = ImageGeometry::new(W as u64, H as u64, channels).unwrap();
    let mut o = FitsWriteOptions::default()
        .card_str("IMAGETYP", "Light", "")
        .card("EXPTIME", 120, "");
    if let Some(b) = bayer {
        o = o.card_str("BAYERPAT", b, "");
    }
    write_fits_f32(&dir.join(name), g, data, &o).unwrap();
}

pub(super) fn frames_in(dir: &Path) -> Vec<FrameInfo> {
    scan_folder(dir, false, |_, _| {})
        .unwrap()
        .into_iter()
        .map(|e| match e.outcome {
            ScanOutcome::Indexed(f) => f,
            ScanOutcome::Failed { reason, .. } => panic!("{reason}"),
        })
        .collect()
}

pub(super) fn rotation(deg: f64, tx: f64, ty: f64) -> Affine {
    let th = deg.to_radians();
    Affine {
        a: th.cos(),
        b: -th.sin(),
        c: th.sin(),
        d: th.cos(),
        tx,
        ty,
    }
}

#[test]
fn aligns_normalises_weights_and_excludes_unregistrable_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("lights");
    std::fs::create_dir_all(&src).unwrap();
    let stars = sky(9);
    let cases = [
        (Affine::IDENTITY, 1.0, 500.0),
        (rotation(0.0, 7.4, -3.2), 0.8, 620.0),
        (rotation(1.5, -4.0, 6.0), 0.9, 450.0),
        (
            rotation(180.0, W as f64 - 1.0 + 2.0, H as f64 - 1.0 - 1.0),
            1.0,
            510.0,
        ), // meridian flip
    ];
    for (i, (t, tr, bg)) in cases.iter().enumerate() {
        write(
            &src,
            &format!("l{i}.fits"),
            &render(&stars, t, *tr, *bg, 30 + i as u64),
            1,
            None,
        );
    }
    // A frame of another field: must be excluded, not stacked misaligned.
    write(
        &src,
        "l9_other.fits",
        &render(&sky(1234), &Affine::IDENTITY, 1.0, 500.0, 99),
        1,
        None,
    );
    let frames = frames_in(&src);
    let ram = Ledger::new("RAM", 8 << 30);
    let out = tmp.path().join("aligned");
    let o = PrepareOptions {
        reference: Some(frames[0].path.clone()),
        keep_intermediates: true,
        ..Default::default()
    };
    let prep = prepare(
        &frames,
        None,
        &o,
        &out,
        None,
        &ram,
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(ram.snapshot().in_use, 0, "working buffers released");
    assert_eq!(prep.frames.len(), 4);
    let other = prep
        .reports
        .iter()
        .find(|r| r.path.ends_with("l9_other.fits"))
        .unwrap();
    assert!(
        other
            .excluded
            .as_ref()
            .is_some_and(|e| e.contains("registration failed")),
        "{other:?}"
    );
    for (rep, (t, tr, _)) in prep.reports.iter().zip(&cases) {
        let reg = rep.registration.as_ref().unwrap();
        for (x, y) in [(0.0, 0.0), (359.0, 269.0), (180.0, 135.0)] {
            let (a, b) = (t.apply(x, y), reg.transform.apply(x, y));
            assert!(
                (a.0 - b.0).hypot(a.1 - b.1) < 0.15,
                "{:?}: {a:?} vs {b:?}",
                rep.path
            );
        }
        assert!(
            (rep.scale - 1.0 / tr).abs() < 0.03,
            "scale {} for transparency {tr}",
            rep.scale
        );
        assert!(rep.weight > 0.0 && rep.weight <= 1.0);
    }
    // Aligned and normalised: stars at the reference positions with the reference flux, and
    // the same background.
    let reference = crate::services::read_image(&prep.reports[0].output.clone().unwrap()).unwrap();
    let (ref_stars, ref_m) = analyze(&reference.data, W, H, &DetectOptions::default());
    for rep in &prep.reports[1..4] {
        let img = crate::services::read_image(rep.output.as_ref().unwrap()).unwrap();
        let (st, m) = analyze(&img.data, W, H, &DetectOptions::default());
        assert!(
            (m.background - ref_m.background).abs() < 3.0,
            "background {} vs {}",
            m.background,
            ref_m.background
        );
        let mut close = 0;
        for s in ref_stars.iter().take(20) {
            if let Some(a) = st.iter().find(|a| (a.x - s.x).hypot(a.y - s.y) < 0.3) {
                close += 1;
                assert!(
                    (a.flux / s.flux - 1.0).abs() < 0.1,
                    "flux {} vs {}",
                    a.flux,
                    s.flux
                );
            }
        }
        assert!(
            close >= 16,
            "{close} of 20 bright stars aligned within 0.3 px"
        );
    }
    // The intermediates are not picked up as sources by a folder import.
    std::fs::rename(&out, src.join("EpicPhoton")).unwrap();
    let rows = crate::services::import_folder(&src, true, |_, _| {}).unwrap();
    assert_eq!(rows.len(), 5);
}

#[test]
fn demosaics_bayer_lights_before_registration() {
    let tmp = tempfile::tempdir().unwrap();
    let stars = sky(4);
    let pattern = CfaPattern::parse("RGGB").unwrap();
    for (i, t) in [
        Affine::IDENTITY,
        rotation(0.0, 3.0, 2.0),
        rotation(0.8, -2.0, 1.0),
    ]
    .iter()
    .enumerate()
    {
        let lum = render(&stars, t, 1.0, 300.0, 70 + i as u64);
        // Colour sensor: red and blue channels see 0.6× and 0.4× of the green signal.
        let mosaic: Vec<f32> = lum
            .iter()
            .enumerate()
            .map(|(k, &v)| v * [0.6, 1.0, 0.4][pattern.color(k % W, k / W) as usize])
            .collect();
        write(tmp.path(), &format!("c{i}.fits"), &mosaic, 1, Some("RGGB"));
    }
    let frames = frames_in(tmp.path());
    let o = PrepareOptions {
        reference: Some(frames[0].path.clone()),
        keep_intermediates: true,
        ..Default::default()
    };
    let est = estimate(&frames, None, &o).unwrap();
    assert_eq!(est.output.channels, 3);
    let ram = Ledger::new("RAM", 8 << 30);
    let prep = prepare(
        &frames,
        None,
        &o,
        &tmp.path().join("out"),
        None,
        &ram,
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(prep.frames.len(), 3);
    assert!(
        prep.frames
            .iter()
            .all(|f| f.geometry.channels == 3 && f.bayer_pattern.is_none())
    );
    let img = crate::services::read_image(&prep.frames[2].path).unwrap();
    // Colour ratios survive demosaicing, registration and normalisation (sky-subtracted).
    let (st, _) = analyze(img.plane(1), W, H, &DetectOptions::default());
    // Aperture photometry (radius 7 px) of the brightest stars, background subtracted.
    let bgs = crate::prepare::backgrounds(&img, &area::rect(W as u64, H as u64));
    let flux = |c: u32, s: &photon_registration::Star| {
        let p = img.plane(c);
        let mut sum = 0.0;
        for y in (s.y as i64 - 7)..=(s.y as i64 + 7) {
            for x in (s.x as i64 - 7)..=(s.x as i64 + 7) {
                if (x as f64 - s.x).hypot(y as f64 - s.y) <= 7.0 {
                    sum += f64::from(p[y as usize * W + x as usize]) - bgs[c as usize];
                }
            }
        }
        sum
    };
    let isolated: Vec<_> = st
        .iter()
        .filter(|s| s.x > 10.0 && s.y > 10.0 && s.x < W as f64 - 10.0 && s.y < H as f64 - 10.0)
        .take(8)
        .collect();
    let ratio = |c: u32| {
        isolated
            .iter()
            .map(|s| flux(c, s) / flux(1, s))
            .sum::<f64>()
            / isolated.len() as f64
    };
    let (ratio_r, ratio_b) = (ratio(0), ratio(2));
    assert!(
        (ratio_r - 0.6).abs() < 0.08 && (ratio_b - 0.4).abs() < 0.08,
        "R/G {ratio_r} B/G {ratio_b}"
    );
}
