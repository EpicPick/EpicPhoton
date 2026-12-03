//! EpicPhoton CUDA backend.
//!
//! One [`CudaDevice`] owns a CUDA context and stream and is used from one worker thread
//! (ADR-001 §4: a dedicated worker per GPU, never the UI thread or the async executor).
//! Device memory is only obtained through [`CudaDevice::alloc_zeros`], which reserves the
//! bytes on the device's [`Ledger`] first: an allocation past the job's budget fails before
//! `cuMemAlloc` is called, and the bytes are released when the [`DeviceBuffer`] drops.
//!
//! Kernels live in `kernels/stacking/stack.cu`, compiled to PTX by nvcc (see `build.rs`) and
//! JIT-compiled by the driver for the installed GPU when the module loads.

use cudarc::driver::{
    CudaContext, CudaFunction, CudaSlice, CudaStream, DeviceRepr, LaunchConfig, PushKernelArg,
    ValidAsZeroBits,
};
use cudarc::nvrtc::Ptx;
use photon_core::units::MIB;
use photon_core::{PhotonError, Result};
use photon_resources::{Ledger, Reservation};
use std::sync::Arc;

/// PTX of the stacking kernels (nvcc output, see build.rs).
pub const STACK_PTX: &str = include_str!(concat!(env!("OUT_DIR"), "/stack.ptx"));
/// PTX of the preparation kernels (demosaicing, luminance, reprojection).
pub const PREPARE_PTX: &str = include_str!(concat!(env!("OUT_DIR"), "/prepare.ptx"));
/// `"nvcc"` when this build compiled the kernels, `"committed"` when it used the checked-in PTX.
pub const PTX_SOURCE: &str = env!("EPICPHOTON_PTX_SOURCE");

/// Device allocations are accounted in 2 MiB granules, the large-allocation granularity of
/// the CUDA driver, so the ledger never under-counts what `cuMemAlloc` takes.
pub const ALLOC_GRANULE: u64 = 2 * MIB;

pub fn granule_bytes(bytes: u64) -> u64 {
    bytes.div_ceil(ALLOC_GRANULE).max(1) * ALLOC_GRANULE
}

pub(crate) fn cuda_err(e: impl std::fmt::Debug) -> PhotonError {
    PhotonError::Cuda(format!("{e:?}"))
}

/// Static facts about the device, read at open.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub ordinal: usize,
    pub name: String,
    pub compute_capability: (i32, i32),
    pub total_mem: u64,
    pub multiprocessors: u32,
    /// Free device memory right after the context and module were created.
    pub free_after_init: u64,
    pub ptx_source: &'static str,
}

#[derive(Clone)]
struct Kernels {
    mean_accumulate: CudaFunction,
    mean_finalize: CudaFunction,
    sigma_clip: CudaFunction,
    median: CudaFunction,
    decode_u8: CudaFunction,
    decode_i16: CudaFunction,
    decode_i32: CudaFunction,
    decode_f32: CudaFunction,
    calibrate: CudaFunction,
    saxpy: CudaFunction,
    demosaic_bilinear: CudaFunction,
    demosaic_window: CudaFunction,
    luminance3: CudaFunction,
    warp: CudaFunction,
}

/// A CUDA device with a context, a stream, the loaded kernels and an allocation ledger.
pub struct CudaDevice {
    ctx: Arc<CudaContext>,
    stream: Arc<CudaStream>,
    kernels: Kernels,
    ledger: Arc<Ledger>,
    info: DeviceInfo,
}

/// A device buffer whose bytes are held on the device ledger until it drops.
pub struct DeviceBuffer<T> {
    slice: CudaSlice<T>,
    len: usize,
    _reservation: Reservation,
}

impl<T> DeviceBuffer<T> {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// True when the NVIDIA driver library (`nvcuda.dll` / `libcuda.so`) can be loaded.
pub fn driver_present() -> bool {
    // SAFETY: only tries to load the library, calls nothing in it.
    unsafe { cudarc::driver::sys::is_culib_present() }
}

pub fn device_count() -> Result<usize> {
    if !driver_present() {
        return Err(PhotonError::BackendUnavailable(
            "NVIDIA driver library not found".into(),
        ));
    }
    let n = std::panic::catch_unwind(CudaContext::device_count)
        .map_err(|_| {
            PhotonError::BackendUnavailable(
                "the CUDA driver is missing required entry points (driver too old?)".into(),
            )
        })?
        .map_err(cuda_err)?;
    Ok(n.max(0) as usize)
}

impl CudaDevice {
    /// Opens device `ordinal` with a VRAM ledger of `vram_budget` bytes.
    pub fn open(ordinal: usize, vram_budget: u64) -> Result<CudaDevice> {
        if device_count()? <= ordinal {
            return Err(PhotonError::BackendUnavailable(format!(
                "no CUDA device {ordinal}"
            )));
        }
        let ctx = std::panic::catch_unwind(|| CudaContext::new(ordinal))
            .map_err(|_| {
                PhotonError::BackendUnavailable("CUDA driver failed to initialise".into())
            })?
            .map_err(|e| PhotonError::BackendUnavailable(format!("cuCtxCreate failed: {e:?}")))?;
        let stream = ctx.new_stream().map_err(cuda_err)?;
        let module = ctx
            .load_module(Ptx::from_src(STACK_PTX))
            .map_err(|e| PhotonError::Cuda(format!("loading PTX module: {e:?}")))?;
        let f = |name: &str| {
            module
                .load_function(name)
                .map_err(|e| PhotonError::Cuda(format!("kernel {name}: {e:?}")))
        };
        let prep = ctx
            .load_module(Ptx::from_src(PREPARE_PTX))
            .map_err(|e| PhotonError::Cuda(format!("loading preparation PTX: {e:?}")))?;
        let g = |name: &str| {
            prep.load_function(name)
                .map_err(|e| PhotonError::Cuda(format!("kernel {name}: {e:?}")))
        };
        let kernels = Kernels {
            demosaic_bilinear: g("ep_demosaic_bilinear")?,
            demosaic_window: g("ep_demosaic_window")?,
            luminance3: g("ep_luminance3")?,
            warp: g("ep_warp")?,
            mean_accumulate: f("ep_mean_accumulate")?,
            mean_finalize: f("ep_mean_finalize")?,
            sigma_clip: f("ep_sigma_clip")?,
            median: f("ep_median")?,
            decode_u8: f("ep_decode_u8")?,
            decode_i16: f("ep_decode_i16")?,
            decode_i32: f("ep_decode_i32")?,
            decode_f32: f("ep_decode_f32")?,
            calibrate: f("ep_calibrate")?,
            saxpy: f("ep_saxpy")?,
        };
        let (free, total) = ctx.mem_get_info().map_err(cuda_err)?;
        let sms = ctx
            .attribute(
                cudarc::driver::sys::CUdevice_attribute::CU_DEVICE_ATTRIBUTE_MULTIPROCESSOR_COUNT,
            )
            .map_err(cuda_err)?;
        let info = DeviceInfo {
            ordinal,
            name: ctx.name().map_err(cuda_err)?,
            compute_capability: ctx.compute_capability().map_err(cuda_err)?,
            total_mem: total as u64,
            multiprocessors: sms.max(1) as u32,
            free_after_init: free as u64,
            ptx_source: PTX_SOURCE,
        };
        Ok(CudaDevice {
            ctx,
            stream,
            kernels,
            ledger: Ledger::new("VRAM", vram_budget),
            info,
        })
    }

    /// A handle on the same context, kernels and ledger with its own stream, for a second
    /// thread of the same job (streamed preparation feeding the stacker, ADR-012): its work
    /// overlaps the first stream's and its allocations count on the same budget.
    pub fn sibling(&self) -> Result<CudaDevice> {
        Ok(CudaDevice {
            ctx: Arc::clone(&self.ctx),
            stream: self.ctx.new_stream().map_err(cuda_err)?,
            kernels: self.kernels.clone(),
            ledger: Arc::clone(&self.ledger),
            info: self.info.clone(),
        })
    }

    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }
    pub fn ledger(&self) -> &Arc<Ledger> {
        &self.ledger
    }
    /// `(free, total)` device memory as the driver reports it now (all processes).
    pub fn mem_info(&self) -> Result<(u64, u64)> {
        let (f, t) = self.ctx.mem_get_info().map_err(cuda_err)?;
        Ok((f as u64, t as u64))
    }

    pub fn alloc_zeros<T: DeviceRepr + ValidAsZeroBits>(
        &self,
        len: usize,
    ) -> Result<DeviceBuffer<T>> {
        let bytes = (len as u64)
            .checked_mul(std::mem::size_of::<T>() as u64)
            .ok_or(PhotonError::Overflow {
                what: "device buffer bytes",
            })?;
        let reservation = self.ledger.reserve(granule_bytes(bytes))?;
        let slice = self
            .stream
            .alloc_zeros::<T>(len.max(1))
            .map_err(|e| PhotonError::Cuda(format!("cuMemAlloc of {bytes} bytes failed: {e:?}")))?;
        Ok(DeviceBuffer {
            slice,
            len,
            _reservation: reservation,
        })
    }

    pub fn upload<T: DeviceRepr>(&self, src: &[T], dst: &mut DeviceBuffer<T>) -> Result<()> {
        if src.len() > dst.len {
            return Err(PhotonError::InvalidParameter(format!(
                "upload of {} into buffer of {}",
                src.len(),
                dst.len
            )));
        }
        let mut view = dst.slice.slice_mut(0..src.len());
        self.stream.memcpy_htod(src, &mut view).map_err(cuda_err)
    }

    pub fn download<T: DeviceRepr>(&self, src: &DeviceBuffer<T>, dst: &mut [T]) -> Result<()> {
        if dst.len() > src.len {
            return Err(PhotonError::InvalidParameter(format!(
                "download of {} from buffer of {}",
                dst.len(),
                src.len
            )));
        }
        let view = src.slice.slice(0..dst.len());
        self.stream.memcpy_dtoh(&view, dst).map_err(cuda_err)?;
        self.synchronize()
    }

    pub fn zero<T: DeviceRepr + ValidAsZeroBits>(&self, buf: &mut DeviceBuffer<T>) -> Result<()> {
        self.stream.memset_zeros(&mut buf.slice).map_err(cuda_err)
    }

    pub fn synchronize(&self) -> Result<()> {
        self.stream.synchronize().map_err(cuda_err)
    }

    /// Records a timing event at the current end of this device's stream.
    pub fn mark(&self) -> Result<GpuEvent> {
        let flags = cudarc::driver::sys::CUevent_flags::CU_EVENT_DEFAULT;
        Ok(GpuEvent(
            self.stream.record_event(Some(flags)).map_err(cuda_err)?,
        ))
    }

    pub(crate) fn launch_cfg(&self, n: u64) -> LaunchConfig {
        const BLOCK: u32 = 256;
        let wanted = n.div_ceil(u64::from(BLOCK)).max(1);
        // Grid-stride kernels: enough blocks to fill the GPU, no more.
        let cap = u64::from(self.info.multiprocessors) * 32;
        LaunchConfig {
            grid_dim: (wanted.min(cap) as u32, 1, 1),
            block_dim: (BLOCK, 1, 1),
            shared_mem_bytes: 0,
        }
    }

    /// `y = a·x + y` (phase-0 smoke kernel).
    pub fn saxpy(&self, a: f32, x: &DeviceBuffer<f32>, y: &mut DeviceBuffer<f32>) -> Result<()> {
        let n = x.len.min(y.len) as u64;
        let mut b = self.stream.launch_builder(&self.kernels.saxpy);
        b.arg(&a).arg(&x.slice).arg(&mut y.slice).arg(&n);
        // SAFETY: argument list matches `ep_saxpy(float, const float*, float*, uint64_t)` and both
        // buffers hold at least `n` elements.
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }

    /// Adds `frames` band slices of `chunk` (frame-major, stride `n`) into the accumulators.
    #[allow(clippy::too_many_arguments)]
    pub fn mean_accumulate(
        &self,
        chunk: &DeviceBuffer<f32>,
        frame_params: &FrameParams,
        sum: &mut DeviceBuffer<f64>,
        wsum: &mut DeviceBuffer<f64>,
        count: &mut DeviceBuffer<u32>,
        frames: u32,
        n: u64,
    ) -> Result<()> {
        check_capacity(chunk.len, u64::from(frames) * n)?;
        check_capacity(sum.len.min(wsum.len).min(count.len), n)?;
        check_capacity(frame_params.len(), u64::from(frames))?;
        let mut b = self.stream.launch_builder(&self.kernels.mean_accumulate);
        b.arg(&chunk.slice)
            .arg(&frame_params.weights.slice)
            .arg(&frame_params.scales.slice)
            .arg(&frame_params.offsets.slice)
            .arg(&mut sum.slice)
            .arg(&mut wsum.slice)
            .arg(&mut count.slice)
            .arg(&frames)
            .arg(&n);
        // SAFETY: matches `ep_mean_accumulate` and every buffer was checked to hold the
        // elements the kernel indexes.
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }

    pub fn mean_finalize(
        &self,
        sum: &DeviceBuffer<f64>,
        wsum: &DeviceBuffer<f64>,
        out: &mut DeviceBuffer<f32>,
        n: u64,
    ) -> Result<()> {
        check_capacity(sum.len.min(wsum.len).min(out.len), n)?;
        let mut b = self.stream.launch_builder(&self.kernels.mean_finalize);
        b.arg(&sum.slice)
            .arg(&wsum.slice)
            .arg(&mut out.slice)
            .arg(&n);
        // SAFETY: matches `ep_mean_finalize`; capacities checked above.
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sigma_clip(
        &self,
        stack: &DeviceBuffer<f32>,
        frame_params: &FrameParams,
        out: &mut SigmaOutputs,
        frames: u32,
        n: u64,
        klow: f32,
        khigh: f32,
        max_iter: u32,
    ) -> Result<()> {
        check_capacity(stack.len, u64::from(frames) * n)?;
        check_capacity(
            out.values
                .len
                .min(out.rej_low.len)
                .min(out.rej_high.len)
                .min(out.kept.len),
            n,
        )?;
        check_capacity(frame_params.len(), u64::from(frames))?;
        let mut b = self.stream.launch_builder(&self.kernels.sigma_clip);
        b.arg(&stack.slice)
            .arg(&frame_params.weights.slice)
            .arg(&frame_params.scales.slice)
            .arg(&frame_params.offsets.slice)
            .arg(&mut out.values.slice)
            .arg(&mut out.rej_low.slice)
            .arg(&mut out.rej_high.slice)
            .arg(&mut out.kept.slice)
            .arg(&frames)
            .arg(&n)
            .arg(&klow)
            .arg(&khigh)
            .arg(&max_iter);
        // SAFETY: matches `ep_sigma_clip`; capacities checked above.
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }

    /// Exact per-pixel median of `frames` band slices. Reorders `stack` in place.
    pub fn median(
        &self,
        stack: &mut DeviceBuffer<f32>,
        frame_params: &FrameParams,
        out: &mut SigmaOutputs,
        frames: u32,
        n: u64,
    ) -> Result<()> {
        check_capacity(stack.len, u64::from(frames) * n)?;
        check_capacity(out.values.len.min(out.kept.len), n)?;
        check_capacity(frame_params.len(), u64::from(frames))?;
        let mut b = self.stream.launch_builder(&self.kernels.median);
        b.arg(&mut stack.slice)
            .arg(&frame_params.scales.slice)
            .arg(&frame_params.offsets.slice)
            .arg(&mut out.values.slice)
            .arg(&mut out.kept.slice)
            .arg(&frames)
            .arg(&n);
        // SAFETY: matches `ep_median(float*, const float*, const float*, float*, uint32_t*,
        // uint32_t, uint64_t)`; `stack` holds frames·n elements and the outputs n (checked above).
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }
}

/// A point in a stream's work ([`CudaDevice::mark`]), for measuring device time.
pub struct GpuEvent(cudarc::driver::CudaEvent);

impl GpuEvent {
    /// Device seconds between `start` and this event; waits for both to complete.
    pub fn secs_since(&self, start: &GpuEvent) -> Result<f64> {
        Ok(f64::from(start.0.elapsed_ms(&self.0).map_err(cuda_err)?) * 1e-3)
    }
}

fn check_capacity(have: usize, need: u64) -> Result<()> {
    if (have as u64) < need {
        return Err(PhotonError::InvalidParameter(format!(
            "device buffer holds {have} elements, kernel needs {need}"
        )));
    }
    Ok(())
}

/// Per-frame weight and normalisation (`value = x·scale + offset`) uploaded once per job.
pub struct FrameParams {
    pub weights: DeviceBuffer<f32>,
    pub scales: DeviceBuffer<f32>,
    pub offsets: DeviceBuffer<f32>,
}

impl FrameParams {
    pub fn upload(
        dev: &CudaDevice,
        weights: &[f32],
        scales: &[f32],
        offsets: &[f32],
    ) -> Result<FrameParams> {
        let n = weights.len();
        if scales.len() != n || offsets.len() != n {
            return Err(PhotonError::InvalidParameter(
                "frame parameter lengths differ".into(),
            ));
        }
        let mut p = FrameParams {
            weights: dev.alloc_zeros(n)?,
            scales: dev.alloc_zeros(n)?,
            offsets: dev.alloc_zeros(n)?,
        };
        dev.upload(weights, &mut p.weights)?;
        dev.upload(scales, &mut p.scales)?;
        dev.upload(offsets, &mut p.offsets)?;
        Ok(p)
    }
    pub fn len(&self) -> usize {
        self.weights.len
    }
    pub fn is_empty(&self) -> bool {
        self.weights.len == 0
    }
}

/// Output buffers of [`CudaDevice::sigma_clip`] for one band.
pub struct SigmaOutputs {
    pub values: DeviceBuffer<f32>,
    pub rej_low: DeviceBuffer<u32>,
    pub rej_high: DeviceBuffer<u32>,
    pub kept: DeviceBuffer<u32>,
}

impl SigmaOutputs {
    pub fn alloc(dev: &CudaDevice, n: usize) -> Result<SigmaOutputs> {
        Ok(SigmaOutputs {
            values: dev.alloc_zeros(n)?,
            rej_low: dev.alloc_zeros(n)?,
            rej_high: dev.alloc_zeros(n)?,
            kept: dev.alloc_zeros(n)?,
        })
    }
}

mod prepare;
mod transfer;
pub use transfer::{CalibBand, DecodeParams, PinnedBuffer, RawFormat};

#[cfg(test)]
mod tests;
