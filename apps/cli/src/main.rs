//! `epicphoton` — EpicPhoton without a UI. Results on stdout (`--json` for machines), logs on
//! stderr. Exit codes: 0 success, 1 error, 2 plan not viable, 130 cancelled (Ctrl+C).

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use photon_app::FrameRow;
use photon_app::services;
use photon_core::units::{GIB, binary, decimal, duration};
use photon_core::{CancelToken, FrameInfo, FrameKind, PhotonError};
use photon_cuda::CudaDevice;
use photon_resources::{BudgetPolicy, Confidence, Estimate, Ledger, Preflight};
use photon_stacking::{Algorithm, BackendKind, Plan, StackParams};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

mod auto;
mod benchmark;
mod calibration;
mod develop;
mod gaia;
mod prepare;
#[cfg(feature = "camera-raw")]
mod raw;

#[derive(Parser)]
#[command(
    name = "epicphoton",
    version,
    about = "EpicPhoton — GPU-accelerated astrophotography. Every photon matters."
)]
struct Cli {
    /// Machine-readable JSON on stdout.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check driver, GPU, telemetry, memory and disk.
    Doctor,
    /// Write a synthetic FITS dataset with known ground truth (fixture, flagged SYNTHETI = T).
    Synth(SynthArgs),
    /// Build bias, dark, dark-flat and flat masters from a FITS session.
    Masters(calibration::MastersArgs),
    #[cfg(feature = "camera-raw")]
    /// Convert camera RAW sensor frames to lossless FITS without demosaicing.
    ImportRaw(raw::RawArgs),
    /// Show the preflight (resources, strategy, blockers) without running.
    Plan(StackArgs),
    /// Stack the light frames of a folder and export FITS + maps + manifest.
    Stack(StackArgs),
    /// Measure stacking on a folder: CPU vs CUDA, repeated runs, equality check.
    Benchmark(benchmark::BenchArgs),
    /// Measure stars, FWHM, eccentricity, background, noise and SNR of every light.
    Analyze(prepare::AnalyzeArgs),
    /// Develop a linear stack into a 16-bit PNG or TIFF (gradient, colour, stretch).
    Develop(develop::DevelopArgs),
    /// Process a whole session folder into a finished picture, with no question asked
    /// (discover, convert RAW, masters, align, stack, develop, export, JSON report).
    #[command(after_help = auto::LAYOUT_HELP)]
    Auto(auto::AutoArgs),
    /// Download the offline Gaia DR3 pack (stars to G 12 by default) for plate solving and
    /// photometric colour without a network (ADR-011). Resumable.
    GaiaPack(gaia::GaiaPackArgs),
}

#[derive(Args)]
struct SynthArgs {
    out: PathBuf,
    #[arg(long, default_value_t = 32)]
    frames: usize,
    #[arg(long, default_value_t = 1024)]
    width: u64,
    #[arg(long, default_value_t = 768)]
    height: u64,
    #[arg(long, default_value_t = 1)]
    channels: u32,
    #[arg(long, default_value_t = 0x5eed)]
    seed: u64,
    /// Generate lights, bias, darks, flats, dark flats and calibrated ground truth.
    #[arg(long)]
    calibration: bool,
    /// Dither the lights by up to this many pixels (and ±0.3° rotation), like a real session.
    #[arg(long, default_value_t = 0.0)]
    dither: f32,
}

#[derive(Clone, Copy, ValueEnum)]
enum AlgoArg {
    Mean,
    Sigma,
    Median,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum BackendArg {
    Cuda,
    Cpu,
}

impl From<BackendArg> for BackendKind {
    fn from(value: BackendArg) -> Self {
        match value {
            BackendArg::Cuda => Self::Cuda,
            BackendArg::Cpu => Self::Cpu,
        }
    }
}

#[derive(Args, Clone)]
struct StackArgs {
    /// Folder of FITS, XISF or linear TIFF frames.
    input: PathBuf,
    /// Output FITS (maps and manifest are written beside it).
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "sigma")]
    algo: AlgoArg,
    #[arg(long, default_value_t = 3.0)]
    klow: f32,
    #[arg(long, default_value_t = 3.0)]
    khigh: f32,
    #[arg(long, default_value_t = 10)]
    iterations: u32,
    #[arg(long, value_enum, default_value = "cuda")]
    backend: BackendArg,
    /// GPU budget cap in GiB (default: 80 % of the card, within free memory).
    #[arg(long)]
    gpu_budget_gib: Option<f64>,
    /// RAM budget cap in GiB (default: 60 % of RAM, within available memory).
    #[arg(long)]
    ram_budget_gib: Option<f64>,
    #[arg(long)]
    recursive: bool,
    /// Include frames whose type is not Light (unknown types are included by default).
    #[arg(long)]
    all_types: bool,
    #[arg(long)]
    overwrite: bool,
    #[command(flatten)]
    calibration: calibration::CalibrationArgs,
    #[command(flatten)]
    prepare: prepare::PrepareArgs,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();
    let cancel = CancelToken::new();
    {
        let c = cancel.clone();
        let _ = ctrlc::set_handler(move || {
            eprintln!("\ncancelling at the next safe point…");
            c.cancel();
        });
    }
    let r = match &cli.cmd {
        Cmd::Doctor => doctor(cli.json),
        Cmd::Synth(a) => synth(a, cli.json),
        Cmd::Masters(a) => calibration::masters(a, cli.json, &cancel),
        #[cfg(feature = "camera-raw")]
        Cmd::ImportRaw(a) => raw::import(a, cli.json, &cancel),
        Cmd::Plan(a) => plan_cmd(a, cli.json),
        Cmd::Stack(a) => stack_cmd(a, cli.json, &cancel),
        Cmd::Benchmark(a) => benchmark::bench(a, cli.json, &cancel),
        Cmd::Analyze(a) => prepare::analyze_cmd(a, cli.json, &cancel),
        Cmd::Develop(a) => develop::develop_cmd(a, cli.json),
        Cmd::Auto(a) => auto::auto_cmd(a, cli.json, &cancel),
        Cmd::GaiaPack(a) => gaia::gaia_pack(a, cli.json),
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            if matches!(
                e.downcast_ref::<PhotonError>(),
                Some(PhotonError::Cancelled)
            ) {
                eprintln!("cancelled");
                return ExitCode::from(130);
            }
            eprintln!("error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn print_json(v: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn doctor(json: bool) -> Result<ExitCode> {
    let checks = services::doctor(&std::env::current_dir()?);
    if json {
        print_json(&checks)?;
    } else {
        println!("EpicPhoton {} — doctor", photon_core::ENGINE_VERSION);
        for c in &checks {
            println!(
                "  {} {:<22} {}",
                if c.ok { "✓" } else { "✗" },
                c.name,
                c.detail
            );
        }
    }
    Ok(if checks.iter().all(|c| c.ok) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn synth(a: &SynthArgs, json: bool) -> Result<ExitCode> {
    if a.calibration {
        use photon_io::synthetic::{CalibSpec, write_calibration_dataset};
        if a.out.exists() && std::fs::read_dir(&a.out)?.next().is_some() {
            bail!(
                "{} is not empty; choose a fresh folder for the synthetic session",
                a.out.display()
            );
        }
        let spec = CalibSpec {
            width: a.width,
            height: a.height,
            channels: a.channels,
            lights: a.frames,
            seed: a.seed,
            ..Default::default()
        };
        write_calibration_dataset(&a.out, &spec)?;
        let truth = a.out.join("truth/calibrated_truth.fits");
        if json {
            print_json(&serde_json::json!({
                "folder": a.out, "truth": truth, "lights": spec.lights, "bias": spec.bias,
                "darks": spec.darks, "flats": spec.flats, "darkflats": spec.darkflats,
            }))?;
        } else {
            println!(
                "Wrote calibration session to {}\nGround truth: {}",
                a.out.display(),
                truth.display()
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    let spec = photon_io::synthetic::SynthSpec {
        width: a.width,
        height: a.height,
        channels: a.channels,
        frames: a.frames,
        seed: a.seed,
        dither_px: a.dither,
        ..Default::default()
    };
    let t = Instant::now();
    let paths = photon_io::synthetic::write_dataset(&a.out, &spec)?;
    std::fs::create_dir_all(a.out.join("truth"))?;
    photon_io::synthetic::write_truth(&a.out.join("truth").join("ground_truth.fits"), &spec)?;
    let bytes: u64 = paths
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    if json {
        print_json(&serde_json::json!({"frames": paths.len(), "bytes": bytes, "folder": a.out}))?;
    } else {
        println!(
            "wrote {} synthetic frames ({}) to {} in {}",
            paths.len(),
            decimal(bytes),
            a.out.display(),
            duration(t.elapsed().as_secs_f64())
        );
        println!(
            "ground truth: {}",
            a.out.join("truth").join("ground_truth.fits").display()
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn params_of(a: &StackArgs, frames: &[FrameInfo]) -> Result<StackParams> {
    let mut params = StackParams::new(
        match a.algo {
            AlgoArg::Mean => Algorithm::Mean,
            AlgoArg::Sigma => Algorithm::SigmaClip {
                klow: a.klow,
                khigh: a.khigh,
                max_iter: a.iterations,
            },
            AlgoArg::Median => Algorithm::Median,
        },
        a.backend.into(),
    );
    params.calibration = a.calibration.resolve(frames)?;
    Ok(params)
}

fn policy_of(gpu: Option<f64>, ram: Option<f64>) -> BudgetPolicy {
    BudgetPolicy {
        user_gpu_cap: gpu.map(|g| (g * GIB as f64) as u64),
        user_ram_cap: ram.map(|r| (r * GIB as f64) as u64),
        ..Default::default()
    }
}

fn load_frames(
    input: &Path,
    recursive: bool,
    all_types: bool,
    json: bool,
) -> Result<Vec<FrameInfo>> {
    let t = Instant::now();
    let rows = services::import_folder(input, recursive, |_, _| {})?;
    let mut frames = Vec::new();
    let mut failed = 0;
    for r in rows {
        match r {
            FrameRow::Frame(f)
                if all_types || matches!(f.kind, FrameKind::Light | FrameKind::Unknown) =>
            {
                frames.push(f)
            }
            FrameRow::Frame(_) => {}
            FrameRow::Failed { path, reason } => {
                failed += 1;
                eprintln!("skipped {}: {reason}", path.display());
            }
        }
    }
    if !json {
        eprintln!(
            "indexed {} frames in {} ({} skipped)",
            frames.len(),
            duration(t.elapsed().as_secs_f64()),
            failed
        );
    }
    if frames.is_empty() {
        bail!(
            "no usable FITS, XISF or linear TIFF frames in {}",
            input.display()
        );
    }
    Ok(frames)
}

fn open_device(backend: BackendKind) -> Option<CudaDevice> {
    match backend {
        BackendKind::Cuda => match CudaDevice::open(0, 0) {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("CUDA unavailable: {e}");
                None
            }
        },
        BackendKind::Cpu => None,
    }
}

fn make_plan(
    frames: &[FrameInfo],
    params: &StackParams,
    prep: Option<&photon_app::prepare::PrepareOptions>,
    policy: BudgetPolicy,
    device: Option<&CudaDevice>,
    dest_dir: &Path,
) -> Result<Plan> {
    let availability = photon_telemetry::Probe::new(0, dest_dir)
        .sample()
        .availability();
    let replan = |f: &[FrameInfo], p: &StackParams, r: photon_app::services::Reserved| {
        services::plan_stack_reserved(f, p, policy, availability, device, None, r)
    };
    Ok(match prep {
        Some(o) => photon_app::pipeline::plan_prepared(frames, params, o, &replan)?,
        None => replan(frames, params, Default::default())?,
    })
}

fn range(e: Estimate) -> String {
    if e.low == e.high {
        binary(e.low)
    } else {
        format!("{} – {}", binary(e.low), binary(e.high))
    }
}

fn print_preflight(p: &Plan) {
    let pf: &Preflight = &p.preflight;
    println!(
        "Preflight — {} on {} · {} frames of {}",
        p.algorithm.label(),
        pf.backend,
        p.frames,
        p.geometry
    );
    println!("  Strategy            {}", pf.strategy);
    println!(
        "  Work units          {} ({})",
        pf.units_of_work, pf.tile_description
    );
    println!(
        "  Decoded input       {}   (read from disk: {})",
        decimal(pf.decoded_input_bytes),
        decimal(pf.io_read_bytes)
    );
    if p.backend == BackendKind::Cuda {
        println!("  Estimated job peak  {}  (VRAM)", range(pf.vram_peak));
        let a = &pf.availability;
        println!(
            "  Available now       {} free of {}",
            photon_core::units::opt_binary(a.vram_free),
            photon_core::units::opt_binary(a.vram_total)
        );
        println!(
            "  Budget              {}",
            photon_core::units::opt_binary(pf.budgets.vram)
        );
        for l in &pf.vram_lines {
            println!(
                "    · {:<44} {:>22}  [{}]",
                l.label,
                range(l.value),
                conf(l.confidence)
            );
        }
    }
    println!(
        "  RAM peak            {}   budget {}",
        range(pf.ram_peak),
        photon_core::units::opt_binary(pf.budgets.ram)
    );
    for l in &pf.ram_lines {
        println!(
            "    · {:<44} {:>22}  [{}]",
            l.label,
            range(l.value),
            conf(l.confidence)
        );
    }
    println!("  Temporary disk      {}", decimal(pf.disk_temp.high));
    println!(
        "  Output              {}   (free: {})",
        decimal(pf.disk_output.high),
        pf.availability
            .disk_free
            .map(decimal)
            .unwrap_or_else(|| "—".into())
    );
    for w in &pf.warnings {
        println!("  ! {w}");
    }
    for b in &pf.blockers {
        println!("  ✗ {}\n    → {}", b.message, b.resolution);
    }
    println!(
        "  {}",
        if pf.viable() {
            "Plan viable."
        } else {
            "Plan NOT viable."
        }
    );
}

fn conf(c: Confidence) -> &'static str {
    match c {
        Confidence::Exact => "exact",
        Confidence::Measured => "measured",
        Confidence::Assumed => "assumed",
    }
}

fn plan_cmd(a: &StackArgs, json: bool) -> Result<ExitCode> {
    let frames = load_frames(&a.input, a.recursive, a.all_types, json)?;
    let params = params_of(a, &frames)?;
    let device = open_device(params.backend);
    let dest = a
        .output
        .as_ref()
        .and_then(|o| o.parent().map(PathBuf::from))
        .unwrap_or_else(|| a.input.clone());
    let prep = a.prepare.options(&frames);
    let plan = make_plan(
        &frames,
        &params,
        prep.as_ref(),
        policy_of(a.gpu_budget_gib, a.ram_budget_gib),
        device.as_ref(),
        &dest,
    )?;
    if json {
        print_json(&plan.preflight)?;
    } else {
        print_preflight(&plan);
    }
    Ok(if plan.preflight.viable() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn stack_cmd(a: &StackArgs, json: bool, cancel: &CancelToken) -> Result<ExitCode> {
    let output = a.output.clone().context("--output is required for stack")?;
    let frames = load_frames(&a.input, a.recursive, a.all_types, json)?;
    let params = params_of(a, &frames)?;
    let device = open_device(params.backend);
    let dest = output
        .parent()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dest).with_context(|| format!("creating {}", dest.display()))?;
    let prep = a.prepare.options(&frames);
    let policy = policy_of(a.gpu_budget_gib, a.ram_budget_gib);
    let plan = make_plan(
        &frames,
        &params,
        prep.as_ref(),
        policy,
        device.as_ref(),
        &dest,
    )?;
    if !json {
        print_preflight(&plan);
    }
    if !plan.preflight.viable() {
        if json {
            print_json(&plan.preflight)?;
        }
        return Ok(ExitCode::from(2));
    }
    let ram = Ledger::new("RAM", 0);
    let mut last = Instant::now();
    let mut progress = |p: &photon_stacking::Progress| {
        if !json && (last.elapsed().as_millis() > 250 || p.done_units == p.total_units) {
            last = Instant::now();
            let eta = p.eta_s.map(duration).unwrap_or_else(|| "—".into());
            eprint!(
                "\r  {:<22} {:>5.1} %  {}/{} units  read {}  ETA {}      ",
                p.stage.as_deref().unwrap_or("Stacking"),
                100.0 * p.done_units as f64 / p.total_units as f64,
                p.done_units,
                p.total_units,
                decimal(p.bytes_read),
                eta
            );
        }
    };
    let (out, report) = match &prep {
        Some(o) => {
            let availability = photon_telemetry::Probe::new(0, &dest)
                .sample()
                .availability();
            let replan = |f: &[FrameInfo], p: &StackParams, r: photon_app::services::Reserved| {
                services::plan_stack_reserved(f, p, policy, availability, device.as_ref(), None, r)
            };
            let (out, report, prepared) = photon_app::pipeline::run_prepared_stack(
                &frames,
                &params,
                o,
                plan.ram_ledger_budget,
                plan.preflight.budgets.vram,
                &replan,
                device.as_ref(),
                &output,
                a.overwrite,
                cancel,
                &ram,
                &mut progress,
            )?;
            if !json {
                eprintln!();
                print_preparation(&prepared);
            }
            (out, report)
        }
        None => services::run_stack(
            &frames,
            &params,
            &plan,
            device.as_ref(),
            &output,
            a.overwrite,
            cancel,
            &ram,
            &mut progress,
        )?,
    };
    if json {
        print_json(
            &serde_json::json!({"stats": out.stats, "report": report, "estimate": {"vram_peak": plan.preflight.vram_peak, "ram_peak": plan.preflight.ram_peak}}),
        )?;
    } else {
        eprintln!();
        let s = &out.stats;
        println!(
            "Done in {} — {} backend, {} read ({}/s), compute {}, waiting for I/O {}",
            duration(s.elapsed_s),
            s.backend,
            decimal(s.bytes_read),
            decimal((s.bytes_read as f64 / s.elapsed_s.max(1e-9)) as u64),
            duration(s.compute_s),
            duration(s.wait_s)
        );
        if let Some(v) = s.vram_peak {
            println!(
                "Measured VRAM peak (job buffers): {}   estimate {}",
                binary(v),
                range(plan.preflight.vram_peak)
            );
        }
        println!(
            "Measured host buffer peak: {}   estimate {}",
            binary(s.ram_staging_peak),
            range(plan.preflight.ram_peak)
        );
        let st = out.image.stats();
        println!(
            "Result: {} finite, {} without data · mean {:.3} · σ {:.3}",
            st.finite, st.nan, st.mean, st.stddev
        );
        println!("Wrote {}", report.image.display());
        for m in &report.maps {
            println!("      {}", m.display());
        }
        println!("      {}", report.manifest.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn print_preparation(p: &photon_app::prepare::Preparation) {
    println!(
        "Prepared {} lights in {} · reference {} · common area {} px",
        p.reports.len(),
        duration(p.elapsed_s),
        p.reference.display(),
        p.common_area_px
    );
    for r in &p.reports {
        let name = r
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match (&r.excluded, &r.registration) {
            (Some(e), _) => println!("  ✗ {name:<32} excluded: {e}"),
            (None, Some(reg)) => {
                let (s, rot) = reg.transform.scale_rotation();
                println!(
                    "  {} {name:<32} {:>4} stars matched · rms {:.3} px · Δ ({:+.2}, {:+.2}) px · rot {:+.3}° · scale {:.4} · flux ×{:.3} · weight {:.3}",
                    if r.reference { "★" } else { "✓" },
                    reg.matches,
                    reg.rms,
                    reg.transform.tx,
                    reg.transform.ty,
                    rot,
                    s,
                    r.scale,
                    r.weight
                );
            }
            (None, None) => println!("  ✓ {name:<32} weight {:.3}", r.weight),
        }
    }
}
