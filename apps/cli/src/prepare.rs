//! Preparation options (demosaic, registration, normalisation, weights) and `analyze`.

use anyhow::Result;
use clap::{Args, ValueEnum};
use photon_app::prepare::{PrepareOptions, Weighting};
use photon_core::units::duration;
use photon_core::{CancelToken, FrameInfo};
use photon_processing::DemosaicMethod;
use photon_registration::{Interpolation, TransformKind};
use photon_resources::Ledger;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Copy, ValueEnum)]
pub enum DemosaicArg {
    Bilinear,
    Superpixel,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum TransformArg {
    Similarity,
    Affine,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum InterpArg {
    Lanczos3,
    Bilinear,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum WeightArg {
    Noise,
    Equal,
}

#[derive(Args, Clone)]
pub struct PrepareArgs {
    /// Align the lights on a reference by star matching before stacking.
    #[arg(long)]
    pub register: bool,
    /// Demosaicing of CFA (Bayer / X-Trans) lights; applied whenever they carry BAYERPAT.
    #[arg(long, value_enum, default_value = "bilinear")]
    pub demosaic: DemosaicArg,
    #[arg(long, value_enum, default_value = "similarity")]
    pub transform: TransformArg,
    #[arg(long, value_enum, default_value = "lanczos3")]
    pub interpolation: InterpArg,
    /// Reference light (default: the frame with the most stars per FWHM²).
    #[arg(long)]
    pub reference: Option<PathBuf>,
    /// Keep the prepared frames' photometry and backgrounds as they are.
    #[arg(long)]
    pub no_normalize: bool,
    /// Frame weights of a prepared stack.
    #[arg(long, value_enum, default_value = "noise")]
    pub weights: WeightArg,
    /// Exclude frames with fewer stars from registration.
    #[arg(long, default_value_t = 12)]
    pub min_stars: usize,
    /// Write the aligned frames as FITS next to the output and keep them. Without it nothing is
    /// written: the stack prepares each band on the fly (ADR-012).
    #[arg(long)]
    pub keep_aligned: bool,
}

impl PrepareArgs {
    pub fn base(&self) -> PrepareOptions {
        PrepareOptions {
            demosaic: match self.demosaic {
                DemosaicArg::Bilinear => DemosaicMethod::Bilinear,
                DemosaicArg::Superpixel => DemosaicMethod::SuperPixel,
            },
            register: self.register,
            transform: match self.transform {
                TransformArg::Similarity => TransformKind::Similarity,
                TransformArg::Affine => TransformKind::Affine,
            },
            interpolation: match self.interpolation {
                InterpArg::Lanczos3 => Interpolation::Lanczos3,
                InterpArg::Bilinear => Interpolation::Bilinear,
            },
            reference: self.reference.clone(),
            normalize: !self.no_normalize,
            weighting: match self.weights {
                WeightArg::Noise => Weighting::Noise,
                WeightArg::Equal => Weighting::Equal,
            },
            min_stars: self.min_stars,
            keep_intermediates: self.keep_aligned,
        }
    }

    /// Preparation applies when registering or when the lights are CFA mosaics.
    pub fn options(&self, frames: &[FrameInfo]) -> Option<PrepareOptions> {
        (self.register || frames.iter().any(|f| f.bayer_pattern.is_some())).then(|| self.base())
    }
}

#[derive(Args)]
pub struct AnalyzeArgs {
    /// Folder of lights.
    pub input: PathBuf,
    #[arg(long)]
    pub recursive: bool,
    #[command(flatten)]
    pub prepare: PrepareArgs,
    #[command(flatten)]
    pub calibration: crate::calibration::CalibrationArgs,
    /// Calibration, demosaicing and luminance on the GPU (`cuda`) or the CPU.
    #[arg(long, value_enum, default_value = "cuda")]
    pub backend: crate::BackendArg,
    #[arg(long)]
    pub gpu_budget_gib: Option<f64>,
}

pub fn analyze_cmd(a: &AnalyzeArgs, json: bool, cancel: &CancelToken) -> Result<ExitCode> {
    let frames = crate::load_frames(&a.input, a.recursive, false, json)?;
    let calibration = a.calibration.resolve(&frames)?;
    let ram = Ledger::new("RAM", u64::MAX);
    let device = crate::open_device(a.backend.into());
    if let Some(d) = device.as_ref() {
        let availability = photon_app::services::probe(&a.input).availability();
        let budgets = crate::policy_of(a.gpu_budget_gib, None).budgets(&availability, 0, 0);
        d.ledger().set_budget(budgets.vram.unwrap_or(0));
    }
    let t = std::time::Instant::now();
    let list = photon_app::prepare::analyze_frames(
        &frames,
        calibration.as_ref(),
        &a.prepare.base(),
        device.as_ref(),
        &ram,
        cancel,
        &mut |p| {
            if !json {
                eprint!("\r  analysing {}/{}   ", p.done_units, p.total_units);
            }
        },
    )?;
    if json {
        let rows: Vec<_> = frames
            .iter()
            .zip(&list)
            .map(|(f, (_, m))| serde_json::json!({"path": f.path, "metrics": m}))
            .collect();
        crate::print_json(&rows)?;
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!();
    println!(
        "{:<36} {:>6} {:>7} {:>6} {:>10} {:>8} {:>8}",
        "frame", "stars", "FWHM px", "ecc.", "background", "noise", "SNR"
    );
    for (f, (_, m)) in frames.iter().zip(&list) {
        println!(
            "{:<36} {:>6} {:>7.2} {:>6.2} {:>10.1} {:>8.2} {:>8.1}",
            f.file_name(),
            m.stars,
            m.median_fwhm,
            m.median_eccentricity,
            m.background,
            m.noise,
            m.median_snr
        );
    }
    println!(
        "Analysed {} frames in {}",
        frames.len(),
        duration(t.elapsed().as_secs_f64())
    );
    Ok(ExitCode::SUCCESS)
}
