use super::{BackendArg, open_device, policy_of, print_json};
use anyhow::{Result, bail};
use clap::Args;
use photon_app::{calibration, services};
use photon_core::{CancelToken, FrameInfo};
use photon_resources::Ledger;
use photon_stacking::{Algorithm, CalibrationSpec, MasterKind, MasterRef, master_ref};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Args, Clone)]
pub struct CalibrationArgs {
    /// Directory of EpicPhoton masters; explicit master paths take precedence.
    #[arg(long)]
    masters: Option<PathBuf>,
    /// Explicit EpicPhoton master bias FITS.
    #[arg(long)]
    bias: Option<PathBuf>,
    /// Explicit raw EpicPhoton master dark FITS.
    #[arg(long)]
    dark: Option<PathBuf>,
    /// Explicit normalized EpicPhoton master flat FITS.
    #[arg(long)]
    flat: Option<PathBuf>,
}

impl CalibrationArgs {
    pub fn resolve(&self, lights: &[FrameInfo]) -> Result<Option<CalibrationSpec>> {
        let explicit = self.bias.is_some() || self.dark.is_some() || self.flat.is_some();
        if self.masters.is_none() && !explicit {
            return Ok(None);
        }
        let mut spec = CalibrationSpec::default();
        if let Some(dir) = &self.masters {
            let masters = calibration::find_masters(dir);
            if masters.is_empty() {
                bail!("no readable EpicPhoton masters in {}", dir.display());
            }
            spec = calibration::pick_calibration(lights, &masters);
        }
        for (slot, source, kind) in [
            (&mut spec.bias, &self.bias, MasterKind::Bias),
            (&mut spec.dark, &self.dark, MasterKind::Dark),
            (&mut spec.flat, &self.flat, MasterKind::Flat),
        ] {
            if let Some(path) = source {
                *slot = Some(read_master(path, kind)?);
            }
        }
        Ok(Some(spec))
    }
}

fn read_master(path: &Path, expected: MasterKind) -> Result<MasterRef> {
    let master = master_ref(path)?;
    if master.kind != expected {
        bail!(
            "{} is a {}, expected {}",
            path.display(),
            master.kind.label(),
            expected.label()
        );
    }
    Ok(master)
}

#[derive(Args)]
pub struct MastersArgs {
    /// Session root; FITS subfolders are scanned recursively.
    input: PathBuf,
    /// Destination directory (default: <input>/EpicPhoton/masters).
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "cuda")]
    backend: BackendArg,
    #[arg(long)]
    gpu_budget_gib: Option<f64>,
    #[arg(long)]
    ram_budget_gib: Option<f64>,
    /// Replace any existing master at a generated destination path.
    #[arg(long, requires = "output")]
    overwrite: bool,
}

pub fn masters(a: &MastersArgs, json: bool, cancel: &CancelToken) -> Result<ExitCode> {
    let rows = services::import_folder(&a.input, true, |_, _| {})?;
    for row in &rows {
        if let photon_app::FrameRow::Failed { path, reason } = row {
            eprintln!("skipped {}: {reason}", path.display());
        }
    }
    let session = calibration::Session::from_rows(&rows);
    let backend = a.backend.into();
    let device = open_device(backend);
    let policy = policy_of(a.gpu_budget_gib, a.ram_budget_gib);
    let ram = Ledger::new("RAM", 0);
    let mut progress = |kind: MasterKind, p: &photon_stacking::Progress| {
        if !json && p.done_units == p.total_units {
            eprintln!("{}: combined inputs", kind.label());
        }
    };
    let reports = if let Some(output) = &a.output {
        calibration::build_masters(
            &session,
            output,
            Algorithm::Mean,
            backend,
            policy,
            device.as_ref(),
            &ram,
            a.overwrite,
            cancel,
            &mut progress,
        )?
    } else {
        calibration::build_master_set(
            &session,
            &calibration::masters_dir(&a.input),
            backend,
            policy,
            device.as_ref(),
            &ram,
            cancel,
            &mut progress,
        )?
    };
    if json {
        print_json(&reports)?;
    } else {
        for report in reports {
            println!(
                "{}: {}",
                report.master.kind.label(),
                report.master.path.display()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
