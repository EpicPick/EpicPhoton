use super::*;
use photon_core::ImageGeometry;
use photon_processing::develop::StretchMode;

#[test]
fn develops_a_linear_fits_into_png_and_tiff_with_a_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let g = ImageGeometry::new(64, 48, 3).unwrap();
    let data: Vec<f32> = (0..g.samples_usize().unwrap())
        .map(|i| 100.0 + (i % 97) as f32)
        .collect();
    let src = dir.path().join("stack.fits");
    photon_io::write_fits_f32(&src, g, &data, &Default::default()).unwrap();
    let p = DevelopParams {
        stretch: StretchMode::Auto {
            target: 0.2,
            shadows_sigma: -2.8,
            linked: true,
        },
        ..Default::default()
    };
    for name in ["out.png", "out.tif"] {
        let out = develop_file(&src, &p, &dir.path().join(name), false).unwrap();
        assert!(out.image.exists() && out.sidecar.exists());
        assert_eq!(out.report.stretch.len(), 3);
    }
    assert!(develop_file(&src, &p, &dir.path().join("out.jpg"), false).is_err());
    let prev = preview(
        &Arc::new(crate::services::read_image(&src).unwrap()),
        &p,
        32,
        "t".into(),
        Some([200, 100, 50]),
    )
    .unwrap();
    assert_eq!((prev.width, prev.height, prev.downsample), (32, 24, 2));
    // Before and star mask, at the size of the main rendering.
    assert_eq!(prev.layers.len(), 2);
    assert!(prev.layers.iter().all(|l| l.rgba.len() == prev.rgba.len()));
}

#[test]
fn cached_earlier_steps_render_the_same_picture() {
    // A field with stars so every step has work; the second render reuses the cached steps
    // up to the deconvolution, the third changes a later setting only.
    let g = ImageGeometry::new(160, 120, 3).unwrap();
    let mut data = vec![0f32; g.samples_usize().unwrap()];
    let n = 160 * 120;
    for c in 0..3 {
        for y in 0..120 {
            for x in 0..160 {
                let mut v = 100.0 + ((x * 31 + y * 17 + c * 7) % 13) as f32 * 0.3;
                for (sx, sy) in [(40.0, 30.0), (110.0, 80.0), (70.0, 60.0)] {
                    let r2 = (x as f32 - sx).powi(2) + (y as f32 - sy).powi(2);
                    v += 800.0 * (-r2 / 4.0).exp();
                }
                data[c * n + y * 160 + x] = v;
            }
        }
    }
    let img = ImageF32 { geometry: g, data };
    let p = DevelopParams {
        noise_reduction: 0.5,
        detail: 1.0,
        ..DevelopParams::default()
    };
    let (a, _) = render(&img, &p).unwrap();
    let (b, _) = render(&img, &p).unwrap();
    assert_eq!(a.samples, b.samples);
    let q = DevelopParams {
        noise_reduction: 0.9,
        ..p.clone()
    };
    let (c, _) = render(&img, &q).unwrap();
    // A later setting still takes effect on the cached earlier result.
    assert_ne!(a.samples, c.samples);
    let (d, _) = render(&img, &p).unwrap();
    assert_eq!(a.samples, d.samples);
}
