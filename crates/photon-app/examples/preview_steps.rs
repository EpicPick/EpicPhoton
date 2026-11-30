//! Times each step of a Studio develop preview **after** the cached part (everything up to the
//! deconvolution), on a real stack with the automatic settings. Development measurement tool,
//! not part of the product.
//!
//! `cargo run --release -p photon-app --example preview_steps -- <stack.fits> [runs]`
//! Prints, per step, the median of `runs` timed runs (after one warm-up run).

// A measurement tool: any failure should stop it at once.
#![allow(clippy::unwrap_used)]

use photon_app::develop::{preview, resolve_stretch, star_mask_of};
use photon_processing::develop::{DevelopParams, StretchMode, develop_linear_pre};
use std::sync::Arc;
use std::time::Instant;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// FNV-1a over the bits of every sample: two runs give the same value only for identical data.
fn fingerprint(v: &[f32]) -> u64 {
    v.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| {
        (h ^ u64::from(x.to_bits())).wrapping_mul(0x0100_0000_01b3)
    })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = std::path::PathBuf::from(args.next().expect("stack path"));
    let runs: usize = args.next().and_then(|r| r.parse().ok()).unwrap_or(3);
    let img = Arc::new(photon_app::services::read_image(&path).expect("read"));
    let g = img.geometry;
    let crop = Some([12, 8, g.width - 43, g.height - 41]);
    let mut p: DevelopParams = photon_app::auto::auto_develop(
        g.channels,
        crop,
        photon_app::auto::stack_color_matrix(&path),
    );
    p.psf = photon_app::psf::measure_psfs(&img)
        .expect("psf")
        .iter()
        .map(|f| f.psf)
        .collect();
    // The cached input of the post steps (white balance aside, the same work).
    let t = Instant::now();
    let (pre, report) = develop_linear_pre(&img, &p).expect("pre");
    eprintln!(
        "pre (cached in the Studio): {:.2} s, {}×{}",
        t.elapsed().as_secs_f64(),
        pre.geometry.width,
        pre.geometry.height
    );
    let StretchMode::Asinh {
        target,
        shadows_sigma,
        adaptive,
    } = p.stretch
    else {
        panic!("automatic settings use asinh")
    };
    let names = [
        "clone of the cached image",
        "reduce_noise",
        "adaptive_target + asinh_params",
        "clean_visible_chroma",
        "clean_visible_luminance",
        "star_mask_of",
        "reduce_stars",
        "resolve_stretch",
        "render (detail + stretch)",
        "curves + downsample (approx.)",
    ];
    let mut times: Vec<Vec<f64>> = vec![Vec::new(); names.len()];
    for run in 0..=runs {
        let mut lap = Vec::new();
        let mut t = Instant::now();
        let tick = |lap: &mut Vec<f64>, t: &mut Instant| {
            lap.push(t.elapsed().as_secs_f64());
            *t = Instant::now();
        };
        let mut out = pre.clone();
        let _ = &report;
        tick(&mut lap, &mut t);
        photon_processing::denoise::reduce_noise(&mut out, p.noise_reduction).unwrap();
        tick(&mut lap, &mut t);
        let print = run == runs;
        if print {
            println!(
                "fingerprint after reduce_noise          {:016x}",
                fingerprint(&out.data)
            );
        }
        let tg = if adaptive {
            photon_processing::asinh::adaptive_target(&out, target, shadows_sigma).unwrap()
        } else {
            target
        };
        let ap = photon_processing::asinh::asinh_params(&out, tg, shadows_sigma).unwrap();
        tick(&mut lap, &mut t);
        let chroma = photon_processing::noise::clean_visible_chroma(&mut out, &ap);
        tick(&mut lap, &mut t);
        if print {
            println!(
                "fingerprint after clean_visible_chroma  {:016x} {:?}",
                fingerprint(&out.data),
                chroma.map(|c| c.thresholds)
            );
        }
        let luma = photon_processing::lumnoise::clean_visible_luminance(&mut out, &ap);
        tick(&mut lap, &mut t);
        if print {
            println!(
                "fingerprint after clean_visible_lum.    {:016x} {:?}",
                fingerprint(&out.data),
                luma.thresholds
            );
        }
        let (mask, _) = star_mask_of(&out);
        tick(&mut lap, &mut t);
        photon_processing::starmask::reduce_stars(&mut out, &mask, p.star_reduction, 2).unwrap();
        tick(&mut lap, &mut t);
        let (mode, basis) = photon_app::develop::resolve_stretch_measured(&out, p.stretch).unwrap();
        tick(&mut lap, &mut t);
        let (mut r, _) = photon_processing::develop::render_measured(
            &out,
            mode,
            p.saturation,
            p.detail,
            Some(&mask),
            basis.as_ref(),
        )
        .unwrap();
        if print {
            // The former path (basis measured again) must give the same samples.
            let old_mode = resolve_stretch(&out, p.stretch).unwrap();
            let (old, _) = photon_processing::develop::render(
                &out,
                old_mode,
                p.saturation,
                p.detail,
                Some(&mask),
            )
            .unwrap();
            println!(
                "render identical to the former path: {}",
                old.samples == r.samples
            );
        }
        tick(&mut lap, &mut t);
        photon_processing::curves::apply(&mut r.samples, r.channels as usize, r.alpha, &p.curves)
            .unwrap();
        let _small: Vec<u16> = r.samples.iter().step_by(2).copied().collect();
        tick(&mut lap, &mut t);
        if run > 0 {
            for (i, v) in lap.into_iter().enumerate() {
                times[i].push(v);
            }
        }
    }
    let mut total = 0.0;
    for (n, v) in names.iter().zip(&times) {
        let m = median(v.clone());
        total += m;
        println!(
            "{n:<34} {m:>7.3} s   (runs: {})",
            v.iter()
                .map(|x| format!("{x:.3}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!("{:<34} {total:>7.3} s", "sum of medians");
    // The whole preview as the Studio calls it, cache warm (second call onwards).
    let mut whole = Vec::new();
    for run in 0..=runs {
        let t = Instant::now();
        preview(&img, &p, 2400, "Developed".into(), Some([0, 200, 255])).unwrap();
        if run > 0 {
            whole.push(t.elapsed().as_secs_f64());
        }
    }
    println!(
        "{:<34} {:>7.3} s   (runs: {})",
        "whole preview, cache warm",
        median(whole.clone()),
        whole
            .iter()
            .map(|x| format!("{x:.3}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    // A Studio edit of one setting, every run alternating between two values so each preview
    // is a real change (cache levels below that setting warm).
    type Edit = fn(&mut DevelopParams, bool);
    let edits: [(&str, Edit); 6] = [
        ("edit: noise reduction", |p, a| {
            p.noise_reduction = if a { 0.6 } else { 0.8 }
        }),
        ("edit: black point (stretch)", |p, a| {
            if let StretchMode::Asinh { shadows_sigma, .. } = &mut p.stretch {
                *shadows_sigma = if a { -2.4 } else { -2.8 };
            }
        }),
        ("edit: star reduction", |p, a| {
            p.star_reduction = if a { 0.3 } else { 0.5 }
        }),
        ("edit: detail", |p, a| p.detail = if a { 1.0 } else { 1.2 }),
        ("edit: saturation", |p, a| {
            p.saturation = if a { 1.2 } else { 1.0 }
        }),
        ("edit: curve", |p, a| {
            p.curves.master = if a { vec![[0.3, 0.25]] } else { Vec::new() };
        }),
    ];
    for (name, edit) in edits {
        let mut q = p.clone();
        let mut t = Vec::new();
        for run in 0..=runs {
            edit(&mut q, run % 2 == 0);
            let s = Instant::now();
            preview(&img, &q, 2400, "Developed".into(), Some([0, 200, 255])).unwrap();
            if run > 0 {
                t.push(s.elapsed().as_secs_f64());
            }
        }
        println!(
            "{name:<34} {:>7.3} s   (runs: {})",
            median(t.clone()),
            t.iter()
                .map(|x| format!("{x:.3}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}
