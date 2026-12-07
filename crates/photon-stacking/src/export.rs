use crate::exec::StackOutput;
use crate::plan::{Algorithm, Plan, StackParams};
use photon_core::{ENGINE_VERSION, FrameInfo, PhotonError, Result};
use photon_io::fits::{FitsWriteOptions, write_fits_f32, write_fits_u32};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, Serialize)]
pub struct ExportReport {
    pub image: PathBuf,
    pub maps: Vec<PathBuf>,
    pub manifest: PathBuf,
    pub bytes_written: u64,
    /// Camera colour matrix written in the header (common to all sources), if any.
    pub color_matrix: Option<[f64; 9]>,
    /// Median header pointing of the sources and their common optics (plate-solving hint).
    pub pointing: Option<photon_core::Pointing>,
    /// `FILTER` and camera (`INSTRUME`) every source shares, if any (dual-band detection, ADR-013).
    pub filter: Option<String>,
    pub camera: Option<String>,
}

#[derive(Serialize)]
struct SourceRef<'a> {
    path: &'a Path,
    bytes: u64,
    modified_unix_s: Option<u64>,
    weight: f32,
}

#[derive(Serialize)]
struct Manifest<'a> {
    format: &'static str,
    engine: &'static str,
    engine_version: &'static str,
    created_unix_s: u64,
    algorithm: &'a Algorithm,
    backend: &'a str,
    plan: PlanSummary<'a>,
    stats: &'a crate::exec::RunStats,
    outputs: &'a ExportReportPaths<'a>,
    sources: Vec<SourceRef<'a>>,
    /// Calibration, demosaicing, registration and normalisation of the sources, when the stack
    /// combined prepared intermediates instead of the sources themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    preparation: Option<&'a serde_json::Value>,
}

/// Provenance for a stack of prepared (aligned) intermediates.
#[derive(Default)]
pub struct ExportExtra<'a> {
    /// The original lights, listed as sources instead of the intermediates.
    pub sources: Option<&'a [FrameInfo]>,
    /// Weights of `sources` (excluded frames weigh 0).
    pub source_weights: Option<Vec<f32>>,
    pub preparation: Option<serde_json::Value>,
    /// One `HISTORY` line per preparation step.
    pub history: Vec<String>,
}

#[derive(Serialize)]
struct PlanSummary<'a> {
    geometry: String,
    frames: usize,
    band_rows: u64,
    band_cols: u64,
    chunk_frames: usize,
    bands: usize,
    strategy: &'a str,
    estimated_vram_peak: (u64, u64),
    estimated_ram_peak: (u64, u64),
}

#[derive(Serialize)]
struct ExportReportPaths<'a> {
    image: &'a Path,
    maps: &'a [PathBuf],
}

fn sibling(base: &Path, suffix: &str) -> PathBuf {
    let stem = base
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "stack".into());
    base.with_file_name(format!("{stem}{suffix}"))
}

/// Writes the linear stack (`BITPIX = -32`), its maps and a JSON provenance manifest, each
/// atomically. The manifest lists every source with size and modification time, the
/// algorithm, plan, backend and measured run statistics.
pub fn export_stack(
    dest: &Path,
    out: &StackOutput,
    plan: &Plan,
    params: &StackParams,
    frames: &[FrameInfo],
    overwrite: bool,
) -> Result<ExportReport> {
    export_stack_with(
        dest,
        out,
        plan,
        params,
        frames,
        overwrite,
        &ExportExtra::default(),
    )
}

/// As [`export_stack`], with the provenance of prepared intermediates.
#[allow(clippy::too_many_arguments)]
pub fn export_stack_with(
    dest: &Path,
    out: &StackOutput,
    plan: &Plan,
    params: &StackParams,
    frames: &[FrameInfo],
    overwrite: bool,
    extra: &ExportExtra<'_>,
) -> Result<ExportReport> {
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut opts = FitsWriteOptions {
        overwrite,
        ..Default::default()
    }
    .card("NCOMBINE", frames.len(), "number of frames combined")
    .card_str("STACKALG", plan.algorithm.id(), "stacking algorithm")
    .card_str("BACKEND", &out.stats.backend, "compute backend")
    .card_str(
        "CREATOR",
        &format!("EpicPhoton {ENGINE_VERSION}"),
        "software",
    )
    .card_str("BUNIT", "ADU", "physical unit of the sources");
    if let Algorithm::SigmaClip {
        klow,
        khigh,
        max_iter,
    } = plan.algorithm
    {
        opts = opts
            .card("SIGLOW", klow, "low rejection kappa")
            .card("SIGHIGH", khigh, "high rejection kappa")
            .card("SIGITER", max_iter, "max iterations");
    }
    // Inherit acquisition keywords when every frame agrees; never invent them.
    let common = |get: fn(&FrameInfo) -> Option<String>| {
        let first = get(&frames[0])?;
        frames
            .iter()
            .all(|f| get(f).as_deref() == Some(first.as_str()))
            .then_some(first)
    };
    if let Some(o) = common(|f| f.object.clone()) {
        opts = opts.card_str("OBJECT", &o, "common to all sources");
    }
    if let Some(fl) = common(|f| f.filter.clone()) {
        opts = opts.card_str("FILTER", &fl, "common to all sources");
    }
    if let Some(cam) = common(|f| f.camera.clone()) {
        opts = opts.card_str("INSTRUME", &cam, "camera common to all sources");
    }
    if let Some(cfa) = common(|f| f.bayer_pattern.clone()) {
        opts = opts.card_str("BAYERPAT", &cfa, "mosaic; no demosaicing performed");
    }
    // The camera colour matrix, when every source carries the same one (one camera model).
    if let Some(m) = frames[0].color_matrix
        && frames.iter().all(|f| f.color_matrix == Some(m))
    {
        for (k, v) in photon_core::COLOR_MATRIX_KEYS.iter().zip(m) {
            opts = opts.card(
                k,
                format!("{v:.8E}"),
                "camera RGB to sRGB, common to all sources",
            );
        }
    }
    if let Some(e) = common(|f| f.exposure_s.map(|e| e.to_string())) {
        opts = opts.card(
            "EXPTIME",
            e,
            "[s] per-frame exposure, common to all sources",
        );
    }
    // Pointing hint for plate solving (ADR-010).
    let pointing = stack_pointing(frames);
    if let Some(p) = pointing {
        opts = opts
            .card(
                "RA",
                format!("{:.6}", p.ra_deg),
                "[deg] median header pointing of the sources",
            )
            .card(
                "DEC",
                format!("{:.6}", p.dec_deg),
                "[deg] median header pointing of the sources",
            );
        if let Some(v) = p.focal_mm {
            opts = opts.card("FOCALLEN", v, "[mm] focal length, common to all sources");
        }
        if let Some(v) = p.pixel_um {
            opts = opts.card("XPIXSZ", v, "[um] pixel size, common to all sources");
        }
    }
    opts.history.push(format!(
        "EpicPhoton {ENGINE_VERSION}: {} of {} frames, {} backend",
        plan.algorithm.label(),
        frames.len(),
        out.stats.backend
    ));
    opts.history.extend(extra.history.iter().cloned());
    opts.history.push(
        "Linear data; display stretch not applied. Provenance in the .manifest.json sidecar."
            .into(),
    );

    let g = plan.geometry;
    write_fits_f32(dest, g, &out.image.data, &opts)?;
    let mut maps = Vec::new();
    let map_opts = |what: &str| {
        FitsWriteOptions {
            overwrite,
            ..Default::default()
        }
        .card_str("MAPTYPE", what, "per-pixel count map")
    };
    let p = sibling(dest, "_coverage.fits");
    write_fits_u32(&p, g, &out.kept, &map_opts("samples averaged"))?;
    maps.push(p);
    if let (Some(lo), Some(hi)) = (&out.rej_low, &out.rej_high) {
        let p = sibling(dest, "_rejected_low.fits");
        write_fits_u32(&p, g, lo, &map_opts("rejected low"))?;
        maps.push(p);
        let p = sibling(dest, "_rejected_high.fits");
        write_fits_u32(&p, g, hi, &map_opts("rejected high"))?;
        maps.push(p);
    }
    let listed = extra.sources.unwrap_or(frames);
    let weights = match (&extra.source_weights, extra.sources) {
        (Some(w), Some(_)) => w.clone(),
        _ => params
            .weights
            .clone()
            .unwrap_or_else(|| vec![1.0; frames.len()]),
    };
    let sources = listed
        .iter()
        .zip(&weights)
        .map(|(f, w)| SourceRef {
            path: &f.path,
            bytes: f.file_bytes,
            modified_unix_s: std::fs::metadata(&f.path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs()),
            weight: *w,
        })
        .collect();
    let paths = ExportReportPaths {
        image: dest,
        maps: &maps,
    };
    let manifest = Manifest {
        format: "epicphoton.stack-manifest/1",
        engine: "EpicPhoton",
        engine_version: ENGINE_VERSION,
        created_unix_s: now,
        algorithm: &plan.algorithm,
        backend: &out.stats.backend,
        plan: PlanSummary {
            geometry: g.to_string(),
            frames: plan.frames,
            band_rows: plan.band_rows,
            band_cols: plan.band_cols,
            chunk_frames: plan.chunk_frames,
            bands: plan.bands.len(),
            strategy: &plan.preflight.strategy,
            estimated_vram_peak: (plan.preflight.vram_peak.low, plan.preflight.vram_peak.high),
            estimated_ram_peak: (plan.preflight.ram_peak.low, plan.preflight.ram_peak.high),
        },
        stats: &out.stats,
        outputs: &paths,
        sources,
        preparation: extra.preparation.as_ref(),
    };
    let mpath = sibling(dest, ".manifest.json");
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| PhotonError::InvalidParameter(e.to_string()))?;
    photon_io::atomic::write_atomic(&mpath, overwrite, |w| std::io::Write::write_all(w, &json))?;
    let bytes_written = std::iter::once(dest)
        .chain(maps.iter().map(PathBuf::as_path))
        .chain(std::iter::once(mpath.as_path()))
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    Ok(ExportReport {
        image: dest.to_path_buf(),
        maps,
        manifest: mpath,
        bytes_written,
        color_matrix: frames[0]
            .color_matrix
            .filter(|m| frames.iter().all(|f| f.color_matrix == Some(*m))),
        pointing,
        filter: shared(frames, |f| f.filter.clone()),
        camera: shared(frames, |f| f.camera.clone()),
    })
}

/// The value every frame gives for `get`, if they all give the same one.
fn shared(frames: &[FrameInfo], get: fn(&FrameInfo) -> Option<String>) -> Option<String> {
    let first = get(frames.first()?)?;
    frames
        .iter()
        .all(|f| get(f).as_deref() == Some(first.as_str()))
        .then_some(first)
}

/// The median header pointing of the sources (dithering and drift move it a little), with
/// focal length and pixel size when every source agrees; `None` unless most sources have one.
pub fn stack_pointing(frames: &[FrameInfo]) -> Option<photon_core::Pointing> {
    let pts: Vec<photon_core::Pointing> = frames.iter().filter_map(|f| f.pointing).collect();
    if pts.len() * 2 <= frames.len() || pts.is_empty() {
        return None;
    }
    let med = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    // RA near 0/360°: the median of the offsets from the first source.
    let ra0 = pts[0].ra_deg;
    let ra = (ra0
        + med(pts
            .iter()
            .map(|p| (p.ra_deg - ra0 + 540.0) % 360.0 - 180.0)
            .collect()))
    .rem_euclid(360.0);
    let common = |get: fn(&photon_core::Pointing) -> Option<f64>| {
        let first = get(&pts[0])?;
        pts.iter().all(|p| get(p) == Some(first)).then_some(first)
    };
    Some(photon_core::Pointing {
        ra_deg: ra,
        dec_deg: med(pts.iter().map(|p| p.dec_deg).collect()),
        focal_mm: common(|p| p.focal_mm),
        pixel_um: common(|p| p.pixel_um),
    })
}
