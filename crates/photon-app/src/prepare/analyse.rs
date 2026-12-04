//! Pass 1: calibrated, demosaiced star metrics of every light (Analyse step, and the first pass
//! of [`super::prepare`]).

use super::{
    PrepareOptions, SLOTS, cfa_of, estimate, gpu_prep, load, load_masters, luminance, pipeline,
    progress_of,
};
use photon_core::{CancelToken, FrameInfo, ImageF32, ImageGeometry, Result};
use photon_registration::{DetectOptions, FrameMetrics, MatchOptions, Star, analyze};
use photon_resources::Ledger;
use photon_stacking::{CalibrationSpec, Progress};
use std::sync::Arc;
use std::time::Instant;

/// Pass 1 on its own: calibrated, demosaiced star metrics of every light (Analyse step). With
/// a CUDA device, calibration, demosaicing and luminance run on the GPU.
pub fn analyze_frames(
    frames: &[FrameInfo],
    cal: Option<&CalibrationSpec>,
    o: &PrepareOptions,
    device: Option<&photon_cuda::CudaDevice>,
    ram: &Arc<Ledger>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Vec<(Vec<Star>, FrameMetrics)>> {
    analyze_frames_timed(frames, cal, o, device, ram, cancel, progress).map(|(out, _)| out)
}

pub(super) type Analysed = Vec<(Vec<Star>, FrameMetrics)>;

/// [`analyze_frames`] with the time spent in each stage. Up to [`SLOTS`] frames overlap
/// ([`pipeline`]): files are read (and, without a GPU, calibrated and demosaiced) on reader
/// threads, the GPU loads one frame at a time, stars are detected on worker threads.
pub(super) fn analyze_frames_timed(
    frames: &[FrameInfo],
    cal: Option<&CalibrationSpec>,
    o: &PrepareOptions,
    device: Option<&photon_cuda::CudaDevice>,
    ram: &Arc<Ledger>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<(Analysed, pipeline::PassTimes)> {
    let est = estimate(frames, cal, o)?;
    let cfa = cfa_of(frames)?;
    let masters = load_masters(cal, frames[0].geometry, ram)?;
    let mut gpu = gpu_prep(device, frames, cfa.as_ref(), o, &masters);
    let on_gpu = gpu.is_some();
    let (slots, slots_ram) = pipeline::reserve_slots(ram, est.frame_bytes, SLOTS)?;
    let t0 = Instant::now();
    let total = frames.len() as u64;
    let (w, h) = (est.output.width as usize, est.output.height as usize);
    let mut finished = 0;
    pipeline::run(
        frames.len(),
        slots,
        cancel,
        // The file, or without a GPU its calibrated, demosaiced luminance (one plane).
        |i| -> Result<ImageF32> {
            if on_gpu {
                return crate::services::read_image(&frames[i].path);
            }
            let img = load(&frames[i], &masters, cfa.as_ref(), o.demosaic)?;
            Ok(ImageF32 {
                geometry: ImageGeometry::new(img.geometry.width, img.geometry.height, 1)?,
                data: luminance(&img),
            })
        },
        |i, img| -> Result<Vec<f32>> {
            match gpu.as_mut() {
                Some(g) => {
                    g.load_image(&frames[i], &img)?;
                    g.luminance()
                }
                None => Ok(img.data),
            }
        },
        |_, lum| {
            let (mut stars, metrics) = analyze(&lum, w, h, &DetectOptions::default());
            stars.truncate(MatchOptions::default().refine_stars);
            Ok((stars, metrics))
        },
        |_| {
            finished += 1;
            progress(&progress_of("Analysing frames", finished, total, t0));
        },
    )
    .map(|(out, times)| {
        let ram_reserved = slots_ram.bytes();
        (
            out,
            pipeline::PassTimes {
                ram_reserved,
                ..times
            },
        )
    })
}
