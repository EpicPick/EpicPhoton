//! Streamed preparation (ADR-012): the stack reads every band of every light straight from its
//! source file and rebuilds it on the fly (calibrate → demosaic → reproject → normalise), so no
//! aligned intermediate is written to disk.
//!
//! For an output band `O` of channel `c` and a light registered through `T` (output → source),
//! the reprojection reads the demosaiced rectangle `D = warp_source_rect(T, O)`, which reads the
//! mosaic rectangle `S = demosaic_source_rect(D)`. Only `S` is read from the file. Every step
//! computes with the frame's global coordinates (`PlaneWindow`), so a band is bit-identical to
//! the same pixels of the whole prepared frame: calibration and demosaicing run on the CPU
//! (bit-identical to their GPU kernels, tested in `photon-cuda`), the reprojection on the GPU
//! when pass 2 ran there (same kernel on a window), otherwise on the CPU.
//!
//! Memory: the frames of a chunk are prepared in parallel groups whose windows fit this source's
//! own RAM ledger (masters + [`WORST_FRAMES`] whole-frame working sets); the GPU path holds one
//! source window and one band on the device.

use super::{Masters, Preparation, cfa_of, estimate, load_masters};
use photon_core::{
    Band, FrameId, FrameInfo, ImageGeometry, PhotonError, PlaneWindow, Result, SampleFormat,
};
use photon_cuda::{CudaDevice, DeviceBuffer};
use photon_io::source::ImageReader;
use photon_processing::cfa::{CfaPattern, DemosaicMethod, demosaic_source_rect, demosaic_window};
use photon_registration::{Affine, Interpolation, warp_source_rect, warp_window};
use photon_resources::Ledger;
use photon_stacking::{BandSource, CalibrationSpec};
use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Whole-frame working sets (source window + demosaiced window) the RAM ledger allows at once.
/// Band windows are usually a fraction of a frame, so many more frames run in parallel.
pub const WORST_FRAMES: u64 = 4;
/// Readers kept open across bands up to this many frames (as the stack executor).
const MAX_CACHED_READERS: usize = 1024;

/// The stand-in a streamed stack plans and exports with: the source light with the geometry
/// and sample format of its prepared version.
pub fn frame_info(src: &FrameInfo, out: ImageGeometry, id: FrameId) -> FrameInfo {
    FrameInfo {
        id,
        geometry: out,
        sample: SampleFormat::F32,
        bayer_pattern: None,
        bzero: 0.0,
        bscale: 1.0,
        blank: None,
        band_read_factor: 1,
        ..src.clone()
    }
}

/// Host bytes a streamed stack holds besides its staging: masters and the working sets.
pub fn ram_bytes(
    frames: &[FrameInfo],
    cal: Option<&CalibrationSpec>,
    o: &super::PrepareOptions,
) -> Result<u64> {
    let est = estimate(frames, cal, o)?;
    let g = frames[0].geometry;
    let masters = cal.map_or(0, |c| {
        u64::from(c.subtract().is_some()) + u64::from(c.flat.is_some())
    });
    let frame = 4 * (g.plane_pixels()? + est.output.plane_pixels()?);
    Ok(masters * g.bytes(4)? + WORST_FRAMES * frame)
}

/// Device bytes of the GPU reprojection: one demosaiced window and one band, each at most a
/// plane of the output.
pub fn vram_bytes(output: ImageGeometry) -> Result<u64> {
    Ok(2 * photon_cuda::granule_bytes(4 * output.plane_pixels()?))
}

struct Frame {
    path: std::path::PathBuf,
    moved: Option<Affine>,
    scale: f64,
    offsets: Vec<f64>,
}

/// Thread-seconds spent in each step, summed over the parallel frames (nanoseconds).
#[derive(Default)]
struct Timers {
    read: AtomicU64,
    prepare: AtomicU64,
    reproject: AtomicU64,
    gpu_wait: AtomicU64,
}

fn add(t: &AtomicU64, d: Duration) {
    t.fetch_add(d.as_nanos() as u64, Ordering::Relaxed);
}

fn secs(t: &AtomicU64) -> f64 {
    t.load(Ordering::Relaxed) as f64 * 1e-9
}

struct GpuWarp {
    dev: CudaDevice,
    src: DeviceBuffer<f32>,
    out: DeviceBuffer<f32>,
}

/// A [`BandSource`] producing the prepared bands of the included lights of a [`Preparation`].
pub struct StreamSource {
    frames: Vec<Frame>,
    readers: Vec<Mutex<Option<ImageReader>>>,
    masters: Masters,
    cfa: Option<CfaPattern>,
    demosaic: DemosaicMethod,
    interpolation: Interpolation,
    normalize: bool,
    input: ImageGeometry,
    output: ImageGeometry,
    gpu: Option<Mutex<GpuWarp>>,
    ram: Arc<Ledger>,
    working_budget: u64,
    timers: Timers,
}

impl StreamSource {
    /// Builds the source for `prep`, made from `frames` (the lights given to `prepare`). The
    /// reprojection runs on a sibling stream of `device` when pass 2 ran on the GPU, so the
    /// bands match the measured backgrounds bit for bit.
    pub fn new(
        prep: &Preparation,
        frames: &[FrameInfo],
        cal: Option<&CalibrationSpec>,
        device: Option<&CudaDevice>,
    ) -> Result<StreamSource> {
        if prep.reports.len() != frames.len() {
            return Err(PhotonError::InvalidParameter(
                "the preparation report does not match the lights".into(),
            ));
        }
        let o = &prep.options;
        let est = estimate(frames, cal, o)?;
        let input = frames[0].geometry;
        let ram = Ledger::new("RAM (streamed preparation)", ram_bytes(frames, cal, o)?);
        let masters = load_masters(cal, input, &ram)?;
        let working_budget = ram.snapshot().budget.saturating_sub(ram.snapshot().in_use);
        let list: Vec<Frame> = prep
            .reports
            .iter()
            .filter(|r| r.excluded.is_none())
            .map(|r| Frame {
                path: r.path.clone(),
                moved: (o.register && !r.reference)
                    .then(|| r.registration.as_ref().map(|g| g.transform))
                    .flatten(),
                scale: r.scale,
                offsets: r.offsets.clone(),
            })
            .collect();
        if list.len() != prep.frames.len() {
            return Err(PhotonError::InvalidParameter(
                "the preparation lists a different number of included lights".into(),
            ));
        }
        let gpu = match device.filter(|_| prep.accelerated) {
            Some(d) => match Self::gpu(d, est.output) {
                Ok(g) => Some(Mutex::new(g)),
                Err(e) => {
                    tracing::warn!("streamed reprojection on the CPU: {e}");
                    None
                }
            },
            None => None,
        };
        let readers = if list.len() <= MAX_CACHED_READERS {
            (0..list.len()).map(|_| Mutex::new(None)).collect()
        } else {
            Vec::new()
        };
        Ok(StreamSource {
            frames: list,
            readers,
            masters,
            cfa: cfa_of(frames)?,
            demosaic: o.demosaic,
            interpolation: o.interpolation,
            normalize: o.normalize,
            input,
            output: est.output,
            gpu,
            ram,
            working_budget,
            timers: Timers::default(),
        })
    }

    fn gpu(d: &CudaDevice, output: ImageGeometry) -> Result<GpuWarp> {
        let dev = d.sibling()?;
        let plane = output.plane_pixels_usize()?;
        Ok(GpuWarp {
            src: dev.alloc_zeros::<f32>(plane)?,
            out: dev.alloc_zeros::<f32>(plane)?,
            dev,
        })
    }

    /// True when the reprojection runs on the GPU.
    pub fn accelerated(&self) -> bool {
        self.gpu.is_some()
    }

    /// What the source did: device, RAM peak and the thread-seconds of each step.
    pub fn report(&self) -> super::StreamReport {
        super::StreamReport {
            gpu_reprojection: self.gpu.is_some(),
            ram_peak: self.ram.snapshot().peak,
            read_s: secs(&self.timers.read),
            calibrate_demosaic_s: secs(&self.timers.prepare),
            reproject_s: secs(&self.timers.reproject),
            gpu_wait_s: secs(&self.timers.gpu_wait),
        }
    }

    fn demosaics(&self) -> bool {
        self.cfa.is_some() && self.input.channels == 1
    }

    /// The demosaiced rectangle `d` and mosaic rectangle `s` frame `k` reads for `band`.
    fn windows(&self, k: usize, band: &Band) -> Option<(Band, Band)> {
        let (ow, oh) = (self.output.width, self.output.height);
        let d = match &self.frames[k].moved {
            Some(t) => warp_source_rect(t, band, ow, oh)?,
            None => *band,
        };
        let s = match &self.cfa {
            Some(p) if self.demosaics() => Band {
                channel: 0,
                ..demosaic_source_rect(&d, self.input.width, self.input.height, p, self.demosaic)
            },
            _ => d,
        };
        Some((d, s))
    }

    fn read(&self, k: usize, s: &Band, out: &mut [f32]) -> Result<()> {
        let open = || -> Result<ImageReader> {
            let r = ImageReader::open(&self.frames[k].path)?;
            if r.geometry() != self.input {
                return Err(PhotonError::Incompatible(format!(
                    "{} is {} but the lights are {}; import the folder again",
                    self.frames[k].path.display(),
                    r.geometry(),
                    self.input
                )));
            }
            Ok(r)
        };
        match self.readers.get(k) {
            Some(slot) => {
                let mut guard = slot
                    .lock()
                    .map_err(|_| PhotonError::InvalidParameter("reader lock poisoned".into()))?;
                if guard.is_none() {
                    *guard = Some(open()?);
                }
                guard.as_mut().expect("just opened").read_band(s, out)
            }
            None => open()?.read_band(s, out),
        }
    }

    /// One frame's band into `slot`: read, calibrate, demosaic, reproject, normalise.
    fn frame(&self, k: usize, band: &Band, slot: &mut [f32]) -> Result<u64> {
        let Some((d, s)) = self.windows(k, band) else {
            slot.fill(f32::NAN);
            return Ok(0);
        };
        let t0 = Instant::now();
        let mut src = vec![0f32; s.pixels_usize()?];
        self.read(k, &s, &mut src)?;
        let t1 = Instant::now();
        add(&self.timers.read, t1 - t0);
        let m = &self.masters;
        if m.sub.is_some() || m.div.is_some() {
            let (w, plane) = (self.input.width, self.input.plane_pixels()?);
            let base = u64::from(s.channel) * plane;
            let (sub, div) = (m.sub.as_ref(), m.div.as_ref());
            src.par_chunks_mut(s.cols as usize)
                .enumerate()
                .for_each(|(row, r)| {
                    let start = (base + (s.y0 + row as u64) * w + s.x0) as usize;
                    for (j, v) in r.iter_mut().enumerate() {
                        let i = start + j;
                        *v = photon_cpu::calibrate_one(
                            *v,
                            sub.map(|x| x.data[i]),
                            div.map(|x| x.data[i]),
                            m.floor,
                        );
                    }
                });
        }
        let (iw, ih) = (self.input.width, self.input.height);
        let demosaiced = match &self.cfa {
            Some(p) if self.demosaics() => {
                let mut out = vec![0f32; d.pixels_usize()?];
                let win = PlaneWindow::new(&src, s, iw, ih)?;
                demosaic_window(&win, p, self.demosaic, band.channel as u8, &d, &mut out)?;
                out
            }
            _ => src,
        };
        let t2 = Instant::now();
        add(&self.timers.prepare, t2 - t1);
        let f = &self.frames[k];
        let (ow, oh) = (self.output.width, self.output.height);
        match (&f.moved, &self.gpu) {
            (Some(t), Some(gpu)) => {
                let mut g = gpu
                    .lock()
                    .map_err(|_| PhotonError::InvalidParameter("GPU lock poisoned".into()))?;
                add(&self.timers.gpu_wait, t2.elapsed());
                let GpuWarp { dev, src, out } = &mut *g;
                dev.upload(&demosaiced, src)?;
                dev.warp_window(
                    src,
                    &d,
                    ow as u32,
                    oh as u32,
                    1,
                    out,
                    band,
                    [t.a, t.b, t.c, t.d, t.tx, t.ty],
                    self.interpolation == Interpolation::Lanczos3,
                )?;
                dev.download(out, slot)?;
            }
            (Some(t), None) => {
                let win = PlaneWindow::new(&demosaiced, d, ow, oh)?;
                warp_window(&win, t, band, self.interpolation, slot)?;
            }
            (None, _) => slot.copy_from_slice(&demosaiced),
        }
        add(&self.timers.reproject, t2.elapsed());
        if self.normalize {
            let (scale, off) = (f.scale, f.offsets[band.channel as usize]);
            for v in slot.iter_mut() {
                *v = (f64::from(*v) * scale + off) as f32;
            }
        }
        Ok(s.pixels()? * 4)
    }
}

impl BandSource for StreamSource {
    fn fill(&self, band: &Band, first: usize, count: usize, out: &mut [f32]) -> Result<u64> {
        let n = band.pixels_usize()?;
        if first + count > self.frames.len() || out.len() != count * n {
            return Err(PhotonError::InvalidParameter(
                "streamed band outside the prepared frames".into(),
            ));
        }
        if self.normalize
            && self
                .frames
                .iter()
                .any(|f| f.offsets.len() <= band.channel as usize)
        {
            return Err(PhotonError::InvalidParameter(
                "missing normalisation offsets for this channel".into(),
            ));
        }
        // Working set of each frame (source and demosaiced windows), grouped to fit the ledger.
        let need: Vec<u64> = (first..first + count)
            .map(|k| {
                self.windows(k, band).map_or(Ok(0), |(d, s)| {
                    Ok(4 * (s.pixels()? + if self.demosaics() { d.pixels()? } else { 0 }))
                })
            })
            .collect::<Result<_>>()?;
        let workers = rayon::current_num_threads().max(1);
        let mut bytes = 0u64;
        let mut start = 0;
        let mut slots = out.chunks_mut(n.max(1)).collect::<Vec<_>>();
        while start < count {
            let (mut end, mut sum) = (start, 0u64);
            while end < count
                && end - start < workers
                && (end == start || sum + need[end] <= self.working_budget)
            {
                sum += need[end];
                end += 1;
            }
            let _hold = self.ram.reserve(sum)?;
            bytes += slots[start..end]
                .par_iter_mut()
                .enumerate()
                .map(|(j, slot)| self.frame(first + start + j, band, slot))
                .try_reduce(|| 0, |a, b| Ok(a + b))?;
            start = end;
        }
        Ok(bytes)
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
