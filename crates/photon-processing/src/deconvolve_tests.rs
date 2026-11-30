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

const SKY: f32 = 100.0;

/// Mono image: sky 100, noise σ = 1, Gaussian stars `(x, y, flux)` of width `sigma`, values
/// clipped at `clip`.
fn field(w: usize, h: usize, stars: &[(f32, f32, f32)], sigma: f32, clip: f32) -> ImageF32 {
    let mut n = Noise(7);
    let mut img = ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
    for y in 0..h {
        for x in 0..w {
            let mut v = SKY + n.gauss();
            for &(sx, sy, f) in stars {
                let r2 = (x as f32 - sx).powi(2) + (y as f32 - sy).powi(2);
                v += f / (std::f32::consts::TAU * sigma * sigma)
                    * (-r2 / (2.0 * sigma * sigma)).exp();
            }
            img.data[y * w + x] = v.min(clip);
        }
    }
    img
}

/// Flux above the sky and second-moment radius of the star at (cx, cy) within `r` px.
fn moments(img: &ImageF32, cx: f32, cy: f32, r: i64) -> (f64, f64) {
    let w = img.geometry.width as i64;
    let (mut f, mut m2) = (0.0, 0.0);
    for dy in -r..=r {
        for dx in -r..=r {
            let v = f64::from(img.data[((cy as i64 + dy) * w + cx as i64 + dx) as usize] - SKY);
            f += v;
            m2 += v * (dx * dx + dy * dy) as f64;
        }
    }
    (f, (m2 / f / 2.0).sqrt())
}

#[test]
fn sharpens_stars_and_conserves_their_flux() {
    // True stars σ = 1 px blurred by a PSF of σ = 1.5 px: observed σ ≈ 1.80 px.
    let stars = [
        (40.0, 40.0, 4000.0),
        (90.0, 70.0, 2500.0),
        (60.0, 100.0, 3000.0),
    ];
    let obs = (1.0f32 + 1.5 * 1.5).sqrt();
    let src = field(128, 128, &stars, obs, f32::INFINITY);
    let mut out = src.clone();
    let rep = deconvolve(&mut out, &[gauss(1.5 * 2.354_82)], 30).unwrap();
    assert_eq!(rep.iterations, 30);
    for &(x, y, _) in &stars {
        let (f0, s0) = moments(&src, x, y, 8);
        let (f1, s1) = moments(&out, x, y, 8);
        assert!(
            s1 < 0.85 * s0,
            "star at ({x}, {y}): width {s0:.3} → {s1:.3}"
        );
        assert!((f1 / f0 - 1.0).abs() < 0.03, "flux {f0:.1} → {f1:.1}");
    }
}

#[test]
fn leaves_the_sky_untouched_and_digs_no_rings() {
    let stars = [(64.0, 64.0, 60000.0)];
    let src = field(128, 128, &stars, 2.0, f32::INFINITY);
    let mut out = src.clone();
    let fwhm: f32 = 2.0 * 2.354_82;
    deconvolve(&mut out, &[gauss(fwhm)], 50).unwrap();
    let w = 128usize;
    // Far from the star: bit-identical (noise is never a structure).
    for y in 0..20 {
        for x in 0..w {
            assert_eq!(
                out.data[y * w + x],
                src.data[y * w + x],
                "sky changed at ({x}, {y})"
            );
        }
    }
    // Deringing: no pixel goes below the darkest input within one FWHM.
    let r = fwhm.ceil() as i64;
    for y in 40..88i64 {
        for x in 40..88i64 {
            let mut low = f32::INFINITY;
            for dy in -r..=r {
                for dx in -r..=r {
                    low = low.min(src.data[((y + dy) as usize) * w + (x + dx) as usize]);
                }
            }
            assert!(
                out.data[y as usize * w + x as usize] >= low - 1e-2,
                "ring at ({x}, {y})"
            );
        }
    }
}

#[test]
fn protects_clipped_cores_and_keeps_missing_samples() {
    // A star clipped at 3000 (a plateau of ~50 px) and a faint one; a column of NaN.
    let stars = [(128.0, 128.0, 400000.0), (60.0, 60.0, 3000.0)];
    let mut src = field(256, 256, &stars, 2.0, 3000.0);
    for y in 0..256 {
        src.data[y * 256 + 200] = f32::NAN;
    }
    let mut out = src.clone();
    let rep = deconvolve(&mut out, &[gauss(2.0 * 2.354_82)], 30).unwrap();
    assert!(
        rep.protected_fraction > 0.0,
        "the clipped core was not found"
    );
    for y in 124..=132 {
        for x in 124..=132 {
            assert_eq!(
                out.data[y * 256 + x],
                src.data[y * 256 + x],
                "core changed at ({x}, {y})"
            );
        }
    }
    let (_, s0) = moments(&src, 60.0, 60.0, 8);
    let (_, s1) = moments(&out, 60.0, 60.0, 8);
    assert!(s1 < s0, "faint star not sharpened: {s0:.3} → {s1:.3}");
    assert!((0..256).all(|y| out.data[y * 256 + 200].is_nan()));
}

#[test]
fn rejects_invalid_parameters_and_zero_iterations_is_identity() {
    let src = field(32, 32, &[(16.0, 16.0, 1000.0)], 1.5, f32::INFINITY);
    let mut out = src.clone();
    assert!(deconvolve(&mut out, &[gauss(0.5)], 10).is_err());
    assert!(deconvolve(&mut out, &[gauss(3.0)], 500).is_err());
    deconvolve(&mut out, &[gauss(3.0)], 0).unwrap();
    assert_eq!(out.data, src.data);
}

fn gauss(fwhm: f32) -> Psf {
    Psf::Gaussian { fwhm }
}

/// Mono field of stars with the given PSF shape: `(x, y, amplitude above the sky)`.
fn psf_field(w: usize, h: usize, stars: &[(f32, f32, f32)], psf: &Psf) -> ImageF32 {
    let mut n = Noise(13);
    let mut img = ImageF32::new_nan(ImageGeometry::new(w as u64, h as u64, 1).unwrap()).unwrap();
    for y in 0..h {
        for x in 0..w {
            let mut v = SKY + n.gauss();
            for &(sx, sy, a) in stars {
                let r2 = (x as f32 - sx).powi(2) + (y as f32 - sy).powi(2);
                v += a * psf.value(f64::from(r2)) as f32;
            }
            img.data[y * w + x] = v;
        }
    }
    img
}

/// Mean of `img − SKY` over the annulus `[r0, r1)` around (cx, cy).
fn annulus(img: &ImageF32, cx: f32, cy: f32, r0: f32, r1: f32) -> f64 {
    let w = img.geometry.width as i64;
    let (mut s, mut n) = (0.0, 0usize);
    let ri = r1.ceil() as i64;
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let r = ((dx * dx + dy * dy) as f32).sqrt();
            if r >= r0 && r < r1 {
                s += f64::from(img.data[((cy as i64 + dy) * w + cx as i64 + dx) as usize] - SKY);
                n += 1;
            }
        }
    }
    s / n as f64
}

#[test]
fn moffat_stars_deconvolved_with_their_psf_keep_no_dark_ring() {
    // Medium stars (peak 150–400 σ) with a Moffat profile, as on real stacks.
    let m = Psf::Moffat {
        fwhm: 4.0,
        beta: 2.5,
    };
    let stars: Vec<(f32, f32, f32)> = (0..9)
        .map(|i| {
            (
                40.0 + 60.0 * (i % 3) as f32,
                40.0 + 60.0 * (i / 3) as f32,
                150.0 + 30.0 * i as f32,
            )
        })
        .collect();
    let src = psf_field(200, 200, &stars, &m);
    let mut with_moffat = src.clone();
    let rep = deconvolve(&mut with_moffat, &[m], 30).unwrap();
    assert!(rep.channels[0].changed_fraction > 0.0);
    let mut with_gauss = src.clone();
    deconvolve(&mut with_gauss, &[gauss(4.0)], 30).unwrap();
    for &(x, y, _) in &stars {
        let (f0, s0) = moments(&src, x, y, 14);
        let (f1, s1) = moments(&with_moffat, x, y, 14);
        let (_, sg) = moments(&with_gauss, x, y, 14);
        // The matching PSF restores more than the mismatched Gaussian of the same FWHM.
        assert!(
            s1 < 0.7 * s0 && s1 < sg,
            "star ({x}, {y}): {s0:.3} → {s1:.3} (Gaussian {sg:.3})"
        );
        // Flux within 5 % (measured +3.5 %: positivity keeps a little of the noise around).
        assert!((f1 / f0 - 1.0).abs() < 0.05, "flux {f0:.1} → {f1:.1}");
        // No annulus between 1 and 4 FWHM below the sky (annulus means have σ ≲ 0.15).
        for k in 0..6 {
            let r0 = 4.0 + 2.0 * k as f32;
            let a = annulus(&with_moffat, x, y, r0, r0 + 2.0);
            assert!(a > -0.3, "dark ring at r {r0} around ({x}, {y}): {a:.3}");
        }
    }
}
#[test]
fn fft_convolution_matches_direct_convolution() {
    let (w, h) = (61usize, 47usize);
    let mut n = Noise(3);
    let src: Vec<f32> = (0..w * h).map(|_| 10.0 + n.gauss()).collect();
    let psf = Psf::Moffat {
        fwhm: 2.5,
        beta: 3.0,
    };
    let (r, k) = psf.kernel();
    assert!(((k.iter().map(|v| f64::from(*v)).sum::<f64>()) - 1.0).abs() < 1e-5);
    let c = crate::fft::Convolver::new(w, h, r, &k);
    let out = c.crop(&c.convolve(&c.pad(&src)));
    let kk = 2 * r + 1;
    for y in 0..h {
        for x in 0..w {
            let mut s = 0f64;
            for dy in 0..kk {
                for dx in 0..kk {
                    let sy = mirror(y as i64 + dy as i64 - r as i64, h);
                    let sx = mirror(x as i64 + dx as i64 - r as i64, w);
                    s += f64::from(k[dy * kk + dx]) * f64::from(src[sy * w + sx]);
                }
            }
            let got = f64::from(out[y * w + x]);
            assert!((got - s).abs() < 1e-4 * s, "({x}, {y}): {got} vs {s}");
        }
    }
}

#[test]
fn chromatic_blur_with_one_psf_per_channel_digs_no_channel_ring() {
    // Blue stars wider than red ones (lateral colour, dispersion), faint in red: the case where
    // a luminance-only deconvolution pushed the red sky under its background around stars.
    let stars: Vec<(f32, f32, f32)> = (0..4)
        .map(|i| {
            (
                50.0 + 100.0 * (i % 2) as f32,
                50.0 + 100.0 * (i / 2) as f32,
                400.0,
            )
        })
        .collect();
    let psfs = [
        Psf::Moffat {
            fwhm: 3.5,
            beta: 4.0,
        },
        Psf::Moffat {
            fwhm: 4.0,
            beta: 3.5,
        },
        Psf::Moffat {
            fwhm: 5.5,
            beta: 3.0,
        },
    ];
    let mut img = ImageF32::new_nan(ImageGeometry::new(200, 200, 3).unwrap()).unwrap();
    for (c, psf) in psfs.iter().enumerate() {
        let k = [0.3, 1.0, 1.0][c];
        let s: Vec<_> = stars.iter().map(|&(x, y, a)| (x, y, a * k)).collect();
        let plane = psf_field(200, 200, &s, psf);
        img.plane_mut(c as u32).copy_from_slice(&plane.data);
    }
    let src = img.clone();
    let rep = deconvolve(&mut img, &psfs, 20).unwrap();
    assert_eq!(rep.channels.len(), 3);
    for c in 0..3u32 {
        let plane = |im: &ImageF32| ImageF32 {
            geometry: ImageGeometry::new(200, 200, 1).unwrap(),
            data: im.plane(c).to_vec(),
        };
        let (a, b) = (plane(&src), plane(&img));
        for &(x, y, _) in &stars {
            let (f0, s0) = moments(&a, x, y, 16);
            let (f1, s1) = moments(&b, x, y, 16);
            assert!(s1 < s0, "channel {c}: star not sharpened {s0:.3} → {s1:.3}");
            assert!(
                (f1 / f0 - 1.0).abs() < 0.05,
                "channel {c}: flux {f0:.1} → {f1:.1}"
            );
            for k in 0..6 {
                let r0 = 4.0 + 2.0 * k as f32;
                let v = annulus(&b, x, y, r0, r0 + 2.0);
                assert!(v > -0.3, "channel {c}: dark ring at r {r0}: {v:.3}");
            }
        }
    }
}
