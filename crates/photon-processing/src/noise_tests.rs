use super::*;
use photon_core::ImageGeometry;

/// Deterministic Gaussian noise (LCG + Box–Muller).
struct Noise(u64);
impl Noise {
    fn uniform(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f32 {
        let (a, b) = (self.uniform(), self.uniform());
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
    }
}

#[test]
fn soft_threshold_residual_matches_its_closed_form() {
    assert!((soft_residual(0.0) - 1.0).abs() < 1e-6);
    assert!((soft_residual(1.0) - 0.388_18).abs() < 1e-4);
    for t in [0.3, 0.8, 1.5, 2.5] {
        assert!((threshold_for(soft_residual(t)) - t).abs() < 1e-6);
    }
    assert_eq!(threshold_for(1.2), 0.0);
    // Monte Carlo check of the formula at t = 1.5.
    let mut n = Noise(5);
    let k = 200_000;
    let ms = (0..k)
        .map(|_| {
            let x = f64::from(n.gauss());
            (x.abs() - 1.5).max(0.0).powi(2)
        })
        .sum::<f64>()
        / k as f64;
    assert!((ms.sqrt() - soft_residual(1.5)).abs() < 0.01);
}

/// RGB field: neutral sky 100 with blotchy colour noise (Gaussian noise smoothed at ~6 px, in
/// opposite directions in R and B), a red nebula patch and a blue star.
fn field(chroma: f32) -> ImageF32 {
    let (w, h) = (256usize, 256usize);
    let mut n = Noise(9);
    let raw: Vec<f32> = (0..w * h).map(|_| n.gauss()).collect();
    let blot = crate::denoise::gaussian(&raw, w, h, 6.0);
    let s = robust_stats(&blot).sigma as f32;
    let mut img = ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 3).unwrap()).unwrap();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let grain = 0.5 * n.gauss();
            let c = chroma * blot[i] / s;
            let neb = if (40..90).contains(&x) && (40..90).contains(&y) {
                30.0
            } else {
                0.0
            };
            let r2 = (x as f32 - 190.0).powi(2) + (y as f32 - 190.0).powi(2);
            let star = 3000.0 * (-r2 / 4.5).exp();
            let (r, g, b) = (
                100.0 + grain + c + neb,
                100.0 + grain + 0.3 * neb + star * 0.8,
                100.0 + grain - c + 0.2 * neb + star * 1.2,
            );
            img.data[i] = r;
            img.data[w * h + i] = g;
            img.data[2 * w * h + i] = b;
        }
    }
    img
}

fn mean_rect(img: &ImageF32, c: u32, x0: usize, y0: usize, s: usize) -> f64 {
    let w = img.geometry.width as usize;
    let mut t = 0.0;
    for y in y0..y0 + s {
        for x in x0..x0 + s {
            t += f64::from(img.plane(c)[y * w + x]);
        }
    }
    t / (s * s) as f64
}

#[test]
fn visible_colour_mottle_is_removed_and_real_colour_kept() {
    let mut img = field(2.0);
    let p = crate::asinh::asinh_params(&img, 0.16, -2.8).unwrap();
    let lum0 = crate::asinh::luminance(&img);
    let src = img.clone();
    let rep = clean_visible_chroma(&mut img, &p).unwrap();
    let worst = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    assert!(worst(&rep.before) > CHROMA_VISIBLE, "{rep:?}");
    assert!(worst(&rep.after) < 0.6 * worst(&rep.before), "{rep:?}");
    // Luminance unchanged.
    let lum1 = crate::asinh::luminance(&img);
    for (a, b) in lum0.iter().zip(&lum1) {
        assert!((a - b).abs() < 1e-3, "{a} vs {b}");
    }
    // The red nebula keeps its colour (R − G within 10 %) and so does the blue star core.
    let rg = |im: &ImageF32| mean_rect(im, 0, 50, 50, 30) - mean_rect(im, 1, 50, 50, 30);
    assert!(
        (rg(&img) / rg(&src) - 1.0).abs() < 0.1,
        "{} → {}",
        rg(&src),
        rg(&img)
    );
    let w = 256;
    let star = |im: &ImageF32| {
        f64::from(im.plane(2)[190 * w + 190]) / f64::from(im.plane(1)[190 * w + 190])
    };
    assert!((star(&img) / star(&src) - 1.0).abs() < 0.02);
}

/// A pixel missing in one channel only (the edge left by the colour-plane alignment) must not
/// blank its neighbours: the Studio showed a ~60 px transparent frame on IC 1805.
#[test]
fn a_pixel_missing_in_one_channel_does_not_spread() {
    let mut img = field(2.0);
    let w = 256;
    for i in 0..w {
        img.data[i] = f32::NAN; // bottom row of red only
    }
    let p = crate::asinh::asinh_params(&img, 0.16, -2.8).unwrap();
    let missing = |im: &ImageF32| im.data.iter().filter(|v| !v.is_finite()).count();
    let before = missing(&img);
    let rep = clean_visible_chroma(&mut img, &p).unwrap();
    assert!(rep.thresholds.iter().any(|t| *t > 0.0), "{rep:?}");
    assert_eq!(missing(&img), before);
}

#[test]
fn quiet_or_mono_images_are_left_alone() {
    let mut img = field(0.0);
    let p = crate::asinh::asinh_params(&img, 0.04, -2.8).unwrap();
    let src = img.clone();
    let rep = clean_visible_chroma(&mut img, &p).unwrap();
    assert!(rep.thresholds.iter().all(|t| *t == 0.0), "{rep:?}");
    assert_eq!(img.data, src.data);
    let mut mono = ImageF32::new_nan(ImageGeometry::new(64, 64, 1).unwrap()).unwrap();
    mono.data.iter_mut().for_each(|v| *v = 100.0);
    assert!(clean_visible_chroma(&mut mono, &p).is_none());
}
