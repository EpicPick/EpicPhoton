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

/// Sibling streams of the GPU path: while one uploads or downloads, the other computes.
pub const GPU_STREAMS: u64 = 2;

/// Device bytes of the GPU path: per stream a mosaic window, a demosaiced window and a band,
/// each at most a plane of the output (bilinear demosaicing keeps the mosaic's size), and the
/// CFA pattern.
pub fn vram_bytes(output: ImageGeometry) -> Result<u64> {
    let plane = photon_cuda::granule_bytes(4 * output.plane_pixels()?);
    Ok(GPU_STREAMS * (3 * plane + photon_cuda::granule_bytes(36)))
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
    gpu_upload: AtomicU64,
    gpu_kernel: AtomicU64,
    gpu_sync: AtomicU64,
    gpu_download: AtomicU64,
    gpu_calls: AtomicU64,
}

fn add(t: &AtomicU64, d: Duration) {
    t.fetch_add(d.as_nanos() as u64, Ordering::Relaxed);
}

fn secs(t: &AtomicU64) -> f64 {
    t.load(Ordering::Relaxed) as f64 * 1e-9
}

/// One sibling stream of the GPU path and its buffers.
struct GpuWarp {
    dev: CudaDevice,
    /// Calibrated mosaic window and CFA codes (bilinear demosaicing on the device).
    mosaic: Option<(DeviceBuffer<f32>, DeviceBuffer<u8>, u32)>,
    /// Demosaiced window (or the source window when nothing is demosaiced).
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
    /// [`GPU_STREAMS`] streams when the reprojection runs on the GPU, else empty.
    gpu: Vec<Mutex<GpuWarp>>,
    /// The GPU path also demosaics (bilinear, on the device).
    gpu_demosaic: bool,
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
        let cfa = cfa_of(frames)?;
        let on_device = cfa
            .as_ref()
            .filter(|_| input.channels == 1 && o.demosaic == DemosaicMethod::Bilinear);
        let gpu = match device.filter(|_| prep.accelerated) {
            Some(d) => match (0..GPU_STREAMS)
                .map(|_| Self::gpu(d, input, est.output, on_device))
                .collect::<Result<Vec<_>>>()
            {
                Ok(g) => g,
                Err(e) => {
                    tracing::warn!("streamed reprojection on the CPU: {e}");
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let gpu_demosaic = gpu.first().is_some_and(|g| g.mosaic.is_some());
        let gpu: Vec<_> = gpu.into_iter().map(Mutex::new).collect();
        let readers = if list.len() <= MAX_CACHED_READERS {
            (0..list.len()).map(|_| Mutex::new(None)).collect()
        } else {
            Vec::new()
        };
        Ok(StreamSource {
            frames: list,
            readers,
            masters,
            cfa,
            demosaic: o.demosaic,
            interpolation: o.interpolation,
            normalize: o.normalize,
            input,
            output: est.output,
            gpu,
            gpu_demosaic,
            ram,
            working_budget,
            timers: Timers::default(),
        })
    }

    /// One stream's buffers. `cfa`: bilinear demosaicing on the device (the mosaic has the
    /// output's size, so its windows fit a plane of the output).
    fn gpu(
        d: &CudaDevice,
        input: ImageGeometry,
        output: ImageGeometry,
        cfa: Option<&CfaPattern>,
    ) -> Result<GpuWarp> {
        let dev = d.sibling()?;
        let plane = output.plane_pixels_usize()?;
        let mosaic = match cfa {
            Some(p) if input.plane_pixels()? <= output.plane_pixels()? => {
                let side = if p.is_bayer() { 2 } else { 6 };
                let codes: Vec<u8> = (0..side * side)
                    .map(|i| p.color(i % side, i / side))
                    .collect();
                let mut pat = dev.alloc_zeros::<u8>(codes.len())?;
                dev.upload(&codes, &mut pat)?;
                Some((dev.alloc_zeros::<f32>(plane)?, pat, side as u32))
            }
            _ => None,
        };
        Ok(GpuWarp {
            mosaic,
            src: dev.alloc_zeros::<f32>(plane)?,
            out: dev.alloc_zeros::<f32>(plane)?,
            dev,
        })
    }

    /// True when the reprojection runs on the GPU.
    pub fn accelerated(&self) -> bool {
        !self.gpu.is_empty()
    }

    /// What the source did: device, RAM peak and the thread-seconds of each step.
    pub fn report(&self) -> super::StreamReport {
        super::StreamReport {
            gpu_reprojection: !self.gpu.is_empty(),
            gpu_demosaic: self.gpu_demosaic,
            ram_peak: self.ram.snapshot().peak,
            read_s: secs(&self.timers.read),
            calibrate_demosaic_s: secs(&self.timers.prepare),
            reproject_s: secs(&self.timers.reproject),
            gpu_wait_s: secs(&self.timers.gpu_wait),
            gpu_upload_s: secs(&self.timers.gpu_upload),
            gpu_kernel_s: secs(&self.timers.gpu_kernel),
            gpu_sync_s: secs(&self.timers.gpu_sync),
            gpu_download_s: secs(&self.timers.gpu_download),
            gpu_calls: self.timers.gpu_calls.load(Ordering::Relaxed),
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
        let f = &self.frames[k];
        let on_gpu = f.moved.is_some() && !self.gpu.is_empty();
        let demosaiced = match &self.cfa {
            // The GPU path demosaics the calibrated mosaic window on the device.
            Some(_) if on_gpu && self.gpu_demosaic => src,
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
        let (ow, oh) = (self.output.width, self.output.height);
        match &f.moved {
            Some(t) if on_gpu => self.gpu_frame(k, t, &s, &d, band, &demosaiced, slot)?,
            Some(t) => {
                let win = PlaneWindow::new(&demosaiced, d, ow, oh)?;
                warp_window(&win, t, band, self.interpolation, slot)?;
            }
            None => slot.copy_from_slice(&demosaiced),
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

    /// The GPU part of frame `k`'s band on the first free stream: upload `host` (the calibrated
    /// mosaic window `s` when the device demosaics, else the demosaiced window `d`), demosaic
    /// into `d`, reproject into `band`, download into `slot`.
    #[allow(clippy::too_many_arguments)]
    fn gpu_frame(
        &self,
        k: usize,
        t: &Affine,
        s: &Band,
        d: &Band,
        band: &Band,
        host: &[f32],
        slot: &mut [f32],
    ) -> Result<()> {
        let t0 = Instant::now();
        let poisoned = |_| PhotonError::InvalidParameter("GPU lock poisoned".into());
        let mut g = match self.gpu.iter().find_map(|m| m.try_lock().ok()) {
            Some(g) => g,
            None => self.gpu[k % self.gpu.len()].lock().map_err(poisoned)?,
        };
        let t1 = Instant::now();
        add(&self.timers.gpu_wait, t1 - t0);
        let (iw, ih) = (self.input.width as u32, self.input.height as u32);
        let (ow, oh) = (self.output.width as u32, self.output.height as u32);
        let GpuWarp {
            dev,
            mosaic,
            src,
            out,
        } = &mut *g;
        let mut on_device = mosaic.as_mut().filter(|_| self.gpu_demosaic);
        match &mut on_device {
            Some((m, _, _)) => dev.upload(host, m)?,
            None => dev.upload(host, src)?,
        }
        let t2 = Instant::now();
        add(&self.timers.gpu_upload, t2 - t1);
        let e0 = dev.mark()?;
        if let Some((m, pat, side)) = on_device {
            dev.demosaic_window(m, s, pat, (*side, *side), iw, ih, src, d, band.channel)?;
        }
        dev.warp_window(
            src,
            d,
            ow,
            oh,
            1,
            out,
            band,
            [t.a, t.b, t.c, t.d, t.tx, t.ty],
            self.interpolation == Interpolation::Lanczos3,
        )?;
        let e1 = dev.mark()?;
        dev.synchronize()?;
        let t3 = Instant::now();
        add(&self.timers.gpu_sync, t3 - t2);
        let ns = (e1.secs_since(&e0)? * 1e9) as u64;
        self.timers.gpu_kernel.fetch_add(ns, Ordering::Relaxed);
        dev.download(out, slot)?;
        add(&self.timers.gpu_download, t3.elapsed());
        self.timers.gpu_calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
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
