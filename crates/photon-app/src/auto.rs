//! Autonomous session processing (ADR-009): a session folder in, a finished picture out, with
//! no question asked. Built for agents and scripts: every decision, measurement, fallback and
//! warning is recorded in a JSON report.
//!
//! 1. **Discover** the acquisition groups: each sub-folder's role comes from its name
//!    (`lights`, `darks`, `bias`/`offset`, `flats`, `darkflats`…), its format from the files
//!    (one format per folder). Images at the root are lights only when no role folder exists.
//! 2. **Convert** camera RAW groups to sensor FITS in the work folder (originals untouched).
//! 3. **Masters** from the calibration groups; a master that does not match the lights is
//!    dropped with a warning instead of blocking.
//! 4. **Stack** with preparation (calibration, demosaicing, registration, normalisation, noise
//!    weights): sigma clipping from 10 lights, median from 3, mean below. If too few stars
//!    for registration, the lights are stacked unregistered (warning).
//! 5. **Develop** with the best automatic settings: crop to the area every frame covers,
//!    banding removal, quadratic background model, sky neutralisation, colour-plane alignment
//!    and star colour calibration (colour), arcsinh stretch with highlight protection, masked
//!    noise reduction. A step that cannot run on this data is turned off (warning) and the
//!    render retried.
//! 6. **Export** the linear stack (FITS + maps + manifest), a 16-bit PNG and TIFF with their
//!    sidecars, and `<name>_report.json`.

use crate::calibration::{find_masters, masters_dir};
use crate::prepare::PrepareOptions;
use crate::{FrameRow, services};
use photon_core::{CancelToken, FrameInfo, FrameKind, PhotonError, Result};
use photon_cuda::CudaDevice;
use photon_io::export::{Pixels16, write_png16, write_tiff16};
use photon_processing::background::SurfaceDegree;
use photon_processing::develop::{
    BackgroundModel, Crop, DevelopParams, DevelopReport, StretchMode,
};
use photon_resources::{BudgetPolicy, Ledger};
use photon_stacking::{Algorithm, BackendKind, Plan, Progress, RunStats, StackParams};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct AutoOptions {
    pub session: PathBuf,
    /// Output folder (created); the work folder lives inside it.
    pub output: PathBuf,
    /// Base name of the outputs (default: the session folder's name).
    pub name: Option<String>,
    pub backend: BackendKind,
    pub policy: BudgetPolicy,
    /// Keep converted RAW frames and aligned intermediates.
    pub keep_work: bool,
    pub overwrite: bool,
    /// Name of the object (M42, NGC 1976…) for images whose headers give no sky position: resolved
    /// online by CDS Sesame (only the name is sent) for the photometric colour calibration.
    pub object: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GroupReport {
    pub folder: PathBuf,
    pub role: String,
    pub format: String,
    pub files: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AutoOutputs {
    pub stack: PathBuf,
    pub png: PathBuf,
    pub tiff: PathBuf,
    pub report: PathBuf,
}

#[derive(Clone, Debug, Serialize)]
pub struct AutoReport {
    pub format: &'static str,
    pub session: PathBuf,
    pub outputs: AutoOutputs,
    pub groups: Vec<GroupReport>,
    pub masters: Vec<PathBuf>,
    pub calibration: String,
    pub lights: usize,
    pub stacked: usize,
    pub excluded: Vec<(PathBuf, String)>,
    pub reference: Option<PathBuf>,
    pub algorithm: String,
    pub stack_stats: Option<RunStats>,
    pub develop: DevelopParams,
    pub develop_report: Option<DevelopReport>,
    pub warnings: Vec<String>,
    /// Seconds per step.
    pub timings: Vec<(String, f64)>,
}

/// Role of an acquisition folder from its name; `None` when the name says nothing.
pub fn role_of(folder: &Path) -> Option<FrameKind> {
    let n: String = folder
        .file_name()?
        .to_string_lossy()
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    Some(if n.contains("darkflat") || n.contains("flatdark") {
        FrameKind::DarkFlat
    } else if n.contains("bias") || n.contains("offset") {
        FrameKind::Bias
    } else if n.contains("dark") {
        FrameKind::Dark
    } else if n.contains("flat") {
        FrameKind::Flat
    } else if n.contains("light") || n.contains("object") || n.contains("science") {
        FrameKind::Light
    } else {
        return None;
    })
}

/// The sub-folders of a session folder (sorted by name), each with the frame type its name says
/// ([`role_of`]). When none says anything and the folder itself is typed (`…\M42\lights` chosen
/// instead of `…\M42`), its parent is read instead.
pub fn session_folders(
    path: &Path,
) -> std::io::Result<Vec<(std::path::PathBuf, Option<FrameKind>)>> {
    let list = |dir: &Path| -> std::io::Result<Vec<(std::path::PathBuf, Option<FrameKind>)>> {
        let mut v: Vec<_> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .filter(|p| {
                !p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            })
            .map(|p| {
                let role = role_of(&p);
                (p, role)
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(v)
    };
    let here = list(path)?;
    if here.iter().any(|(_, r)| r.is_some()) {
        return Ok(here);
    }
    if role_of(path).is_some()
        && let Some(parent) = path.parent()
    {
        return list(parent);
    }
    // One level down: the single sub-folder that holds typed folders.
    let nested: Vec<_> = here
        .iter()
        .filter_map(|(p, _)| list(p).ok().filter(|l| l.iter().any(|(_, r)| r.is_some())))
        .collect();
    match nested.len() {
        1 => Ok(nested.into_iter().next().unwrap_or_default()),
        _ => Ok(here),
    }
}

fn is_raw(format: &str) -> bool {
    photon_io::source::RAW_EXTENSIONS
        .iter()
        .any(|e| format.eq_ignore_ascii_case(e))
}

#[cfg(feature = "camera-raw")]
fn convert_raw(
    src: &Path,
    dst: &Path,
    role: FrameKind,
    policy: BudgetPolicy,
    cancel: &CancelToken,
) -> Result<usize> {
    use crate::raw::{RawOptions, Role};
    let kind = match role {
        FrameKind::Bias => Role::Bias,
        FrameKind::Dark => Role::Dark,
        FrameKind::Flat => Role::Flat,
        FrameKind::DarkFlat => Role::DarkFlat,
        _ => Role::Light,
    };
    let options = RawOptions {
        kind,
        filter: None,
        iso: None,
        exposure_s: None,
    };
    crate::raw::import(src, dst, &options, policy, cancel, |_, _| {})
        .map(|v| v.len())
        .map_err(|e| PhotonError::InvalidParameter(format!("converting {}: {e:#}", src.display())))
}

#[cfg(not(feature = "camera-raw"))]
fn convert_raw(
    src: &Path,
    _: &Path,
    _: FrameKind,
    _: BudgetPolicy,
    _: &CancelToken,
) -> Result<usize> {
    Err(PhotonError::Unsupported {
        path: src.to_owned(),
        reason: "camera RAW needs a build with the camera-raw feature".into(),
    })
}

fn stage(progress: &mut dyn FnMut(&str, &Progress), name: &str) {
    progress(
        name,
        &Progress {
            stage: Some(name.into()),
            ..Default::default()
        },
    );
}

/// The camera colour matrix recorded in a stack's header (`CCM11`…`CCM33`), if any.
pub fn stack_color_matrix(stack: &Path) -> Option<[f64; 9]> {
    let r = photon_io::source::ImageReader::open(stack).ok()?;
    r.frame_info(photon_core::FrameId(0)).color_matrix
}

/// The stack's header pointing as a plate-solving hint (ADR-010): `RA`, `DEC` and an image scale
/// from `FOCALLEN` and `XPIXSZ` (0, searched by the solver, when either is missing); `None`
/// without a position.
pub fn stack_sky_hint(stack: &Path) -> Option<photon_processing::develop::SkyHint> {
    let r = photon_io::source::ImageReader::open(stack).ok()?;
    sky_hint(r.frame_info(photon_core::FrameId(0)).pointing?)
}

/// A pointing as a plate-solving hint; scale 0 (searched) when the optics are unknown.
pub fn sky_hint(p: photon_core::Pointing) -> Option<photon_processing::develop::SkyHint> {
    Some(photon_processing::develop::SkyHint {
        ra: p.ra_deg,
        dec: p.dec_deg,
        scale_arcsec: p.scale_arcsec().unwrap_or(0.0),
        blind: false,
    })
}

/// The best automatic develop settings for an image of `channels` with `crop`.
///
/// Colour: with the camera's matrix (`color_matrix`, from RAW sources), daylight white and
/// sRGB primaries, the physical reference (the Sun is white), kept when the field's stars agree
/// with it; otherwise (no matrix, modified camera, filter) the median star is made white.
/// The sky is rendered dark (arcsinh target 0.04, black point 2.8 σ below it).
pub fn auto_develop(
    channels: u32,
    crop: Option<[u64; 4]>,
    color_matrix: Option<[f64; 9]>,
) -> DevelopParams {
    let colour = channels == 3;
    let matrix = color_matrix.filter(|_| colour);
    DevelopParams {
        color_matrix: matrix,
        crop: crop.map(|c| Crop {
            x: c[0],
            y: c[1],
            width: c[2],
            height: c[3],
        }),
        background: BackgroundModel::SubtractGradient(SurfaceDegree::Quadratic),
        neutralize_background: colour,
        white_balance: [1.0; 3],
        scnr: 0.0,
        stretch: StretchMode::Asinh {
            target: 0.04,
            shadows_sigma: -2.8,
            // Raised when a faint extended signal needs it (IC 1805), kept for bright targets.
            adaptive: true,
        },
        saturation: 1.0,
        // With a matrix, the stars check it (and replace it when they disagree).
        color_calibration: colour,
        align_channels: colour,
        noise_reduction: 0.8,
        // Then the colour noise the chosen stretch would show at the sky is measured and removed
        // (a lifted background, e.g. IC 1805 at 0.16, shows colour mottle at 4–32 px).
        adaptive_noise: true,
        // Curves are a manual retouch; the automatic picture has none.
        curves: Default::default(),
        // Set from the stack header by the caller ([`stack_sky_hint`]).
        sky: None,
        remove_banding: true,
        detail: 1.2,
        // Damped RL, one measured Moffat PSF per channel (ADR-008 §5): no ring of its own on the
        // three test sessions; 20 iterations. Turned off with a warning when the PSF cannot be
        // measured (fewer than 10 isolated stars).
        deconvolution: 20,
        psf: Vec::new(),
        // Halves the field stars (0.5): stronger erosion turns dense clusters into streaks.
        star_reduction: 0.5,
    }
}

/// Renders with fallbacks: a step that fails on this data is turned off and the render retried.
fn develop_with_fallbacks(
    img: &photon_core::ImageF32,
    mut p: DevelopParams,
    warnings: &mut Vec<String>,
) -> Result<(
    photon_processing::develop::Rendered,
    DevelopReport,
    DevelopParams,
)> {
    for _ in 0..5 {
        match crate::develop::render(img, &p) {
            Ok((r, report)) => return Ok((r, report, p)),
            Err(e) => {
                let msg = e.to_string();
                let off = if p.deconvolution > 0 && msg.contains("deconvolution") {
                    p.deconvolution = 0;
                    "deconvolution"
                } else if p.align_channels && msg.contains("align") {
                    p.align_channels = false;
                    "colour-plane alignment"
                } else if p.color_calibration && msg.contains("colour calibration") {
                    p.color_calibration = false;
                    "star colour calibration"
                } else if p.background != BackgroundModel::None {
                    p.background = BackgroundModel::None;
                    "background model"
                } else if p.neutralize_background {
                    p.neutralize_background = false;
                    "background neutralisation"
                } else {
                    return Err(e);
                };
                warnings.push(format!("{off} turned off: {msg}"));
            }
        }
    }
    Err(PhotonError::InvalidParameter(
        "develop failed after every fallback".into(),
    ))
}

/// Runs the whole chain. `device` is used for the CUDA backend.
pub fn run_auto(
    o: &AutoOptions,
    device: Option<&CudaDevice>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&str, &Progress),
) -> Result<AutoReport> {
    let t0 = Instant::now();
    let mut timings = Vec::new();
    let mut lap = |name: &str, t: &mut Instant| {
        timings.push((name.to_string(), t.elapsed().as_secs_f64()));
        *t = Instant::now();
    };
    let mut t = Instant::now();
    // Absolute paths without Windows' verbatim `\\?\` prefix (reports stay readable).
    let session = std::path::absolute(&o.session).map_err(|e| PhotonError::io(&o.session, e))?;
    if !session.is_dir() {
        return Err(PhotonError::InvalidParameter(format!(
            "{} is not a folder",
            session.display()
        )));
    }
    std::fs::create_dir_all(&o.output).map_err(|e| PhotonError::io(&o.output, e))?;
    let output = std::path::absolute(&o.output).map_err(|e| PhotonError::io(&o.output, e))?;
    let name = o.name.clone().unwrap_or_else(|| {
        session
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "session".into())
    });
    let work = output.join(format!("{name}_work"));
    let mut warnings = Vec::new();
    let outputs = AutoOutputs {
        stack: output.join(format!("{name}_stack.fits")),
        png: output.join(format!("{name}.png")),
        tiff: output.join(format!("{name}.tif")),
        report: output.join(format!("{name}_report.json")),
    };
    if !o.overwrite
        && let Some(p) = [&outputs.stack, &outputs.png, &outputs.tiff]
            .into_iter()
            .find(|p| p.exists())
    {
        return Err(PhotonError::InvalidParameter(format!(
            "{} already exists; choose another output folder or allow overwriting",
            p.display()
        )));
    }

    // 1–2. Discover and convert.
    stage(progress, "Discovering the session");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&session)
        .map_err(|e| PhotonError::io(&session, e))?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            n != photon_io::scan::OUTPUT_DIR
                && !n.starts_with('.')
                && *p != output
                && !output.starts_with(p)
        })
        .collect();
    dirs.sort();
    let roles: Vec<(PathBuf, FrameKind)> = dirs
        .iter()
        .filter_map(|d| role_of(d).map(|r| (d.clone(), r)))
        .collect();
    let sources: Vec<(PathBuf, FrameKind)> = if roles.is_empty() {
        vec![(session.clone(), FrameKind::Light)]
    } else {
        for d in dirs.iter().filter(|d| role_of(d).is_none()) {
            warnings.push(format!(
                "{} ignored: its name does not say lights, darks, bias, flats or dark flats",
                d.display()
            ));
        }
        roles
    };
    let mut groups = Vec::new();
    let mut frames: Vec<FrameInfo> = Vec::new();
    for (k, (dir, role)) in sources.iter().enumerate() {
        cancel.check()?;
        let census = match photon_io::format_census(dir) {
            Ok(c) => c,
            Err(e) => {
                warnings.push(format!("{} skipped: {e}", dir.display()));
                continue;
            }
        };
        let main = census
            .counts
            .iter()
            .max_by_key(|(_, n)| **n)
            .map(|(f, n)| (f.clone(), *n));
        let Some((format, files)) = main else {
            warnings.push(format!("{} has no image", dir.display()));
            continue;
        };
        if census.counts.len() > 1 {
            warnings.push(format!(
                "{} mixes formats; only the {format} files are used",
                dir.display()
            ));
        }
        groups.push(GroupReport {
            folder: dir.clone(),
            role: role.label().into(),
            format: format.clone(),
            files,
        });
        let indexed_dir = if is_raw(&format) {
            stage(
                progress,
                &format!(
                    "Converting {} {format} {}",
                    files,
                    role.label().to_lowercase()
                ),
            );
            let dst = work.join(format!(
                "{k:02}_{}",
                role.label().to_lowercase().replace(' ', "")
            ));
            convert_raw(dir, &dst, *role, o.policy, cancel)?;
            dst
        } else {
            dir.clone()
        };
        let recursive = indexed_dir != session;
        let rows = services::import_folder_unchecked(&indexed_dir, recursive, |_, _| {})?;
        // Frames whose header names another role than their folder: the header wins (it is
        // written by the capture software), and the disagreement is reported.
        let mut header_roles: std::collections::BTreeMap<&'static str, usize> = Default::default();
        for row in rows {
            match row {
                FrameRow::Frame(mut f) => {
                    let fmt_ok = is_raw(&format)
                        || photon_io::source::SourceFormat::of_path(&f.path)
                            .is_some_and(|s| s.label() == format);
                    if !fmt_ok {
                        continue;
                    }
                    if f.kind == FrameKind::Unknown {
                        f.kind = *role;
                    } else if f.kind != *role {
                        *header_roles.entry(f.kind.label()).or_default() += 1;
                    }
                    frames.push(f);
                }
                FrameRow::Failed { path, reason } => {
                    warnings.push(format!("{} unreadable: {reason}", path.display()))
                }
            }
        }
        for (kind, n) in header_roles {
            warnings.push(format!(
                "{}: the folder name says {}, but {n} file headers say {kind}; the headers were followed",
                dir.display(),
                role.label(),
            ));
        }
    }
    lap("discover and convert", &mut t);
    let mut rows: Vec<FrameRow> = frames.iter().cloned().map(FrameRow::Frame).collect();
    // Across folders: calibration frames follow the CFA verdict of the lights and flats.
    warnings.extend(crate::cfa_check::strip_stale_cfa(&mut rows)?);
    let sess = crate::calibration::Session::from_rows(&rows);
    let lights: Vec<FrameInfo> = sess.lights.clone();
    if lights.is_empty() {
        return Err(PhotonError::InvalidParameter(format!(
            "no light frames found in {}; name the folder of sky frames \"lights\"",
            session.display()
        )));
    }

    // 3. Masters.
    let ram = Ledger::new("RAM", 0);
    let mut masters = Vec::new();
    if !sess.calibration_groups().is_empty() {
        stage(progress, "Building masters");
        let reports = crate::calibration::build_master_set(
            &sess,
            &masters_dir(&work),
            o.backend,
            o.policy,
            device,
            &ram,
            cancel,
            &mut |_, p| progress("Building masters", p),
        )?;
        masters = reports.into_iter().map(|r| r.master).collect();
    } else {
        warnings.push("no calibration frames: lights stacked uncalibrated".into());
    }
    if masters.is_empty() {
        masters = find_masters(&masters_dir(&work));
    }
    let mut spec = crate::calibration::pick_calibration(&lights, &masters);
    for slot in [&mut spec.bias, &mut spec.dark, &mut spec.flat] {
        if let Some(m) = slot.as_ref()
            && lights.iter().any(|l| !m.matches(l))
        {
            warnings.push(format!(
                "{} does not match the lights and is not used",
                m.path.display()
            ));
            *slot = None;
        }
    }
    let (cal_warnings, blockers) = spec.check(&lights);
    warnings.extend(cal_warnings);
    for b in blockers {
        warnings.push(format!("{} {}", b.message, b.resolution));
        spec = Default::default();
    }
    lap("masters", &mut t);

    // 4. Stack.
    let n = lights.len();
    let algorithm = if n >= 10 {
        Algorithm::SigmaClip {
            klow: 3.0,
            khigh: 3.0,
            max_iter: 10,
        }
    } else if n >= 3 {
        Algorithm::Median
    } else {
        Algorithm::Mean
    };
    let mut params = StackParams::new(algorithm, o.backend);
    params.calibration = (!spec.is_empty()).then(|| spec.clone());
    let replan = |f: &[FrameInfo], p: &StackParams, r: services::Reserved| -> Result<Plan> {
        let availability = services::probe(&output).availability();
        services::plan_stack_reserved(f, p, o.policy, availability, device, None, r)
    };
    let mut prep = PrepareOptions {
        keep_intermediates: o.keep_work,
        ..Default::default()
    };
    stage(progress, "Stacking");
    let mut attempt = |prep: &PrepareOptions| -> Result<_> {
        let plan = crate::pipeline::plan_prepared(&lights, &params, prep, &replan)?;
        if !plan.preflight.viable() {
            return Err(PhotonError::NoViablePlan(
                plan.preflight
                    .blockers
                    .iter()
                    .map(|b| format!("{} {}", b.message, b.resolution))
                    .collect::<Vec<_>>()
                    .join(" "),
            ));
        }
        crate::pipeline::run_prepared_stack(
            &lights,
            &params,
            prep,
            plan.ram_ledger_budget,
            plan.preflight.budgets.vram,
            &replan,
            device,
            &outputs.stack,
            o.overwrite,
            cancel,
            &ram,
            &mut |p| progress(p.stage.as_deref().unwrap_or("Stacking"), p),
        )
    };
    let (out, _, prepared) = match attempt(&prep) {
        Err(PhotonError::InvalidParameter(e)) if e.contains("stars") => {
            warnings.push(format!(
                "registration impossible ({e}); lights stacked as they are"
            ));
            prep.register = false;
            attempt(&prep)?
        }
        r => r?,
    };
    let excluded: Vec<(PathBuf, String)> = prepared
        .reports
        .iter()
        .filter_map(|r| r.excluded.clone().map(|e| (r.path.clone(), e)))
        .collect();
    if excluded.len() * 2 > n {
        warnings.push(format!(
            "{} of {n} lights excluded: check the session",
            excluded.len()
        ));
    }
    lap("prepare and stack", &mut t);

    // 5–6. Develop and export.
    stage(progress, "Developing");
    let image = out.image;
    let mut p = auto_develop(
        image.geometry.channels,
        prepared.common_rect,
        stack_color_matrix(&outputs.stack),
    );
    // Photometric colour calibration on Gaia stars when the headers say where the image points.
    p.sky = stack_sky_hint(&outputs.stack);
    if p.sky.is_none() && image.geometry.channels == 3 {
        // No header position: the object's name, when given, resolved by Sesame (ADR-011);
        // the scale is then searched by the solver.
        match o.object.as_deref().map(crate::sesame::resolve) {
            Some(Ok(((ra, dec), source))) => {
                warnings.push(format!(
                    "sky position of \"{}\" from the name resolver ({source}): RA {ra:.4}°, Dec {dec:+.4}°; image scale searched",
                    o.object.as_deref().unwrap_or_default()
                ));
                p.sky = Some(photon_processing::develop::SkyHint {
                    ra,
                    dec,
                    scale_arcsec: 0.0,
                    blind: false,
                });
            }
            Some(Err(e)) => warnings.push(format!(
                "photometric colour calibration not attempted: {e}"
            )),
            None => warnings.push(
                "photometric colour calibration not attempted: the headers give no sky position (RA, DEC); give the object's name with --object".into(),
            ),
        }
    }
    let (rendered, develop_report, used) = develop_with_fallbacks(&image, p, &mut warnings)?;
    if let Some(n) = develop_report
        .color_note
        .as_ref()
        .filter(|n| n.contains("not used"))
    {
        warnings.push(n.clone());
    }
    let px = Pixels16 {
        width: rendered.width,
        height: rendered.height,
        channels: rendered.channels,
        alpha: rendered.alpha,
        samples: &rendered.samples,
    };
    write_png16(&outputs.png, &px, o.overwrite)?;
    write_tiff16(&outputs.tiff, &px, o.overwrite)?;
    lap("develop and export", &mut t);
    if !o.keep_work {
        // Masters are kept (small, reusable); converted RAW frames are not.
        if let Ok(rd) = std::fs::read_dir(&work) {
            for e in rd.flatten() {
                if e.file_name() != photon_io::scan::OUTPUT_DIR {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }
    let report = AutoReport {
        format: "epicphoton.auto-report/1",
        session,
        outputs: outputs.clone(),
        groups,
        masters: masters.iter().map(|m| m.path.clone()).collect(),
        calibration: if spec.is_empty() {
            "none".into()
        } else {
            spec.describe()
        },
        lights: n,
        stacked: n - excluded.len(),
        excluded,
        reference: Some(prepared.reference.clone()),
        algorithm: algorithm.label(),
        stack_stats: Some(out.stats),
        develop: used,
        develop_report: Some(develop_report),
        warnings,
        timings: {
            let mut v = timings;
            v.push(("total".into(), t0.elapsed().as_secs_f64()));
            v
        },
    };
    let json = serde_json::to_vec_pretty(&report)
        .map_err(|e| PhotonError::InvalidParameter(e.to_string()))?;
    photon_io::atomic::write_atomic(&outputs.report, true, |w| {
        std::io::Write::write_all(w, &json)
    })?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session folder's sub-folders sorted by type; a typed folder chosen instead of its
    /// session reads its parent; unrelated folders are kept with no type.
    #[test]
    fn session_folders_are_sorted_by_their_names() {
        let d = tempfile::tempdir().unwrap();
        for n in ["lights", "darks", "flats", "biases", "orionFinal", ".cache"] {
            std::fs::create_dir(d.path().join(n)).unwrap();
        }
        std::fs::write(d.path().join("notes.txt"), "x").unwrap();
        let got: Vec<(String, Option<FrameKind>)> = session_folders(d.path())
            .unwrap()
            .into_iter()
            .map(|(p, r)| (p.file_name().unwrap().to_string_lossy().into_owned(), r))
            .collect();
        assert_eq!(
            got,
            [
                ("biases".to_string(), Some(FrameKind::Bias)),
                ("darks".into(), Some(FrameKind::Dark)),
                ("flats".into(), Some(FrameKind::Flat)),
                ("lights".into(), Some(FrameKind::Light)),
                ("orionFinal".into(), None),
            ]
        );
        assert_eq!(session_folders(&d.path().join("lights")).unwrap().len(), 5);
        // Chosen one level above the session, beside a folder of results.
        let up = tempfile::tempdir().unwrap();
        for n in ["Orion/lights", "Orion/darks", "orionFinal"] {
            std::fs::create_dir_all(up.path().join(n)).unwrap();
        }
        let roles: Vec<Option<FrameKind>> = session_folders(up.path())
            .unwrap()
            .into_iter()
            .map(|(_, r)| r)
            .collect();
        assert_eq!(roles, [Some(FrameKind::Dark), Some(FrameKind::Light)]);
    }

    #[test]
    fn folder_names_give_roles() {
        for (n, k) in [
            ("lights", FrameKind::Light),
            ("Light_M42", FrameKind::Light),
            ("darks", FrameKind::Dark),
            ("biases", FrameKind::Bias),
            ("Offsets", FrameKind::Bias),
            ("flats", FrameKind::Flat),
            ("dark_flats", FrameKind::DarkFlat),
            ("flat-darks", FrameKind::DarkFlat),
        ] {
            assert_eq!(role_of(Path::new(n)), Some(k), "{n}");
        }
        assert_eq!(role_of(Path::new("processed")), None);
    }
}
