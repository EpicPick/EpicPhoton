//! Calibration services shared by the CLI and the Studio: classify frames, build masters in
//! dependency order, find existing masters, and pick the masters that match a set of lights.

use crate::events::FrameRow;
use photon_core::{CancelToken, FrameInfo, FrameKind, PhotonError, Result};
use photon_cuda::CudaDevice;
use photon_resources::{Availability, BudgetPolicy, Ledger};
use photon_stacking::{
    Algorithm, BackendKind, CalibrationSpec, CpuBackend, CudaBackend, MasterKind, MasterRef,
    MasterReport, PlanInputs, Progress, build_master, master_ref,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Frames of a session grouped by type (from `IMAGETYP`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Session {
    pub lights: Vec<FrameInfo>,
    pub bias: Vec<FrameInfo>,
    pub darks: Vec<FrameInfo>,
    pub flats: Vec<FrameInfo>,
    pub darkflats: Vec<FrameInfo>,
}

impl Session {
    /// Unknown types count as lights (the usual case for files without `IMAGETYP`).
    pub fn from_rows(rows: &[FrameRow]) -> Session {
        let mut s = Session::default();
        for r in rows {
            if let FrameRow::Frame(f) = r {
                match f.kind {
                    FrameKind::Light | FrameKind::Unknown => s.lights.push(f.clone()),
                    FrameKind::Bias => s.bias.push(f.clone()),
                    FrameKind::Dark => s.darks.push(f.clone()),
                    FrameKind::Flat => s.flats.push(f.clone()),
                    FrameKind::DarkFlat => s.darkflats.push(f.clone()),
                }
            }
        }
        s
    }
    pub fn has_calibration_frames(&self) -> bool {
        !(self.bias.is_empty()
            && self.darks.is_empty()
            && self.flats.is_empty()
            && self.darkflats.is_empty())
    }
}

fn exposure_key(f: &FrameInfo) -> String {
    f.exposure_s
        .map(|e| e.to_string())
        .unwrap_or_else(|| "unknown".into())
}

type SensorKey = (
    u64,
    u64,
    u32,
    Option<u64>,
    Option<u32>,
    Option<String>,
    Option<String>,
);

fn sensor_key(f: &FrameInfo) -> SensorKey {
    (
        f.geometry.width,
        f.geometry.height,
        f.geometry.channels,
        f.gain.map(f64::to_bits),
        f.iso,
        f.camera.clone(),
        f.bayer_pattern.clone(),
    )
}

fn filter_key(f: &FrameInfo) -> Option<String> {
    f.filter.as_ref().map(|filter| filter.to_ascii_lowercase())
}

fn master_groups(session: &Session) -> Vec<(MasterKind, Vec<FrameInfo>)> {
    let mut groups = Vec::new();
    for (kind, frames) in [
        (MasterKind::Bias, &session.bias),
        (MasterKind::DarkFlat, &session.darkflats),
        (MasterKind::Dark, &session.darks),
        (MasterKind::Flat, &session.flats),
    ] {
        let mut by_key = BTreeMap::new();
        for f in frames {
            let exposure = (kind != MasterKind::Bias).then(|| exposure_key(f));
            let filter = if kind == MasterKind::Flat {
                filter_key(f)
            } else {
                None
            };
            by_key
                .entry((sensor_key(f), exposure, filter))
                .or_insert_with(Vec::new)
                .push(f.clone());
        }
        groups.extend(by_key.into_values().map(|frames| (kind, frames)));
    }
    groups
}

impl Session {
    pub fn calibration_groups(&self) -> Vec<(MasterKind, FrameInfo, usize)> {
        master_groups(self)
            .into_iter()
            .map(|(kind, frames)| (kind, frames[0].clone(), frames.len()))
            .collect()
    }
}

/// Builds every master the session allows, writing them into `out_dir`:
/// bias → dark flat (per exposure) → dark (per exposure) → flat (per filter, calibrated by
/// the dark flat of its exposure, else the bias).
#[allow(clippy::too_many_arguments)]
pub fn build_masters(
    session: &Session,
    out_dir: &Path,
    algorithm: Algorithm,
    backend: BackendKind,
    policy: BudgetPolicy,
    device: Option<&CudaDevice>,
    ram: &Arc<Ledger>,
    overwrite: bool,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(MasterKind, &Progress),
) -> Result<Vec<MasterReport>> {
    std::fs::create_dir_all(out_dir).map_err(|e| PhotonError::io(out_dir, e))?;
    let groups = master_groups(session);
    if groups.is_empty() {
        return Err(PhotonError::InvalidParameter(
            "No bias, dark, dark-flat or flat frames found. Check the FITS IMAGETYP headers."
                .into(),
        ));
    }
    let mut run = |kind: MasterKind,
                   frames: &[FrameInfo],
                   sub: Option<&MasterRef>,
                   name: String|
     -> Result<MasterReport> {
        cancel.check()?;
        let availability: Availability = crate::services::probe(out_dir).availability();
        let attributed_vram = device.map(|d| d.ledger().snapshot().in_use).unwrap_or(0);
        let inputs = PlanInputs {
            availability,
            policy,
            context_overhead: None,
            attributed_vram,
            attributed_ram: 0,
        };
        ram.set_budget(
            policy
                .budgets(&availability, attributed_vram, 0)
                .ram
                .unwrap_or(u64::MAX),
        );
        ram.reset_peak();
        let out = out_dir.join(name);
        let mut prog = |p: &Progress| progress(kind, p);
        match (backend, device) {
            (BackendKind::Cuda, Some(d)) => {
                let mut be = CudaBackend::new(d);
                build_master(
                    kind,
                    frames,
                    sub,
                    algorithm,
                    backend,
                    &inputs,
                    &mut be,
                    ram,
                    Some(d.ledger()),
                    cancel,
                    &mut prog,
                    &out,
                    overwrite,
                )
            }
            (BackendKind::Cuda, None) => Err(PhotonError::BackendUnavailable(
                "CUDA device not available; choose the CPU backend explicitly".into(),
            )),
            (BackendKind::Cpu, _) => {
                let mut be = CpuBackend::default();
                build_master(
                    kind, frames, sub, algorithm, backend, &inputs, &mut be, ram, None, cancel,
                    &mut prog, &out, overwrite,
                )
            }
        }
    };
    let mut reports = Vec::new();
    let mut corrections = BTreeMap::new();
    let mut numbers = BTreeMap::new();
    let named = groups
        .into_iter()
        .map(|(kind, frames)| {
            let counter = numbers.entry(kind.keyword()).or_insert(0);
            *counter += 1;
            let name = format!(
                "master_{}_{counter}.fits",
                kind.keyword().to_ascii_lowercase()
            );
            (kind, frames, name)
        })
        .collect::<Vec<_>>();
    for (_, _, name) in &named {
        if !overwrite && out_dir.join(name).exists() {
            return Err(PhotonError::InvalidParameter(format!(
                "{} already exists; choose another master folder or explicitly allow replacement",
                out_dir.join(name).display()
            )));
        }
    }
    for (kind, group, name) in named {
        let key = sensor_key(&group[0]);
        let exp = group[0].exposure_s.map(|_| exposure_key(&group[0]));
        let sub = (kind == MasterKind::Flat)
            .then(|| {
                exp.as_ref()
                    .and_then(|_| corrections.get(&(key.clone(), exp.clone())))
                    .or_else(|| corrections.get(&(key.clone(), None)))
            })
            .flatten();
        let report = run(kind, &group, sub, name)?;
        match kind {
            MasterKind::Bias => {
                corrections.insert((key, None), report.master.clone());
            }
            MasterKind::DarkFlat if exp.is_some() => {
                corrections.insert((key, exp), report.master.clone());
            }
            _ => {}
        }
        reports.push(report);
    }
    Ok(reports)
}

/// Builds a standalone set and publishes it only when all groups succeeded.
#[allow(clippy::too_many_arguments)]
pub fn build_master_set(
    session: &Session,
    out_dir: &Path,
    backend: BackendKind,
    policy: BudgetPolicy,
    device: Option<&CudaDevice>,
    ram: &Arc<Ledger>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(MasterKind, &Progress),
) -> Result<Vec<MasterReport>> {
    let sets = out_dir.join("sets");
    std::fs::create_dir_all(&sets).map_err(|e| PhotonError::io(&sets, e))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("set-{stamp:032}-{}", std::process::id());
    let staging = sets.join(format!(".{name}"));
    let published = sets.join(name);
    std::fs::create_dir(&staging).map_err(|e| PhotonError::io(&staging, e))?;
    let result = (|| {
        let reports = build_masters(
            session,
            &staging,
            Algorithm::Mean,
            backend,
            policy,
            device,
            ram,
            false,
            cancel,
            progress,
        )?;
        cancel.check()?;
        std::fs::rename(&staging, &published).map_err(|e| PhotonError::io(&published, e))?;
        Ok(reports
            .into_iter()
            .map(|mut r| {
                r.master.path = published.join(r.master.info.file_name());
                r.master.info.path = r.master.path.clone();
                r
            })
            .collect())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// Masters in the latest complete Studio set, or loose EpicPhoton masters in `dir`.
pub fn find_masters(dir: &Path) -> Vec<MasterRef> {
    let latest = std::fs::read_dir(dir.join("sets"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name().to_string_lossy().starts_with("set-")
                && e.file_type().is_ok_and(|ty| ty.is_dir())
        })
        .map(|e| e.path())
        .max();
    read_masters(latest.as_deref().unwrap_or(dir))
}

fn read_masters(dir: &Path) -> Vec<MasterRef> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<MasterRef> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().and_then(|x| x.to_str()).is_some_and(|x| {
                photon_io::scan::FITS_EXTENSIONS
                    .iter()
                    .any(|ext| ext.eq_ignore_ascii_case(x))
            })
        })
        .filter_map(|p| master_ref(&p).ok())
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    v
}

/// Chooses masters for `lights`: the bias; the dark closest in exposure (kept even if it does
/// not match, so the preflight explains the mismatch instead of silently dropping it); the
/// flat through the lights' filter (or the only flat).
pub fn pick_calibration(lights: &[FrameInfo], masters: &[MasterRef]) -> CalibrationSpec {
    let Some(first) = lights.first() else {
        return CalibrationSpec::default();
    };
    let exp = lights.iter().find_map(|l| l.exposure_s);
    let filter = lights.iter().find_map(filter_key);
    let of = |k: MasterKind| masters.iter().filter(move |m| m.kind == k);
    let sensor = |m: &MasterRef| !m.matches(first);
    let dark = of(MasterKind::Dark).min_by(|a, b| {
        let distance = |m: &MasterRef| match (exp, m.info.exposure_s) {
            (Some(e), Some(x)) => (x - e).abs(),
            _ => f64::INFINITY,
        };
        sensor(a)
            .cmp(&sensor(b))
            .then_with(|| distance(a).total_cmp(&distance(b)))
    });
    let flat = of(MasterKind::Flat).min_by_key(|m| {
        let mismatch = filter.is_some() && filter_key(&m.info) != filter;
        (sensor(m), mismatch)
    });
    CalibrationSpec {
        bias: of(MasterKind::Bias).min_by_key(|m| sensor(m)).cloned(),
        dark: dark.cloned(),
        flat: flat.cloned(),
        flat_floor: photon_stacking::calibrate::DEFAULT_FLAT_FLOOR,
    }
}

/// Default master folder for a session folder.
pub fn masters_dir(folder: &Path) -> PathBuf {
    folder.join("EpicPhoton").join("masters")
}

#[cfg(test)]
#[path = "calibration_tests.rs"]
mod tests;
