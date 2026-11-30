use super::*;

/// Deterministic pseudo-random numbers (xorshift) for fixtures.
pub(crate) struct Rng(pub(crate) u64);
impl Rng {
    pub(crate) fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    pub(crate) fn gauss(&mut self) -> f64 {
        let (u, v) = (self.next().max(1e-12), self.next());
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// A star field: background `bg` with a gradient, Gaussian noise `noise`, stars of FWHM `fwhm`
/// at the given positions and fluxes.
pub(crate) fn field(
    w: usize,
    h: usize,
    stars: &[(f64, f64, f64)],
    fwhm: f64,
    noise: f64,
    seed: u64,
) -> Vec<f32> {
    let s = fwhm / 2.354_820_045;
    let mut rng = Rng(seed | 1);
    let mut img: Vec<f64> = (0..w * h)
        .map(|k| 500.0 + (k % w) as f64 * 0.05 + noise * rng.gauss())
        .collect();
    for &(sx, sy, flux) in stars {
        let amp = flux / (std::f64::consts::TAU * s * s);
        let r = (5.0 * s).ceil() as i64;
        for y in (sy as i64 - r).max(0)..=(sy as i64 + r).min(h as i64 - 1) {
            for x in (sx as i64 - r).max(0)..=(sx as i64 + r).min(w as i64 - 1) {
                let d2 = (x as f64 - sx).powi(2) + (y as f64 - sy).powi(2);
                img[y as usize * w + x as usize] += amp * (-d2 / (2.0 * s * s)).exp();
            }
        }
    }
    img.into_iter().map(|v| v as f32).collect()
}

pub(crate) fn random_stars(n: usize, w: usize, h: usize, seed: u64) -> Vec<(f64, f64, f64)> {
    let mut rng = Rng(seed | 1);
    (0..n)
        .map(|_| {
            (
                20.0 + rng.next() * (w as f64 - 40.0),
                20.0 + rng.next() * (h as f64 - 40.0),
                3_000.0 + rng.next() * 60_000.0,
            )
        })
        .collect()
}

#[test]
fn detects_injected_stars_with_accurate_centroids_and_fwhm() {
    let (w, h) = (400, 300);
    let truth = random_stars(60, w, h, 7);
    let plane = field(w, h, &truth, 3.0, 5.0, 11);
    let (stars, m) = analyze(&plane, w, h, &DetectOptions::default());
    // Recall: injected stars well separated from neighbours are found within 0.2 px.
    let mut found = 0;
    for &(x, y, _) in &truth {
        if stars.iter().any(|s| (s.x - x).hypot(s.y - y) < 0.2) {
            found += 1;
        }
    }
    assert!(found >= 54, "found {found} of 60");
    // False positives: detections must all be near an injected star.
    let false_pos = stars
        .iter()
        .filter(|s| {
            !truth
                .iter()
                .any(|&(x, y, _)| (s.x - x).hypot(s.y - y) < 3.0)
        })
        .count();
    assert_eq!(false_pos, 0, "no detection on pure noise");
    assert!((m.median_fwhm - 3.0).abs() < 0.3, "FWHM {}", m.median_fwhm);
    assert!(
        m.median_eccentricity < 0.35,
        "round stars: {}",
        m.median_eccentricity
    );
    assert!((m.noise - 5.0).abs() < 0.5, "noise {}", m.noise);
    assert!(
        (m.background - 510.0).abs() < 2.0,
        "background {}",
        m.background
    );
    assert!(
        stars.windows(2).all(|p| p[0].flux >= p[1].flux),
        "sorted by flux"
    );
}

#[test]
fn hot_pixels_and_saturated_stars_are_rejected() {
    let (w, h) = (120, 100);
    let mut plane = field(
        w,
        h,
        &[(40.0, 40.0, 20_000.0), (80.0, 60.0, 400_000.0)],
        3.0,
        2.0,
        3,
    );
    plane[20 * w + 90] = 50_000.0; // hot pixel
    let o = DetectOptions {
        saturation: 10_000.0,
        ..Default::default()
    };
    let (stars, m) = analyze(&plane, w, h, &o);
    assert_eq!(stars.len(), 1, "{stars:?}");
    assert_eq!(m.rejected_small, 1);
    assert_eq!(m.rejected_saturated, 1);
}

#[test]
fn trails_are_not_stars() {
    let (w, h) = (300, 200);
    let mut plane = field(
        w,
        h,
        &[(60.0, 60.0, 30_000.0), (220.0, 150.0, 30_000.0)],
        3.0,
        3.0,
        8,
    );
    // A one-pixel-wide satellite trail across the frame.
    for x in 0..w {
        let y = (20.0 + x as f64 * 0.37) as usize;
        plane[y * w + x] += 20_000.0;
    }
    let (stars, m) = analyze(&plane, w, h, &DetectOptions::default());
    assert_eq!(stars.len(), 2, "{stars:?}");
    assert!(m.rejected_elongated > 0);
}
