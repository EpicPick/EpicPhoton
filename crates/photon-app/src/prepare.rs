//! Preparation of lights before stacking (ADR-008): calibrate → demosaic → analyse →
//! register → reproject → normalise → aligned intermediate FITS.
//!
//! Pass 1 reads every light once: calibration with the session's masters (same formula as the
//! stacker, `photon_cpu::calibrate_one`), demosaicing of CFA frames, star detection on the
//! luminance (mean of the colour planes) and frame metrics. The reference is the frame given by
//! the user, otherwise the one with the most stars per FWHM² (sharpest, most transparent).
//! Every frame is registered on it; frames that cannot be registered are excluded with their
//! reason, never stacked misaligned.
//!
//! Pass 2 reads every included light again, reprojects it on the reference grid (NaN outside
//! its coverage), normalises it and writes it as a 32-bit float FITS intermediate in `dir`.
//! Normalisation: one multiplicative scale per frame, `1 / flux_ratio` from the matched stars
//! (transparency and exposure), and one offset per channel so that the sky background, the
//! exact median over the area every frame covers, equals the reference's. Noise weighting uses
//! `1 / (σ·scale)²` with σ the luminance noise of pass 1, normalised to a maximum of 1.
//!
//! The intermediates are ordinary FITS frames stacked by the existing engine (any algorithm,
//! CUDA or CPU, out-of-core). They carry `EPREGIST = T` so a folder import ignores them.

mod analyse;
mod area;
mod gpu;
pub mod pipeline;
pub mod stream;

pub use analyse::analyze_frames;
use analyse::analyze_frames_timed;

/// Frames prepared at once in passes 1 and 2 when the RAM budget allows: reading, GPU work and
/// CPU analysis overlap ([`pipeline`]).
pub const SLOTS: usize = 6;

use photon_core::{CancelToken, FrameId, FrameInfo, ImageF32, ImageGeometry, PhotonError, Result};
use photon_io::FitsHeader;
use photon_io::fits::{FitsWriteOptions, write_fits_f32};
use photon_processing::cfa::{CfaPattern, DemosaicMethod, demosaic, output_geometry};
use photon_processing::stats::median_in_place;
use photon_registration::{
    Affine, FrameMetrics, Interpolation, MatchOptions, Registration, TransformKind, register, warp,
};
use photon_resources::Ledger;
use photon_stacking::CalibrationSpec;
use photon_stacking::Progress;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Weighting {
    #[default]
    Equal,
    /// `1 / (σ·scale)²`, normalised to a maximum of 1.
    Noise,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrepareOptions {
    /// Applied to frames that carry a CFA pattern.
    pub demosaic: DemosaicMethod,
    pub register: bool,
    pub transform: TransformKind,
    pub interpolation: Interpolation,
    /// Reference frame; `None` picks the best frame automatically.
    pub reference: Option<PathBuf>,
    pub normalize: bool,
    pub weighting: Weighting,
    /// Frames with fewer detected stars are excluded when registering.
    pub min_stars: usize,
    /// Write the aligned frames as FITS intermediates and keep them after the stack. Otherwise
    /// nothing is written: the stack prepares each band on the fly (ADR-012).
    pub keep_intermediates: bool,
}

impl Default for PrepareOptions {
    fn default() -> Self {
        PrepareOptions {
            demosaic: DemosaicMethod::Bilinear,
            register: true,
            transform: TransformKind::Similarity,
            interpolation: Interpolation::Lanczos3,
            reference: None,
            normalize: true,
            weighting: Weighting::Noise,
            min_stars: 12,
            keep_intermediates: false,
        }
    }
}

impl PrepareOptions {
    /// True when the options change anything for these frames (otherwise stack the sources).
    pub fn needed(&self, frames: &[FrameInfo]) -> bool {
        self.register
            || self.normalize
            || self.weighting != Weighting::Equal
            || frames.iter().any(|f| f.bayer_pattern.is_some())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FrameReport {
    pub path: PathBuf,
    pub metrics: Option<FrameMetrics>,
    pub registration: Option<Registration>,
    pub excluded: Option<String>,
    pub reference: bool,
    pub scale: f64,
    pub offsets: Vec<f64>,
    pub weight: f32,
    pub output: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Preparation {
    /// The aligned intermediates of the included frames, in source order.
    pub frames: Vec<FrameInfo>,
    pub weights: Vec<f32>,
    pub reports: Vec<FrameReport>,
    pub reference: PathBuf,
    pub common_area_px: u64,
    /// Largest rectangle `(x, y, width, height)` that at least half of the included frames cover,
    /// 8 px inside the coverage edge: the automatic crop of a finished image ([`area::covered_rect`]).
    pub common_rect: Option<[u64; 4]>,
    /// Folder of the aligned intermediates when they were written (`keep_intermediates`);
    /// `None` when the stack prepares each band on the fly ([`stream`], ADR-012).
    pub dir: Option<PathBuf>,
    pub options: PrepareOptions,
    pub elapsed_s: f64,
    /// Calibration, demosaicing and reprojection ran on the GPU.
    pub accelerated: bool,
    /// Pass 1 (star analysis) and, when nothing is written, pass 2 (background medians): wall
    /// time, thread-seconds per stage and frames in flight ([`pipeline`]).
    pub analyse_times: Option<pipeline::PassTimes>,
    pub background_times: Option<pipeline::PassTimes>,
    /// Set when the stack prepared each band on the fly (no intermediates, ADR-012).
    pub streamed: Option<StreamReport>,
}

/// How a streamed stack prepared its bands.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct StreamReport {
    /// Reprojection on the GPU (sibling stream); calibration and demosaicing run on the CPU.
    pub gpu_reprojection: bool,
    /// Bilinear demosaicing on the GPU too (then `calibrate_demosaic_s` is calibration only).
    pub gpu_demosaic: bool,
    /// Peak of the streamed source's RAM ledger (masters and working sets).
    pub ram_peak: u64,
    /// Thread-seconds (summed over frames prepared in parallel) reading source windows,
    /// calibrating and demosaicing, reprojecting and normalising (GPU wait included), and
    /// waiting for the GPU.
    pub read_s: f64,
    pub calibrate_demosaic_s: f64,
    pub reproject_s: f64,
    pub gpu_wait_s: f64,
    /// GPU path, serialised: host seconds uploading windows, waiting for the reprojection
    /// (launch to completion) and downloading bands; device seconds of the kernels (CUDA
    /// events); number of device calls.
    pub gpu_upload_s: f64,
    pub gpu_sync_s: f64,
    pub gpu_download_s: f64,
    pub gpu_kernel_s: f64,
    pub gpu_calls: u64,
}

/// Resource needs of a preparation, for the preflight.
#[derive(Clone, Copy, Debug)]
pub struct PrepareEstimate {
    /// Geometry of the intermediates (RGB after demosaicing).
    pub output: ImageGeometry,
    /// Least host bytes the preparation needs: masters plus one frame's working set.
    pub ram_bytes: u64,
    /// One frame's working set. Passes 1 and 2 prepare up to [`SLOTS`] frames at once when the
    /// RAM budget allows ([`pipeline`]): the peak is `ram_bytes + (slots - 1) × frame_bytes`.
    pub frame_bytes: u64,
    /// Disk taken by the intermediates of every frame.
    pub temp_disk_bytes: u64,
}

fn cfa_of(frames: &[FrameInfo]) -> Result<Option<CfaPattern>> {
    let first = frames.first().and_then(|f| f.bayer_pattern.clone());
    if frames.iter().any(|f| f.bayer_pattern != first) {
        return Err(PhotonError::Incompatible(
            "lights mix CFA patterns or mosaic and non-mosaic frames; prepare one sensor at a time"
                .into(),
        ));
    }
    first.as_deref().map(CfaPattern::parse).transpose()
}

fn fits_bytes(g: ImageGeometry) -> Result<u64> {
    Ok(g.bytes(4)?.div_ceil(2880) * 2880 + 3 * 2880)
}

pub fn estimate(
    frames: &[FrameInfo],
    cal: Option<&CalibrationSpec>,
    o: &PrepareOptions,
) -> Result<PrepareEstimate> {
    let f = frames
        .first()
        .ok_or_else(|| PhotonError::InvalidParameter("no lights to prepare".into()))?;
    let g = f.geometry;
    let cfa = cfa_of(frames)?;
    let out = match &cfa {
        Some(p) => output_geometry(g, p, o.demosaic)?,
        None => g,
    };
    let p_in = g.plane_pixels()?;
    let p_out = out.plane_pixels()?;
    let masters = cal.map_or(0, |c| {
        u64::from(c.subtract().is_some()) + u64::from(c.flat.is_some())
    });
    // Source, demosaiced, reprojected, luminance and one statistics scratch plane.
    let frame = g.bytes(4)?
        + if cfa.is_some() { out.bytes(4)? } else { 0 }
        + if o.register { out.bytes(4)? } else { 0 }
        + 8 * p_out;
    Ok(PrepareEstimate {
        output: out,
        ram_bytes: masters * 4 * p_in * u64::from(g.channels) + frame,
        frame_bytes: frame,
        temp_disk_bytes: fits_bytes(out)? * frames.len() as u64,
    })
}

struct Masters {
    sub: Option<ImageF32>,
    div: Option<ImageF32>,
    floor: f32,
    _reservation: Option<photon_resources::Reservation>,
}

fn load_masters(
    cal: Option<&CalibrationSpec>,
    g: ImageGeometry,
    ram: &Arc<Ledger>,
) -> Result<Masters> {
    let Some(c) = cal.filter(|c| !c.is_empty()) else {
        return Ok(Masters {
            sub: None,
            div: None,
            floor: 0.0,
            _reservation: None,
        });
    };
    let n = u64::from(c.subtract().is_some()) + u64::from(c.flat.is_some());
    let reservation = ram.reserve(n * g.bytes(4)?)?;
    let load = |path: &Path| -> Result<ImageF32> {
        let img = crate::services::read_image(path)?;
        if img.geometry != g {
            return Err(PhotonError::Incompatible(format!(
                "master {} is {} but the lights are {g}",
                path.display(),
                img.geometry
            )));
        }
        Ok(img)
    };
    Ok(Masters {
        sub: c.subtract().map(|m| load(&m.path)).transpose()?,
        div: c.flat.as_ref().map(|m| load(&m.path)).transpose()?,
        floor: c.floor(),
        _reservation: Some(reservation),
    })
}

/// Reads one light, calibrates it and demosaics it.
fn load(
    f: &FrameInfo,
    m: &Masters,
    cfa: Option<&CfaPattern>,
    method: DemosaicMethod,
) -> Result<ImageF32> {
    let mut img = crate::services::read_image(&f.path)?;
    if m.sub.is_some() || m.div.is_some() {
        let (sub, div) = (m.sub.as_ref(), m.div.as_ref());
        img.data.par_iter_mut().enumerate().for_each(|(i, v)| {
            *v = photon_cpu::calibrate_one(
                *v,
                sub.map(|s| s.data[i]),
                div.map(|d| d.data[i]),
                m.floor,
            );
        });
    }
    match cfa {
        Some(p) if img.geometry.channels == 1 => demosaic(&img, p, method),
        _ => Ok(img),
    }
}

/// Mean of the colour planes; NaN where any plane is missing.
fn luminance(img: &ImageF32) -> Vec<f32> {
    let c = img.geometry.channels as usize;
    if c == 1 {
        return img.data.clone();
    }
    let n = img.data.len() / c;
    (0..n)
        .into_par_iter()
        .map(|i| {
            let mut s = 0.0f32;
            for ch in 0..c {
                s += img.data[ch * n + i];
            }
            s / c as f32
        })
        .collect()
}

fn progress_of(stage: &str, done: u64, total: u64, t0: Instant) -> Progress {
    let elapsed_s = t0.elapsed().as_secs_f64();
    Progress {
        done_units: done,
        total_units: total,
        elapsed_s,
        eta_s: (done >= 2).then(|| elapsed_s / done as f64 * (total - done) as f64),
        stage: Some(stage.into()),
        ..Default::default()
    }
}

/// Pass 1 on its own: calibrated, demosaiced star metrics of every light (Analyse step).
/// The device path when a CUDA device is given and the demosaicing method has a kernel; any
/// setup failure (budget, driver) falls back to the CPU with a log line.
fn gpu_prep<'d>(
    device: Option<&'d photon_cuda::CudaDevice>,
    frames: &[FrameInfo],
    cfa: Option<&CfaPattern>,
    o: &PrepareOptions,
    masters: &Masters,
) -> Option<gpu::GpuPrep<'d>> {
    let dev = device?;
    if cfa.is_some() && o.demosaic != DemosaicMethod::Bilinear {
        return None;
    }
    gpu::GpuPrep::new(dev, frames[0].geometry, cfa, masters)
        .map_err(|e| tracing::warn!("preparation on the CPU: {e}"))
        .ok()
}

/// Runs both passes and writes the intermediates into `dir` (created if needed).
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    frames: &[FrameInfo],
    cal: Option<&CalibrationSpec>,
    o: &PrepareOptions,
    dir: &Path,
    device: Option<&photon_cuda::CudaDevice>,
    ram: &Arc<Ledger>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Preparation> {
    let t0 = Instant::now();
    let est = estimate(frames, cal, o)?;
    let n = frames.len();
    // Pass 1 (n units), then one unit per written frame (known after registration).
    let (analysed, pass1_times) =
        analyze_frames_timed(frames, cal, o, device, ram, cancel, &mut |p| {
            progress(&progress_of(
                "Analysing frames",
                p.done_units,
                2 * n as u64,
                t0,
            ));
        })?;
    let mut reports: Vec<FrameReport> = frames
        .iter()
        .zip(&analysed)
        .map(|(f, (_, m))| FrameReport {
            path: f.path.clone(),
            metrics: Some(m.clone()),
            registration: None,
            excluded: None,
            reference: false,
            scale: 1.0,
            offsets: Vec::new(),
            weight: 1.0,
            output: None,
        })
        .collect();
    let r = match &o.reference {
        Some(p) => frames.iter().position(|f| &f.path == p).ok_or_else(|| {
            PhotonError::InvalidParameter(format!(
                "reference {} is not among the lights",
                p.display()
            ))
        })?,
        None => (0..n)
            .max_by(|&a, &b| {
                score(&analysed[a].1)
                    .total_cmp(&score(&analysed[b].1))
                    .then(b.cmp(&a))
            })
            .unwrap_or(0),
    };
    reports[r].reference = true;
    let (w, h) = (est.output.width, est.output.height);
    let mut transforms = vec![Affine::IDENTITY; n];
    if o.register {
        if analysed[r].0.len() < o.min_stars {
            return Err(PhotonError::InvalidParameter(format!(
                "the reference {} has only {} stars (at least {} needed); choose another reference or lower the minimum",
                frames[r].file_name(),
                analysed[r].0.len(),
                o.min_stars
            )));
        }
        let mo = MatchOptions {
            kind: o.transform,
            ..Default::default()
        };
        let results: Vec<std::result::Result<Registration, String>> = (0..n)
            .into_par_iter()
            .map(|i| {
                if i == r {
                    return Ok(Registration {
                        transform: Affine::IDENTITY,
                        kind: o.transform,
                        matches: analysed[r].0.len(),
                        rms: 0.0,
                        flux_ratio: 1.0,
                    });
                }
                if analysed[i].0.len() < o.min_stars {
                    return Err(format!(
                        "only {} stars detected (minimum {})",
                        analysed[i].0.len(),
                        o.min_stars
                    ));
                }
                register(&analysed[r].0, &analysed[i].0, &mo)
            })
            .collect();
        for (i, res) in results.into_iter().enumerate() {
            match res {
                Ok(reg) => {
                    transforms[i] = reg.transform;
                    if o.normalize && reg.flux_ratio.is_finite() && reg.flux_ratio > 0.0 {
                        reports[i].scale = 1.0 / reg.flux_ratio;
                    }
                    reports[i].registration = Some(reg);
                }
                Err(e) => reports[i].excluded = Some(format!("registration failed: {e}")),
            }
        }
    }
    let included: Vec<usize> = (0..n).filter(|&i| reports[i].excluded.is_none()).collect();
    // Common area of the included frames.
    let mut common = area::rect(w, h);
    for &i in &included {
        match area::coverage(&transforms[i], w, h) {
            Some(q) => common = area::clip(&common, &q),
            None => common.clear(),
        }
    }
    let common_px = area::pixels(&common, w, h);
    if common_px * 100 < w * h {
        return Err(PhotonError::InvalidParameter(format!(
            "the {} registered frames share only {common_px} pixels; exclude the outliers or check the reference",
            included.len()
        )));
    }
    // Streamed (ADR-012): pass 2 only measures the backgrounds, the stack rebuilds each band.
    let write = o.keep_intermediates;
    if write {
        // Disk check before writing anything.
        std::fs::create_dir_all(dir).map_err(|e| PhotonError::io(dir, e))?;
        let need = fits_bytes(est.output)? * included.len() as u64;
        let free = crate::services::probe(dir).host.disk_free;
        if let Some(free) = free
            && need > free
        {
            return Err(PhotonError::InvalidParameter(format!(
                "the aligned intermediates need {} but {} has {} free; free space or choose another volume",
                photon_core::units::decimal(need),
                dir.display(),
                photon_core::units::decimal(free)
            )));
        }
    }
    // Pass 2, reference first so its backgrounds are known.
    let cfa = cfa_of(frames)?;
    let masters = load_masters(cal, frames[0].geometry, ram)?;
    let mut gpu = gpu_prep(device, frames, cfa.as_ref(), o, &masters);
    let accelerated = gpu.is_some();
    let order: Vec<usize> = std::iter::once(r)
        .chain(included.iter().copied().filter(|&i| i != r))
        .collect();
    let total = (n + order.len()) as u64;
    // Backgrounds on the frame's own samples of the common sky (ADR-012): the common area
    // mapped into the frame. No reprojection is needed to measure them.
    let sky_of = |i: usize| {
        if i != r && o.register {
            area::map(&common, &transforms[i])
        } else {
            common.clone()
        }
    };
    let offsets_of = |bg: &[f64], ref_bg: &[f64], scale: f64| -> Vec<f64> {
        if o.normalize {
            bg.iter()
                .zip(ref_bg)
                .map(|(b, rb)| rb - b * scale)
                .collect()
        } else {
            vec![0.0; bg.len()]
        }
    };
    let mut pass2_times = None;
    if !write {
        // Only the backgrounds are needed: frames overlap (pipeline), then the offsets.
        let (slots, slots_ram) = pipeline::reserve_slots(ram, est.frame_bytes, SLOTS)?;
        let mut finished = 0;
        let (bgs, times) = pipeline::run(
            order.len(),
            slots,
            cancel,
            |k| {
                let f = &frames[order[k]];
                if accelerated {
                    crate::services::read_image(&f.path)
                } else {
                    load(f, &masters, cfa.as_ref(), o.demosaic)
                }
            },
            |k, img| match gpu.as_mut() {
                Some(g) => {
                    g.load_image(&frames[order[k]], &img)?;
                    g.output(None, o.interpolation)
                }
                None => Ok(img),
            },
            |k, native| Ok(backgrounds(&native, &sky_of(order[k]))),
            |_| {
                finished += 1;
                progress(&progress_of(
                    "Measuring backgrounds",
                    (n + finished) as u64,
                    total,
                    t0,
                ));
            },
        )?;
        // `order` starts with the reference.
        for (k, &i) in order.iter().enumerate() {
            reports[i].offsets = offsets_of(&bgs[k], &bgs[0], reports[i].scale);
        }
        pass2_times = Some(pipeline::PassTimes {
            ram_reserved: slots_ram.bytes(),
            ..times
        });
    }
    let mut ref_bg: Vec<f64> = Vec::new();
    for (k, &i) in order.iter().enumerate().filter(|_| write) {
        cancel.check()?;
        let _work = ram.reserve(est.ram_bytes)?;
        let moved = i != r && o.register;
        // The light calibrated and demosaiced, before reprojection.
        let native = match gpu.as_mut() {
            Some(g) => {
                g.load(&frames[i])?;
                g.output(None, o.interpolation)?
            }
            None => load(&frames[i], &masters, cfa.as_ref(), o.demosaic)?,
        };
        let scale = reports[i].scale;
        let bg = backgrounds(&native, &sky_of(i));
        if i == r {
            ref_bg = bg.clone();
        }
        let offsets = offsets_of(&bg, &ref_bg, scale);
        let mut img = match (moved, gpu.as_mut()) {
            (true, Some(g)) => g.output(Some(&transforms[i]), o.interpolation)?,
            (true, None) => warp(&native, &transforms[i], w, h, o.interpolation)?,
            (false, _) => native,
        };
        if o.normalize {
            let plane = img.data.len() / offsets.len();
            img.data
                .par_chunks_mut(plane)
                .zip(&offsets)
                .for_each(|(p, off)| {
                    for v in p.iter_mut() {
                        *v = (f64::from(*v) * scale + off) as f32;
                    }
                });
        }
        let path = dir.join(format!(
            "{:05}_{}.fits",
            i,
            frames[i]
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        write_fits_f32(
            &path,
            img.geometry,
            &img.data,
            &card_set(&frames[i], &frames[r], &reports[i], scale, &offsets),
        )?;
        reports[i].output = Some(path);
        reports[i].offsets = offsets;
        progress(&progress_of(
            "Writing aligned frames",
            (n + k + 1) as u64,
            total,
            t0,
        ));
    }
    // Weights.
    for &i in &included {
        reports[i].weight = match o.weighting {
            Weighting::Equal => 1.0,
            Weighting::Noise => {
                let s =
                    reports[i].metrics.as_ref().map_or(f64::NAN, |m| m.noise) * reports[i].scale;
                if s > 0.0 && s.is_finite() {
                    (1.0 / (s * s)) as f32
                } else {
                    0.0
                }
            }
        };
    }
    let wmax = included
        .iter()
        .map(|&i| reports[i].weight)
        .fold(0.0f32, f32::max);
    if wmax > 0.0 {
        for &i in &included {
            reports[i].weight /= wmax;
        }
    }
    let mut out_frames = Vec::with_capacity(included.len());
    for (k, &i) in included.iter().enumerate() {
        out_frames.push(if write {
            let path = reports[i]
                .output
                .clone()
                .ok_or_else(|| PhotonError::InvalidParameter("missing intermediate".into()))?;
            FitsHeader::read(&path)?.frame_info(FrameId(k as u64))
        } else {
            stream::frame_info(&frames[i], est.output, FrameId(k as u64))
        });
    }
    Ok(Preparation {
        weights: included.iter().map(|&i| reports[i].weight).collect(),
        frames: out_frames,
        reports,
        reference: frames[r].path.clone(),
        common_area_px: common_px,
        common_rect: {
            // The crop: where at least half of the included frames overlap (noise at its edge
            // ≤ √2 × the fully covered noise), instead of where every frame does.
            let polys: Vec<area::Polygon> = included
                .iter()
                .filter_map(|&i| area::coverage(&transforms[i], w, h))
                .collect();
            area::covered_rect(&polys, w, h, included.len().div_ceil(2), 4, 8)
                .or_else(|| area::inner_rect(&common, w, h, 8))
        },
        dir: write.then(|| dir.to_owned()),
        options: o.clone(),
        elapsed_s: t0.elapsed().as_secs_f64(),
        accelerated,
        analyse_times: Some(pass1_times),
        background_times: pass2_times,
        streamed: None,
    })
}

/// Frame quality for the automatic reference: stars per FWHM², i.e. many sharp stars.
fn score(m: &FrameMetrics) -> f64 {
    if m.stars == 0 || m.median_fwhm.is_nan() || m.median_fwhm <= 0.0 {
        return 0.0;
    }
    m.stars as f64 / (m.median_fwhm * m.median_fwhm)
}

/// Exact median of each channel over the common area.
fn backgrounds(img: &ImageF32, common: &area::Polygon) -> Vec<f64> {
    let g = img.geometry;
    (0..g.channels)
        .into_par_iter()
        .map(|c| {
            let plane = img.plane(c);
            let mut v: Vec<f32> = (0..g.height)
                .filter_map(|y| area::row_span(common, y as f64, g.width).map(|s| (y, s)))
                .flat_map(|(y, (a, b))| {
                    plane[(y * g.width) as usize + a..=(y * g.width) as usize + b]
                        .iter()
                        .copied()
                })
                .filter(|v| v.is_finite())
                .collect();
            median_in_place(&mut v)
        })
        .collect()
}

fn card_set(
    f: &FrameInfo,
    reference: &FrameInfo,
    rep: &FrameReport,
    scale: f64,
    offsets: &[f64],
) -> FitsWriteOptions {
    let mut o = FitsWriteOptions::default()
        .card_str("IMAGETYP", "Light", "aligned intermediate of a light frame")
        .card(
            "EPREGIST",
            "T",
            "EpicPhoton aligned intermediate (not a source)",
        )
        .card_str("EPREF", &reference.file_name(), "registration reference")
        .card("NORMSCAL", scale, "multiplicative normalisation applied");
    for (c, off) in offsets.iter().enumerate() {
        o = o.card(
            &format!("NORMOFF{c}"),
            off,
            "additive normalisation applied",
        );
    }
    if let Some(e) = f.exposure_s {
        o = o.card("EXPTIME", e, "[s] exposure of the source");
    }
    for (key, v) in [
        ("FILTER", &f.filter),
        ("OBJECT", &f.object),
        ("INSTRUME", &f.camera),
        ("DATE-OBS", &f.date_obs),
    ] {
        if let Some(v) = v {
            o = o.card_str(key, v, "from the source");
        }
    }
    if let Some(iso) = f.iso {
        o = o.card("ISOSPEED", iso, "from the source");
    }
    // Reprojected on the reference's grid: its pointing (plate-solving hint, ADR-010).
    if let Some(p) = reference.pointing {
        o = o
            .card(
                "RA",
                format!("{:.6}", p.ra_deg),
                "[deg] header pointing of the reference",
            )
            .card(
                "DEC",
                format!("{:.6}", p.dec_deg),
                "[deg] header pointing of the reference",
            );
        if let Some(v) = p.focal_mm {
            o = o.card("FOCALLEN", v, "[mm] focal length of the reference");
        }
        if let Some(v) = p.pixel_um {
            o = o.card("XPIXSZ", v, "[um] pixel size of the reference");
        }
    }
    if let Some(m) = f.color_matrix {
        for (k, v) in photon_core::COLOR_MATRIX_KEYS.iter().zip(m) {
            o = o.card(k, format!("{v:.8E}"), "camera RGB to sRGB, from the source");
        }
    }
    if let Some(reg) = &rep.registration {
        let t = reg.transform;
        o.history.push(format!(
            "Registered on {}: {} stars, rms {:.3} px, ref->frame [{:.6} {:.6} {:.3}; {:.6} {:.6} {:.3}]",
            reference.file_name(), reg.matches, reg.rms, t.a, t.b, t.tx, t.c, t.d, t.ty
        ));
    }
    o.history.push(format!("Source: {}", f.path.display()));
    o
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
mod tests;
