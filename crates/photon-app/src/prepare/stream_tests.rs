//! A streamed stack (bands prepared on the fly) is bit-identical to a stack of the written
//! intermediates: calibrated Bayer lights with missing samples, dither, field rotation and a
//! meridian flip, several bands per channel, on the CPU and (when present) on the GPU.

use super::super::tests::{H, Rng, W, frames_in, render, rotation, sky};
use crate::pipeline::run_prepared_stack;
use crate::prepare::PrepareOptions;
use crate::services::{Reserved, plan_stack_reserved};
use photon_core::units::GIB;
use photon_core::{Band, CancelToken, FrameInfo, ImageGeometry};
use photon_io::fits::{FitsWriteOptions, write_fits_f32};
use photon_processing::cfa::CfaPattern;
use photon_registration::Affine;
use photon_resources::{Availability, BudgetPolicy, Ledger};
use photon_stacking::{
    Algorithm, BackendKind, CalibrationSpec, Plan, StackOutput, StackParams, master_ref,
};
use std::path::Path;

/// `deg` rotation about the frame centre, then a shift.
fn about_centre(deg: f64, dx: f64, dy: f64) -> Affine {
    let r = rotation(deg, 0.0, 0.0);
    let (cx, cy) = ((W - 1) as f64 / 2.0, (H - 1) as f64 / 2.0);
    let (rx, ry) = r.apply(cx, cy);
    Affine {
        tx: cx - rx + dx,
        ty: cy - ry + dy,
        ..r
    }
}

fn write_master(dir: &Path, name: &str, kind: &str, data: &[f32]) -> std::path::PathBuf {
    let g = ImageGeometry::new(W as u64, H as u64, 1).unwrap();
    let o = FitsWriteOptions::default()
        .card_str("MASTERTY", kind, "")
        .card_str("BAYERPAT", "RGGB", "");
    let p = dir.join(name);
    write_fits_f32(&p, g, data, &o).unwrap();
    p
}

/// Bayer lights with a dark, a flat, dead pixels and five geometries.
fn session(dir: &Path) -> (Vec<FrameInfo>, CalibrationSpec) {
    let lights = dir.join("lights");
    std::fs::create_dir_all(&lights).unwrap();
    let pattern = CfaPattern::parse("RGGB").unwrap();
    let mut rng = Rng(77);
    let dark: Vec<f32> = (0..W * H)
        .map(|_| 100.0 + 3.0 * rng.gauss() as f32)
        .collect();
    let flat: Vec<f32> = (0..W * H)
        .map(|k| {
            let (x, y) = (
                (k % W) as f32 / W as f32 - 0.5,
                (k / W) as f32 / H as f32 - 0.5,
            );
            1.0 - 0.6 * (x * x + y * y) + 0.01 * rng.gauss() as f32
        })
        .collect();
    let stars = sky(21);
    let cases = [
        Affine::IDENTITY,
        rotation(0.0, 7.4, -3.2),
        about_centre(1.5, -4.0, 6.0),
        about_centre(25.0, 3.3, -2.7),
        about_centre(180.0, 2.0, -1.0),
    ];
    for (i, t) in cases.iter().enumerate() {
        let lum = render(
            &stars,
            t,
            0.85 + 0.05 * i as f64,
            400.0 + 30.0 * i as f64,
            50 + i as u64,
        );
        let mosaic: Vec<f32> = lum
            .iter()
            .enumerate()
            .map(|(k, &v)| {
                if (k * 31 + i * 7) % 4001 == 0 {
                    return f32::NAN;
                }
                v * [0.6, 1.0, 0.4][pattern.color(k % W, k / W) as usize] * flat[k] + dark[k]
            })
            .collect();
        let g = ImageGeometry::new(W as u64, H as u64, 1).unwrap();
        let o = FitsWriteOptions::default()
            .card_str("IMAGETYP", "Light", "")
            .card("EXPTIME", 120, "")
            .card_str("BAYERPAT", "RGGB", "");
        write_fits_f32(&lights.join(format!("l{i}.fits")), g, &mosaic, &o).unwrap();
    }
    let cal = CalibrationSpec {
        bias: None,
        dark: Some(master_ref(&write_master(dir, "dark.fits", "DARK", &dark)).unwrap()),
        flat: Some(master_ref(&write_master(dir, "flat.fits", "FLAT", &flat)).unwrap()),
        flat_floor: 0.0,
    };
    (frames_in(&lights), cal)
}

fn availability(device: Option<&photon_cuda::CudaDevice>) -> Availability {
    let (vram_free, vram_total) = match device.map(|d| d.mem_info().unwrap()) {
        Some((f, t)) => (Some(f), Some(t)),
        None => (None, None),
    };
    Availability {
        vram_total,
        vram_free,
        ram_total: Some(64 * GIB),
        ram_available: Some(48 * GIB),
        disk_free: Some(500 * GIB),
    }
}

/// Plans like the application, then cuts each channel into bands of 37 rows.
fn replan(
    device: Option<&photon_cuda::CudaDevice>,
) -> impl Fn(&[FrameInfo], &StackParams, Reserved) -> photon_core::Result<Plan> {
    move |f, p, r| {
        let mut plan = plan_stack_reserved(
            f,
            p,
            BudgetPolicy::default(),
            availability(device),
            device,
            None,
            r,
        )?;
        plan.band_rows = 37;
        plan.band_cols = plan.geometry.width;
        plan.bands = Band::tiling(&plan.geometry, 37, plan.geometry.width)?;
        Ok(plan)
    }
}

fn stack(
    dir: &Path,
    frames: &[FrameInfo],
    cal: &CalibrationSpec,
    backend: BackendKind,
    device: Option<&photon_cuda::CudaDevice>,
    keep: bool,
) -> (StackOutput, crate::prepare::Preparation) {
    let mut params = StackParams::new(Algorithm::Median, backend);
    params.calibration = Some(cal.clone());
    let opts = PrepareOptions {
        reference: Some(frames[0].path.clone()),
        keep_intermediates: keep,
        ..Default::default()
    };
    let out_dir = dir.join(format!("out-{backend:?}-{keep}"));
    std::fs::create_dir_all(&out_dir).unwrap();
    let ram = Ledger::new("RAM", 8 * GIB);
    let (out, _, prep) = run_prepared_stack(
        frames,
        &params,
        &opts,
        8 * GIB,
        device.map(|_| 4 * GIB),
        &replan(device),
        device,
        &out_dir.join("stack.fits"),
        false,
        &CancelToken::new(),
        &ram,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(ram.snapshot().in_use, 0, "RAM ledger back to zero");
    let written = std::fs::read_dir(&out_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with("aligned-"));
    assert_eq!(written, keep, "intermediates written only when kept");
    (out, prep)
}

fn assert_identical(a: &StackOutput, b: &StackOutput, what: &str) {
    assert_eq!(a.image.geometry, b.image.geometry);
    let differ = a
        .image
        .data
        .iter()
        .zip(&b.image.data)
        .filter(|(x, y)| x.to_bits() != y.to_bits() && !(x.is_nan() && y.is_nan()))
        .count();
    assert_eq!(differ, 0, "{what}: {differ} samples differ");
    assert_eq!(a.kept, b.kept, "{what}: kept counts differ");
}

#[test]
fn a_streamed_stack_is_bit_identical_to_a_stack_of_intermediates() {
    let tmp = tempfile::tempdir().unwrap();
    let (frames, cal) = session(tmp.path());
    assert_eq!(frames.len(), 5);
    let (kept, _) = stack(tmp.path(), &frames, &cal, BackendKind::Cpu, None, true);
    let (streamed, prep) = stack(tmp.path(), &frames, &cal, BackendKind::Cpu, None, false);
    assert!(prep.dir.is_none());
    let report = prep.streamed.expect("streamed report");
    assert!(!report.gpu_reprojection && report.ram_peak > 0);
    assert!(
        prep.reports.iter().all(|r| r.excluded.is_none()),
        "{:?}",
        prep.reports
    );
    // The 25° frame leaves corners uncovered: missing, never black.
    assert!(streamed.kept.iter().any(|&k| k < 5) && streamed.kept.contains(&5));
    assert_identical(&kept, &streamed, "CPU");

    let Ok(dev) = photon_cuda::CudaDevice::open(0, 4 * GIB) else {
        if std::env::var_os("EPICPHOTON_REQUIRE_GPU").is_some() {
            panic!("GPU required but unavailable");
        }
        eprintln!("skipping the GPU half: no CUDA device");
        return;
    };
    let (kept, _) = stack(
        tmp.path(),
        &frames,
        &cal,
        BackendKind::Cuda,
        Some(&dev),
        true,
    );
    let (streamed, prep) = stack(
        tmp.path(),
        &frames,
        &cal,
        BackendKind::Cuda,
        Some(&dev),
        false,
    );
    let report = prep.streamed.expect("streamed report");
    assert!(prep.accelerated && report.gpu_reprojection && report.gpu_demosaic);
    assert!(report.gpu_calls > 0 && report.gpu_kernel_s > 0.0);
    assert_identical(&kept, &streamed, "GPU");
    assert_eq!(
        dev.ledger().snapshot().in_use,
        0,
        "VRAM ledger back to zero"
    );
}
