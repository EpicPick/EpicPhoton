//! Stacks with preparation (ADR-008): the preflight of the whole chain, and its execution
//! (prepare → replan on the intermediates → stack → export → clean up).

use crate::prepare::{self, Preparation, PrepareOptions, Weighting};
use crate::services::compute_stack;
use photon_core::units::decimal;
use photon_core::{CancelToken, FrameInfo, PhotonError, Result, SampleFormat};
use photon_cuda::CudaDevice;
use photon_resources::{Blocker, Confidence, Estimate, EstimateLine, Ledger};
use photon_stacking::{ExportExtra, ExportReport, Plan, Progress, StackOutput, StackParams};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Stand-ins for the intermediates `prepare` will write, so the stack can be planned first.
fn virtual_frames(frames: &[FrameInfo], est: &prepare::PrepareEstimate) -> Vec<FrameInfo> {
    frames
        .iter()
        .map(|f| FrameInfo {
            geometry: est.output,
            sample: SampleFormat::F32,
            bayer_pattern: None,
            path: f.path.with_extension("aligned.fits"),
            bzero: 0.0,
            bscale: 1.0,
            blank: None,
            band_read_factor: 1,
            ..f.clone()
        })
        .collect()
}

/// The stack parameters applied to the intermediates: calibration is already done.
fn stack_params(params: &StackParams, prep: Option<&Preparation>) -> StackParams {
    let mut p = params.clone();
    p.calibration = None;
    p.weights = prep
        .filter(|p| p.options.weighting != Weighting::Equal)
        .map(|p| p.weights.clone());
    p
}

/// Preflight of a prepared stack: the stack plan on the future intermediates, plus the
/// preparation's RAM working set and temporary disk, with blockers when they do not fit.
pub fn plan_prepared(
    frames: &[FrameInfo],
    params: &StackParams,
    opts: &PrepareOptions,
    replan: &dyn Fn(&[FrameInfo], &StackParams) -> Result<Plan>,
) -> Result<Plan> {
    let est = prepare::estimate(frames, params.calibration.as_ref(), opts)?;
    let virt = virtual_frames(frames, &est);
    let mut plan = replan(&virt, &stack_params(params, None))?;
    let pf = &mut plan.preflight;
    if let Some(c) = params.calibration.as_ref() {
        let (w, b) = c.check(frames);
        pf.warnings.extend(w);
        pf.blockers.extend(b);
    }
    pf.ram_lines.push(EstimateLine {
        label: "Preparation (masters + one frame)".into(),
        value: Estimate::exact(est.ram_bytes),
        confidence: Confidence::Exact,
        source: format!(
            "calibrated, demosaiced and reprojected {} frame, luminance and statistics scratch; frames are prepared one at a time",
            est.output
        ),
    });
    if est.ram_bytes > pf.ram_peak.high {
        pf.ram_peak = Estimate::range(est.ram_bytes, est.ram_bytes + est.ram_bytes / 20);
    }
    if let Some(budget) = pf.budgets.ram
        && est.ram_bytes > budget
    {
        pf.blockers.push(Blocker {
            message: format!(
                "Preparing one frame needs {} of RAM but the budget allows {}.",
                decimal(est.ram_bytes),
                decimal(budget)
            ),
            resolution: "Close applications, raise the RAM budget in Settings, or use super-pixel demosaicing.".into(),
        });
    }
    let temp = if opts.keep_intermediates {
        "kept after the stack"
    } else {
        "deleted after the stack"
    };
    pf.disk_lines.retain(|l| l.label != "Temporary files");
    pf.disk_lines.push(EstimateLine {
        label: "Aligned intermediates".into(),
        value: Estimate::exact(est.temp_disk_bytes),
        confidence: Confidence::Exact,
        source: format!("{} × {} in 32-bit float, {temp}", frames.len(), est.output),
    });
    pf.disk_temp = Estimate::exact(est.temp_disk_bytes);
    if let Some(free) = pf.budgets.disk
        && est.temp_disk_bytes + pf.disk_output.high > free
    {
        pf.blockers.push(Blocker {
            message: format!(
                "The aligned intermediates ({}) and the result ({}) need more than the {} usable on the destination volume.",
                decimal(est.temp_disk_bytes),
                decimal(pf.disk_output.high),
                decimal(free)
            ),
            resolution: "Free disk space or choose a destination on another volume.".into(),
        });
    }
    let mut steps = vec!["calibrate"];
    if frames.iter().any(|f| f.bayer_pattern.is_some()) {
        steps.push(opts.demosaic.id());
    }
    if opts.register {
        steps.push("register");
    }
    if opts.normalize {
        steps.push("normalise");
    }
    pf.strategy = format!("Prepare ({}), then {}", steps.join(" → "), pf.strategy);
    pf.warnings
        .retain(|w| !w.contains("No demosaicing or registration"));
    pf.assumptions.push(
        "Frames that cannot be registered are excluded at run time and listed in the manifest."
            .into(),
    );
    Ok(plan)
}

/// Prepares, stacks and exports. The intermediates go to `<output folder>/aligned-<stamp>` and
/// are deleted afterwards (also on failure or cancellation) unless the options keep them.
#[allow(clippy::too_many_arguments)]
pub fn run_prepared_stack(
    frames: &[FrameInfo],
    params: &StackParams,
    opts: &PrepareOptions,
    ram_budget: u64,
    vram_budget: Option<u64>,
    replan: &dyn Fn(&[FrameInfo], &StackParams) -> Result<Plan>,
    device: Option<&CudaDevice>,
    output: &Path,
    overwrite: bool,
    cancel: &CancelToken,
    ram: &Arc<Ledger>,
    progress: &mut dyn FnMut(&Progress),
) -> Result<(StackOutput, ExportReport, Preparation)> {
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
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dir: PathBuf = parent.join(format!("aligned-{stamp}"));
    let result = (|| {
        ram.set_budget(ram_budget);
        ram.reset_peak();
        // The device ledger refuses everything at budget 0: give the preparation the VRAM
        // budget of the policy (the stack plan sets its own budget afterwards).
        if let Some(d) = device {
            d.ledger().set_budget(vram_budget.unwrap_or(0));
            d.ledger().reset_peak();
        }
        let prep = prepare::prepare(
            frames,
            params.calibration.as_ref(),
            opts,
            &dir,
            device,
            ram,
            cancel,
            progress,
        )?;
        let sp = stack_params(params, Some(&prep));
        let plan = replan(&prep.frames, &sp)?;
        if !plan.preflight.viable() {
            return Err(PhotonError::NoViablePlan(
                plan.preflight
                    .blockers
                    .iter()
                    .map(|b| b.message.clone())
                    .collect::<Vec<_>>()
                    .join(" "),
            ));
        }
        let mut staged = |p: &Progress| {
            let mut p = p.clone();
            p.stage = Some("Stacking".into());
            progress(&p);
        };
        let out = compute_stack(&prep.frames, &sp, &plan, device, cancel, ram, &mut staged)?;
        let weights: Vec<f32> = prep
            .reports
            .iter()
            .map(|r| if r.excluded.is_some() { 0.0 } else { r.weight })
            .collect();
        let excluded = prep.reports.iter().filter(|r| r.excluded.is_some()).count();
        let extra = ExportExtra {
            sources: Some(frames),
            source_weights: Some(weights),
            preparation: serde_json::to_value(&prep).ok(),
            history: vec![format!(
                "Prepared {} lights ({excluded} excluded): reference {}, {} demosaicing, {:?} registration, {} interpolation, normalisation {}",
                frames.len(),
                prep.reference
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                opts.demosaic.id(),
                opts.transform,
                opts.interpolation.label(),
                if opts.normalize { "on" } else { "off" }
            )],
        };
        let report = photon_stacking::export_stack_with(
            output,
            &out,
            &plan,
            &sp,
            &prep.frames,
            overwrite,
            &extra,
        )?;
        Ok((out, report, prep))
    })();
    if !opts.keep_intermediates
        && dir.exists()
        && let Err(e) = std::fs::remove_dir_all(&dir)
    {
        tracing::warn!("could not delete {}: {e}", dir.display());
    }
    result
}
