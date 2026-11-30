use anyhow::Result;
use clap::{Args, ValueEnum};
use photon_app::raw::{self, RawOptions, Role};
use photon_core::CancelToken;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum RawKind {
    Light,
    Bias,
    Dark,
    DarkFlat,
    Flat,
}

#[derive(Args)]
pub struct RawArgs {
    /// One RAW file or a folder of one acquisition type.
    input: PathBuf,
    /// Destination folder for converted FITS.
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long, value_enum)]
    kind: RawKind,
    /// Optical filter name.
    #[arg(long)]
    filter: Option<String>,
    /// Supply or override camera ISO.
    #[arg(long)]
    iso: Option<u32>,
    /// Supply or override exposure in seconds.
    #[arg(long)]
    exposure_s: Option<f64>,
    #[arg(long)]
    ram_budget_gib: Option<f64>,
}

pub fn import(a: &RawArgs, json: bool, cancel: &CancelToken) -> Result<ExitCode> {
    let options = RawOptions {
        kind: match a.kind {
            RawKind::Light => Role::Light,
            RawKind::Bias => Role::Bias,
            RawKind::Dark => Role::Dark,
            RawKind::DarkFlat => Role::DarkFlat,
            RawKind::Flat => Role::Flat,
        },
        filter: a.filter.clone(),
        iso: a.iso,
        exposure_s: a.exposure_s,
    };
    let converted = raw::import(
        &a.input,
        &a.output,
        &options,
        super::policy_of(None, a.ram_budget_gib),
        cancel,
        |_, _| {},
    )?;
    if json {
        super::print_json(&converted)?;
    } else {
        for item in converted {
            println!(
                "{} -> {} · {}",
                item.source.display(),
                item.fits.display(),
                item.geometry
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
