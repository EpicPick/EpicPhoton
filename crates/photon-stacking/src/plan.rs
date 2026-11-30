use crate::calibrate::CalibrationSpec;
use photon_core::units::{GIB, MIB, binary, decimal};
use photon_core::{Band, FrameInfo, ImageGeometry, PhotonError, Result};
use photon_cuda::{RawFormat, granule_bytes};
use photon_resources::{
    Availability, Blocker, BudgetPolicy, Confidence, Estimate, EstimateLine, Preflight,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Algorithm {
    /// Weighted mean of finite samples.
    Mean,
    /// Iterative kappa-sigma clipping over all frames of each pixel, then weighted mean.
    SigmaClip {
        klow: f32,
        khigh: f32,
        max_iter: u32,
    },
    /// Exact per-pixel median over all frames (unweighted). Holds every frame of a band at once.
    Median,
}

impl Algorithm {
    /// True when a band holds every frame at once (per-pixel statistics over all frames).
    pub fn needs_all_frames(&self) -> bool {
        !matches!(self, Algorithm::Mean)
    }
    pub fn label(&self) -> String {
        match self {
            Algorithm::Mean => "Weighted mean".into(),
            Algorithm::SigmaClip {
                klow,
                khigh,
                max_iter,
            } => format!("Sigma clipping (κ {klow}/{khigh}, ≤ {max_iter} iterations)"),
            Algorithm::Median => "Median (exact, unweighted)".into(),
        }
    }
    pub fn id(&self) -> &'static str {
        match self {
            Algorithm::Mean => "mean",
            Algorithm::SigmaClip { .. } => "sigma-clip",
            Algorithm::Median => "median",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackendKind {
    Cuda,
    Cpu,
}

impl BackendKind {
    pub fn label(self) -> &'static str {
        match self {
            BackendKind::Cuda => "CUDA",
            BackendKind::Cpu => "CPU",
        }
    }
}

/// How source samples reach the compute backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferMode {
    /// CUDA: stored bytes through pinned memory, decoded on the GPU, when every frame shares a
    /// supported sample format; otherwise host decoding.
    #[default]
    Auto,
    /// Always decode on the host and transfer `f32` (reference path, used for A/B measurements).
    HostDecode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StackParams {
    pub algorithm: Algorithm,
    pub backend: BackendKind,
    /// Per-frame weights (default 1). Must be finite and ≥ 0.
    #[serde(default)]
    pub weights: Option<Vec<f32>>,
    /// Per-frame multiplicative normalisation applied after calibration (default 1).
    #[serde(default)]
    pub scales: Option<Vec<f32>>,
    /// Per-frame additive term after scaling (`x·scale + offset`, default 0).
    #[serde(default)]
    pub offsets: Option<Vec<f32>>,
    #[serde(default)]
    pub calibration: Option<CalibrationSpec>,
    #[serde(default)]
    pub transfer: TransferMode,
}

impl StackParams {
    pub fn new(algorithm: Algorithm, backend: BackendKind) -> StackParams {
        StackParams {
            algorithm,
            backend,
            weights: None,
            scales: None,
            offsets: None,
            calibration: None,
            transfer: TransferMode::Auto,
        }
    }

    pub fn validate(&self, frames: usize) -> Result<()> {
        if let Algorithm::SigmaClip {
            klow,
            khigh,
            max_iter,
        } = self.algorithm
        {
            if !(klow > 0.0 && khigh > 0.0 && klow.is_finite() && khigh.is_finite()) {
                return Err(PhotonError::InvalidParameter(
                    "sigma-clipping κ must be finite and > 0".into(),
                ));
            }
            if max_iter == 0 {
                return Err(PhotonError::InvalidParameter(
                    "sigma clipping needs at least one iteration".into(),
                ));
            }
        }
        if let Some(o) = &self.offsets
            && (o.len() != frames || o.iter().any(|v| !v.is_finite()))
        {
            return Err(PhotonError::InvalidParameter(format!(
                "{} finite offsets expected for {frames} frames",
                frames
            )));
        }
        for (what, v) in [("weights", &self.weights), ("scales", &self.scales)] {
            if let Some(w) = v {
                if w.len() != frames {
                    return Err(PhotonError::InvalidParameter(format!(
                        "{} {what} for {frames} frames",
                        w.len()
                    )));
                }
                if w.iter().any(|v| !v.is_finite() || *v < 0.0) {
                    return Err(PhotonError::InvalidParameter(format!(
                        "{what} must be finite and ≥ 0"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Machine state the planner reads.
#[derive(Clone, Copy, Debug)]
pub struct PlanInputs {
    pub availability: Availability,
    pub policy: BudgetPolicy,
    /// VRAM the CUDA context and module take when they are not resident yet. When the worker
    /// already holds a context, free memory already excludes it: pass `None`.
    pub context_overhead: Option<Estimate>,
    /// Bytes the caller already holds and that `availability` counts as used.
    pub attributed_vram: u64,
    pub attributed_ram: u64,
}

/// Where samples are decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMode {
    HostDecoded,
    DeviceDecoded(RawFormat),
}

/// An executable plan: band and chunk sizes, the band list, and the preflight shown to the user.
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub geometry: ImageGeometry,
    pub frames: usize,
    pub algorithm: Algorithm,
    pub backend: BackendKind,
    pub band_rows: u64,
    pub band_cols: u64,
    pub chunk_frames: usize,
    /// Host staging buffers in flight (bounded prefetch).
    pub staging_buffers: usize,
    /// Bytes per staged sample (stored width for device decoding, 4 for host decoding).
    pub staging_sample_bytes: usize,
    /// Staging is page-locked (pinned) memory.
    pub pinned: bool,
    #[serde(skip)]
    pub input: InputMode,
    pub input_label: String,
    pub calibrated: bool,
    pub bands: Vec<Band>,
    /// Device buffer budget handed to the VRAM ledger.
    pub vram_ledger_budget: u64,
    /// Host buffer budget handed to the RAM ledger.
    pub ram_ledger_budget: u64,
    pub preflight: Preflight,
}

impl Plan {
    pub fn band_pixels_max(&self) -> u64 {
        self.band_rows * self.band_cols
    }
    pub fn units_of_work(&self) -> u64 {
        self.bands.len() as u64 * self.frames.div_ceil(self.chunk_frames) as u64
    }
}

/// Largest single staging buffer: keeps prefetch responsive.
const MAX_STAGING_BYTES_MEAN: u64 = 256 * MIB;
const MAX_STAGING_BYTES_SIGMA: u64 = 1024 * MIB;
const PREFETCH_DEPTH: usize = 1;
/// Producer fills one, consumer computes one, `PREFETCH_DEPTH` wait in the queue.
const STAGING_BUFFERS: usize = PREFETCH_DEPTH + 2;
const MEAN_CHUNK: usize = 16;
/// Page-locked memory is a scarce OS resource: staging above this uses pageable memory.
pub const PINNED_CAP: u64 = 2 * GIB;

struct Layout {
    alg: Algorithm,
    frames: usize,
    chunk: usize,
    raw_bytes: Option<usize>,
    calibrated: bool,
    sub: bool,
    div: bool,
}

impl Layout {
    /// Every device buffer the CUDA backend allocates for a band of `n` pixels, in bytes,
    /// in the order `CudaBackend::prepare` allocates them.
    fn device_buffers(&self, n: u64) -> Vec<u64> {
        let c = self.chunk as u64;
        let mut v = vec![4 * c, 4 * c, 4 * c]; // weights, scales, offsets
        let stack_frames = if self.alg.needs_all_frames() {
            self.frames as u64
        } else {
            c
        };
        v.push(4 * stack_frames * n); // f32 chunk / stack
        match self.alg {
            Algorithm::Mean => v.extend([8 * n, 8 * n, 4 * n, 4 * n]),
            Algorithm::SigmaClip { .. } | Algorithm::Median => {
                v.extend([4 * n, 4 * n, 4 * n, 4 * n])
            }
        }
        if let Some(b) = self.raw_bytes {
            v.push(b as u64 * stack_frames * n);
            v.extend([8 * c, 8 * c, 8 * c, c]); // bzero, bscale, blank, has_blank
        }
        if self.calibrated {
            v.push(if self.sub { 4 * n } else { 4 });
            v.push(if self.div { 4 * n } else { 4 });
        }
        v
    }
    fn device_exact(&self, n: u64) -> u64 {
        self.device_buffers(n).into_iter().map(granule_bytes).sum()
    }
    fn staging_sample(&self) -> u64 {
        self.raw_bytes.unwrap_or(4) as u64
    }
    fn staging_frames(&self) -> u64 {
        self.chunk as u64
    }
    fn host_px(&self) -> u64 {
        STAGING_BUFFERS as u64 * self.staging_frames() * self.staging_sample()
            + 36
            + if self.calibrated { 8 } else { 0 }
    }
}

fn output_disk_bytes(alg: &Algorithm, g: &ImageGeometry) -> Result<u64> {
    let pad = |b: u64| b.div_ceil(2880) * 2880 + 2880 * 2;
    let img = pad(g.bytes(4)?);
    let maps = match alg {
        Algorithm::Mean | Algorithm::Median => 1,
        Algorithm::SigmaClip { .. } => 3,
    };
    Ok(img + maps * pad(g.bytes(4)?) + 64 * 1024)
}

/// Computes the plan and its preflight. Never fails because of resources: a plan that does
/// not fit carries blockers (and `viable() == false`) so the UI can explain them.
pub fn plan(frames: &[FrameInfo], params: &StackParams, inputs: &PlanInputs) -> Result<Plan> {
    if frames.is_empty() {
        return Err(PhotonError::InvalidParameter("no frames selected".into()));
    }
    params.validate(frames.len())?;
    let g = frames[0].geometry;
    if let Some(bad) = frames.iter().find(|f| f.geometry != g) {
        return Err(PhotonError::Incompatible(format!(
            "{} is {} but {} is {}; frames of different geometry are not mixed (register or group them first)",
            bad.file_name(),
            bad.geometry,
            frames[0].file_name(),
            g
        )));
    }
    let n_frames = frames.len();
    let alg = params.algorithm;
    let budgets = inputs.policy.budgets(
        &inputs.availability,
        inputs.attributed_vram,
        inputs.attributed_ram,
    );
    let mut pf = Preflight {
        backend: params.backend.label().into(),
        availability: inputs.availability,
        budgets,
        ..Default::default()
    };
    pf.decoded_input_bytes = frames.iter().try_fold(0u64, |acc, f| {
        f.geometry.bytes(4).and_then(|b| {
            acc.checked_add(b).ok_or(PhotonError::Overflow {
                what: "decoded input bytes",
            })
        })
    })?;
    pf.io_read_bytes = frames.iter().try_fold(0u64, |acc, f| {
        f.geometry.bytes(f.band_bytes_per_sample()).and_then(|b| {
            acc.checked_add(b)
                .ok_or(PhotonError::Overflow { what: "I/O bytes" })
        })
    })?;
    pf.passes = 1;
    if frames.iter().any(|f| f.bayer_pattern.is_some()) {
        let pattern = &frames[0].bayer_pattern;
        if frames.iter().any(|f| &f.bayer_pattern != pattern) {
            pf.blockers.push(Blocker {
                message:
                    "Input frames use different CFA patterns, or mix mosaic and non-mosaic images."
                        .into(),
                resolution: "Use one mosaic type and sensor orientation per stack.".into(),
            });
        }
        let camera = frames.iter().find_map(|f| f.camera.as_deref());
        let iso = frames.iter().find_map(|f| f.iso);
        if frames.iter().any(|frame| {
            matches!((camera, frame.camera.as_deref()), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
                || matches!((iso, frame.iso), (Some(a), Some(b)) if a != b)
        }) {
            pf.blockers.push(Blocker {
                message: "Mosaic inputs contain different camera models or ISO settings.".into(),
                resolution: "Group the RAWs by camera and ISO before building a master or stacking.".into(),
            });
        }
        pf.warnings.push("CFA samples are stacked in sensor coordinates. No demosaicing or registration is applied.".into());
    }

    // The raw CUDA path accepts FITS big-endian contiguous planes only.
    let uniform = frames.iter().all(|f| {
        f.sample == frames[0].sample
            && photon_io::source::SourceFormat::of_path(&f.path)
                == Some(photon_io::source::SourceFormat::Fits)
    });
    let input = match (
        params.backend,
        params.transfer,
        RawFormat::of(frames[0].sample),
    ) {
        (BackendKind::Cuda, TransferMode::Auto, Some(fmt)) if uniform => {
            InputMode::DeviceDecoded(fmt)
        }
        _ => InputMode::HostDecoded,
    };
    let raw_bytes = match input {
        InputMode::DeviceDecoded(f) => Some(f.bytes()),
        InputMode::HostDecoded => None,
    };
    if !uniform
        && frames.iter().any(|f| {
            matches!(
                photon_io::source::SourceFormat::of_path(&f.path),
                Some(photon_io::source::SourceFormat::Tiff | photon_io::source::SourceFormat::Xisf)
            )
        })
    {
        pf.warnings.push("TIFF and XISF inputs must be linear and already in the same units and scale as any masters or other frames. No rescaling is applied.".into());
    }

    // Calibration.
    let cal = params.calibration.as_ref().filter(|c| !c.is_empty());
    let (sub, div) = (
        cal.is_some_and(|c| c.subtract().is_some()),
        cal.is_some_and(|c| c.flat.is_some()),
    );
    if let Some(c) = params.calibration.as_ref() {
        let (w, b) = c.check(frames);
        pf.warnings.extend(w);
        pf.blockers.extend(b);
    }
    let masters_bytes = (u64::from(sub) + u64::from(div)) * g.bytes(4)?;

    let ctx = match (params.backend, inputs.context_overhead) {
        (BackendKind::Cuda, Some(e)) => e,
        _ => Estimate::exact(0),
    };
    let vram_for_buffers = match params.backend {
        BackendKind::Cuda => budgets.vram.map(|b| b.saturating_sub(ctx.high)),
        BackendKind::Cpu => None,
    };
    let ram_for_buffers = budgets.ram;

    let samples = g.samples()?;
    let maps_per_sample: u64 = match alg {
        Algorithm::Mean | Algorithm::Median => 4,
        Algorithm::SigmaClip { .. } => 12,
    };
    let host_fixed = samples
        .checked_mul(4 + maps_per_sample)
        .ok_or(PhotonError::Overflow {
            what: "output bytes",
        })?
        + masters_bytes;

    // Choose chunk and band size.
    let plane_px = g.plane_pixels()?;
    let mut layout = Layout {
        alg,
        frames: n_frames,
        chunk: if alg.needs_all_frames() {
            n_frames
        } else {
            MEAN_CHUNK.min(n_frames)
        },
        raw_bytes,
        calibrated: cal.is_some(),
        sub,
        div,
    };
    let n_px = loop {
        let cap_bytes = if alg.needs_all_frames() {
            MAX_STAGING_BYTES_SIGMA
        } else {
            MAX_STAGING_BYTES_MEAN
        };
        let mut n =
            plane_px.min((cap_bytes / (layout.staging_sample() * layout.staging_frames())).max(1));
        if let Some(v) = vram_for_buffers
            && layout.device_exact(n) > v
        {
            // Largest n whose exact granule-rounded allocation fits (the cost is monotonic).
            let (mut lo, mut hi) = (0u64, n);
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if layout.device_exact(mid) <= v {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            n = lo;
        }
        if let Some(r) = ram_for_buffers {
            n = n.min(r.saturating_sub(host_fixed) / layout.host_px());
        }
        // For the mean, a smaller chunk is preferable to bands narrower than a row.
        if matches!(alg, Algorithm::Mean) && n < g.width && layout.chunk > 1 {
            layout.chunk = layout.chunk.div_ceil(2);
            continue;
        }
        break n;
    };
    let chunk = layout.chunk;

    if n_px == 0 {
        let gpu_short = vram_for_buffers.is_some_and(|v| layout.device_exact(1) > v);
        let need = if gpu_short {
            layout.device_exact(1)
        } else {
            host_fixed + layout.host_px()
        };
        let (resource, budget) = if gpu_short {
            ("GPU memory", vram_for_buffers.unwrap_or(0))
        } else {
            ("RAM", ram_for_buffers.unwrap_or(0))
        };
        pf.blockers.push(Blocker {
            message: format!(
                "Not enough {resource} for even one pixel per band: needs at least {} (one pixel column of {} frames is {}), budget allows {}.",
                binary(need),
                n_frames,
                binary(4 * n_frames as u64),
                binary(budget)
            ),
            resolution: if gpu_short {
                "Close applications using the GPU, raise the GPU budget in Settings, or switch to the CPU backend.".into()
            } else {
                "Close applications using memory or raise the RAM budget in Settings.".into()
            },
        });
    }
    let n_px = n_px.max(1);
    let (band_rows, band_cols) = if n_px >= g.width {
        ((n_px / g.width).min(g.height), g.width)
    } else {
        (1, n_px)
    };
    let bands = Band::tiling(&g, band_rows, band_cols)?;
    let band_px = band_rows * band_cols;

    // Estimates.
    let dev_exact = layout.device_exact(band_px);
    if params.backend == BackendKind::Cuda {
        pf.vram_lines.push(EstimateLine {
            label: "Job buffers".into(),
            value: Estimate::exact(dev_exact),
            confidence: Confidence::Exact,
            source: format!("{} device buffers for {band_px} band pixels, each rounded to 2 MiB allocation granules", layout.device_buffers(band_px).len()),
        });
        if ctx.high > 0 {
            pf.vram_lines.push(EstimateLine {
                label: "CUDA context and kernels".into(),
                value: ctx,
                confidence: if ctx.low == ctx.high {
                    Confidence::Measured
                } else {
                    Confidence::Assumed
                },
                source:
                    "Created when the GPU worker starts; counted in global VRAM, not in job buffers"
                        .into(),
            });
        }
        pf.vram_peak = Estimate::exact(dev_exact).plus(ctx);
    }
    let staging =
        STAGING_BUFFERS as u64 * layout.staging_frames() * layout.staging_sample() * band_px;
    let pinned = raw_bytes.is_some() && staging <= PINNED_CAP;
    let results = (36 + if layout.calibrated { 8 } else { 0 }) * band_px;
    pf.ram_lines.push(EstimateLine {
        label: "Output image and maps".into(),
        value: Estimate::exact(host_fixed - masters_bytes),
        confidence: Confidence::Exact,
        source: format!("{g} × (4 B value + {maps_per_sample} B maps)"),
    });
    if masters_bytes > 0 {
        pf.ram_lines.push(EstimateLine {
            label: "Calibration masters".into(),
            value: Estimate::exact(masters_bytes),
            confidence: Confidence::Exact,
            source: format!(
                "{} master(s) of {g} in f32",
                u64::from(sub) + u64::from(div)
            ),
        });
    }
    pf.ram_lines.push(EstimateLine {
        label: if pinned {
            "Staging (pinned)".into()
        } else {
            "Staging".into()
        },
        value: Estimate::exact(staging),
        confidence: Confidence::Exact,
        source: format!(
            "{STAGING_BUFFERS} buffers × {chunk} frames × {band_px} px × {} B ({})",
            layout.staging_sample(),
            if raw_bytes.is_some() {
                "stored samples, decoded on the GPU"
            } else {
                "decoded f32"
            }
        ),
    });
    pf.ram_lines.push(EstimateLine {
        label: "Band results and accumulators".into(),
        value: Estimate::exact(results),
        confidence: Confidence::Exact,
        source: "per band pixel".into(),
    });
    let ram_exact = host_fixed + staging + results;
    pf.ram_peak = Estimate::range(ram_exact, ram_exact + ram_exact / 20 + 64 * MIB);
    pf.assumptions.push(
        "RAM high bound adds 5 % + 64 MiB for decoder scratch and allocator overhead.".into(),
    );
    let out_bytes = output_disk_bytes(&alg, &g)?;
    pf.disk_output = Estimate::exact(out_bytes);
    pf.disk_temp = Estimate::exact(0);
    pf.disk_lines.push(EstimateLine {
        label: "Stacked FITS + maps + manifest".into(),
        value: Estimate::exact(out_bytes),
        confidence: Confidence::Exact,
        source: "32-bit float image, 32-bit maps, FITS block padding".into(),
    });
    pf.disk_lines.push(EstimateLine {
        label: "Temporary files".into(),
        value: Estimate::exact(0),
        confidence: Confidence::Exact,
        source: "No intermediate files: bands are re-read from the sources".into(),
    });
    pf.units_of_work = bands.len() as u64 * n_frames.div_ceil(chunk) as u64;
    let plural = if bands.len() == 1 { "" } else { "s" };
    pf.tile_description = if band_cols == g.width {
        format!(
            "{} band{plural} of {band_rows} rows × {band_cols} px, {chunk} frames per chunk",
            bands.len()
        )
    } else {
        format!(
            "{} band{plural} of 1 row × {band_cols} px, {chunk} frames per chunk",
            bands.len()
        )
    };
    let whole = bands.len() as u32 == g.channels;
    pf.strategy = match (alg, whole) {
        (Algorithm::Mean, true) => "Streaming weighted mean, whole planes, frames in chunks".into(),
        (Algorithm::Mean, false) => {
            "Streaming weighted mean, out-of-core bands, frames in chunks".into()
        }
        (Algorithm::SigmaClip { .. }, true) => {
            "Global per-pixel sigma clipping, whole planes in memory".into()
        }
        (Algorithm::SigmaClip { .. }, false) => {
            "Global per-pixel sigma clipping, out-of-core bands with all frames per band".into()
        }
        (Algorithm::Median, true) => "Exact per-pixel median, whole planes in memory".into(),
        (Algorithm::Median, false) => {
            "Exact per-pixel median, out-of-core bands with all frames per band".into()
        }
    };
    if let Some(c) = cal {
        pf.strategy
            .push_str(&format!(" · calibrated: {}", c.describe()));
    }
    let input_label = match input {
        InputMode::DeviceDecoded(f) => format!(
            "{f:?} samples decoded on the GPU{}",
            if pinned { ", pinned staging" } else { "" }
        ),
        InputMode::HostDecoded => "decoded on the CPU".into(),
    };
    if pf.decoded_input_bytes > budgets.vram.unwrap_or(u64::MAX)
        || pf.decoded_input_bytes > budgets.ram.unwrap_or(u64::MAX)
    {
        pf.warnings.push(format!(
            "Decoded input ({}) exceeds the memory budget: processed out-of-core in {} bands; results are identical to an in-memory stack.",
            decimal(pf.decoded_input_bytes),
            bands.len()
        ));
    }
    if let Some(free) = budgets.disk
        && out_bytes > free
    {
        pf.blockers.push(Blocker {
            message: format!(
                "Output needs {} but the destination volume has {} usable.",
                decimal(out_bytes),
                decimal(free)
            ),
            resolution: "Choose a destination on another volume or free disk space.".into(),
        });
    }
    if params.backend == BackendKind::Cuda && budgets.vram.is_none() {
        pf.blockers.push(Blocker {
            message: "No CUDA GPU memory figures are available (driver or NVML missing).".into(),
            resolution: "Install a recent NVIDIA driver or switch to the CPU backend.".into(),
        });
    }
    pf.assumptions
        .push("Throughput is not estimated before local measurements exist.".into());
    Ok(Plan {
        geometry: g,
        frames: n_frames,
        algorithm: alg,
        backend: params.backend,
        band_rows,
        band_cols,
        chunk_frames: chunk,
        staging_buffers: STAGING_BUFFERS,
        staging_sample_bytes: layout.staging_sample() as usize,
        pinned,
        input,
        input_label,
        calibrated: cal.is_some(),
        bands,
        vram_ledger_budget: vram_for_buffers.unwrap_or(0),
        ram_ledger_budget: ram_for_buffers.unwrap_or(u64::MAX),
        preflight: pf,
    })
}
