//! Master calibration frames, built with the stacking engine itself (same out-of-core plan,
//! budgets, backends and exactness).
//!
//! - Bias, dark, dark flat: robust combination of the raw frames. Darks are kept raw (bias
//!   included); all frames of one dark master must share the exposure (±2 %).
//! - Flat: each flat is first calibrated by the master dark flat (or, without one, the master
//!   bias; without either, the camera black level recorded at RAW import, a constant sensor
//!   offset, stated in the master's history), then scaled by `1 / median` of its calibrated values so frames of different
//!   brightness combine fairly, then combined; finally each channel is divided by its mean
//!   over valid pixels (per repeating site for CFA), so dividing a light by it preserves the
//!   light's level.

use crate::backend::BandBackend;
use crate::calibrate::{CalibrationSpec, MasterKind, MasterRef, master_ref};
use crate::exec::{Progress, RunStats, execute};
use crate::plan::{Algorithm, BackendKind, PlanInputs, StackParams, plan};
use photon_core::{CancelToken, ENGINE_VERSION, FrameInfo, ImageF32, PhotonError, Result};
use photon_io::fits::{FitsWriteOptions, write_fits_f32};
use photon_io::source::ImageReader;
use photon_resources::Ledger;
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize)]
pub struct MasterReport {
    pub master: MasterRef,
    pub stats: RunStats,
    /// Per-frame normalisation factors (flats only).
    pub scales: Option<Vec<f32>>,
    /// Per-channel mean divided out of a master flat.
    pub channel_means: Option<Vec<f64>>,
    /// Per-site means in CFA row/column order, for mosaic flats.
    pub cfa_means: Option<Vec<f64>>,
}

pub(crate) fn normalize_flat_plane(
    plane: &mut [f32],
    width: usize,
    period: usize,
) -> Result<Vec<f64>> {
    let site = |i: usize| ((i / width) % period) * period + (i % width) % period;
    let mut sums = vec![(0f64, 0u64); period * period];
    for (i, &sample) in plane.iter().enumerate() {
        if sample.is_finite() {
            let (sum, count) = &mut sums[site(i)];
            *sum += f64::from(sample);
            *count += 1;
        }
    }
    let means = sums
        .into_iter()
        .enumerate()
        .map(|(site, (sum, count))| {
            if count == 0 || sum <= 0.0 || !sum.is_finite() {
                return Err(PhotonError::InvalidParameter(format!(
                    "master flat site {site} has no positive valid mean"
                )));
            }
            Ok(sum / count as f64)
        })
        .collect::<Result<Vec<_>>>()?;
    for (i, sample) in plane.iter_mut().enumerate() {
        *sample = (f64::from(*sample) / means[site(i)]) as f32;
    }
    Ok(means)
}

fn read_all(path: &Path) -> Result<ImageF32> {
    let mut r = ImageReader::open(path)?;
    let geometry = r.geometry();
    let mut img = ImageF32::new_nan(geometry)?;
    for c in 0..geometry.channels {
        r.read_plane(c, img.plane_mut(c))?;
    }
    Ok(img)
}

/// Exact median of the finite values of `frame − sub − pedestal`.
fn calibrated_median(path: &Path, sub: Option<&ImageF32>, pedestal: f64) -> Result<f64> {
    let mut img = read_all(path)?;
    if pedestal != 0.0 {
        img.data
            .iter_mut()
            .for_each(|x| *x = (f64::from(*x) - pedestal) as f32);
    }
    let mut v: Vec<f32> = match sub {
        Some(s) => img
            .data
            .iter()
            .zip(&s.data)
            .map(|(x, d)| photon_cpu::calibrate_one(*x, Some(*d), None, 0.0))
            .filter(|x| x.is_finite())
            .collect(),
        None => img.data.into_iter().filter(|x| x.is_finite()).collect(),
    };
    if v.is_empty() {
        return Err(PhotonError::format(path, "flat has no valid pixels"));
    }
    let mid = v.len() / 2;
    let m = *v.select_nth_unstable_by(mid, f32::total_cmp).1;
    Ok(f64::from(m))
}

fn common<T: PartialEq + Clone>(
    frames: &[FrameInfo],
    get: impl Fn(&FrameInfo) -> Option<T>,
) -> Option<T> {
    let first = get(&frames[0])?;
    frames
        .iter()
        .all(|f| get(f).as_ref() == Some(&first))
        .then_some(first)
}

/// Builds a master of `kind` from `frames` and writes it to `out`.
#[allow(clippy::too_many_arguments)]
pub fn build_master(
    kind: MasterKind,
    frames: &[FrameInfo],
    sub: Option<&MasterRef>,
    algorithm: Algorithm,
    backend_kind: BackendKind,
    inputs: &PlanInputs,
    backend: &mut dyn BandBackend,
    ram_ledger: &Arc<Ledger>,
    vram_ledger: Option<&Arc<Ledger>>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
    out: &Path,
    overwrite: bool,
) -> Result<MasterReport> {
    if frames.is_empty() {
        return Err(PhotonError::InvalidParameter(format!(
            "no frames for the {}",
            kind.label().to_lowercase()
        )));
    }
    if matches!(kind, MasterKind::Dark | MasterKind::DarkFlat) {
        let exps: Vec<f64> = frames.iter().filter_map(|f| f.exposure_s).collect();
        if let (Some(lo), Some(hi)) = (
            exps.iter().copied().reduce(f64::min),
            exps.iter().copied().reduce(f64::max),
        ) && hi - lo > 0.02 * hi
        {
            return Err(PhotonError::Incompatible(format!(
                "darks with exposures from {lo} s to {hi} s: build one {} per exposure",
                kind.label().to_lowercase()
            )));
        }
    }
    if kind == MasterKind::Flat {
        let filters: std::collections::BTreeSet<String> = frames
            .iter()
            .filter_map(|f| f.filter.as_ref().map(|s| s.to_ascii_lowercase()))
            .collect();
        if filters.len() > 1 {
            return Err(PhotonError::Incompatible(format!(
                "flats through several filters ({}): build one master flat per filter",
                filters.into_iter().collect::<Vec<_>>().join(", ")
            )));
        }
    }
    let mut params = StackParams::new(algorithm, backend_kind);
    let mut spec = CalibrationSpec::default();
    if let Some(s) = sub {
        if kind != MasterKind::Flat {
            return Err(PhotonError::InvalidParameter(
                "only flats are calibrated before combination".into(),
            ));
        }
        match s.kind {
            MasterKind::Bias => spec.bias = Some(s.clone()),
            MasterKind::DarkFlat | MasterKind::Dark => spec.dark = Some(s.clone()),
            MasterKind::Flat => {
                return Err(PhotonError::InvalidParameter(
                    "a flat cannot calibrate a flat".into(),
                ));
            }
        }
        params.calibration = Some(spec.clone());
    }
    let mut scales = None;
    let mut pedestals: Option<Vec<f64>> = None;
    if kind == MasterKind::Flat {
        if frames
            .iter()
            .any(|f| f.geometry != frames[0].geometry || sub.is_some_and(|s| !s.matches_sensor(f)))
        {
            return Err(PhotonError::Incompatible("Flat inputs and their calibrating master must have compatible geometry and sensor settings.".into()));
        }
        let buffers = if sub.is_some() { 3 } else { 2 };
        let _scratch = ram_ledger.reserve(frames[0].geometry.bytes(4 * buffers)?)?;
        let sub_img = sub.map(|s| read_all(&s.path)).transpose()?;
        // Without a calibrating master, remove the sensor offset the camera recorded.
        pedestals = if sub.is_none() && frames.iter().all(|f| f.black_level.is_some()) {
            Some(
                frames
                    .iter()
                    .map(|f| f.black_level.unwrap_or(0.0))
                    .collect(),
            )
        } else {
            None
        };
        let mut v = Vec::with_capacity(frames.len());
        for (k, f) in frames.iter().enumerate() {
            cancel.check()?;
            let pedestal = pedestals.as_ref().map_or(0.0, |p: &Vec<f64>| p[k]);
            let m = calibrated_median(&f.path, sub_img.as_ref(), pedestal)?;
            if m <= 0.0 {
                return Err(PhotonError::format(
                    &f.path,
                    format!(
                        "calibrated flat median is {m}; the flat is under-exposed or the wrong master was subtracted"
                    ),
                ));
            }
            v.push((1.0 / m) as f32);
        }
        if let Some(p) = &pedestals {
            // (x − b)·s = x·s − b·s.
            params.offsets = Some(
                p.iter()
                    .zip(&v)
                    .map(|(b, s)| (-b * f64::from(*s)) as f32)
                    .collect(),
            );
        }
        params.scales = Some(v.clone());
        scales = Some(v);
    }
    let p = plan(frames, &params, inputs)?;
    if !p.preflight.viable() {
        return Err(PhotonError::NoViablePlan(
            p.preflight
                .blockers
                .iter()
                .map(|b| format!("{} {}", b.message, b.resolution))
                .collect::<Vec<_>>()
                .join(" "),
        ));
    }
    if let Some(v) = vram_ledger {
        v.set_budget(p.vram_ledger_budget);
        v.reset_peak();
    }
    let mut o = execute(
        &p,
        frames,
        &params,
        backend,
        ram_ledger,
        vram_ledger,
        cancel,
        progress,
    )?;
    let mut channel_means = None;
    let mut cfa_means = None;
    if kind == MasterKind::Flat {
        let g = o.image.geometry;
        if let Some(pattern) = &frames[0].bayer_pattern {
            let period = match (g.channels, pattern.len()) {
                (1, 4) => 2,
                (1, 36) => 6,
                _ => {
                    return Err(PhotonError::Incompatible(format!(
                        "cannot normalize flat for CFA pattern {pattern}"
                    )));
                }
            };
            cfa_means = Some(normalize_flat_plane(
                o.image.plane_mut(0),
                g.width as usize,
                period,
            )?);
        } else {
            let mut means = Vec::new();
            for c in 0..g.channels {
                means.extend(normalize_flat_plane(
                    o.image.plane_mut(c),
                    g.width as usize,
                    1,
                )?);
            }
            channel_means = Some(means);
        }
    }
    let mut opts = FitsWriteOptions {
        overwrite,
        ..Default::default()
    }
    .card_str("MASTERTY", kind.keyword(), "EpicPhoton master type")
    .card_str("IMAGETYP", kind.label(), "")
    .card("NCOMBINE", frames.len(), "frames combined")
    .card_str("STACKALG", algorithm.id(), "combination")
    .card_str(
        "CREATOR",
        &format!("EpicPhoton {ENGINE_VERSION}"),
        "software",
    );
    if let Some(e) = common(frames, |f| f.exposure_s.map(|e| e.to_bits())) {
        opts = opts.card("EXPTIME", f64::from_bits(e), "[s] exposure of every frame");
    }
    let temps: Vec<f64> = frames.iter().filter_map(|f| f.temperature_c).collect();
    if !temps.is_empty() {
        opts = opts.card(
            "CCD-TEMP",
            format!("{:.2}", temps.iter().sum::<f64>() / temps.len() as f64),
            "[C] mean sensor temperature",
        );
    }
    if let Some(fl) = common(frames, |f| {
        f.filter.as_ref().map(|s| s.to_ascii_lowercase())
    }) {
        opts = opts.card_str("FILTER", &fl, "");
    }
    if let Some(gain) = common(frames, |f| f.gain.map(f64::to_bits)) {
        opts = opts.card("GAIN", f64::from_bits(gain), "sensor gain");
    }
    if let Some(cfa) = common(frames, |f| f.bayer_pattern.clone()) {
        opts = opts.card_str("BAYERPAT", &cfa, "CFA pattern");
    }
    if let Some(iso) = common(frames, |f| f.iso) {
        opts = opts.card("ISOSPEED", iso, "camera ISO");
    }
    if let Some(camera) = common(frames, |f| f.camera.clone()) {
        opts = opts.card_str("INSTRUME", &camera, "camera");
    }
    if let Some(p) = &pedestals {
        let mean = p.iter().sum::<f64>() / p.len().max(1) as f64;
        opts.history.push(format!(
            "No compatible bias or dark flat: each flat was offset-corrected by its camera black level (mean {mean:.1} ADU) before normalisation."
        ));
    } else if kind == MasterKind::Flat && sub.is_none() {
        opts.history.push(
            "No bias, dark flat or camera black level: flats were combined without offset correction."
                .into(),
        );
    }
    if kind == MasterKind::Flat {
        opts = opts.card("FLATNORM", 1, "each channel or CFA site has mean 1");
    }
    if kind == MasterKind::Dark {
        opts = opts.card_str(
            "DARKTYPE",
            "RAW",
            "bias included; do not subtract bias again",
        );
    }
    if let Some(s) = sub {
        let source = if s.path.parent() == out.parent() {
            s.path.file_name().map(Path::new).unwrap_or(&s.path)
        } else {
            &s.path
        };
        opts.history.push(format!(
            "Frames calibrated by {} {} before combination",
            s.kind.label(),
            source.display()
        ));
    }
    opts.history.push(format!(
        "EpicPhoton {ENGINE_VERSION}: {} of {} frames, {} backend",
        algorithm.label(),
        frames.len(),
        o.stats.backend
    ));
    write_fits_f32(out, o.image.geometry, &o.image.data, &opts)?;
    o.stats.calibration = sub.map(|s| format!("− {}", s.kind.label()));
    Ok(MasterReport {
        master: master_ref(out)?,
        stats: o.stats,
        scales,
        channel_means,
        cfa_means,
    })
}
