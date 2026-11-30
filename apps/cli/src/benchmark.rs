use super::{AlgoArg, load_frames, make_plan, open_device, policy_of, print_json};
use anyhow::{Result, bail};
use clap::Args;
use photon_app::services;
use photon_core::CancelToken;
use photon_resources::Ledger;
use photon_stacking::{Algorithm, BackendKind, RunStats, StackOutput, StackParams, TransferMode};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Args)]
pub struct BenchArgs {
    input: PathBuf,
    #[arg(long, value_enum, default_value = "sigma")]
    algo: AlgoArg,
    #[arg(long, default_value_t = 3)]
    repeat: usize,
    #[arg(long)]
    gpu_budget_gib: Option<f64>,
    #[arg(long)]
    skip_cpu: bool,
    /// Also run CUDA with host decode and pageable FP32 transfers.
    #[arg(long)]
    compare_transfers: bool,
}

#[derive(serde::Serialize)]
struct BenchRow {
    backend: &'static str,
    mode: &'static str,
    runs_s: Vec<f64>,
    median_s: f64,
    throughput_mb_s: f64,
    vram_peak: Option<u64>,
    runs: Vec<RunStats>,
    max_relative_difference: Option<f64>,
}

fn compare(reference: &StackOutput, result: &StackOutput) -> Result<f64> {
    if reference.kept != result.kept
        || reference.rej_low != result.rej_low
        || reference.rej_high != result.rej_high
    {
        bail!("benchmark output coverage or rejection maps differ");
    }
    let mut max_rel: f64 = 0.0;
    for (&a, &b) in reference.image.data.iter().zip(&result.image.data) {
        if a.is_finite() && b.is_finite() {
            max_rel =
                max_rel.max((f64::from(a) - f64::from(b)).abs() / f64::from(a).abs().max(1.0));
        } else if !(a.is_nan() && b.is_nan()) {
            bail!("benchmark output has different missing samples or an infinite value");
        }
    }
    if max_rel > 1.2e-7 {
        bail!("benchmark outputs differ by {max_rel:.3e} (tolerance 1.2e-7)");
    }
    Ok(max_rel)
}

pub fn bench(a: &BenchArgs, json: bool, cancel: &CancelToken) -> Result<ExitCode> {
    if a.repeat == 0 {
        bail!("--repeat must be at least 1");
    }
    let frames = load_frames(&a.input, false, false, json)?;
    let algorithm = match a.algo {
        AlgoArg::Mean => Algorithm::Mean,
        AlgoArg::Sigma => Algorithm::SigmaClip {
            klow: 3.0,
            khigh: 3.0,
            max_iter: 10,
        },
        AlgoArg::Median => Algorithm::Median,
    };
    let device = open_device(BackendKind::Cuda);
    if device.is_none() && (a.compare_transfers || a.skip_cpu) {
        bail!("CUDA is required for this benchmark");
    }
    let mut modes = Vec::new();
    if device.is_some() {
        modes.push((BackendKind::Cuda, TransferMode::Auto, "auto"));
    }
    if a.compare_transfers {
        modes.push((BackendKind::Cuda, TransferMode::HostDecode, "host-decode"));
    }
    if !a.skip_cpu {
        modes.push((BackendKind::Cpu, TransferMode::Auto, "cpu"));
    }
    let mut rows = Vec::new();
    let mut reference = None;
    let reference_ram = Ledger::new("benchmark reference RAM", 0);
    for (backend, transfer, mode) in modes {
        let mut params = StackParams::new(algorithm, backend);
        params.transfer = transfer;
        let plan = make_plan(
            &frames,
            &params,
            None,
            policy_of(a.gpu_budget_gib, None),
            device.as_ref(),
            &a.input,
        )?;
        if !plan.preflight.viable() {
            bail!(
                "{} {mode} plan not viable: {:?}",
                backend.label(),
                plan.preflight.blockers
            );
        }
        let ram = Ledger::new("RAM", 0);
        let mut runs = Vec::new();
        let mut difference = None;
        // Reserve the retained reference before the execution that allocates it. Subsequent
        // plans sample available RAM with the reference already resident.
        let reference_res = if reference.is_none() {
            reference_ram.set_budget(plan.ram_ledger_budget);
            let bytes_per_sample = if matches!(algorithm, Algorithm::Mean) {
                8
            } else {
                16
            };
            Some(reference_ram.reserve(plan.geometry.bytes(bytes_per_sample)?)?)
        } else {
            None
        };
        for i in 0..=a.repeat {
            let out = services::compute_stack(
                &frames,
                &params,
                &plan,
                device.as_ref(),
                cancel,
                &ram,
                &mut |_| {},
            )?;
            if i > 0 {
                runs.push(out.stats.clone());
            }
            if i == a.repeat {
                if let Some((baseline, _)) = &reference {
                    difference = Some(compare(baseline, &out)?);
                } else {
                    reference = Some((out, reference_res));
                }
                break;
            }
        }
        let runs_s: Vec<f64> = runs.iter().map(|r| r.elapsed_s).collect();
        let mut sorted = runs_s.clone();
        sorted.sort_by(f64::total_cmp);
        let midpoint = sorted.len() / 2;
        let median_s = (sorted[midpoint] + sorted[(sorted.len() - 1) / 2]) / 2.0;
        rows.push(BenchRow {
            backend: backend.label(),
            mode,
            runs_s,
            median_s,
            throughput_mb_s: plan.preflight.io_read_bytes as f64 / median_s / 1e6,
            vram_peak: runs.iter().filter_map(|r| r.vram_peak).max(),
            runs,
            max_relative_difference: difference,
        });
    }
    if json {
        let max_rel = rows
            .iter()
            .filter_map(|r| r.max_relative_difference)
            .reduce(f64::max);
        print_json(
            &serde_json::json!({"frames": frames.len(), "geometry": frames[0].geometry.to_string(), "algorithm": algorithm.label(), "rows": rows, "max_relative_difference": max_rel}),
        )?;
    } else {
        println!(
            "Benchmark — {} · {} frames of {} · {} measured runs (+1 warm-up per mode)",
            algorithm.label(),
            frames.len(),
            frames[0].geometry,
            a.repeat
        );
        for r in &rows {
            println!(
                "  {} {:<11} {:.3} s median · {:.0} MB/s · VRAM {} · {:?}",
                r.backend,
                r.mode,
                r.median_s,
                r.throughput_mb_s,
                photon_core::units::opt_binary(r.vram_peak),
                r.runs_s
            );
            println!(
                "    {} · pinned: {}",
                r.runs[0].input,
                r.runs.iter().all(|run| run.pinned)
            );
            for run in &r.runs {
                println!(
                    "    {:.3} s total · {:.3} s upload · {:.3} s kernel · {:.3} s download · {:.3} s reader wait",
                    run.elapsed_s,
                    run.phases.upload_s,
                    run.phases.kernel_s,
                    run.phases.download_s,
                    run.wait_s
                );
            }
            if let Some(diff) = r.max_relative_difference {
                println!(
                    "    {:.2}× reference time · max relative difference {:.2e} · identical maps",
                    r.median_s / rows[0].median_s,
                    diff
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
