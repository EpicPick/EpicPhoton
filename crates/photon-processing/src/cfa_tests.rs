use super::*;

fn mosaic(w: u64, h: u64, f: impl Fn(usize, usize) -> f32) -> ImageF32 {
    let mut img = ImageF32::new_nan(ImageGeometry::new(w, h, 1).unwrap()).unwrap();
    for y in 0..h as usize {
        for x in 0..w as usize {
            img.data[y * w as usize + x] = f(x, y);
        }
    }
    img
}

/// A scene with smooth, different R, G and B surfaces sampled through the CFA.
fn scene(c: u8, x: usize, y: usize) -> f32 {
    match c {
        0 => 100.0 + x as f32 * 2.0,
        1 => 200.0 + y as f32 * 3.0,
        _ => 50.0 + (x + y) as f32,
    }
}

#[test]
fn patterns_parse_and_reject_invalid_input() {
    let p = CfaPattern::parse("rggb").unwrap();
    assert!(p.is_bayer());
    assert_eq!(
        (p.color(0, 0), p.color(1, 0), p.color(0, 1), p.color(1, 1)),
        (0, 1, 1, 2)
    );
    assert_eq!(p.color(2, 2), 0, "tile repeats");
    assert!(CfaPattern::parse("RGGX").is_err());
    assert!(CfaPattern::parse("RGB").is_err());
    assert!(CfaPattern::parse("GGGG").is_err(), "a colour is missing");
    let xtrans = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG";
    assert!(!CfaPattern::parse(xtrans).unwrap().is_bayer());
}

#[test]
fn bilinear_bayer_reproduces_linear_surfaces_inside_the_image() {
    for name in ["RGGB", "BGGR", "GRBG", "GBRG"] {
        let p = CfaPattern::parse(name).unwrap();
        let (w, h) = (16u64, 12u64);
        let img = mosaic(w, h, |x, y| scene(p.color(x, y), x, y));
        let out = demosaic(&img, &p, DemosaicMethod::Bilinear).unwrap();
        assert_eq!(out.geometry.channels, 3);
        // Bilinear interpolation is exact on linear surfaces away from the border.
        for y in 1..h as usize - 1 {
            for x in 1..w as usize - 1 {
                for c in 0..3u8 {
                    let v = out.plane(u32::from(c))[y * w as usize + x];
                    assert!(
                        (v - scene(c, x, y)).abs() < 1e-3,
                        "{name} c{c} ({x},{y}): {v} vs {}",
                        scene(c, x, y)
                    );
                }
            }
        }
        // Measured samples are passed through unchanged.
        let own = p.color(3, 5);
        assert_eq!(
            out.plane(u32::from(own))[5 * w as usize + 3],
            img.data[5 * w as usize + 3]
        );
    }
}

#[test]
fn superpixel_bins_each_tile_without_interpolation() {
    let p = CfaPattern::parse("RGGB").unwrap();
    let img = mosaic(5, 4, |x, y| (y * 5 + x) as f32);
    let out = demosaic(&img, &p, DemosaicMethod::SuperPixel).unwrap();
    assert_eq!(
        (out.geometry.width, out.geometry.height),
        (2, 2),
        "partial column dropped"
    );
    // Block (0,0): R = 0, G = (1 + 5) / 2, B = 6.
    assert_eq!(out.plane(0)[0], 0.0);
    assert_eq!(out.plane(1)[0], 3.0);
    assert_eq!(out.plane(2)[0], 6.0);
}

#[test]
fn missing_samples_stay_missing_and_are_skipped() {
    let p = CfaPattern::parse("RGGB").unwrap();
    let img = mosaic(6, 6, |x, y| if (x, y) == (2, 2) { f32::NAN } else { 10.0 });
    let out = demosaic(&img, &p, DemosaicMethod::Bilinear).unwrap();
    // The red sample at (2,2) is missing; its red value stays missing, never 0.
    assert!(out.plane(0)[2 * 6 + 2].is_nan());
    // Neighbours interpolate from the remaining finite reds.
    assert_eq!(out.plane(0)[2 * 6 + 3], 10.0);
    let all_nan = mosaic(4, 4, |_, _| f32::NAN);
    let out = demosaic(&all_nan, &p, DemosaicMethod::SuperPixel).unwrap();
    assert!(out.data.iter().all(|v| v.is_nan()));
}

#[test]
fn xtrans_bilinear_and_superpixel_cover_every_pixel() {
    let p = CfaPattern::parse("GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG").unwrap();
    let (w, h) = (18u64, 12u64);
    let img = mosaic(w, h, |x, y| scene(p.color(x, y), x, y));
    let out = demosaic(&img, &p, DemosaicMethod::Bilinear).unwrap();
    assert!(out.data.iter().all(|v| v.is_finite()));
    // Constant surfaces are reproduced exactly.
    let flat = mosaic(w, h, |x, y| [7.0, 11.0, 13.0][p.color(x, y) as usize]);
    let out = demosaic(&flat, &p, DemosaicMethod::Bilinear).unwrap();
    for (c, v) in [7.0, 11.0, 13.0].into_iter().enumerate() {
        assert!(out.plane(c as u32).iter().all(|&x| x == v));
    }
    let sp = demosaic(&flat, &p, DemosaicMethod::SuperPixel).unwrap();
    assert_eq!((sp.geometry.width, sp.geometry.height), (6, 4));
    assert!(sp.plane(2).iter().all(|&x| x == 13.0));
}

/// Copies the samples of `r` out of a `w`-wide plane.
fn cut(plane: &[f32], w: u64, r: &Band) -> Vec<f32> {
    let mut v = Vec::new();
    for y in r.y0..r.y0 + r.rows {
        let s = (y * w + r.x0) as usize;
        v.extend_from_slice(&plane[s..s + r.cols as usize]);
    }
    v
}

#[test]
fn a_window_is_bit_identical_to_the_whole_mosaic() {
    let bayer = CfaPattern::parse("GBRG").unwrap();
    let xtrans = CfaPattern::parse("GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG").unwrap();
    let (w, h) = (37u64, 31u64);
    for p in [bayer, xtrans] {
        // Irregular values with missing samples, so every branch is exercised.
        let img = mosaic(w, h, |x, y| {
            if (x * 7 + y * 3) % 23 == 0 {
                f32::NAN
            } else {
                ((x * 37 + y * 101) % 97) as f32 * 0.731 + 0.1
            }
        });
        for method in [DemosaicMethod::Bilinear, DemosaicMethod::SuperPixel] {
            let full = demosaic(&img, &p, method).unwrap();
            let og = full.geometry;
            let rects = [
                (0, 0, og.width, og.height),
                (0, 0, 5, 4),
                (og.width - 4, og.height - 3, 4, 3),
                (3, 2, og.width / 2, 3),
                (og.width / 3, og.height / 2, 2, og.height / 2),
            ];
            for (x0, y0, cols, rows) in rects {
                let out = Band {
                    channel: 0,
                    x0,
                    y0,
                    cols,
                    rows,
                };
                let need = demosaic_source_rect(&out, w, h, &p, method);
                let data = cut(img.plane(0), w, &need);
                let win = PlaneWindow::new(&data, need, w, h).unwrap();
                for c in 0..3u8 {
                    let mut dst = vec![0f32; out.pixels_usize().unwrap()];
                    demosaic_window(&win, &p, method, c, &out, &mut dst).unwrap();
                    let want = cut(full.plane(u32::from(c)), og.width, &out);
                    assert!(
                        dst.iter()
                            .zip(&want)
                            .all(|(a, b)| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())),
                        "{} {method:?} channel {c} window {out:?}",
                        p.name()
                    );
                }
            }
        }
    }
}

#[test]
fn a_window_missing_needed_samples_is_refused() {
    let p = CfaPattern::parse("RGGB").unwrap();
    let img = mosaic(20, 20, |x, y| (x + y) as f32);
    let out = Band {
        channel: 0,
        x0: 5,
        y0: 5,
        cols: 4,
        rows: 4,
    };
    let short = Band {
        channel: 0,
        x0: 4,
        y0: 4,
        cols: 6,
        rows: 6,
    };
    let data = cut(img.plane(0), 20, &short);
    let win = PlaneWindow::new(&data, short, 20, 20).unwrap();
    let mut dst = vec![0f32; 16];
    assert!(demosaic_window(&win, &p, DemosaicMethod::Bilinear, 1, &out, &mut dst).is_err());
}
