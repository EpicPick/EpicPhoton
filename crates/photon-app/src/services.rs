//! Synchronous services shared by the CLI and the engine workers.

use crate::events::{FrameRow, PreviewImage};
use photon_core::units::binary;
use photon_core::{CancelToken, FrameInfo, ImageF32, PhotonError, Result};
use photon_cuda::CudaDevice;
use photon_io::preview::{Stretch, render_rgba};
use photon_io::scan::{ScanOutcome, scan_folder_filtered};
use photon_io::source::ImageReader;
use photon_resources::{Availability, BudgetPolicy, Confidence, Estimate, EstimateLine, Ledger};
use photon_stacking::{
    BackendKind, CpuBackend, CudaBackend, ExportReport, Plan, PlanInputs, Progress, StackOutput,
    StackParams,
};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

/// Largest preview side handed to the UI (Rune draws images up to 8192 px per axis).
pub const PREVIEW_MAX_SIDE: u64 = 4096;

/// Indexes a folder (headers only, plus one pixel read per CFA group, see
/// [`crate::cfa_check`]). Notes about corrected metadata are logged; use
/// [`import_folder_with_notes`] to show them.
pub fn import_folder(
    path: &Path,
    recursive: bool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<Vec<FrameRow>> {
    let (rows, notes) = import_folder_with_notes(path, recursive, progress)?;
    for n in notes {
        tracing::warn!("{n}");
    }
    Ok(rows)
}

/// As [`import_folder`], returning the notes (stale CFA keywords removed…) with the rows.
pub fn import_folder_with_notes(
    path: &Path,
    recursive: bool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<(Vec<FrameRow>, Vec<String>)> {
    let mut rows = import_folder_unchecked(path, recursive, progress)?;
    let notes = crate::cfa_check::strip_stale_cfa(&mut rows)?;
    Ok((rows, notes))
}

/// A session gathered from a root folder (scanned recursively when it exists: converted RAW
/// groups, masters) plus acquisition folders assigned to a frame type and indexed in place
/// (not recursively). A file whose header names no type takes its folder's; a header naming
/// another type wins and is reported. The CFA check runs once over everything.
pub fn import_session(
    root: &Path,
    slots: &[(std::path::PathBuf, photon_core::FrameKind)],
    progress: impl Fn(usize, usize) + Sync,
) -> Result<(Vec<FrameRow>, Vec<String>)> {
    let mut rows = if root.is_dir() {
        import_folder_unchecked(root, true, &progress)?
    } else {
        Vec::new()
    };
    let mut notes = Vec::new();
    for (folder, kind) in slots {
        let mut disagree = std::collections::BTreeMap::<&'static str, usize>::new();
        for mut row in import_folder_unchecked(folder, false, &progress)? {
            if let FrameRow::Frame(f) = &mut row {
                if f.kind == photon_core::FrameKind::Unknown {
                    f.kind = *kind;
                } else if f.kind != *kind {
                    *disagree.entry(f.kind.label()).or_default() += 1;
                }
            }
            rows.push(row);
        }
        for (header, n) in disagree {
            notes.push(format!(
                "{}: chosen as {}, but {n} file headers say {header}; the headers were followed",
                folder.display(),
                kind.label()
            ));
        }
    }
    notes.extend(crate::cfa_check::strip_stale_cfa(&mut rows)?);
    Ok((rows, notes))
}

/// Headers only, without the CFA check: for callers that gather several folders first and
/// then run [`crate::cfa_check::strip_stale_cfa`] once over the whole session.
pub fn import_folder_unchecked(
    path: &Path,
    recursive: bool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<Vec<FrameRow>> {
    Ok(scan_folder_filtered(path, recursive, progress, |h| {
        !recursive
            || (h.get("MASTERTY").is_none()
                && h.get("MAPTYPE").is_none()
                && h.get("EPREGIST").is_none()
                && !(h.get("STACKALG").is_some() && h.get("NCOMBINE").is_some())
                // Siril stacks (STACKCNT): a result, never an acquisition frame.
                && h.get("STACKCNT").is_none()
                && !(h.get("SYNTHETI").is_some() && h.get("IMAGETYP").is_none()))
    })?
    .into_iter()
    .map(|e| match e.outcome {
        ScanOutcome::Indexed(f) => FrameRow::Frame(f),
        ScanOutcome::Failed { path, reason } => FrameRow::Failed { path, reason },
    })
    .collect())
}

/// What a folder chosen for import holds. One import handles exactly one format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportSource {
    /// FITS, XISF or TIFF: indexed in place, recursively.
    Linear { format: String, count: usize },
    /// Camera RAW directly in the folder: converted to sensor FITS with a declared role.
    Raw { format: String, count: usize },
}

/// Classifies `path` before an import. Refuses empty folders, mixed formats and RAW files in
/// subfolders (each RAW folder carries one acquisition role), with what to do instead.
pub fn inspect_import(path: &Path) -> Result<ImportSource> {
    let census = photon_io::format_census(path)?;
    let refuse = |reason: String| PhotonError::Unsupported {
        path: path.to_owned(),
        reason,
    };
    let mut formats = census.counts.iter();
    match (formats.next(), formats.next()) {
        (None, _) => Err(refuse(
            "no FITS, XISF, TIFF or camera RAW images in this folder or its subfolders".into(),
        )),
        (Some((format, &count)), None) => {
            let raw = photon_io::source::RAW_EXTENSIONS
                .iter()
                .any(|ext| format.eq_ignore_ascii_case(ext));
            if !raw {
                return Ok(ImportSource::Linear {
                    format: format.clone(),
                    count,
                });
            }
            if census.nested_raw > 0 {
                return Err(refuse(format!(
                    "{} of the {count} {format} files are in subfolders. Choose the folder that \
                     directly contains them: one folder per frame type (lights, darks, flats…).",
                    census.nested_raw
                )));
            }
            Ok(ImportSource::Raw {
                format: format.clone(),
                count,
            })
        }
        _ => {
            let list = census
                .counts
                .iter()
                .map(|(format, count)| format!("{count} {format}"))
                .collect::<Vec<_>>()
                .join(", ");
            Err(refuse(format!(
                "this folder mixes several formats ({list}). Import one format at a time: \
                 put each format in its own folder."
            )))
        }
    }
}

pub fn read_image(path: &Path) -> Result<ImageF32> {
    let mut r = ImageReader::open(path)?;
    let geometry = r.geometry();
    let mut img = ImageF32::new_nan(geometry)?;
    for c in 0..geometry.channels {
        r.read_plane(c, img.plane_mut(c))?;
    }
    Ok(img)
}

pub fn preview_of(img: Arc<ImageF32>, title: String) -> PreviewImage {
    let st = Stretch::auto(&img, true);
    let (w, h, rgba, f) = render_rgba(&img, &st, PREVIEW_MAX_SIDE);
    PreviewImage {
        title,
        width: w,
        height: h,
        rgba: Arc::new(rgba),
        downsample: f,
        native: (img.geometry.width, img.geometry.height),
        linear: img,
        layers: Vec::new(),
        histogram: Vec::new(),
        colour_note: String::new(),
        photometric: None,
        dual_band: None,
    }
}

pub fn preview_frame(path: &Path) -> Result<PreviewImage> {
    let img = read_image(path)?;
    let title = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(preview_of(Arc::new(img), title))
}

/// Plans a stack against current availability. With a resident CUDA device, its context is
/// already excluded from free memory; the measured overhead is added as an information line.
pub fn plan_stack(
    frames: &[FrameInfo],
    params: &StackParams,
    policy: BudgetPolicy,
    availability: Availability,
    device: Option<&CudaDevice>,
    context_bytes: Option<u64>,
) -> Result<Plan> {
    plan_stack_reserved(
        frames,
        params,
        policy,
        availability,
        device,
        context_bytes,
        Reserved::default(),
    )
}

/// Bytes another part of the same job holds beside the stack's own buffers (the streamed
/// preparation, ADR-012): they come off the stack's budgets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reserved {
    pub ram: u64,
    pub vram: u64,
}

/// [`plan_stack`] with `reserved` bytes taken off the budgets.
pub fn plan_stack_reserved(
    frames: &[FrameInfo],
    params: &StackParams,
    policy: BudgetPolicy,
    availability: Availability,
    device: Option<&CudaDevice>,
    context_bytes: Option<u64>,
    reserved: Reserved,
) -> Result<Plan> {
    let attributed_vram = device.map(|d| d.ledger().snapshot().in_use).unwrap_or(0) + reserved.vram;
    let inputs = PlanInputs {
        availability,
        policy,
        context_overhead: None,
        attributed_vram,
        attributed_ram: reserved.ram,
    };
    let mut plan = photon_stacking::plan(frames, params, &inputs)?;
    if params.backend == BackendKind::Cuda {
        match (device, context_bytes) {
            (Some(_), Some(ctx)) => plan.preflight.vram_lines.push(EstimateLine {
                label: "CUDA context (resident, not part of the job peak)".into(),
                value: Estimate::exact(ctx),
                confidence: Confidence::Measured,
                source: "Global VRAM delta measured when the GPU worker started".into(),
            }),
            (None, _) => plan.preflight.blockers.push(photon_resources::Blocker {
                message: "The CUDA backend is not available on this machine.".into(),
                resolution:
                    "Switch to the CPU backend (explicit fallback) or install an NVIDIA driver."
                        .into(),
            }),
            _ => {}
        }
    }
    Ok(plan)
}

/// Executes a plan and exports the result. The device ledger is set to the plan's budget for
/// the duration of the job, so no device allocation can exceed it.
#[allow(clippy::too_many_arguments)]
pub fn run_stack(
    frames: &[FrameInfo],
    params: &StackParams,
    plan: &Plan,
    device: Option<&CudaDevice>,
    output: &Path,
    overwrite: bool,
    cancel: &CancelToken,
    ram_ledger: &Arc<Ledger>,
    progress: &mut dyn FnMut(&Progress),
) -> Result<(StackOutput, ExportReport)> {
    // Validate the destination before any computation.
    if !overwrite && output.exists() {
        return Err(PhotonError::InvalidParameter(format!(
            "{} already exists",
            output.display()
        )));
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err(PhotonError::InvalidParameter(format!(
            "destination folder {} does not exist",
            parent.display()
        )));
    }
    let out = compute_stack(frames, params, plan, device, cancel, ram_ledger, progress)?;
    let report = photon_stacking::export_stack(output, &out, plan, params, frames, overwrite)?;
    Ok((out, report))
}

/// Executes a stack without exporting it (also used by the benchmark).
pub fn compute_stack(
    frames: &[FrameInfo],
    params: &StackParams,
    plan: &Plan,
    device: Option<&CudaDevice>,
    cancel: &CancelToken,
    ram_ledger: &Arc<Ledger>,
    progress: &mut dyn FnMut(&Progress),
) -> Result<StackOutput> {
    compute_stack_with(
        frames, params, plan, device, None, cancel, ram_ledger, progress,
    )
}

/// [`compute_stack`] with the samples produced by `source` (streamed preparation). The device
/// ledger's budget is the plan's plus what is already reserved on it (the source's buffers).
#[allow(clippy::too_many_arguments)]
pub fn compute_stack_with(
    frames: &[FrameInfo],
    params: &StackParams,
    plan: &Plan,
    device: Option<&CudaDevice>,
    source: Option<&dyn photon_stacking::BandSource>,
    cancel: &CancelToken,
    ram_ledger: &Arc<Ledger>,
    progress: &mut dyn FnMut(&Progress),
) -> Result<StackOutput> {
    ram_ledger.set_budget(plan.ram_ledger_budget);
    ram_ledger.reset_peak();
    match params.backend {
        BackendKind::Cuda => {
            let dev = device.ok_or_else(|| {
                PhotonError::BackendUnavailable(
                    "CUDA device not available; choose the CPU backend explicitly".into(),
                )
            })?;
            let held = if source.is_some() {
                dev.ledger().snapshot().in_use
            } else {
                0
            };
            dev.ledger().set_budget(plan.vram_ledger_budget + held);
            dev.ledger().reset_peak();
            let mut be = CudaBackend::new(dev);
            photon_stacking::execute_with_source(
                plan,
                frames,
                params,
                &mut be,
                source,
                ram_ledger,
                Some(dev.ledger()),
                cancel,
                progress,
            )
        }
        BackendKind::Cpu => {
            let mut be = CpuBackend::default();
            photon_stacking::execute_with_source(
                plan, frames, params, &mut be, source, ram_ledger, None, cancel, progress,
            )
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// Environment checks for `epicphoton doctor` and the Welcome screen.
pub fn doctor(scratch: &Path) -> Vec<DoctorCheck> {
    let mut v = Vec::new();
    let mut push = |name: &str, ok: bool, detail: String| {
        v.push(DoctorCheck {
            name: name.into(),
            ok,
            detail,
        })
    };
    push(
        "NVIDIA driver library",
        photon_cuda::driver_present(),
        if photon_cuda::driver_present() {
            "found".into()
        } else {
            "nvcuda.dll / libcuda.so not found".into()
        },
    );
    match CudaDevice::open(0, 0) {
        Ok(d) => {
            let i = d.info();
            push(
                "CUDA device 0",
                true,
                format!(
                    "{} · compute {}.{} · {} SMs · {} · kernels JIT-loaded from {} PTX",
                    i.name,
                    i.compute_capability.0,
                    i.compute_capability.1,
                    i.multiprocessors,
                    binary(i.total_mem),
                    i.ptx_source
                ),
            );
        }
        Err(e) => push("CUDA device 0", false, e.to_string()),
    }
    let snap = photon_telemetry::Probe::new(0, scratch).sample();
    match (&snap.gpu, &snap.gpu_unavailable) {
        (Some(g), _) => push(
            "NVML telemetry",
            true,
            format!(
                "driver {} · VRAM {} free of {} · per-process VRAM {}",
                g.driver_version.clone().unwrap_or_else(|| "—".into()),
                binary(g.vram_free),
                binary(g.vram_total),
                if g.process_vram.is_some() {
                    "reported"
                } else {
                    "not reported by this driver mode (WDDM)"
                }
            ),
        ),
        (None, Some(e)) => push("NVML telemetry", false, e.clone()),
        _ => {}
    }
    push(
        "System memory",
        snap.host.ram_total.is_some(),
        format!(
            "{} available of {}",
            photon_core::units::opt_binary(snap.host.ram_available),
            photon_core::units::opt_binary(snap.host.ram_total)
        ),
    );
    push(
        "Scratch volume",
        snap.host.disk_free.is_some(),
        format!(
            "{} · {} free",
            scratch.display(),
            snap.host
                .disk_free
                .map(photon_core::units::decimal)
                .unwrap_or_else(|| "—".into())
        ),
    );
    v
}

pub use photon_cuda::PTX_SOURCE;
pub type Device = CudaDevice;

/// Opens CUDA device 0, or `None` (with the reason logged) when unavailable.
pub fn open_device() -> Option<CudaDevice> {
    CudaDevice::open(0, 0)
        .map_err(|e| tracing::info!("CUDA unavailable: {e}"))
        .ok()
}

/// One telemetry sample, watching free space on the volume of `disk_path`.
pub fn probe(disk_path: &Path) -> photon_telemetry::Snapshot {
    photon_telemetry::Probe::new(0, disk_path).sample()
}
