use super::*;
use photon_core::ImageGeometry;
use photon_processing::develop::StretchMode;

/// Noise, a gradient, a faint nebula and stars, so every step has work.
fn field() -> Arc<ImageF32> {
    let (w, h) = (192usize, 144usize);
    let g = ImageGeometry::new(w as u64, h as u64, 3).unwrap();
    let mut data = vec![0f32; g.samples_usize().unwrap()];
    for c in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let mut v = 100.0
                    + ((x * 31 + y * 17 + c * 7) % 13) as f32 * 0.6
                    + x as f32 * 0.05
                    + 30.0
                        * (-((x as f32 - 90.0).powi(2) + (y as f32 - 70.0).powi(2)) / 900.0).exp()
                        * if c == 0 { 1.0 } else { 0.4 };
                for (sx, sy, a) in [
                    (40.0, 30.0, 900.0),
                    (130.0, 90.0, 400.0),
                    (70.0, 60.0, 1500.0),
                    (160.0, 20.0, 250.0),
                    (25.0, 120.0, 600.0),
                ] {
                    let r2 = (x as f32 - sx).powi(2) + (y as f32 - sy).powi(2);
                    v += a * (-r2 / 3.0).exp();
                }
                data[c * w * h + y * w + x] = v;
            }
        }
    }
    Arc::new(ImageF32 { geometry: g, data })
}

fn base() -> DevelopParams {
    DevelopParams {
        noise_reduction: 0.8,
        adaptive_noise: true,
        detail: 1.2,
        star_reduction: 0.5,
        stretch: StretchMode::Asinh {
            target: 0.04,
            shadows_sigma: -2.8,
            adaptive: true,
        },
        ..DevelopParams::default()
    }
}

fn shot(img: &Arc<ImageF32>, p: &DevelopParams) -> (Vec<u8>, Vec<Vec<u8>>, Vec<f32>, Vec<f32>) {
    let v = crate::develop::preview(img, p, 96, "t".into(), Some([0, 200, 255])).unwrap();
    (
        (*v.rgba).clone(),
        v.layers.iter().map(|l| (*l.rgba).clone()).collect(),
        v.histogram,
        v.linear.data.clone(),
    )
}

/// Every later setting, changed one after the other with the caches warm, renders exactly
/// what the uncached chain renders.
#[test]
fn cached_previews_are_bit_identical_to_uncached_ones() {
    let img = field();
    let mut steps = vec![base()];
    let mut p = base();
    p.star_reduction = 0.2;
    steps.push(p.clone());
    p.detail = 0.4;
    steps.push(p.clone());
    p.saturation = 1.4;
    steps.push(p.clone());
    p.curves.master = vec![[0.25, 0.2], [0.7, 0.8]];
    steps.push(p.clone());
    p.curves.red = vec![[0.5, 0.45]];
    steps.push(p.clone());
    p.star_reduction = 0.0;
    p.detail = 0.0;
    steps.push(p.clone());
    p.noise_reduction = 0.4;
    steps.push(p.clone());
    steps.push(base());
    clear();
    let warm: Vec<_> = steps.iter().map(|p| shot(&img, p)).collect();
    for (i, p) in steps.iter().enumerate() {
        clear();
        let cold = shot(&img, p);
        assert!(warm[i].0 == cold.0, "step {i}: main rendering differs");
        assert!(
            warm[i].1 == cold.1,
            "step {i}: a layer (before, star mask) differs"
        );
        assert!(warm[i].2 == cold.2, "step {i}: histogram differs");
        assert!(warm[i].3 == cold.3, "step {i}: linear data differ");
    }
    // The settings do change the picture (the test would be empty otherwise).
    assert!(warm[0].0 != warm[1].0 && warm[3].0 != warm[4].0 && warm[6].0 != warm[7].0);
}

/// The render with the basis measured once gives what measuring it again gave, for an adaptive
/// and a fixed arcsinh stretch.
#[test]
fn reusing_the_measured_basis_renders_the_same_samples() {
    let img = field();
    for adaptive in [true, false] {
        let stretch = StretchMode::Asinh {
            target: 0.04,
            shadows_sigma: -2.8,
            adaptive,
        };
        let old_mode = crate::develop::resolve_stretch(&img, stretch).unwrap();
        let (old, _) = photon_processing::develop::render(&img, old_mode, 1.2, 1.0, None).unwrap();
        let (mode, basis) = crate::develop::resolve_stretch_measured(&img, stretch).unwrap();
        assert_eq!(mode, old_mode);
        let (new, _) =
            photon_processing::develop::render_measured(&img, mode, 1.2, 1.0, None, basis.as_ref())
                .unwrap();
        assert!(old.samples == new.samples, "adaptive {adaptive}");
    }
}
