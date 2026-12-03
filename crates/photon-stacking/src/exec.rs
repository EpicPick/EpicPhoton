use crate::backend::{BackendTimings, BandBackend, BandCalib, BandResult, ChunkIn, RawBytes};
use crate::plan::{Algorithm, InputMode, Plan, StackParams};
use crossbeam_channel::{Receiver, Sender, bounded};
use photon_core::{Band, CancelToken, FrameInfo, ImageF32, PhotonError, Result};
use photon_cpu::FrameParamsRef;
use photon_cuda::PinnedBuffer;
use photon_io::FitsReader;
use photon_io::source::ImageReader;
use photon_resources::{Ledger, Reservation};
use rayon::prelude::*;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Readers kept open across bands up to this many frames; above, each band reopens files
/// (bounded handles, no frame-count limit).
const MAX_CACHED_READERS: usize = 1024;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub done_units: u64,
    pub total_units: u64,
    pub bands_done: u64,
    pub bands_total: u64,
    pub bytes_read: u64,
    pub elapsed_s: f64,
    /// `None` until enough units have completed to extrapolate.
    pub eta_s: Option<f64>,
    /// Name of the current stage when a job has several (preparation, then stacking).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RunStats {
    pub backend: String,
    pub input: String,
    pub pinned: bool,
    pub calibration: Option<String>,
    pub elapsed_s: f64,
    pub bytes_read: u64,
    /// Wall time the compute thread waited for the reader (I/O-bound indicator).
    pub wait_s: f64,
    /// Wall time the compute thread spent in the backend.
    pub compute_s: f64,
    pub phases: BackendTimings,
    pub units: u64,
    pub vram_peak: Option<u64>,
    pub ram_staging_peak: u64,
}

pub struct StackOutput {
    pub image: ImageF32,
    /// Samples averaged per output pixel.
    pub kept: Vec<u32>,
    pub rej_low: Option<Vec<u32>>,
    pub rej_high: Option<Vec<u32>>,
    pub stats: RunStats,
}

enum Mem {
    F32(Vec<f32>),
    Bytes(Vec<u8>),
    Pinned(PinnedBuffer),
}

struct Staging {
    mem: Mem,
    _reservation: Reservation,
}

impl Staging {
    fn bytes_mut(&mut self) -> &mut [u8] {
        match &mut self.mem {
            Mem::Bytes(v) => v,
            Mem::Pinned(p) => p.as_mut_bytes(),
            Mem::F32(_) => &mut [],
        }
    }
}

struct Item {
    band: usize,
    first: usize,
    frames: usize,
    n: usize,
    buf: Staging,
    bytes: u64,
}

/// Masters in memory for the whole run (one image each), sliced per band.
struct Masters {
    sub: Option<ImageF32>,
    div: Option<ImageF32>,
    floor: f32,
}

fn load_master(path: &Path, plan: &Plan) -> Result<ImageF32> {
    let mut r = FitsReader::open(path)?;
    if r.header.geometry != plan.geometry {
        return Err(PhotonError::Incompatible(format!(
            "master {} is {} but the frames are {}",
            path.display(),
            r.header.geometry,
            plan.geometry
        )));
    }
    let mut img = ImageF32::new_nan(r.header.geometry)?;
    for c in 0..r.header.geometry.channels {
        r.read_plane(c, img.plane_mut(c))?;
    }
    Ok(img)
}

/// Copies a band's pixels out of a full image.
fn band_slice(img: &ImageF32, band: &Band, out: &mut Vec<f32>) {
    let g = img.geometry;
    out.clear();
    let plane = img.plane(band.channel);
    for r in 0..band.rows {
        let start = ((band.y0 + r) * g.width + band.x0) as usize;
        out.extend_from_slice(&plane[start..start + band.cols as usize]);
    }
}

/// Produces the samples of a band for a run of frames, in place of reading them from the frame
/// files: the streamed preparation (ADR-012) calibrates, demosaics, reprojects and normalises
/// each band on the fly, so no aligned intermediate is written. Host-decoded plans only.
pub trait BandSource: Sync {
    /// Fills `out` (`count` frames × the band's pixels, frame-major) with frames
    /// `first..first + count` of the plan; returns the bytes read from disk.
    fn fill(&self, band: &Band, first: usize, count: usize, out: &mut [f32]) -> Result<u64>;
}

/// Runs `plan` on `backend`. Reading runs on a producer thread (parallel reads per chunk)
/// feeding a bounded queue; the calling thread drives the backend. Cancellation is checked
/// between units of work. Staging buffers are reserved on `ram_ledger`.
#[allow(clippy::too_many_arguments)]
pub fn execute(
    plan: &Plan,
    frames: &[FrameInfo],
    params: &StackParams,
    backend: &mut dyn BandBackend,
    ram_ledger: &Arc<Ledger>,
    vram_ledger: Option<&Arc<Ledger>>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<StackOutput> {
    execute_with_source(
        plan,
        frames,
        params,
        backend,
        None,
        ram_ledger,
        vram_ledger,
        cancel,
        progress,
    )
}

/// [`execute`] with the samples produced by `source` instead of read from the files of
/// `frames` (which still give the geometry and the count).
#[allow(clippy::too_many_arguments)]
pub fn execute_with_source(
    plan: &Plan,
    frames: &[FrameInfo],
    params: &StackParams,
    backend: &mut dyn BandBackend,
    source: Option<&dyn BandSource>,
    ram_ledger: &Arc<Ledger>,
    vram_ledger: Option<&Arc<Ledger>>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<StackOutput> {
    if source.is_some() && plan.input != InputMode::HostDecoded {
        return Err(PhotonError::InvalidParameter(
            "a band source needs a host-decoded plan".into(),
        ));
    }
    if frames.len() != plan.frames {
        return Err(PhotonError::InvalidParameter(
            "frame list differs from the plan".into(),
        ));
    }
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
    let start = Instant::now();
    let g = plan.geometry;
    let nf = frames.len();
    let weights = params.weights.clone().unwrap_or_else(|| vec![1.0; nf]);
    let scales = params.scales.clone().unwrap_or_else(|| vec![1.0; nf]);
    let offsets = params.offsets.clone().unwrap_or_else(|| vec![0.0f32; nf]);
    let bzero: Vec<f64> = frames.iter().map(|f| f.bzero).collect();
    let bscale: Vec<f64> = frames.iter().map(|f| f.bscale).collect();
    let blank: Vec<Option<i64>> = frames.iter().map(|f| f.blank).collect();
    let sigma = matches!(plan.algorithm, Algorithm::SigmaClip { .. });

    // Output image and maps, reserved on the RAM ledger like every large host buffer.
    let samples = g.samples_usize()?;
    let _out_res = ram_ledger.reserve((samples * if sigma { 16 } else { 8 }) as u64)?;
    let mut image = ImageF32::new_nan(g)?;
    let mut kept = vec![0u32; samples];
    let (mut rej_low, mut rej_high) = if sigma {
        (vec![0u32; samples], vec![0u32; samples])
    } else {
        (Vec::new(), Vec::new())
    };

    // Calibration masters.
    let cal = params.calibration.as_ref().filter(|c| !c.is_empty());
    let masters = match cal {
        Some(c) => {
            let bytes =
                (u64::from(c.subtract().is_some()) + u64::from(c.flat.is_some())) * g.bytes(4)?;
            let reservation = ram_ledger.reserve(bytes)?;
            let sub = c
                .subtract()
                .map(|m| load_master(&m.path, plan))
                .transpose()?;
            let div = c
                .flat
                .as_ref()
                .map(|m| load_master(&m.path, plan))
                .transpose()?;
            Some((
                Masters {
                    sub,
                    div,
                    floor: c.floor(),
                },
                reservation,
            ))
        }
        None => None,
    };

    backend.prepare(plan)?;
    let band_px = plan.band_pixels_max() as usize;
    let chunk_len = plan
        .chunk_frames
        .checked_mul(band_px)
        .ok_or(PhotonError::Overflow {
            what: "staging length",
        })?;
    let staging_bytes =
        chunk_len
            .checked_mul(plan.staging_sample_bytes)
            .ok_or(PhotonError::Overflow {
                what: "staging bytes",
            })?;
    let (free_tx, free_rx) = bounded::<Staging>(plan.staging_buffers);
    let mut pinned = false;
    for _ in 0..plan.staging_buffers {
        let reservation = ram_ledger.reserve(staging_bytes as u64)?;
        let mem = match plan.input {
            InputMode::HostDecoded => Mem::F32(vec![0.0; chunk_len]),
            InputMode::DeviceDecoded(_) => match plan
                .pinned
                .then(|| backend.alloc_pinned(staging_bytes))
                .flatten()
            {
                Some(Ok(p)) => {
                    pinned = true;
                    Mem::Pinned(p)
                }
                // Page-locking can fail under OS limits: fall back to pageable memory (same data,
                // slower transfer) and report it in the statistics.
                Some(Err(e)) => {
                    tracing::warn!("pinned staging unavailable ({e}); using pageable memory");
                    Mem::Bytes(vec![0; staging_bytes])
                }
                None => Mem::Bytes(vec![0; staging_bytes]),
            },
        };
        free_tx
            .send(Staging {
                mem,
                _reservation: reservation,
            })
            .expect("channel open");
    }
    let (full_tx, full_rx) = bounded::<Result<Item>>(plan.staging_buffers.saturating_sub(2).max(1));
    let readers: Vec<Mutex<Option<ImageReader>>> = if nf <= MAX_CACHED_READERS {
        (0..nf).map(|_| Mutex::new(None)).collect()
    } else {
        Vec::new()
    };

    let total_units = plan.units_of_work();
    let mut p = Progress {
        total_units,
        bands_total: plan.bands.len() as u64,
        ..Default::default()
    };
    let mut stats = RunStats {
        backend: backend.name().into(),
        input: plan.input_label.clone(),
        calibration: cal.map(|c| c.describe()),
        ..Default::default()
    };
    let mut result = BandResult::default();
    let (mut sub_band, mut div_band) = (Vec::new(), Vec::new());

    let outcome = std::thread::scope(|scope| -> Result<()> {
        let producer_cancel = cancel.clone();
        let readers = &readers;
        scope.spawn(move || {
            produce(
                plan,
                frames,
                source,
                readers,
                free_rx,
                full_tx,
                &producer_cancel,
            )
        });
        let mut consume = || -> Result<()> {
            loop {
                let wait = Instant::now();
                let Ok(item) = full_rx.recv() else {
                    return Ok(());
                };
                stats.wait_s += wait.elapsed().as_secs_f64();
                let mut item = item?;
                cancel.check()?;
                let compute = Instant::now();
                let band = plan.bands[item.band];
                if item.first == 0 {
                    let bc = match &masters {
                        Some((m, _)) => {
                            if let Some(s) = &m.sub {
                                band_slice(s, &band, &mut sub_band);
                            }
                            if let Some(d) = &m.div {
                                band_slice(d, &band, &mut div_band);
                            }
                            Some(BandCalib {
                                sub: m.sub.as_ref().map(|_| &sub_band[..]),
                                div: m.div.as_ref().map(|_| &div_band[..]),
                                floor: m.floor,
                            })
                        }
                        None => None,
                    };
                    backend.begin_band(item.n, bc)?;
                }
                let range = item.first..item.first + item.frames;
                let fp = FrameParamsRef {
                    weights: &weights[range.clone()],
                    scales: &scales[range.clone()],
                    offsets: &offsets[range.clone()],
                };
                let last = item.first + item.frames == nf;
                let raw_len = item.frames * item.n * plan.staging_sample_bytes;
                let chunk = match (&mut item.buf.mem, plan.input) {
                    (Mem::F32(v), _) => ChunkIn::Decoded(&mut v[..item.frames * item.n]),
                    (Mem::Bytes(v), InputMode::DeviceDecoded(format)) => ChunkIn::Raw {
                        bytes: RawBytes::Heap(&v[..raw_len]),
                        format,
                        bzero: &bzero[range.clone()],
                        bscale: &bscale[range.clone()],
                        blank: &blank[range.clone()],
                    },
                    (Mem::Pinned(pb), InputMode::DeviceDecoded(format)) => ChunkIn::Raw {
                        bytes: RawBytes::Pinned(pb, raw_len),
                        format,
                        bzero: &bzero[range.clone()],
                        bscale: &bscale[range.clone()],
                        blank: &blank[range.clone()],
                    },
                    _ => {
                        return Err(PhotonError::InvalidParameter(
                            "staging does not match the input mode".into(),
                        ));
                    }
                };
                backend.process(
                    chunk,
                    fp,
                    item.frames,
                    item.n,
                    plan.algorithm,
                    last,
                    &mut result,
                )?;
                stats.compute_s += compute.elapsed().as_secs_f64();
                p.bytes_read += item.bytes;
                let _ = free_tx.send(item.buf);
                if last {
                    scatter(
                        &band,
                        g.width,
                        g.height,
                        &result,
                        &mut image.data,
                        &mut kept,
                        sigma.then_some((&mut rej_low, &mut rej_high)),
                    );
                    p.bands_done += 1;
                }
                p.done_units += 1;
                p.elapsed_s = start.elapsed().as_secs_f64();
                p.eta_s = (p.done_units >= 2 && p.elapsed_s > 0.5).then(|| {
                    p.elapsed_s / p.done_units as f64 * (p.total_units - p.done_units) as f64
                });
                progress(&p);
                if p.done_units == total_units {
                    return Ok(());
                }
            }
        };
        let r = consume();
        drop(consume);
        // Unblock and stop the producer whatever happened: it may wait on either channel.
        drop(full_rx);
        drop(free_tx);
        r
    });
    outcome?;
    if p.done_units != total_units {
        cancel.check()?;
        return Err(PhotonError::Cancelled);
    }
    stats.elapsed_s = start.elapsed().as_secs_f64();
    stats.bytes_read = p.bytes_read;
    stats.units = p.done_units;
    stats.pinned = pinned;
    stats.phases = backend.timings();
    stats.vram_peak = vram_ledger.map(|l| l.snapshot().peak);
    stats.ram_staging_peak = ram_ledger.snapshot().peak;
    Ok(StackOutput {
        image,
        kept,
        rej_low: sigma.then_some(rej_low),
        rej_high: sigma.then_some(rej_high),
        stats,
    })
}

fn produce(
    plan: &Plan,
    frames: &[FrameInfo],
    source: Option<&dyn BandSource>,
    readers: &[Mutex<Option<ImageReader>>],
    free: Receiver<Staging>,
    full: Sender<Result<Item>>,
    cancel: &CancelToken,
) {
    let raw = matches!(plan.input, InputMode::DeviceDecoded(_));
    let bps = plan.staging_sample_bytes;
    for (bi, band) in plan.bands.iter().enumerate() {
        let n = match band.pixels_usize() {
            Ok(n) => n,
            Err(e) => {
                let _ = full.send(Err(e));
                return;
            }
        };
        let mut first = 0;
        while first < frames.len() {
            if cancel.is_cancelled() {
                return;
            }
            let Ok(mut buf) = free.recv() else { return };
            let count = plan.chunk_frames.min(frames.len() - first);
            let chunk = &frames[first..first + count];
            let res: Result<u64> = if raw {
                buf.bytes_mut()[..count * n * bps]
                    .par_chunks_mut(n * bps)
                    .zip(chunk.par_iter().enumerate())
                    .map(|(dst, (k, f))| {
                        with_reader(f, readers.get(first + k), plan, |r| {
                            r.read_band_raw(band, dst)
                        })
                        .map(|_| (n * bps) as u64)
                    })
                    .try_reduce(|| 0, |a, b| Ok(a + b))
            } else {
                let Mem::F32(v) = &mut buf.mem else {
                    let _ = full.send(Err(PhotonError::InvalidParameter(
                        "staging does not match the input mode".into(),
                    )));
                    return;
                };
                match source {
                    Some(s) => s.fill(band, first, count, &mut v[..count * n]),
                    None => v[..count * n]
                        .par_chunks_mut(n)
                        .zip(chunk.par_iter().enumerate())
                        .map(|(dst, (k, f))| {
                            with_reader(f, readers.get(first + k), plan, |r| r.read_band(band, dst))
                                .map(|_| n as u64 * f.band_bytes_per_sample())
                        })
                        .try_reduce(|| 0, |a, b| Ok(a + b)),
                }
            };
            let msg = res.map(|bytes| Item {
                band: bi,
                first,
                frames: count,
                n,
                buf,
                bytes,
            });
            let failed = msg.is_err();
            if full.send(msg).is_err() || failed {
                return;
            }
            first += count;
        }
    }
}

/// Opens (or reuses) the frame's reader, after checking that the file still matches what was
/// imported: geometry, sample format and scaling. Device decoding relies on them.
fn with_reader(
    f: &FrameInfo,
    cached: Option<&Mutex<Option<ImageReader>>>,
    plan: &Plan,
    op: impl FnOnce(&mut ImageReader) -> Result<()>,
) -> Result<()> {
    let open = || -> Result<ImageReader> {
        let r = ImageReader::open(&f.path)?;
        let h = r.frame_info(f.id);
        if h.geometry != plan.geometry
            || h.sample != f.sample
            || h.bzero != f.bzero
            || h.bscale != f.bscale
            || h.blank != f.blank
            || h.band_read_factor != f.band_read_factor
        {
            return Err(PhotonError::Incompatible(format!(
                "{} changed since import; import the folder again",
                f.path.display()
            )));
        }
        Ok(r)
    };
    match cached {
        Some(slot) => {
            let mut guard = slot
                .lock()
                .map_err(|_| PhotonError::InvalidParameter("reader lock poisoned".into()))?;
            if guard.is_none() {
                *guard = Some(open()?);
            }
            op(guard.as_mut().expect("just opened"))
        }
        None => op(&mut open()?),
    }
}

fn scatter(
    band: &Band,
    w: u64,
    h: u64,
    r: &BandResult,
    image: &mut [f32],
    kept: &mut [u32],
    maps: Option<(&mut Vec<u32>, &mut Vec<u32>)>,
) {
    let cols = band.cols as usize;
    let mut maps = maps;
    for row in 0..band.rows as usize {
        let dst = ((u64::from(band.channel) * h + band.y0 + row as u64) * w + band.x0) as usize;
        let src = row * cols;
        image[dst..dst + cols].copy_from_slice(&r.values[src..src + cols]);
        kept[dst..dst + cols].copy_from_slice(&r.kept[src..src + cols]);
        if let Some((lo, hi)) = maps.as_mut() {
            lo[dst..dst + cols].copy_from_slice(&r.rej_low[src..src + cols]);
            hi[dst..dst + cols].copy_from_slice(&r.rej_high[src..src + cols]);
        }
    }
}
