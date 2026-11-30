use crate::plan::{Algorithm, InputMode, Plan};
use photon_core::{PhotonError, Result};
use photon_cpu::{ClipOutputs, FrameParamsRef};
use photon_cuda::{
    CalibBand, CudaDevice, DecodeParams, DeviceBuffer, FrameParams, PinnedBuffer, RawFormat,
    SigmaOutputs,
};
use serde::Serialize;
use std::time::Instant;

/// Results of one band. `kept` is the per-pixel count of averaged samples (coverage);
/// rejection maps are filled by sigma clipping only.
#[derive(Default)]
pub struct BandResult {
    pub values: Vec<f32>,
    pub kept: Vec<u32>,
    pub rej_low: Vec<u32>,
    pub rej_high: Vec<u32>,
}

impl BandResult {
    pub fn resize(&mut self, n: usize, maps: bool) {
        self.values.resize(n, 0.0);
        self.kept.resize(n, 0);
        if maps {
            self.rej_low.resize(n, 0);
            self.rej_high.resize(n, 0);
        }
    }
}

/// Master slices of the current band.
#[derive(Clone, Copy)]
pub struct BandCalib<'a> {
    pub sub: Option<&'a [f32]>,
    pub div: Option<&'a [f32]>,
    pub floor: f32,
}

/// Stored bytes of a chunk, in ordinary or page-locked memory.
pub enum RawBytes<'a> {
    Heap(&'a [u8]),
    Pinned(&'a PinnedBuffer, usize),
}

/// One chunk of `frames` band slices (frame-major, stride `n`).
pub enum ChunkIn<'a> {
    Decoded(&'a mut [f32]),
    Raw {
        bytes: RawBytes<'a>,
        format: RawFormat,
        bzero: &'a [f64],
        bscale: &'a [f64],
        blank: &'a [Option<i64>],
    },
}

/// Wall time spent per phase of the backend (CUDA phases are synchronised to be measurable).
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct BackendTimings {
    pub upload_s: f64,
    pub kernel_s: f64,
    pub download_s: f64,
    pub host_compute_s: f64,
}

/// A compute backend for band work. Buffers are allocated once in `prepare` for the largest
/// band of the plan and reused for every band.
pub trait BandBackend {
    fn name(&self) -> &'static str;
    fn prepare(&mut self, plan: &Plan) -> Result<()>;
    /// Page-locked staging, when the backend can use it.
    fn alloc_pinned(&self, _bytes: usize) -> Option<Result<PinnedBuffer>> {
        None
    }
    /// Starts a band of `n` pixels: zeroes accumulators and takes the band's master slices.
    fn begin_band(&mut self, n: usize, cal: Option<BandCalib<'_>>) -> Result<()>;
    /// Calibrates and combines one chunk. `last` marks the band's final chunk: the result is
    /// written to `out` then.
    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        chunk: ChunkIn<'_>,
        p: FrameParamsRef<'_>,
        frames: usize,
        n: usize,
        alg: Algorithm,
        last: bool,
        out: &mut BandResult,
    ) -> Result<()>;
    fn timings(&self) -> BackendTimings;
}

/// The explicit CPU backend: the reference implementation, parallelised with Rayon.
#[derive(Default)]
pub struct CpuBackend {
    sum: Vec<f64>,
    wsum: Vec<f64>,
    count: Vec<u32>,
    sub: Option<Vec<f32>>,
    div: Option<Vec<f32>>,
    floor: f32,
    t: BackendTimings,
}

impl BandBackend for CpuBackend {
    fn name(&self) -> &'static str {
        "CPU"
    }
    fn prepare(&mut self, plan: &Plan) -> Result<()> {
        if plan.input != InputMode::HostDecoded {
            return Err(PhotonError::InvalidParameter(
                "the CPU backend needs host-decoded input".into(),
            ));
        }
        if matches!(plan.algorithm, Algorithm::Mean) {
            let n = plan.band_pixels_max() as usize;
            self.sum = vec![0.0; n];
            self.wsum = vec![0.0; n];
            self.count = vec![0; n];
        }
        Ok(())
    }
    fn begin_band(&mut self, n: usize, cal: Option<BandCalib<'_>>) -> Result<()> {
        if !self.sum.is_empty() {
            self.sum[..n].fill(0.0);
            self.wsum[..n].fill(0.0);
            self.count[..n].fill(0);
        }
        self.sub = cal.and_then(|c| c.sub.map(<[f32]>::to_vec));
        self.div = cal.and_then(|c| c.div.map(<[f32]>::to_vec));
        self.floor = cal.map_or(0.0, |c| c.floor);
        Ok(())
    }
    fn process(
        &mut self,
        chunk: ChunkIn<'_>,
        p: FrameParamsRef<'_>,
        frames: usize,
        n: usize,
        alg: Algorithm,
        last: bool,
        out: &mut BandResult,
    ) -> Result<()> {
        let ChunkIn::Decoded(data) = chunk else {
            return Err(PhotonError::InvalidParameter(
                "the CPU backend needs host-decoded input".into(),
            ));
        };
        let t0 = Instant::now();
        if self.sub.is_some() || self.div.is_some() {
            photon_cpu::calibrate(
                data,
                self.sub.as_deref(),
                self.div.as_deref(),
                self.floor,
                frames,
                n,
            );
        }
        match alg {
            Algorithm::Mean => {
                photon_cpu::mean_accumulate(
                    data,
                    p,
                    &mut self.sum[..n],
                    &mut self.wsum[..n],
                    &mut self.count[..n],
                    frames,
                    n,
                );
                if last {
                    out.resize(n, false);
                    photon_cpu::mean_finalize(
                        &self.sum[..n],
                        &self.wsum[..n],
                        &mut out.values[..n],
                    );
                    out.kept[..n].copy_from_slice(&self.count[..n]);
                }
            }
            Algorithm::SigmaClip {
                klow,
                khigh,
                max_iter,
            } => {
                out.resize(n, true);
                let o = ClipOutputs {
                    values: &mut out.values[..n],
                    rej_low: &mut out.rej_low[..n],
                    rej_high: &mut out.rej_high[..n],
                    kept: &mut out.kept[..n],
                };
                photon_cpu::sigma_clip(data, p, o, frames, n, klow, khigh, max_iter);
            }
            Algorithm::Median => {
                out.resize(n, false);
                photon_cpu::median(data, p, &mut out.values[..n], &mut out.kept[..n], frames, n);
            }
        }
        self.t.host_compute_s += t0.elapsed().as_secs_f64();
        Ok(())
    }
    fn timings(&self) -> BackendTimings {
        self.t
    }
}

struct MeanBuffers {
    sum: DeviceBuffer<f64>,
    wsum: DeviceBuffer<f64>,
    count: DeviceBuffer<u32>,
    out: DeviceBuffer<f32>,
}

/// The CUDA backend. Owns no context: borrows the worker's [`CudaDevice`], whose ledger
/// accounts every buffer allocated here.
pub struct CudaBackend<'d> {
    dev: &'d CudaDevice,
    params: Option<FrameParams>,
    /// f32 chunk (mean) or whole stack (sigma clipping) for the band.
    data: Option<DeviceBuffer<f32>>,
    mean: Option<MeanBuffers>,
    sigma: Option<SigmaOutputs>,
    raw: Option<(DeviceBuffer<u8>, DecodeParams)>,
    cal: Option<CalibBand>,
    floor: f32,
    t: BackendTimings,
}

impl<'d> CudaBackend<'d> {
    pub fn new(dev: &'d CudaDevice) -> Self {
        CudaBackend {
            dev,
            params: None,
            data: None,
            mean: None,
            sigma: None,
            raw: None,
            cal: None,
            floor: 0.0,
            t: BackendTimings::default(),
        }
    }
}

fn overflow(what: &'static str) -> PhotonError {
    PhotonError::Overflow { what }
}

impl BandBackend for CudaBackend<'_> {
    fn name(&self) -> &'static str {
        "CUDA"
    }
    fn prepare(&mut self, plan: &Plan) -> Result<()> {
        // Same buffers, same order as `Layout::device_buffers` in the planner.
        let n = plan.band_pixels_max() as usize;
        let chunk = plan.chunk_frames;
        let d = self.dev;
        self.params = Some(FrameParams {
            weights: d.alloc_zeros(chunk)?,
            scales: d.alloc_zeros(chunk)?,
            offsets: d.alloc_zeros(chunk)?,
        });
        let stack_frames = if plan.algorithm.needs_all_frames() {
            plan.frames
        } else {
            chunk
        };
        let len = stack_frames
            .checked_mul(n)
            .ok_or(overflow("device stack length"))?;
        self.data = Some(d.alloc_zeros(len)?);
        match plan.algorithm {
            Algorithm::Mean => {
                self.mean = Some(MeanBuffers {
                    sum: d.alloc_zeros(n)?,
                    wsum: d.alloc_zeros(n)?,
                    count: d.alloc_zeros(n)?,
                    out: d.alloc_zeros(n)?,
                })
            }
            Algorithm::SigmaClip { .. } | Algorithm::Median => {
                self.sigma = Some(SigmaOutputs::alloc(d, n)?)
            }
        }
        if let InputMode::DeviceDecoded(fmt) = plan.input {
            let bytes = len
                .checked_mul(fmt.bytes())
                .ok_or(overflow("device raw length"))?;
            self.raw = Some((d.alloc_zeros(bytes)?, DecodeParams::alloc(d, chunk)?));
        }
        Ok(())
    }
    fn alloc_pinned(&self, bytes: usize) -> Option<Result<PinnedBuffer>> {
        Some(self.dev.alloc_pinned(bytes))
    }
    fn begin_band(&mut self, n: usize, cal: Option<BandCalib<'_>>) -> Result<()> {
        let d = self.dev;
        if let Some(m) = self.mean.as_mut() {
            d.zero(&mut m.sum)?;
            d.zero(&mut m.wsum)?;
            d.zero(&mut m.count)?;
        }
        if let Some(c) = cal {
            if self.cal.is_none() {
                // Allocated on the first band, sized for the largest band of the plan.
                let cap = self
                    .mean
                    .as_ref()
                    .map(|m| m.out.len())
                    .or(self.sigma.as_ref().map(|s| s.values.len()))
                    .unwrap_or(n);
                self.cal = Some(CalibBand::alloc(d, cap, c.sub.is_some(), c.div.is_some())?);
            }
            let cb = self.cal.as_mut().expect("allocated above");
            let t0 = Instant::now();
            if let Some(s) = c.sub {
                d.upload(&s[..n], &mut cb.sub)?;
            }
            if let Some(v) = c.div {
                d.upload(&v[..n], &mut cb.div)?;
            }
            self.floor = c.floor;
            self.t.upload_s += t0.elapsed().as_secs_f64();
        }
        Ok(())
    }
    fn process(
        &mut self,
        chunk: ChunkIn<'_>,
        p: FrameParamsRef<'_>,
        frames: usize,
        n: usize,
        alg: Algorithm,
        last: bool,
        out: &mut BandResult,
    ) -> Result<()> {
        let d = self.dev;
        let data = self
            .data
            .as_mut()
            .expect("prepare() allocates the stack buffer");
        let fp = self
            .params
            .as_mut()
            .expect("prepare() allocates frame parameters");
        let (frames_u, n_u) = (frames as u32, n as u64);
        // 1. Transfer.
        let t0 = Instant::now();
        let raw_fmt = match chunk {
            ChunkIn::Decoded(v) => {
                d.upload(&v[..frames * n], data)?;
                d.synchronize()?;
                None
            }
            ChunkIn::Raw {
                bytes,
                format,
                bzero,
                bscale,
                blank,
            } => {
                let (rbuf, dp) = self.raw.as_mut().ok_or_else(|| {
                    PhotonError::InvalidParameter("raw input without device raw buffers".into())
                })?;
                let len = frames * n * format.bytes();
                match bytes {
                    RawBytes::Pinned(pb, l) => d.upload_pinned(pb, l.min(len), rbuf)?,
                    RawBytes::Heap(b) => {
                        d.upload(&b[..len], rbuf)?;
                        d.synchronize()?;
                    }
                }
                dp.upload(d, bzero, bscale, blank)?;
                Some(format)
            }
        };
        d.upload(p.weights, &mut fp.weights)?;
        d.upload(p.scales, &mut fp.scales)?;
        d.upload(p.offsets, &mut fp.offsets)?;
        self.t.upload_s += t0.elapsed().as_secs_f64();
        // 2. Decode, calibrate, combine.
        let t1 = Instant::now();
        if let (Some(fmt), Some((rbuf, dp))) = (raw_fmt, self.raw.as_ref()) {
            d.decode(fmt, rbuf, data, dp, frames_u, n_u)?;
        }
        if let Some(cb) = &self.cal {
            d.calibrate(data, cb, self.floor, frames_u, n_u)?;
        }
        let fp = self.params.as_ref().expect("params");
        match alg {
            Algorithm::Mean => {
                let m = self.mean.as_mut().expect("mean buffers");
                d.mean_accumulate(
                    data,
                    fp,
                    &mut m.sum,
                    &mut m.wsum,
                    &mut m.count,
                    frames_u,
                    n_u,
                )?;
                if last {
                    d.mean_finalize(&m.sum, &m.wsum, &mut m.out, n_u)?;
                }
            }
            Algorithm::SigmaClip {
                klow,
                khigh,
                max_iter,
            } => {
                let s = self.sigma.as_mut().expect("sigma buffers");
                d.sigma_clip(data, fp, s, frames_u, n_u, klow, khigh, max_iter)?;
            }
            Algorithm::Median => {
                let s = self.sigma.as_mut().expect("median buffers");
                d.median(data, fp, s, frames_u, n_u)?;
            }
        }
        d.synchronize()?;
        self.t.kernel_s += t1.elapsed().as_secs_f64();
        // 3. Results.
        if last {
            let t2 = Instant::now();
            match alg {
                Algorithm::Mean => {
                    let m = self.mean.as_ref().expect("mean buffers");
                    out.resize(n, false);
                    d.download(&m.out, &mut out.values[..n])?;
                    d.download(&m.count, &mut out.kept[..n])?;
                }
                Algorithm::SigmaClip { .. } => {
                    let s = self.sigma.as_ref().expect("sigma buffers");
                    out.resize(n, true);
                    d.download(&s.values, &mut out.values[..n])?;
                    d.download(&s.rej_low, &mut out.rej_low[..n])?;
                    d.download(&s.rej_high, &mut out.rej_high[..n])?;
                    d.download(&s.kept, &mut out.kept[..n])?;
                }
                Algorithm::Median => {
                    let s = self.sigma.as_ref().expect("median buffers");
                    out.resize(n, false);
                    d.download(&s.values, &mut out.values[..n])?;
                    d.download(&s.kept, &mut out.kept[..n])?;
                }
            }
            self.t.download_s += t2.elapsed().as_secs_f64();
        }
        Ok(())
    }
    fn timings(&self) -> BackendTimings {
        self.t
    }
}
