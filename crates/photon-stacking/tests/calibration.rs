//! Device decoding and calibration end to end, against synthetic ground truth.

use photon_core::units::GIB;
use photon_core::{CancelToken, FrameInfo, FrameKind, ImageF32};
use photon_cuda::CudaDevice;
use photon_io::scan::{ScanOutcome, scan_folder};
use photon_io::synthetic::{CalibSpec, write_calibration_dataset};
use photon_resources::{Availability, BudgetPolicy, Ledger};
use photon_stacking::*;
use std::path::Path;

fn inputs(vram_cap: Option<u64>) -> PlanInputs {
    PlanInputs {
        availability: Availability {
            vram_total: Some(24 * GIB),
            vram_free: Some(22 * GIB),
            ram_total: Some(64 * GIB),
            ram_available: Some(48 * GIB),
            disk_free: Some(500 * GIB),
        },
        policy: BudgetPolicy {
            user_gpu_cap: vram_cap,
            user_ram_cap: Some(8 * GIB),
            gpu_reserve_bytes: 0,
            gpu_reserve_fraction: 0.0,
            ram_reserve_bytes: 0,
            ..Default::default()
        },
        context_overhead: None,
        attributed_vram: 0,
        attributed_ram: 0,
    }
}

fn frames(dir: &Path) -> Vec<FrameInfo> {
    scan_folder(dir, false, |_, _| {})
        .expect("scan fixture folder")
        .into_iter()
        .map(|e| match e.outcome {
            ScanOutcome::Indexed(f) => f,
            ScanOutcome::Failed { reason, .. } => panic!("{reason}"),
        })
        .collect()
}

fn device() -> Option<CudaDevice> {
    match CudaDevice::open(0, 0) {
        Ok(d) => Some(d),
        Err(e) => {
            assert!(std::env::var_os("EPICPHOTON_REQUIRE_GPU").is_none(), "{e}");
            eprintln!("skipping GPU part: {e}");
            None
        }
    }
}

fn run(
    fr: &[FrameInfo],
    params: &StackParams,
    dev: Option<&CudaDevice>,
    vram_cap: Option<u64>,
) -> (Plan, StackOutput) {
    let p = plan(fr, params, &inputs(vram_cap)).expect("plan fixture stack");
    assert!(p.preflight.viable(), "{:?}", p.preflight.blockers);
    let ram = Ledger::new("RAM", p.ram_ledger_budget);
    let out = match dev {
        Some(d) => {
            d.ledger().set_budget(p.vram_ledger_budget);
            d.ledger().reset_peak();
            let mut be = CudaBackend::new(d);
            let o = execute(
                &p,
                fr,
                params,
                &mut be,
                &ram,
                Some(d.ledger()),
                &CancelToken::new(),
                &mut |_| {},
            )
            .expect("execute CUDA fixture stack");
            drop(be);
            assert_eq!(d.ledger().snapshot().in_use, 0, "device buffers released");
            assert!(
                d.ledger().snapshot().peak <= p.preflight.vram_peak.high,
                "measured {} ≤ estimate {}",
                d.ledger().snapshot().peak,
                p.preflight.vram_peak.high
            );
            o
        }
        None => execute(
            &p,
            fr,
            params,
            &mut CpuBackend::default(),
            &ram,
            None,
            &CancelToken::new(),
            &mut |_| {},
        )
        .expect("execute CPU fixture stack"),
    };
    assert_eq!(ram.snapshot().in_use, 0, "host buffers released");
    (p, out)
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
}

fn sigma() -> Algorithm {
    Algorithm::SigmaClip {
        klow: 3.0,
        khigh: 3.0,
        max_iter: 10,
    }
}

#[test]
fn device_decoding_with_pinned_staging_equals_host_decoding() {
    let Some(dev) = device() else { return };
    let dir = tempfile::tempdir().unwrap();
    write_calibration_dataset(
        dir.path(),
        &CalibSpec {
            width: 1024,
            height: 768,
            lights: 9,
            bias: 0,
            darks: 0,
            flats: 0,
            darkflats: 0,
            channels: 3,
            ..Default::default()
        },
    )
    .unwrap();
    let lights = frames(&dir.path().join("lights"));
    for alg in [Algorithm::Mean, sigma()] {
        let mut params = StackParams::new(alg, BackendKind::Cuda);
        // 40 MiB of VRAM: several bands, so band boundaries are exercised too.
        let (pa, a) = run(
            &lights,
            &params,
            Some(&dev),
            Some(40 * photon_core::units::MIB),
        );
        assert!(
            matches!(pa.input, InputMode::DeviceDecoded(_)) && pa.pinned,
            "{:?}",
            pa.input_label
        );
        assert!(a.stats.pinned);
        assert!(pa.bands.len() > 3);
        params.transfer = TransferMode::HostDecode;
        let (pb, b) = run(&lights, &params, Some(&dev), None);
        assert_eq!(pb.input, InputMode::HostDecoded);
        assert!(
            same(&a.image.data, &b.image.data),
            "{alg:?}: GPU decoding changes nothing"
        );
        assert_eq!(a.kept, b.kept);
        let cpu = run(
            &lights,
            &StackParams::new(alg, BackendKind::Cpu),
            None,
            None,
        )
        .1;
        assert_eq!(a.kept, cpu.kept);
        eprintln!(
            "{alg:?}: upload {:.3}s kernels {:.3}s download {:.3}s ({})",
            a.stats.phases.upload_s,
            a.stats.phases.kernel_s,
            a.stats.phases.download_s,
            pa.input_label
        );
    }
}

fn plane_mean(img: &ImageF32, c: u32, region: impl Fn(u64, u64) -> bool) -> f64 {
    let v = region_values(img, c, region);
    v.iter().map(|x| f64::from(*x)).sum::<f64>() / v.len() as f64
}

fn region_values(img: &ImageF32, c: u32, region: impl Fn(u64, u64) -> bool) -> Vec<f32> {
    let g = img.geometry;
    let p = img.plane(c);
    let mut v = Vec::new();
    for y in 0..g.height {
        for x in 0..g.width {
            let s = p[(y * g.width + x) as usize];
            if region(x, y) && s.is_finite() {
                v.push(s);
            }
        }
    }
    v
}

/// Median of a region: the sky background, robust to the stars that fall in it.
fn plane_median(img: &ImageF32, c: u32, region: impl Fn(u64, u64) -> bool) -> f64 {
    let mut v = region_values(img, c, region);
    let mid = v.len() / 2;
    f64::from(*v.select_nth_unstable_by(mid, f32::total_cmp).1)
}

#[test]
fn masters_and_calibration_recover_the_ground_truth() {
    let dir = tempfile::tempdir().unwrap();
    let spec = CalibSpec::default();
    write_calibration_dataset(dir.path(), &spec).unwrap();
    let lights = frames(&dir.path().join("lights"));
    assert!(lights.iter().all(|f| f.kind == FrameKind::Light));
    let dev = device();
    let backend = if dev.is_some() {
        BackendKind::Cuda
    } else {
        BackendKind::Cpu
    };
    let ram = Ledger::new("RAM", 8 * GIB);
    let cancel = CancelToken::new();
    let build = |kind, sub: Option<&MasterRef>, folder: &str| {
        let fr = frames(&dir.path().join(folder));
        let out = dir.path().join(format!("master_{folder}.fits"));
        let r = match &dev {
            Some(d) => build_master(
                kind,
                &fr,
                sub,
                sigma(),
                backend,
                &inputs(None),
                &mut CudaBackend::new(d),
                &ram,
                Some(d.ledger()),
                &cancel,
                &mut |_| {},
                &out,
                true,
            ),
            None => build_master(
                kind,
                &fr,
                sub,
                sigma(),
                backend,
                &inputs(None),
                &mut CpuBackend::default(),
                &ram,
                None,
                &cancel,
                &mut |_| {},
                &out,
                true,
            ),
        };
        r.unwrap()
    };
    let bias = build(MasterKind::Bias, None, "bias");
    let darkflat = build(MasterKind::DarkFlat, None, "darkflats");
    let dark = build(MasterKind::Dark, None, "darks");
    let flat = build(MasterKind::Flat, Some(&darkflat.master), "flats");
    assert_eq!(dark.master.info.exposure_s, Some(120.0));
    assert!(
        flat.scales
            .as_ref()
            .unwrap()
            .windows(2)
            .all(|w| w[1] > w[0]),
        "fading flats get growing normalisation factors"
    );
    // The master flat averages 1 and shows the vignetting (corners ≈ 0.65 relative).
    let fimg = {
        let mut r = photon_io::FitsReader::open(&flat.master.path).unwrap();
        let mut img = ImageF32::new_nan(r.header.geometry).unwrap();
        r.read_plane(0, img.plane_mut(0)).unwrap();
        img
    };
    let mean_all = plane_mean(&fimg, 0, |_, _| true);
    assert!((mean_all - 1.0).abs() < 1e-4, "flat mean {mean_all}");

    // Uncalibrated vs calibrated stacks of the same lights.
    let raw = run(
        &lights,
        &StackParams::new(sigma(), backend),
        dev.as_ref(),
        None,
    )
    .1;
    let spec_cal = CalibrationSpec {
        bias: Some(bias.master.clone()),
        dark: Some(dark.master.clone()),
        flat: Some(flat.master.clone()),
        flat_floor: 0.05,
    };
    let mut params = StackParams::new(sigma(), backend);
    params.calibration = Some(spec_cal.clone());
    let (p, cal) = run(&lights, &params, dev.as_ref(), None);
    assert!(
        p.preflight
            .warnings
            .iter()
            .any(|w| w.contains("bias is not subtracted")),
        "never subtract the bias twice: {:?}",
        p.preflight.warnings
    );
    let truth = {
        let mut r =
            photon_io::FitsReader::open(&dir.path().join("truth").join("calibrated_truth.fits"))
                .unwrap();
        let mut img = ImageF32::new_nan(r.header.geometry).unwrap();
        r.read_plane(0, img.plane_mut(0)).unwrap();
        img
    };
    let rms = |img: &ImageF32| {
        let (s, n) = img
            .data
            .iter()
            .zip(&truth.data)
            .filter(|(a, _)| a.is_finite())
            .fold((0.0, 0u64), |(s, n), (a, b)| {
                (s + f64::from(a - b).powi(2), n + 1)
            });
        (s / n as f64).sqrt()
    };
    let (e_raw, e_cal) = (rms(&raw.image), rms(&cal.image));
    // Noise of a 12-frame stack at ~sky level is ~8 ADU; uncalibrated error is dominated by the
    // 500 ADU bias and the vignetting.
    assert!(e_cal < 15.0, "calibrated RMS error {e_cal:.2} ADU");
    assert!(
        e_raw > 20.0 * e_cal,
        "uncalibrated {e_raw:.1} vs calibrated {e_cal:.2}"
    );
    // Vignetting removed: corner and centre backgrounds agree after calibration.
    let g = cal.image.geometry;
    let corner = |x: u64, y: u64| x < g.width / 8 && y < g.height / 8;
    let centre = |x: u64, y: u64| {
        (x as i64 - g.width as i64 / 2).abs() < (g.width / 16) as i64
            && (y as i64 - g.height as i64 / 2).abs() < (g.height / 16) as i64
    };
    let ratio_truth = plane_median(&truth, 0, corner) / plane_median(&truth, 0, centre);
    let ratio_cal = plane_median(&cal.image, 0, corner) / plane_median(&cal.image, 0, centre);
    let ratio_raw = (plane_median(&raw.image, 0, corner) - 500.0)
        / (plane_median(&raw.image, 0, centre) - 500.0);
    eprintln!(
        "corner/centre background: truth {ratio_truth:.3}, uncalibrated {ratio_raw:.3}, calibrated {ratio_cal:.3}; RMS {e_raw:.1} → {e_cal:.2} ADU"
    );
    assert!(
        (ratio_cal - ratio_truth).abs() < 0.02,
        "calibrated corner/centre {ratio_cal} vs truth {ratio_truth}"
    );
    assert!(ratio_raw < 0.85, "the fixture is vignetted: {ratio_raw}");

    // Same calibration on the CPU gives the same decisions.
    if dev.is_some() {
        let mut cp = StackParams::new(sigma(), BackendKind::Cpu);
        cp.calibration = Some(spec_cal);
        let cpu = run(&lights, &cp, None, None).1;
        assert_eq!(cpu.kept, cal.kept);
        let worst = cpu
            .image
            .data
            .iter()
            .zip(&cal.image.data)
            .filter(|(a, _)| a.is_finite())
            .map(|(a, b)| ((a - b).abs() / a.abs().max(1.0)) as f64)
            .fold(0.0, f64::max);
        assert!(worst <= 1.2e-7, "CPU vs GPU calibrated: {worst}");
    }
}

#[test]
fn incompatible_masters_block_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    write_calibration_dataset(
        dir.path(),
        &CalibSpec {
            width: 64,
            height: 48,
            lights: 3,
            bias: 3,
            darks: 3,
            flats: 3,
            darkflats: 3,
            ..Default::default()
        },
    )
    .unwrap();
    let lights = frames(&dir.path().join("lights"));
    let ram = Ledger::new("RAM", 8 * GIB);
    let dark_fr = frames(&dir.path().join("darkflats")); // 2 s darks against 120 s lights
    let wrong_dark = build_master(
        MasterKind::Dark,
        &dark_fr,
        None,
        Algorithm::Mean,
        BackendKind::Cpu,
        &inputs(None),
        &mut CpuBackend::default(),
        &ram,
        None,
        &CancelToken::new(),
        &mut |_| {},
        &dir.path().join("d.fits"),
        true,
    )
    .unwrap();
    let mut params = StackParams::new(Algorithm::Mean, BackendKind::Cpu);
    params.calibration = Some(CalibrationSpec {
        dark: Some(wrong_dark.master),
        ..Default::default()
    });
    let p = plan(&lights, &params, &inputs(None)).unwrap();
    assert!(!p.preflight.viable());
    assert!(
        p.preflight.blockers[0]
            .message
            .contains("Dark scaling is not enabled")
    );
    // Mixed dark exposures refuse to combine.
    let mut mixed = frames(&dir.path().join("darks"));
    mixed.extend(frames(&dir.path().join("darkflats")));
    let r = build_master(
        MasterKind::Dark,
        &mixed,
        None,
        Algorithm::Mean,
        BackendKind::Cpu,
        &inputs(None),
        &mut CpuBackend::default(),
        &ram,
        None,
        &CancelToken::new(),
        &mut |_| {},
        &dir.path().join("m.fits"),
        true,
    );
    assert!(matches!(r, Err(photon_core::PhotonError::Incompatible(_))));
}
