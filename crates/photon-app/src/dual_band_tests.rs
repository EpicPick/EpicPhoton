use super::*;

/// A synthetic dual-band stack (`SYNTHETI`): sky, a nebula in Hα, stars in every channel.
fn stack() -> ImageF32 {
    let (w, h) = (400usize, 300usize);
    let mut data = vec![0f32; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = ((x as f32 - 200.0) / 150.0, (y as f32 - 150.0) / 100.0);
            let neb = 80.0 * (1.0 - dx * dx - dy * dy).max(0.0);
            let star = if (x * 7 + y * 13) % 997 == 0 {
                3000.0
            } else {
                0.0
            };
            let noise = ((x * 31 + y * 17) % 11) as f32 - 5.0;
            for (c, sky) in [1000.0f32, 1100.0, 900.0].iter().enumerate() {
                let line = if c == 0 { neb } else { 0.15 * neb };
                data[c * w * h + y * w + x] = sky + line + star + noise;
            }
        }
    }
    data[5] = f32::NAN;
    ImageF32 {
        geometry: ImageGeometry::new(w as u64, h as u64, 3).unwrap(),
        data,
    }
}

#[test]
fn four_small_pictures_in_order_with_their_channels() {
    let mut p = crate::auto::auto_develop(3, Some([10, 10, 380, 280]), None);
    apply(&mut p);
    assert_eq!(p.dual_band, DualBand::Hoo);
    assert!(p.dual_band_measure_leak && p.sky.is_none());
    let thumbs = thumbnails(&stack(), &p, 0.15, 100).unwrap();
    assert_eq!(
        thumbs.iter().map(|t| t.mode).collect::<Vec<_>>(),
        MODES.to_vec()
    );
    for t in &thumbs {
        // 400 px reduced by 4, then cropped (380 / 4 = 95, 280 / 4 = 70).
        assert_eq!((t.width, t.height), (95, 70), "{:?}", t.mode);
        assert_eq!(t.rgba.len(), (95 * 70 * 4) as usize);
    }
    // Mono pictures are grey; HOO is not.
    let grey = |t: &BandThumb| t.rgba.chunks(4).all(|p| p[0] == p[1] && p[1] == p[2]);
    assert!(grey(&thumbs[1]) && grey(&thumbs[2]));
    assert!(!grey(&thumbs[0]));
}

#[test]
fn reduction_averages_finite_samples() {
    let img = ImageF32 {
        geometry: ImageGeometry::new(3, 2, 1).unwrap(),
        data: vec![1.0, 3.0, 5.0, f32::NAN, 7.0, f32::NAN],
    };
    let r = reduce(&img, 2).unwrap();
    assert_eq!((r.geometry.width, r.geometry.height), (2, 1));
    assert_eq!(r.data, vec![(1.0 + 3.0 + 7.0) / 3.0, 5.0]);
    let mono = ImageF32 {
        geometry: ImageGeometry::new(4, 4, 1).unwrap(),
        data: vec![1.0; 16],
    };
    assert!(thumbnails(&mono, &DevelopParams::default(), 0.0, 100).is_err());
}
