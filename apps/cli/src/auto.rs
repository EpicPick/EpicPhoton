//! `auto`: a session folder to a finished picture, without any question (agents, scripts).

use anyhow::Result;
use clap::Args;
use photon_app::auto::{AutoOptions, run_auto};
use photon_core::CancelToken;
use photon_core::units::duration;
use std::path::PathBuf;
use std::process::ExitCode;

/// How to arrange a session folder before running `auto` (shown by `epicphoton auto --help`).
pub const LAYOUT_HELP: &str = "\
ARRANGE THE SESSION FOLDER FIRST

  M42/                  <- the folder you pass to `auto`
    lights/             sky frames (required)
    darks/              same exposure, ISO/gain and temperature as the lights
    flats/              same optics and focus as the lights
    bias/  (or offsets/)       shortest exposure, lens cap on
    darkflats/ (or flatdarks/) same exposure as the flats, lens cap on

  * Camera RAW (CR2, CR3, NEF, ARW, RAF, DNG...): a RAW file does not say whether it is a
    light, dark or flat. ONLY THE FOLDER NAME tells it. Misplaced files are wrong calibration.
  * FITS / XISF / TIFF: the file header (IMAGETYP) wins when it names a role; the folder name
    is used only for files without one. A disagreement is reported as a warning.
  * One format per folder. Names are matched without case or punctuation (\"Dark Flats\",
    \"dark_flats\" and \"DARKFLATS\" are the same). Other folders and stacked results
    (masters, previous outputs) are ignored.
  * Calibration folders are optional: without them the lights are stacked uncalibrated.

CHECK WHAT WAS FOUND

  The summary (and <name>_report.json, \"groups\") lists every folder with its role, format and
  count, and \"warnings\" lists every decision taken for you. Read them before trusting the
  picture.";

#[derive(Args)]
pub struct AutoArgs {
    /// Session folder: sub-folders named lights, darks, bias (or offsets), flats, dark flats;
    /// RAW (CR2, NEF, ARW…) or FITS/XISF/TIFF, one format per folder.
    pub session: PathBuf,
    /// Output folder: <name>.png, <name>.tif, <name>_stack.fits, <name>_report.json.
    #[arg(short, long)]
    pub output: PathBuf,
    /// Base name of the outputs (default: the session folder's name).
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long, value_enum, default_value = "cuda")]
    pub backend: crate::BackendArg,
    #[arg(long)]
    pub gpu_budget_gib: Option<f64>,
    #[arg(long)]
    pub ram_budget_gib: Option<f64>,
    /// Keep converted RAW frames, and write and keep the aligned frames (otherwise the stack
    /// prepares each band on the fly and writes no intermediate, ADR-012).
    #[arg(long)]
    pub keep_work: bool,
    #[arg(long)]
    pub overwrite: bool,
    /// Object name (M42, NGC 1976, "Orion Nebula") when the headers give no sky position
    /// (camera RAW): resolved online by CDS Sesame, only the name is sent; enables the
    /// photometric colour calibration, the image scale being searched when unknown.
    #[arg(long)]
    pub object: Option<String>,
}

pub fn auto_cmd(a: &AutoArgs, json: bool, cancel: &CancelToken) -> Result<ExitCode> {
    let backend = a.backend.into();
    let device = crate::open_device(backend);
    let o = AutoOptions {
        session: a.session.clone(),
        output: a.output.clone(),
        name: a.name.clone(),
        backend,
        policy: crate::policy_of(a.gpu_budget_gib, a.ram_budget_gib),
        keep_work: a.keep_work,
        overwrite: a.overwrite,
        object: a.object.clone(),
    };
    let mut last = String::new();
    let report = run_auto(&o, device.as_ref(), cancel, &mut |stage, p| {
        if json {
            return;
        }
        if stage != last {
            if !last.is_empty() {
                eprintln!();
            }
            last = stage.to_string();
        }
        if p.total_units > 0 {
            eprint!(
                "\r  {stage:<34} {:>5.1} %  {}/{}      ",
                100.0 * p.done_units as f64 / p.total_units as f64,
                p.done_units,
                p.total_units
            );
        } else {
            eprint!("\r  {stage:<34}");
        }
    })?;
    if json {
        crate::print_json(&report)?;
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!();
    for g in &report.groups {
        println!(
            "  {:<10} {:>4} {:<5} {}",
            g.role,
            g.files,
            g.format,
            g.folder.display()
        );
    }
    println!("  calibration: {}", report.calibration);
    println!(
        "  {} of {} lights stacked ({}), reference {}",
        report.stacked,
        report.lights,
        report.algorithm,
        report
            .reference
            .as_ref()
            .map(|r| r.display().to_string())
            .unwrap_or_default()
    );
    for (p, why) in &report.excluded {
        println!("  ✗ {}: {why}", p.display());
    }
    for w in &report.warnings {
        println!("  ! {w}");
    }
    let total = report.timings.last().map(|t| t.1).unwrap_or(0.0);
    println!("Done in {}", duration(total));
    println!("  {}", report.outputs.png.display());
    println!("  {}", report.outputs.tiff.display());
    println!("  {}", report.outputs.stack.display());
    println!("  {}", report.outputs.report.display());
    Ok(ExitCode::SUCCESS)
}
