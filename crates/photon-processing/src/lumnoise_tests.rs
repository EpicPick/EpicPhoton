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

const W: usize = 320;

/// Grey field: sky 100, pixel noise, blotchy grain (noise smoothed at ~5 px) of `grain` σ, a
/// faint broad nebula (Gaussian, σ 30 px, peak `nebula`) centred at (90, 90) and a star at
/// (250, 250) with a halo (σ 8 px) like a bright star's.
fn field(grain: f32, nebula: f32) -> ImageF32 {
    let mut n = Noise(3);
    let raw: Vec<f32> = (0..W * W).map(|_| n.gauss()).collect();
    let blot = crate::denoise::gaussian(&raw, W, W, 5.0);
    let s = robust_stats(&blot).sigma as f32;
    let g = ImageGeometry::new(W as u64, W as u64, 3).unwrap();
    let mut img = ImageF32::new_nan(g).unwrap();
    for y in 0..W {
        for x in 0..W {
            let i = y * W + x;
            let d2 = (x as f32 - 90.0).powi(2) + (y as f32 - 90.0).powi(2);
            let s2 = (x as f32 - 250.0).powi(2) + (y as f32 - 250.0).powi(2);
            let v = 100.0
                + 0.3 * n.gauss()
                + grain * blot[i] / s
                + nebula * (-d2 / (2.0 * 30.0 * 30.0)).exp()
                + 4000.0 * (-s2 / 4.5).exp()
                + 60.0 * (-s2 / (2.0 * 8.0 * 8.0)).exp();
            for c in 0..3 {
                img.data[c * W * W + i] = v;
            }
        }
    }
    img
}

fn mean_box(img: &ImageF32, cx: usize, cy: usize, r: usize) -> f64 {
    let mut t = 0.0;
    for y in cy - r..cy + r {
        for x in cx - r..cx + r {
            t += f64::from(img.data[y * W + x]);
        }
    }
    t / (4 * r * r) as f64
}

#[test]
fn visible_grain_is_reduced_and_a_faint_nebula_kept() {
    let mut img = field(1.0, 2.0);
    let p = crate::asinh::asinh_params(&img, 0.16, -2.8).unwrap();
    let src = img.clone();
    let rep = clean_visible_luminance(&mut img, &p);
    let worst = |v: &[f64]| v[2..].iter().copied().fold(0.0, f64::max);
    assert!(worst(&rep.before) > LUMA_VISIBLE, "{rep:?}");
    assert!(worst(&rep.after) < 0.7 * worst(&rep.before), "{rep:?}");
    // The nebula (peak 2, the grain's σ is 1) keeps its contrast over a far sky box.
    let contrast = |im: &ImageF32| mean_box(im, 90, 90, 12) - mean_box(im, 200, 60, 20);
    let (c0, c1) = (contrast(&src), contrast(&img));
    assert!((c1 / c0 - 1.0).abs() < 0.1, "nebula contrast {c0} → {c1}");
    // No dark bubble around the star: its 12–40 px ring stays at the level it had (the ring's
    // grain averages out over ~4000 px; a bubble lowered it by about the grain's σ).
    let ring = |im: &ImageF32| {
        let (mut t, mut n) = (0.0, 0usize);
        for y in 200..300usize {
            for x in 200..300usize {
                let r = ((x as f64 - 250.0).powi(2) + (y as f64 - 250.0).powi(2)).sqrt();
                if (12.0..40.0).contains(&r) {
                    t += f64::from(im.data[y * W + x]);
                    n += 1;
                }
            }
        }
        t / n as f64
    };
    assert!(
        (ring(&img) - ring(&src)).abs() < 0.15,
        "ring {} → {}",
        ring(&src),
        ring(&img)
    );
    // The star's peak is untouched.
    let peak = |im: &ImageF32| im.data[250 * W + 250];
    assert!((peak(&img) / peak(&src) - 1.0).abs() < 0.01);
}

/// A dense field of faint stars (the Milky Way behind IC 1805) is not grain: measured with its
/// stars, the 16–32 px layers read several display levels there (3.5 on IC 1805, 1.0 without
/// the stars) and a quiet sky was flattened.
#[test]
fn a_dense_star_field_is_not_taken_for_grain() {
    let mut img = field(0.0, 0.0);
    let mut n = Noise(11);
    let n_px = W * W;
    for _ in 0..400 {
        let (sx, sy) = (n.uniform() * W as f64, n.uniform() * W as f64);
        let amp = 30.0 + 200.0 * n.uniform();
        let (x0, y0) = (sx as usize, sy as usize);
        for y in y0.saturating_sub(5)..(y0 + 6).min(W) {
            for x in x0.saturating_sub(5)..(x0 + 6).min(W) {
                let r2 = (x as f64 - sx).powi(2) + (y as f64 - sy).powi(2);
                let v = (amp * (-r2 / 3.0).exp()) as f32;
                for c in 0..3 {
                    img.data[c * n_px + y * W + x] += v;
                }
            }
        }
    }
    let p = crate::asinh::asinh_params(&img, 0.16, -2.8).unwrap();
    let src = img.clone();
    let rep = clean_visible_luminance(&mut img, &p);
    assert!(rep.thresholds.iter().all(|t| *t == 0.0), "{rep:?}");
    assert_eq!(img.data, src.data);
}

#[test]
fn quiet_images_are_left_alone() {
    let mut img = field(0.0, 2.0);
    let p = crate::asinh::asinh_params(&img, 0.04, -2.8).unwrap();
    let src = img.clone();
    let rep = clean_visible_luminance(&mut img, &p);
    assert!(rep.thresholds.iter().all(|t| *t == 0.0), "{rep:?}");
    assert_eq!(img.data, src.data);
}
