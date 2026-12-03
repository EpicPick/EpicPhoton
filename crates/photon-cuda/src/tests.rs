//! Real-GPU tests. Without a driver or device they print why and return (CI without a GPU);
//! set `EPICPHOTON_REQUIRE_GPU=1` to make that a failure on GPU runners.

use super::*;
use photon_core::units::GIB;
use photon_cpu::{ClipOutputs, FrameParamsRef};

fn device() -> Option<CudaDevice> {
    match CudaDevice::open(0, 4 * GIB) {
        Ok(d) => Some(d),
        Err(e) => {
            if std::env::var_os("EPICPHOTON_REQUIRE_GPU").is_some() {
                panic!("GPU required but unavailable: {e}");
            }
            eprintln!("skipping GPU test: {e}");
            None
        }
    }
}

fn synthetic(frames: usize, n: usize) -> Vec<f32> {
    (0..frames * n)
        .map(|k| {
            let base = 1000.0 + ((k * 7919) % 211) as f32 * 0.5;
            match k % 131 {
                0 => f32::NAN,
                7 => base + 25_000.0,
                19 => base - 9_000.0,
                _ => base,
            }
        })
        .collect()
}

#[test]
fn saxpy_runs_on_the_gpu() {
    let Some(dev) = device() else { return };
    let n = 1_000_003usize;
    let x: Vec<f32> = (0..n).map(|i| i as f32).collect();
    let y0: Vec<f32> = (0..n).map(|i| (i % 7) as f32).collect();
    let mut dx = dev.alloc_zeros::<f32>(n).unwrap();
    let mut dy = dev.alloc_zeros::<f32>(n).unwrap();
    dev.upload(&x, &mut dx).unwrap();
    dev.upload(&y0, &mut dy).unwrap();
    dev.saxpy(2.5, &dx, &mut dy).unwrap();
    let mut y = vec![0.0f32; n];
    dev.download(&dy, &mut y).unwrap();
    for i in (0..n).step_by(9973) {
        assert_eq!(y[i], 2.5f32.mul_add(x[i], y0[i]));
    }
    eprintln!(
        "GPU: {} sm_{}{} ({} SMs), PTX from {}",
        dev.info().name,
        dev.info().compute_capability.0,
        dev.info().compute_capability.1,
        dev.info().multiprocessors,
        dev.info().ptx_source
    );
}

#[test]
fn ledger_tracks_and_bounds_device_allocations() {
    let Some(dev) = device() else { return };
    dev.ledger().set_budget(64 * MIB);
    let a = dev.alloc_zeros::<f32>(1).unwrap();
    assert_eq!(
        dev.ledger().snapshot().in_use,
        ALLOC_GRANULE,
        "a 4-byte buffer accounts one granule"
    );
    let b = dev.alloc_zeros::<u8>((40 * MIB) as usize).unwrap();
    assert!(matches!(
        dev.alloc_zeros::<u8>((30 * MIB) as usize),
        Err(PhotonError::OverBudget { .. })
    ));
    drop((a, b));
    assert_eq!(dev.ledger().snapshot().in_use, 0);
    assert_eq!(dev.ledger().snapshot().live, 0);
}

#[test]
fn mean_matches_cpu_reference() {
    let Some(dev) = device() else { return };
    let (frames, n) = (17usize, 65_537usize);
    let data = synthetic(frames, n);
    let w: Vec<f32> = (0..frames).map(|f| 0.5 + f as f32 * 0.1).collect();
    let s: Vec<f32> = (0..frames).map(|f| 1.0 + f as f32 * 0.01).collect();
    let o: Vec<f32> = (0..frames).map(|f| f as f32 * -2.0).collect();
    let fp = FrameParams::upload(&dev, &w, &s, &o).unwrap();
    // GPU: two chunks (10 + 7 frames) into the same accumulators.
    let mut chunk = dev.alloc_zeros::<f32>(10 * n).unwrap();
    let (mut sum, mut wsum, mut count) = (
        dev.alloc_zeros::<f64>(n).unwrap(),
        dev.alloc_zeros::<f64>(n).unwrap(),
        dev.alloc_zeros::<u32>(n).unwrap(),
    );
    let fp2 = FrameParams::upload(&dev, &w[10..], &s[10..], &o[10..]).unwrap();
    dev.upload(&data[..10 * n], &mut chunk).unwrap();
    dev.mean_accumulate(&chunk, &fp, &mut sum, &mut wsum, &mut count, 10, n as u64)
        .unwrap();
    dev.upload(&data[10 * n..], &mut chunk).unwrap();
    dev.mean_accumulate(&chunk, &fp2, &mut sum, &mut wsum, &mut count, 7, n as u64)
        .unwrap();
    let mut out = dev.alloc_zeros::<f32>(n).unwrap();
    dev.mean_finalize(&sum, &wsum, &mut out, n as u64).unwrap();
    let mut gpu = vec![0.0f32; n];
    dev.download(&out, &mut gpu).unwrap();
    let mut gcount = vec![0u32; n];
    dev.download(&count, &mut gcount).unwrap();
    // CPU reference in one pass.
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut cs, mut cw, mut cc) = (vec![0.0; n], vec![0.0; n], vec![0u32; n]);
    photon_cpu::mean_accumulate(&data, p, &mut cs, &mut cw, &mut cc, frames, n);
    let mut cpu = vec![0.0f32; n];
    photon_cpu::mean_finalize(&cs, &cw, &mut cpu);
    assert_eq!(gcount, cc);
    let mut max_rel = 0.0f64;
    for i in 0..n {
        let (g, c) = (f64::from(gpu[i]), f64::from(cpu[i]));
        assert_eq!(g.is_nan(), c.is_nan());
        if c.is_finite() {
            max_rel = max_rel.max((g - c).abs() / c.abs().max(1.0));
        }
    }
    // FP64 accumulation, FP32 output: one f32 ulp at most.
    assert!(max_rel <= 1.2e-7, "max relative difference {max_rel}");
}

#[test]
fn sigma_clip_matches_cpu_reference() {
    let Some(dev) = device() else { return };
    let (frames, n) = (31usize, 50_000usize);
    let data = synthetic(frames, n);
    let w = vec![1.0f32; frames];
    let s = vec![1.0f32; frames];
    let o = vec![0.0f32; frames];
    let fp = FrameParams::upload(&dev, &w, &s, &o).unwrap();
    let mut stack = dev.alloc_zeros::<f32>(frames * n).unwrap();
    dev.upload(&data, &mut stack).unwrap();
    let mut out = SigmaOutputs::alloc(&dev, n).unwrap();
    dev.sigma_clip(&stack, &fp, &mut out, frames as u32, n as u64, 3.0, 3.0, 10)
        .unwrap();
    let (mut gv, mut glo, mut ghi, mut gk) =
        (vec![0.0f32; n], vec![0u32; n], vec![0u32; n], vec![0u32; n]);
    dev.download(&out.values, &mut gv).unwrap();
    dev.download(&out.rej_low, &mut glo).unwrap();
    dev.download(&out.rej_high, &mut ghi).unwrap();
    dev.download(&out.kept, &mut gk).unwrap();
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut cv, mut clo, mut chi, mut ck) =
        (vec![0.0f32; n], vec![0u32; n], vec![0u32; n], vec![0u32; n]);
    photon_cpu::sigma_clip(
        &data,
        p,
        ClipOutputs {
            values: &mut cv,
            rej_low: &mut clo,
            rej_high: &mut chi,
            kept: &mut ck,
        },
        frames,
        n,
        3.0,
        3.0,
        10,
    );
    // Rejection decisions must agree exactly (they compare FP64 statistics far from the
    // thresholds on this fixture); values to FP32 rounding.
    assert_eq!(glo, clo);
    assert_eq!(ghi, chi);
    assert_eq!(gk, ck);
    assert!(
        clo.iter().sum::<u32>() > 0 && chi.iter().sum::<u32>() > 0,
        "fixture exercises both tails"
    );
    for i in 0..n {
        let (g, c) = (gv[i], cv[i]);
        assert!(
            (g.is_nan() && c.is_nan()) || (g - c).abs() <= 1.2e-7 * c.abs().max(1.0),
            "pixel {i}: {g} vs {c}"
        );
    }
}

#[test]
fn median_is_bit_identical_to_cpu_reference() {
    let Some(dev) = device() else { return };
    // 30 frames with NaNs every 131 samples: pixels have odd and even finite counts.
    let (frames, n) = (30usize, 70_001usize);
    let data = synthetic(frames, n);
    let w = vec![1.0f32; frames];
    let s: Vec<f32> = (0..frames).map(|f| 1.0 + f as f32 * 0.003).collect();
    let o: Vec<f32> = (0..frames).map(|f| f as f32 * -1.5).collect();
    let fp = FrameParams::upload(&dev, &w, &s, &o).unwrap();
    let mut stack = dev.alloc_zeros::<f32>(frames * n).unwrap();
    dev.upload(&data, &mut stack).unwrap();
    let mut out = SigmaOutputs::alloc(&dev, n).unwrap();
    dev.median(&mut stack, &fp, &mut out, frames as u32, n as u64)
        .unwrap();
    let (mut gv, mut gk) = (vec![0.0f32; n], vec![0u32; n]);
    dev.download(&out.values, &mut gv).unwrap();
    dev.download(&out.kept, &mut gk).unwrap();
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut cv, mut ck) = (vec![0.0f32; n], vec![0u32; n]);
    photon_cpu::median(&data, p, &mut cv, &mut ck, frames, n);
    assert_eq!(gk, ck);
    assert!(ck.iter().any(|&k| k % 2 == 0) && ck.iter().any(|&k| k % 2 == 1));
    for i in 0..n {
        assert!(
            gv[i].to_bits() == cv[i].to_bits()
                || (gv[i] == cv[i])
                || (gv[i].is_nan() && cv[i].is_nan()),
            "pixel {i}: {} vs {}",
            gv[i],
            cv[i]
        );
    }
}

fn be_bytes(fmt: RawFormat, k: usize) -> Vec<u8> {
    // Values spanning each format's range, with repeats of BLANK candidates and specials.
    match fmt {
        RawFormat::U8 => vec![(k * 37 % 256) as u8],
        RawFormat::I16 => (((k as i64 * 7919) % 65536 - 32768) as i16)
            .to_be_bytes()
            .to_vec(),
        RawFormat::I32 => (((k as i64).wrapping_mul(2_654_435_761) % 4_294_967_296 - 2_147_483_648)
            as i32)
            .to_be_bytes()
            .to_vec(),
        RawFormat::F32 => {
            let v = match k % 97 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => -0.0,
                3 => 1.0e-40, // subnormal
                _ => (k as f32 - 5000.0) * 13.37,
            };
            v.to_be_bytes().to_vec()
        }
    }
}

#[test]
fn device_decoding_is_bit_identical_to_host_decoding() {
    let Some(dev) = device() else { return };
    let (frames, n) = (5usize, 40_009usize);
    let fmts = [
        (RawFormat::U8, photon_core::SampleFormat::U8),
        (RawFormat::I16, photon_core::SampleFormat::I16),
        (RawFormat::I32, photon_core::SampleFormat::I32),
        (RawFormat::F32, photon_core::SampleFormat::F32),
    ];
    for (fmt, sample) in fmts {
        let raw: Vec<u8> = (0..frames * n).flat_map(|k| be_bytes(fmt, k)).collect();
        // Per-frame parameters: identity, unsigned-16 convention, odd scale, BLANK.
        let bzero = [0.0, 32768.0, -12.5, 1.0e6, 0.25];
        let bscale = [1.0, 1.0, 0.0625, 3.3, 1.0];
        let blank: [Option<i64>; 5] = [None, Some(-32768), None, Some(7), Some(0)];
        let mut dp = DecodeParams::alloc(&dev, frames).unwrap();
        dp.upload(&dev, &bzero, &bscale, &blank).unwrap();
        // Through pinned memory, as the stacking path does.
        let mut pinned = dev.alloc_pinned(raw.len()).unwrap();
        pinned.as_mut_bytes().copy_from_slice(&raw);
        let mut draw = dev.alloc_zeros::<u8>(raw.len()).unwrap();
        dev.upload_pinned(&pinned, raw.len(), &mut draw).unwrap();
        let mut out = dev.alloc_zeros::<f32>(frames * n).unwrap();
        dev.decode(fmt, &draw, &mut out, &dp, frames as u32, n as u64)
            .unwrap();
        let mut gpu = vec![0.0f32; frames * n];
        dev.download(&out, &mut gpu).unwrap();
        let bps = fmt.bytes();
        for f in 0..frames {
            let mut cpu = vec![0.0f32; n];
            let blank_f = if matches!(fmt, RawFormat::F32) {
                None
            } else {
                blank[f]
            };
            photon_io::fits::decode_samples(
                sample,
                bzero[f],
                bscale[f],
                blank_f,
                &raw[f * n * bps..(f + 1) * n * bps],
                &mut cpu,
            );
            for i in 0..n {
                let (g, c) = (gpu[f * n + i], cpu[i]);
                assert!(
                    g.to_bits() == c.to_bits() || (g.is_nan() && c.is_nan()),
                    "{fmt:?} frame {f} sample {i}: gpu {g} cpu {c}"
                );
            }
        }
    }
}

#[test]
fn device_calibration_matches_cpu() {
    let Some(dev) = device() else { return };
    let (frames, n) = (7usize, 30_011usize);
    let data: Vec<f32> = (0..frames * n)
        .map(|k| {
            if k % 101 == 0 {
                f32::NAN
            } else {
                1000.0 + (k % 977) as f32 * 1.7
            }
        })
        .collect();
    let sub: Vec<f32> = (0..n)
        .map(|i| {
            if i % 503 == 0 {
                f32::NAN
            } else {
                480.0 + (i % 13) as f32
            }
        })
        .collect();
    let div: Vec<f32> = (0..n)
        .map(|i| match i % 211 {
            0 => 0.0,
            1 => 0.01,
            _ => 0.7 + (i % 50) as f32 * 0.01,
        })
        .collect();
    for (use_sub, use_div) in [(true, true), (true, false), (false, true)] {
        let mut chunk = dev.alloc_zeros::<f32>(frames * n).unwrap();
        dev.upload(&data, &mut chunk).unwrap();
        let mut cal = CalibBand::alloc(&dev, n, use_sub, use_div).unwrap();
        if use_sub {
            dev.upload(&sub, &mut cal.sub).unwrap();
        }
        if use_div {
            dev.upload(&div, &mut cal.div).unwrap();
        }
        dev.calibrate(&mut chunk, &cal, 0.05, frames as u32, n as u64)
            .unwrap();
        let mut gpu = vec![0.0f32; frames * n];
        dev.download(&chunk, &mut gpu).unwrap();
        let mut cpu = data.clone();
        photon_cpu::calibrate(
            &mut cpu,
            use_sub.then_some(&sub[..]),
            use_div.then_some(&div[..]),
            0.05,
            frames,
            n,
        );
        for k in 0..frames * n {
            assert!(
                gpu[k].to_bits() == cpu[k].to_bits() || (gpu[k].is_nan() && cpu[k].is_nan()),
                "({use_sub},{use_div}) {k}: {} vs {}",
                gpu[k],
                cpu[k]
            );
        }
    }
}

fn mosaic(w: usize, h: usize) -> Vec<f32> {
    (0..w * h)
        .map(|k| {
            if k % 97 == 13 {
                f32::NAN
            } else {
                200.0 + ((k * 7919) % 1013) as f32 * 1.7
            }
        })
        .collect()
}

#[test]
fn demosaic_and_luminance_are_bit_identical_to_cpu() {
    use photon_processing::cfa::{CfaPattern, DemosaicMethod, demosaic};
    let Some(dev) = device() else { return };
    let (w, h) = (301usize, 203usize);
    let data = mosaic(w, h);
    for name in ["GBRG", "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"] {
        let p = CfaPattern::parse(name).unwrap();
        let side = if name.len() == 4 { 2 } else { 6 };
        let codes: Vec<u8> = (0..side * side)
            .map(|i| p.color(i % side, i / side))
            .collect();
        let img = photon_core::ImageF32 {
            geometry: photon_core::ImageGeometry::new(w as u64, h as u64, 1).unwrap(),
            data: data.clone(),
        };
        let cpu = demosaic(&img, &p, DemosaicMethod::Bilinear).unwrap();
        let mut src = dev.alloc_zeros::<f32>(w * h).unwrap();
        dev.upload(&data, &mut src).unwrap();
        let mut pat = dev.alloc_zeros::<u8>(codes.len()).unwrap();
        dev.upload(&codes, &mut pat).unwrap();
        let mut out = dev.alloc_zeros::<f32>(3 * w * h).unwrap();
        dev.demosaic_bilinear(
            &src,
            &mut out,
            &pat,
            side as u32,
            side as u32,
            w as u32,
            h as u32,
        )
        .unwrap();
        let mut gpu = vec![0.0f32; 3 * w * h];
        dev.download(&out, &mut gpu).unwrap();
        for (i, (g, c)) in gpu.iter().zip(&cpu.data).enumerate() {
            assert!(
                g.to_bits() == c.to_bits() || (g.is_nan() && c.is_nan()),
                "{name} sample {i}: GPU {g} CPU {c}"
            );
        }
        let mut lum = dev.alloc_zeros::<f32>(w * h).unwrap();
        dev.luminance3(&out, &mut lum, (w * h) as u64).unwrap();
        let mut gl = vec![0.0f32; w * h];
        dev.download(&lum, &mut gl).unwrap();
        let cl = photon_processing::asinh::luminance(&cpu);
        assert!(
            gl.iter()
                .zip(&cl)
                .all(|(g, c)| g.to_bits() == c.to_bits() || (g.is_nan() && c.is_nan()))
        );
    }
}

#[test]
fn warp_matches_cpu_reprojection() {
    use photon_registration::{Affine, Interpolation, warp};
    let Some(dev) = device() else { return };
    let (w, h) = (257usize, 191usize);
    let data = mosaic(w, h);
    let img = photon_core::ImageF32 {
        geometry: photon_core::ImageGeometry::new(w as u64, h as u64, 1).unwrap(),
        data: data.clone(),
    };
    let th = 1.3f64.to_radians();
    let t = Affine {
        a: th.cos(),
        b: -th.sin(),
        c: th.sin(),
        d: th.cos(),
        tx: 7.31,
        ty: -4.62,
    };
    let mut src = dev.alloc_zeros::<f32>(w * h).unwrap();
    dev.upload(&data, &mut src).unwrap();
    let mut out = dev.alloc_zeros::<f32>(w * h).unwrap();
    for interp in [Interpolation::Bilinear, Interpolation::Lanczos3] {
        let cpu = warp(&img, &t, w as u64, h as u64, interp).unwrap();
        dev.warp(
            &src,
            w as u32,
            h as u32,
            1,
            &mut out,
            w as u32,
            h as u32,
            [t.a, t.b, t.c, t.d, t.tx, t.ty],
            interp == Interpolation::Lanczos3,
        )
        .unwrap();
        let mut gpu = vec![0.0f32; w * h];
        dev.download(&out, &mut gpu).unwrap();
        let mut worst = 0.0f64;
        for (i, (g, c)) in gpu.iter().zip(&cpu.data).enumerate() {
            assert_eq!(g.is_nan(), c.is_nan(), "{interp:?} coverage differs at {i}");
            if c.is_finite() {
                worst = worst.max(f64::from((g - c).abs()) / f64::from(c.abs()).max(1.0));
            }
        }
        // Same operations in f64; only sin() may differ by an ulp: one f32 ulp at most.
        assert!(
            worst <= 1.2e-7,
            "{interp:?}: worst relative difference {worst}"
        );
    }
}

#[test]
fn a_warp_window_is_bit_identical_to_the_whole_frame_and_runs_on_a_sibling_stream() {
    use photon_core::{Band, warp_source_rect};
    let Some(dev) = device() else { return };
    let sib = dev.sibling().unwrap();
    let (w, h) = (257u64, 191u64);
    let data = mosaic(w as usize, h as usize);
    let th = 31f64.to_radians();
    let t = [th.cos(), -th.sin(), th.sin(), th.cos(), 40.3, -60.7];
    let mut src = dev.alloc_zeros::<f32>(data.len()).unwrap();
    dev.upload(&data, &mut src).unwrap();
    let mut full = dev.alloc_zeros::<f32>(data.len()).unwrap();
    let mut win_src = sib.alloc_zeros::<f32>(data.len()).unwrap();
    let mut win_out = sib.alloc_zeros::<f32>(data.len()).unwrap();
    for lanczos in [false, true] {
        dev.warp(
            &src, w as u32, h as u32, 1, &mut full, w as u32, h as u32, t, lanczos,
        )
        .unwrap();
        let mut whole = vec![0f32; data.len()];
        dev.download(&full, &mut whole).unwrap();
        for (x0, y0, cols, rows) in [(0, 0, w, 13), (0, 90, w, 21), (100, 150, 57, 41)] {
            let out = Band {
                channel: 0,
                x0,
                y0,
                cols,
                rows,
            };
            let need = warp_source_rect(t, &out, w, h).unwrap();
            let mut cutv = Vec::new();
            for y in need.y0..need.y0 + need.rows {
                let s = (y * w + need.x0) as usize;
                cutv.extend_from_slice(&data[s..s + need.cols as usize]);
            }
            sib.upload(&cutv, &mut win_src).unwrap();
            sib.warp_window(
                &win_src,
                &need,
                w as u32,
                h as u32,
                1,
                &mut win_out,
                &out,
                t,
                lanczos,
            )
            .unwrap();
            let mut got = vec![0f32; out.pixels_usize().unwrap()];
            sib.download(&win_out, &mut got).unwrap();
            for (k, g) in got.iter().enumerate() {
                let (x, y) = (x0 + k as u64 % cols, y0 + k as u64 / cols);
                let want = whole[(y * w + x) as usize];
                assert!(
                    g.to_bits() == want.to_bits() || (g.is_nan() && want.is_nan()),
                    "lanczos {lanczos} {out:?} at ({x}, {y})"
                );
            }
            // A window without the needed samples is refused before launch.
            let short = Band {
                rows: need.rows - 1,
                ..need
            };
            assert!(
                sib.warp_window(
                    &win_src,
                    &short,
                    w as u32,
                    h as u32,
                    1,
                    &mut win_out,
                    &out,
                    t,
                    lanczos
                )
                .is_err()
            );
        }
    }
}

#[test]
fn a_demosaic_window_is_bit_identical_to_the_cpu_and_refuses_short_windows() {
    use photon_core::{Band, ImageF32, ImageGeometry, PlaneWindow};
    use photon_processing::cfa::{CfaPattern, DemosaicMethod, demosaic, demosaic_source_rect};
    let Some(dev) = device() else { return };
    let sib = dev.sibling().unwrap();
    let (w, h) = (301u64, 203u64);
    let data = mosaic(w as usize, h as usize);
    for name in ["RGGB", "GBRG", "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"] {
        let p = CfaPattern::parse(name).unwrap();
        let side = if p.is_bayer() { 2u32 } else { 6 };
        let codes: Vec<u8> = (0..side * side)
            .map(|i| p.color((i % side) as usize, (i / side) as usize))
            .collect();
        let whole = demosaic(
            &ImageF32 {
                geometry: ImageGeometry::new(w, h, 1).unwrap(),
                data: data.clone(),
            },
            &p,
            DemosaicMethod::Bilinear,
        )
        .unwrap();
        let mut pat = sib.alloc_zeros::<u8>(codes.len()).unwrap();
        sib.upload(&codes, &mut pat).unwrap();
        let mut src = sib.alloc_zeros::<f32>(data.len()).unwrap();
        let mut out = sib.alloc_zeros::<f32>(data.len()).unwrap();
        let windows = [
            (0, 0, w, 13),
            (0, 190, w, 13),
            (100, 50, 57, 41),
            (w - 5, h - 4, 5, 4),
            (0, 0, 1, 1),
        ];
        for (x0, y0, cols, rows) in windows {
            for channel in 0..3u32 {
                let d = Band {
                    channel,
                    x0,
                    y0,
                    cols,
                    rows,
                };
                let s = demosaic_source_rect(&d, w, h, &p, DemosaicMethod::Bilinear);
                let mut cut = Vec::new();
                for y in s.y0..s.y0 + s.rows {
                    let a = (y * w + s.x0) as usize;
                    cut.extend_from_slice(&data[a..a + s.cols as usize]);
                }
                sib.upload(&cut, &mut src).unwrap();
                sib.demosaic_window(
                    &src,
                    &s,
                    &pat,
                    (side, side),
                    w as u32,
                    h as u32,
                    &mut out,
                    &d,
                    channel,
                )
                .unwrap();
                let mut got = vec![0f32; d.pixels_usize().unwrap()];
                sib.download(&out, &mut got).unwrap();
                let mut cpu = vec![0f32; got.len()];
                let win = PlaneWindow::new(&cut, s, w, h).unwrap();
                photon_processing::cfa::demosaic_window(
                    &win,
                    &p,
                    DemosaicMethod::Bilinear,
                    channel as u8,
                    &d,
                    &mut cpu,
                )
                .unwrap();
                let plane = whole.plane(channel);
                for (k, (g, c)) in got.iter().zip(&cpu).enumerate() {
                    let (x, y) = (x0 + k as u64 % cols, y0 + k as u64 / cols);
                    let full = plane[(y * w + x) as usize];
                    let same =
                        |a: f32, b: f32| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan());
                    assert!(
                        same(*g, *c) && same(*g, full),
                        "{name} c{channel} {d:?} at ({x}, {y}): GPU {g} CPU {c} whole {full}"
                    );
                }
                // A window missing needed samples is refused before launch.
                if s.x0 > 0 || s.x0 + s.cols < w {
                    let short = Band {
                        cols: s.cols - 1,
                        x0: if s.x0 > 0 { s.x0 + 1 } else { s.x0 },
                        ..s
                    };
                    assert!(
                        sib.demosaic_window(
                            &src,
                            &short,
                            &pat,
                            (side, side),
                            w as u32,
                            h as u32,
                            &mut out,
                            &d,
                            channel
                        )
                        .is_err()
                    );
                }
            }
        }
        // Outputs outside the mosaic and channels beyond blue are refused.
        let bad = Band {
            channel: 0,
            x0: w - 2,
            y0: 0,
            cols: 3,
            rows: 1,
        };
        let all = Band {
            channel: 0,
            x0: 0,
            y0: 0,
            cols: w,
            rows: h,
        };
        assert!(
            sib.demosaic_window(
                &src,
                &all,
                &pat,
                (side, side),
                w as u32,
                h as u32,
                &mut out,
                &bad,
                0
            )
            .is_err()
        );
        assert!(
            sib.demosaic_window(
                &src,
                &all,
                &pat,
                (side, side),
                w as u32,
                h as u32,
                &mut out,
                &all,
                3
            )
            .is_err()
        );
    }
}
