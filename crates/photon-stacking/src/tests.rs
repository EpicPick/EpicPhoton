use super::*;
use photon_core::units::{GIB, MIB};
use photon_core::{CancelToken, FrameInfo, PhotonError};
use photon_io::scan::{ScanOutcome, scan_folder};
use photon_io::synthetic::{SynthSpec, ground_truth, write_dataset};
use photon_resources::{Availability, BudgetPolicy, Ledger};

#[test]
fn mosaic_flat_normalizes_each_site_independently() {
    let mut flat = [5., 20., 15., 60., 40., 10., 120., 30.];
    let means =
        crate::masters::normalize_flat_plane(&mut flat, 4, 2).expect("valid Bayer site means");
    assert_eq!(means, [10., 40., 80., 20.]);
    assert_eq!(flat, [0.5, 0.5, 1.5, 1.5, 0.5, 0.5, 1.5, 1.5]);
}

fn dataset(spec: &SynthSpec) -> (tempfile::TempDir, Vec<FrameInfo>) {
    let dir = tempfile::tempdir().unwrap();
    write_dataset(dir.path(), spec).unwrap();
    let frames = scan_folder(dir.path(), false, |_, _| {})
        .unwrap()
        .into_iter()
        .map(|e| match e.outcome {
            ScanOutcome::Indexed(f) => f,
            ScanOutcome::Failed { reason, .. } => panic!("{reason}"),
        })
        .collect();
    (dir, frames)
}

fn inputs(vram_cap: Option<u64>, ram_cap: u64) -> PlanInputs {
    PlanInputs {
        availability: Availability {
            vram_total: vram_cap.map(|_| 24 * GIB),
            vram_free: vram_cap.map(|_| 22 * GIB),
            ram_total: Some(64 * GIB),
            ram_available: Some(48 * GIB),
            disk_free: Some(500 * GIB),
        },
        policy: BudgetPolicy {
            user_gpu_cap: vram_cap,
            user_ram_cap: Some(ram_cap),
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

fn run_cpu(frames: &[FrameInfo], params: &StackParams, inp: &PlanInputs) -> (Plan, StackOutput) {
    let plan = plan(frames, params, inp).unwrap();
    assert!(plan.preflight.viable(), "{:?}", plan.preflight.blockers);
    let ram = Ledger::new("RAM", plan.ram_ledger_budget);
    let out = execute(
        &plan,
        frames,
        params,
        &mut CpuBackend::default(),
        &ram,
        None,
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(ram.snapshot().in_use, 0, "every host buffer released");
    assert!(ram.snapshot().peak <= plan.ram_ledger_budget);
    (plan, out)
}

fn sigma() -> Algorithm {
    Algorithm::SigmaClip {
        klow: 3.0,
        khigh: 3.0,
        max_iter: 10,
    }
}

fn bits_equal(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
}

#[test]
fn out_of_core_bands_give_bit_identical_results() {
    let spec = SynthSpec {
        width: 300,
        height: 200,
        channels: 2,
        frames: 11,
        ..Default::default()
    };
    let (_d, frames) = dataset(&spec);
    for alg in [Algorithm::Mean, sigma(), Algorithm::Median] {
        let params = StackParams::new(alg, BackendKind::Cpu);
        let (big, a) = run_cpu(&frames, &params, &inputs(None, 8 * GIB));
        assert_eq!(
            big.bands.len(),
            2,
            "{alg:?}: one band per plane when everything fits"
        );
        // A RAM budget so small that bands are a fraction of a row.
        let fixed = spec.width * spec.height * 2 * 16;
        let (small, b) = run_cpu(
            &frames,
            &params,
            &inputs(None, fixed + 3 * 4 * 11 * 64 + 36 * 64 + 1),
        );
        assert!(
            small.bands.len() >= 10 * big.bands.len(),
            "{alg:?}: forced out-of-core, got {} bands",
            small.bands.len()
        );
        if matches!(alg, Algorithm::SigmaClip { .. }) {
            // Sigma clipping needs all frames per band (and 3 maps): the band shrinks below a row.
            assert!(small.band_cols < spec.width);
        }
        assert!(
            bits_equal(&a.image.data, &b.image.data),
            "{alg:?}: band size changes nothing"
        );
        assert_eq!(a.kept, b.kept);
        assert_eq!(a.rej_high, b.rej_high);
    }
}

#[test]
fn sigma_clipping_removes_trails_that_the_mean_keeps() {
    let spec = SynthSpec {
        width: 256,
        height: 192,
        frames: 20,
        trail_every: 4,
        noise_sigma: 20.0,
        ..Default::default()
    };
    let (_d, frames) = dataset(&spec);
    let (_, truth) = ground_truth(&spec).unwrap();
    let inp = inputs(None, 8 * GIB);
    let (_, mean) = run_cpu(
        &frames,
        &StackParams::new(Algorithm::Mean, BackendKind::Cpu),
        &inp,
    );
    let (_, clip) = run_cpu(&frames, &StackParams::new(sigma(), BackendKind::Cpu), &inp);
    let (_, median) = run_cpu(
        &frames,
        &StackParams::new(Algorithm::Median, BackendKind::Cpu),
        &inp,
    );
    let rms = |img: &[f32]| {
        (img.iter()
            .zip(&truth)
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum::<f64>()
            / truth.len() as f64)
            .sqrt()
    };
    let (rm, rc) = (rms(&mean.image.data), rms(&clip.image.data));
    let rmed = rms(&median.image.data);
    assert!(
        rmed < rm * 0.5,
        "median {rmed:.2} vs mean {rm:.2} RMS error to ground truth"
    );
    assert!(median.rej_low.is_none() && median.kept.iter().all(|&k| k == 20));
    assert!(
        rc < rm * 0.5,
        "sigma clipping {rc:.2} vs mean {rm:.2} RMS error to ground truth"
    );
    // Noise floor: σ/√N ≈ 4.5 ADU; the clipped stack must be close to it.
    assert!(rc < 8.0, "RMS {rc}");
    let high: u64 = clip
        .rej_high
        .as_ref()
        .unwrap()
        .iter()
        .map(|&v| u64::from(v))
        .sum();
    assert!(
        high >= (5 * spec.width),
        "trail pixels rejected high: {high}"
    );
    assert_eq!(mean.kept.iter().copied().min(), Some(20));
}

#[test]
fn preflight_reports_estimates_and_blocks_impossible_plans() {
    let spec = SynthSpec {
        width: 64,
        height: 48,
        frames: 5,
        ..Default::default()
    };
    let (_d, frames) = dataset(&spec);
    let params = StackParams::new(sigma(), BackendKind::Cuda);
    let p = plan(&frames, &params, &inputs(Some(4 * GIB), 4 * GIB)).unwrap();
    assert!(p.preflight.viable());
    assert_eq!(p.preflight.decoded_input_bytes, 5 * 64 * 48 * 4);
    assert!(
        p.preflight.vram_peak.low > 0 && p.preflight.vram_peak.low <= p.preflight.vram_peak.high
    );
    assert!(p.preflight.vram_peak.high <= 4 * GIB);
    // A GPU budget below fixed costs: refused with a resolution, never a degraded plan.
    let p = plan(&frames, &params, &inputs(Some(MIB), 4 * GIB)).unwrap();
    assert!(!p.preflight.viable());
    assert!(p.preflight.blockers[0].resolution.contains("CPU backend"));
    // Mixed geometries are refused, not silently mixed.
    let mut mixed = frames.clone();
    mixed[1].geometry = photon_core::ImageGeometry::new(65, 48, 1).unwrap();
    assert!(matches!(
        plan(&mixed, &params, &inputs(Some(4 * GIB), 4 * GIB)),
        Err(PhotonError::Incompatible(_))
    ));
}

#[test]
fn cancellation_stops_between_units_and_releases_buffers() {
    let spec = SynthSpec {
        width: 200,
        height: 100,
        frames: 8,
        ..Default::default()
    };
    let (_d, frames) = dataset(&spec);
    let params = StackParams::new(Algorithm::Mean, BackendKind::Cpu);
    let p = plan(
        &frames,
        &params,
        &inputs(None, 200 * 100 * 8 + 3 * 4 * 8 * 400 + 36 * 400 + 1),
    )
    .unwrap();
    assert!(p.units_of_work() > 4);
    let ram = Ledger::new("RAM", p.ram_ledger_budget);
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let r = execute(
        &p,
        &frames,
        &params,
        &mut CpuBackend::default(),
        &ram,
        None,
        &cancel,
        &mut |pr| {
            if pr.done_units == 2 {
                c2.cancel();
            }
        },
    );
    assert!(matches!(r, Err(PhotonError::Cancelled)));
    assert_eq!(ram.snapshot().in_use, 0);
}

#[test]
fn export_writes_image_maps_and_manifest() {
    let spec = SynthSpec {
        width: 40,
        height: 30,
        frames: 6,
        ..Default::default()
    };
    let (d, frames) = dataset(&spec);
    let params = StackParams::new(sigma(), BackendKind::Cpu);
    let (p, out) = run_cpu(&frames, &params, &inputs(None, GIB));
    let dest = d.path().join("result.fits");
    let rep = export_stack(&dest, &out, &p, &params, &frames, false).unwrap();
    assert_eq!(rep.maps.len(), 3);
    let back = photon_io::FitsReader::open(&dest).unwrap();
    assert_eq!(back.header.geometry, p.geometry);
    assert_eq!(
        back.header.get("NCOMBINE"),
        Some(&photon_io::fits::Value::Int(6))
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&rep.manifest).unwrap()).unwrap();
    assert_eq!(manifest["sources"].as_array().unwrap().len(), 6);
    assert_eq!(manifest["plan"]["frames"], 6);
    // No overwrite without consent.
    assert!(export_stack(&dest, &out, &p, &params, &frames, false).is_err());
}

/// GPU path against the CPU reference on real files, with an out-of-core VRAM budget.
#[test]
fn cuda_stack_matches_cpu_and_stays_under_its_budget() {
    let dev = match photon_cuda::CudaDevice::open(0, 0) {
        Ok(d) => d,
        Err(e) => {
            assert!(std::env::var_os("EPICPHOTON_REQUIRE_GPU").is_none(), "{e}");
            eprintln!("skipping GPU test: {e}");
            return;
        }
    };
    let spec = SynthSpec {
        width: 640,
        height: 480,
        channels: 3,
        frames: 24,
        ..Default::default()
    };
    let (_d, frames) = dataset(&spec);
    for alg in [Algorithm::Mean, sigma(), Algorithm::Median] {
        let cpu_params = StackParams::new(alg, BackendKind::Cpu);
        let (_, cpu) = run_cpu(&frames, &cpu_params, &inputs(None, 8 * GIB));
        let params = StackParams::new(alg, BackendKind::Cuda);
        // 40 MiB of VRAM for buffers: forces bands smaller than a plane.
        let p = plan(&frames, &params, &inputs(Some(40 * MIB), 8 * GIB)).unwrap();
        assert!(p.preflight.viable(), "{:?}", p.preflight.blockers);
        assert!(
            p.bands.len() > 3,
            "{alg:?}: out-of-core on the GPU, {} bands",
            p.bands.len()
        );
        dev.ledger().set_budget(p.vram_ledger_budget);
        dev.ledger().reset_peak();
        let ram = Ledger::new("RAM", p.ram_ledger_budget);
        let gpu = {
            let mut be = CudaBackend::new(&dev);
            execute(
                &p,
                &frames,
                &params,
                &mut be,
                &ram,
                Some(dev.ledger()),
                &CancelToken::new(),
                &mut |_| {},
            )
            .unwrap()
        };
        let snap = dev.ledger().snapshot();
        assert!(
            snap.peak <= p.vram_ledger_budget,
            "{alg:?}: peak {} ≤ budget {}",
            snap.peak,
            p.vram_ledger_budget
        );
        assert!(
            snap.peak <= p.preflight.vram_peak.high,
            "{alg:?}: estimate {} not under-estimated (peak {})",
            p.preflight.vram_peak.high,
            snap.peak
        );
        assert_eq!(snap.in_use, 0, "{alg:?}: no device memory leaked");
        assert_eq!(
            gpu.kept, cpu.kept,
            "{alg:?}: identical coverage and rejection decisions"
        );
        assert_eq!(gpu.rej_low, cpu.rej_low);
        let worst = gpu
            .image
            .data
            .iter()
            .zip(&cpu.image.data)
            .map(|(a, b)| ((a - b).abs() / b.abs().max(1.0)) as f64)
            .fold(0.0, f64::max);
        assert!(
            worst <= 1.2e-7,
            "{alg:?}: worst relative difference {worst}"
        );
        eprintln!(
            "{alg:?}: {} bands, GPU {:.3}s, VRAM peak {} of estimate {}..{}",
            p.bands.len(),
            gpu.stats.elapsed_s,
            snap.peak,
            p.preflight.vram_peak.low,
            p.preflight.vram_peak.high
        );
    }
}
