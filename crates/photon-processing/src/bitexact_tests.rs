//! Fingerprints of the noise steps on a fixed field, recorded with the code of 2026-11-30
//! before their speed-ups: a faster version must give the same samples, bit for bit.

use crate::asinh::asinh_params;
use photon_core::{ImageF32, ImageGeometry};

const W: usize = 400;
const H: usize = 300;

/// Deterministic Gaussian noise (LCG + Box–Muller).
struct Noise(u64);
impl Noise {
    fn gauss(&mut self) -> f32 {
        let mut u = || {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let (a, b) = (u(), u());
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
    }
}

/// Sky with pixel noise, blotchy luminance grain and colour mottle, a red nebula, stars, and
/// a missing 1 px edge in one channel (as the colour-plane alignment leaves).
#[allow(clippy::needless_range_loop)]
fn field() -> ImageF32 {
    let mut n = Noise(11);
    let raw: Vec<f32> = (0..W * H).map(|_| n.gauss()).collect();
    let grain = crate::denoise::gaussian(&raw, W, H, 5.0);
    let mottle: Vec<Vec<f32>> = (0..3)
        .map(|_| {
            let r: Vec<f32> = (0..W * H).map(|_| n.gauss()).collect();
            crate::denoise::gaussian(&r, W, H, 7.0)
        })
        .collect();
    let mut img = ImageF32::new_nan(ImageGeometry::new(W as u64, H as u64, 3).unwrap()).unwrap();
    for c in 0..3 {
        for y in 0..H {
            for x in 0..W {
                let i = y * W + x;
                let d2 = (x as f32 - 150.0).powi(2) + (y as f32 - 140.0).powi(2);
                let mut v = 100.0
                    + 2.0 * n.gauss()
                    + 25.0 * grain[i]
                    + 40.0 * mottle[c][i]
                    + if c == 0 { 30.0 } else { 8.0 } * (-d2 / 3200.0).exp();
                for (sx, sy, a) in [
                    (60.0, 50.0, 3000.0),
                    (300.0, 220.0, 900.0),
                    (210.0, 80.0, 400.0),
                ] {
                    let r2 = (x as f32 - sx).powi(2) + (y as f32 - sy).powi(2);
                    v += a * (-r2 / 5.0).exp();
                }
                img.data[c * W * H + i] = v;
            }
        }
    }
    for i in 0..W {
        img.data[i] = f32::NAN;
    }
    img
}

fn fingerprint(v: &[f32]) -> u64 {
    v.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| {
        (h ^ u64::from(x.to_bits())).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn noise_steps_give_the_recorded_samples() {
    let mut img = field();
    crate::denoise::reduce_noise(&mut img, 0.8).unwrap();
    let a = fingerprint(&img.data);
    let p = asinh_params(&img, 0.16, -2.8).unwrap();
    let chroma = crate::noise::clean_visible_chroma(&mut img, &p).unwrap();
    let b = fingerprint(&img.data);
    let luma = crate::lumnoise::clean_visible_luminance(&mut img, &p);
    let c = fingerprint(&img.data);
    // Every path is exercised: something was cleaned at each step.
    assert!(chroma.thresholds.iter().any(|t| *t > 0.0), "{chroma:?}");
    assert!(luma.thresholds.iter().any(|t| *t > 0.0), "{luma:?}");
    assert_eq!(
        (a, b, c),
        (0xa264c4fe651763d1, 0x289dcc47144466b4, 0xec86be1fbdaf1275),
        "fingerprints (reduce_noise, chroma, luminance) = ({a:#x}, {b:#x}, {c:#x})"
    );
}
