//! Stacks with preparation (ADR-008, ADR-012): the preflight of the whole chain, and its
//! execution (prepare → replan → stack → export). By default nothing is written between the
//! steps: the stack prepares each band on the fly from the lights ([`StreamSource`]). With
//! `keep_intermediates` the aligned frames are written as FITS, stacked and kept.

use crate::prepare::stream::{self, StreamSource};
use crate::prepare::{self, Preparation, PrepareOptions, Weighting};
use crate::services::{Reserved, compute_stack_with};
use photon_core::units::decimal;
use photon_core::{CancelToken, FrameInfo, PhotonError, Result};
use photon_cuda::CudaDevice;
use photon_resources::{Blocker, Confidence, Estimate, EstimateLine, Ledger};
use photon_stacking::{
    BackendKind, ExportExtra, ExportReport, Plan, Progress, StackOutput, StackParams, TransferMode,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Plans a stack of `frames` with `params`, `Reserved` bytes taken off the budgets (the
/// application's `services::plan_stack_reserved` with its policy, availability and device).
pub type Replan<'a> = dyn Fn(&[FrameInfo], &StackParams, Reserved) -> Result<Plan> + 'a;

/// Stand-ins for the prepared frames, so the stack can be planned first: the intermediates
/// `prepare` will write, or the lights as the streamed stack will see them.
fn virtual_frames(
    frames: &[FrameInfo],
    est: &prepare::PrepareEstimate,
    streamed: bool,
) -> Vec<FrameInfo> {
    frames
        .iter()
        .map(|f| {
            let mut v = stream::frame_info(f, est.output, f.id);
            if !streamed {
                v.path = f.path.with_extension("aligned.fits");
            }
            v
        })
        .collect()
}

/// The stack parameters applied to the prepared frames: calibration is already done, and a
/// streamed stack receives decoded samples from its source.
fn stack_params(params: &StackParams, prep: Option<&Preparation>, streamed: bool) -> StackParams {
    let mut p = params.clone();
    p.calibration = None;
    p.weights = prep
        .filter(|p| p.options.weighting != Weighting::Equal)
        .map(|p| p.weights.clone());
    if streamed {
        p.transfer = TransferMode::HostDecode;
    }
    p
}

/// Preflight of a prepared stack: the stack plan on the future prepared frames, plus the
/// preparation's RAM working set, the streamed source's memory or the intermediates' disk,
/// with blockers when they do not fit.
pub fn plan_prepared(
    frames: &[FrameInfo],
    params: &StackParams,
    opts: &PrepareOptions,
    replan: &Replan,
) -> Result<Plan> {
    let est = prepare::estimate(frames, params.calibration.as_ref(), opts)?;
    let streamed = !opts.keep_intermediates;
    let virt = virtual_frames(frames, &est, streamed);
    let reserved = if streamed {
        Reserved {
            ram: stream::ram_bytes(frames, params.calibration.as_ref(), opts)?,
            vram: if params.backend == BackendKind::Cuda {
                stream::vram_bytes(est.output)?
            } else {
                0
            },
        }
    } else {
        Reserved::default()
    };
    let mut plan = replan(&virt, &stack_params(params, None, streamed), reserved)?;
    let pf = &mut plan.preflight;
    if streamed {
        pf.ram_lines.push(EstimateLine {
            label: "Streamed preparation (masters + working sets)".into(),
            value: Estimate::exact(reserved.ram),
            confidence: Confidence::Exact,
            source: format!(
                "masters and up to {} whole-frame source and demosaiced windows; bands of several frames are prepared in parallel within this budget",
                stream::WORST_FRAMES
            ),
        });
        pf.ram_peak = Estimate::range(
            pf.ram_peak.low + reserved.ram,
            pf.ram_peak.high + reserved.ram,
        );
        if reserved.vram > 0 {
            pf.vram_lines.push(EstimateLine {
                label: "Streamed demosaicing and reprojection (GPU streams)".into(),
                value: Estimate::exact(reserved.vram),
                confidence: Confidence::Exact,
                source: format!(
                    "{} streams, each a mosaic window, a demosaiced window and a band of at most one {} plane in 32-bit float",
                    stream::GPU_STREAMS,
                    est.output
                ),
            });
            pf.vram_peak = Estimate::range(
                pf.vram_peak.low + reserved.vram,
                pf.vram_peak.high + reserved.vram,
            );
        }
    }
    if let Some(c) = params.calibration.as_ref() {
        let (w, b) = c.check(frames);
        pf.warnings.extend(w);
        pf.blockers.extend(b);
    }
    // Passes 1 and 2 overlap up to SLOTS frames when the budget allows, one at least.
    let prep_high =
        est.ram_bytes + (crate::prepare::SLOTS as u64 - 1).saturating_mul(est.frame_bytes);
    pf.ram_lines.push(EstimateLine {
        label: "Preparation (masters + frames in flight)".into(),
        value: Estimate::range(est.ram_bytes, prep_high),
        confidence: Confidence::Exact,
        source: format!(
            "calibrated, demosaiced and reprojected {} frame, luminance and statistics scratch, for 1 to {} frames read, prepared and analysed at once (as many as the RAM budget allows)",
            est.output,
            crate::prepare::SLOTS
        ),
    });
    if prep_high > pf.ram_peak.high {
        pf.ram_peak = Estimate::range(est.ram_bytes.max(pf.ram_peak.low), prep_high);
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
    pf.disk_lines.retain(|l| l.label != "Temporary files");
    let temp = if streamed { 0 } else { est.temp_disk_bytes };
    pf.disk_lines.push(EstimateLine {
        label: "Aligned intermediates".into(),
        value: Estimate::exact(temp),
        confidence: Confidence::Exact,
        source: if streamed {
            "none: each band is prepared on the fly from the lights".into()
        } else {
            format!(
                "{} × {} in 32-bit float, kept after the stack",
                frames.len(),
                est.output
            )
        },
    });
    pf.disk_temp = Estimate::exact(temp);
    if !streamed
        && let Some(free) = pf.budgets.disk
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
    // The stack's strategy continues the sentence: lower-case its first letter.
    let rest = {
        let mut c = pf.strategy.chars();
        c.next()
            .map(|f| f.to_lowercase().chain(c).collect::<String>())
            .unwrap_or_default()
    };
    pf.strategy = if streamed {
        format!(
            "Measure registration and backgrounds, then {rest} with each band prepared on the fly ({})",
            steps.join(" → ")
        )
    } else {
        format!("Prepare ({}), then {rest}", steps.join(" → "))
    };
    pf.warnings
        .retain(|w| !w.contains("No demosaicing or registration"));
    pf.assumptions.push(
        "Frames that cannot be registered are excluded at run time and listed in the manifest."
            .into(),
    );
    Ok(plan)
}

/// Prepares, stacks and exports. By default the stack prepares each band on the fly and nothing
/// is written besides the result. With `keep_intermediates` the aligned frames go to
/// `<output folder>/aligned-<stamp>` and stay there.
#[allow(clippy::too_many_arguments)]
pub fn run_prepared_stack(
    frames: &[FrameInfo],
    params: &StackParams,
    opts: &PrepareOptions,
    ram_budget: u64,
    vram_budget: Option<u64>,
    replan: &Replan,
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
        let mut prep = prepare::prepare(
            frames,
            params.calibration.as_ref(),
            opts,
            &dir,
            device,
            ram,
            cancel,
            progress,
        )?;
        let streamed = !opts.keep_intermediates;
        let sp = stack_params(params, Some(&prep), streamed);
        // The source's device buffers are on the device ledger already: only its RAM is
        // reserved for the plan.
        let source = streamed
            .then(|| {
                StreamSource::new(
                    &prep,
                    frames,
                    params.calibration.as_ref(),
                    device.filter(|_| params.backend == BackendKind::Cuda),
                )
            })
            .transpose()?;
        let reserved = Reserved {
            ram: if streamed {
                stream::ram_bytes(frames, params.calibration.as_ref(), opts)?
            } else {
                0
            },
            vram: 0,
        };
        let plan = replan(&prep.frames, &sp, reserved)?;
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
        let out = compute_stack_with(
            &prep.frames,
            &sp,
            &plan,
            device,
            source
                .as_ref()
                .map(|s| s as &dyn photon_stacking::BandSource),
            cancel,
            ram,
            &mut staged,
        )?;
        prep.streamed = source.as_ref().map(|s| s.report());
        drop(source);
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
                "Prepared {} lights ({excluded} excluded{}): reference {}, {} demosaicing, {:?} registration, {} interpolation, normalisation {}",
                frames.len(),
                if streamed {
                    ", each band prepared on the fly"
                } else {
                    ", aligned intermediates kept"
                },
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
