//! Host→device transfer of stored FITS bytes, device-side decoding and calibration.
//!
//! Uploading the stored samples instead of decoded `f32` halves PCIe traffic for 16-bit data,
//! and page-locked (pinned) staging lets the driver DMA them at full bus speed. Decoding then
//! happens on the GPU, bit-identical to `photon_io::fits::decode_samples`.

use crate::{CudaDevice, DeviceBuffer, cuda_err};
use cudarc::driver::{PinnedHostSlice, PushKernelArg};
use photon_core::{PhotonError, Result, SampleFormat};

/// Sample formats the device decoder handles. Others (64-bit) use host decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawFormat {
    U8,
    I16,
    I32,
    F32,
}

impl RawFormat {
    pub fn of(s: SampleFormat) -> Option<RawFormat> {
        Some(match s {
            SampleFormat::U8 => RawFormat::U8,
            SampleFormat::I16 => RawFormat::I16,
            SampleFormat::I32 => RawFormat::I32,
            SampleFormat::F32 => RawFormat::F32,
            SampleFormat::U16 | SampleFormat::I64 | SampleFormat::F64 => return None,
        })
    }
    pub fn bytes(self) -> usize {
        match self {
            RawFormat::U8 => 1,
            RawFormat::I16 => 2,
            RawFormat::I32 | RawFormat::F32 => 4,
        }
    }
}

/// A page-locked host buffer.
///
/// Invariant that makes the safe accessors sound: the only device operation that reads this
/// memory is [`CudaDevice::upload_pinned`], which waits for the copy to finish before
/// returning. So whenever Rust code holds `&mut self` (or `&self`), no DMA is in flight.
pub struct PinnedBuffer {
    _slice: PinnedHostSlice<u8>,
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the buffer is plain host memory owned by this value; cudarc's PinnedHostSlice is
// Send + Sync, and the raw pointer is only dereferenced through `&self`/`&mut self` under the
// invariant above.
unsafe impl Send for PinnedBuffer {}

impl PinnedBuffer {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` points to `len` bytes allocated by cuMemHostAlloc and owned by
        // `_slice`; `&mut self` is exclusive and no copy is pending (type invariant).
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: as above, shared access with no copy pending.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

/// Per-frame decoding parameters on the device, sized for a chunk.
pub struct DecodeParams {
    bzero: DeviceBuffer<f64>,
    bscale: DeviceBuffer<f64>,
    blank: DeviceBuffer<i64>,
    has_blank: DeviceBuffer<u8>,
}

impl DecodeParams {
    pub fn alloc(dev: &CudaDevice, frames: usize) -> Result<DecodeParams> {
        Ok(DecodeParams {
            bzero: dev.alloc_zeros(frames)?,
            bscale: dev.alloc_zeros(frames)?,
            blank: dev.alloc_zeros(frames)?,
            has_blank: dev.alloc_zeros(frames)?,
        })
    }
    pub fn upload(
        &mut self,
        dev: &CudaDevice,
        bzero: &[f64],
        bscale: &[f64],
        blank: &[Option<i64>],
    ) -> Result<()> {
        let b: Vec<i64> = blank.iter().map(|v| v.unwrap_or(0)).collect();
        let h: Vec<u8> = blank.iter().map(|v| u8::from(v.is_some())).collect();
        dev.upload(bzero, &mut self.bzero)?;
        dev.upload(bscale, &mut self.bscale)?;
        dev.upload(&b, &mut self.blank)?;
        dev.upload(&h, &mut self.has_blank)
    }
}

/// Master calibration slices for one band on the device. Absent terms hold one element and
/// are flagged off, so the kernel never reads them.
pub struct CalibBand {
    pub sub: DeviceBuffer<f32>,
    pub div: DeviceBuffer<f32>,
    pub has_sub: bool,
    pub has_div: bool,
}

impl CalibBand {
    pub fn alloc(dev: &CudaDevice, n: usize, has_sub: bool, has_div: bool) -> Result<CalibBand> {
        Ok(CalibBand {
            sub: dev.alloc_zeros(if has_sub { n } else { 1 })?,
            div: dev.alloc_zeros(if has_div { n } else { 1 })?,
            has_sub,
            has_div,
        })
    }
}

impl CudaDevice {
    /// Allocates `bytes` of page-locked host memory. Callers account it on their RAM ledger.
    pub fn alloc_pinned(&self, bytes: usize) -> Result<PinnedBuffer> {
        // SAFETY: cuMemHostAlloc of `bytes`; the memory is written before it is read.
        let mut slice = unsafe { self.ctx.alloc_pinned::<u8>(bytes.max(1)) }
            .map_err(|e| PhotonError::Cuda(format!("pinned allocation of {bytes} bytes: {e:?}")))?;
        let ptr = slice.as_mut_ptr().map_err(cuda_err)?;
        Ok(PinnedBuffer {
            _slice: slice,
            ptr,
            len: bytes,
        })
    }

    /// Copies the first `len` bytes of `src` into `dst` and waits for completion, so `src` may
    /// be refilled as soon as this returns.
    pub fn upload_pinned(
        &self,
        src: &PinnedBuffer,
        len: usize,
        dst: &mut DeviceBuffer<u8>,
    ) -> Result<()> {
        if len > src.len || len > dst.len {
            return Err(PhotonError::InvalidParameter(format!(
                "pinned upload of {len} bytes from {} into {}",
                src.len, dst.len
            )));
        }
        let mut view = dst.slice.slice_mut(0..len);
        self.stream
            .memcpy_htod(&src.as_bytes()[..len], &mut view)
            .map_err(cuda_err)?;
        self.synchronize()
    }

    /// Decodes `frames × n` stored samples in `raw` into physical values in `out`.
    #[allow(clippy::too_many_arguments)]
    pub fn decode(
        &self,
        fmt: RawFormat,
        raw: &DeviceBuffer<u8>,
        out: &mut DeviceBuffer<f32>,
        p: &DecodeParams,
        frames: u32,
        n: u64,
    ) -> Result<()> {
        let total = u64::from(frames) * n;
        if (raw.len as u64) < total * fmt.bytes() as u64
            || (out.len as u64) < total
            || (p.bzero.len as u64) < u64::from(frames)
        {
            return Err(PhotonError::InvalidParameter(
                "decode buffers too small".into(),
            ));
        }
        let f = match fmt {
            RawFormat::U8 => &self.kernels.decode_u8,
            RawFormat::I16 => &self.kernels.decode_i16,
            RawFormat::I32 => &self.kernels.decode_i32,
            RawFormat::F32 => &self.kernels.decode_f32,
        };
        let mut b = self.stream.launch_builder(f);
        b.arg(&raw.slice)
            .arg(&mut out.slice)
            .arg(&p.bzero.slice)
            .arg(&p.bscale.slice)
            .arg(&p.blank.slice)
            .arg(&p.has_blank.slice)
            .arg(&frames)
            .arg(&n);
        // SAFETY: matches `ep_decode_*(const T*, float*, const double*, const double*, const long
        // long*, const uint8_t*, uint32_t, uint64_t)`; raw holds frames·n samples of the format's
        // width, out holds frames·n floats, parameter buffers hold `frames` entries (checked).
        unsafe { b.launch(self.launch_cfg(total)) }.map_err(cuda_err)?;
        Ok(())
    }

    /// Calibrates `frames × n` values of `chunk` in place with the band's master slices.
    pub fn calibrate(
        &self,
        chunk: &mut DeviceBuffer<f32>,
        cal: &CalibBand,
        div_floor: f32,
        frames: u32,
        n: u64,
    ) -> Result<()> {
        let total = u64::from(frames) * n;
        if (chunk.len as u64) < total
            || (cal.has_sub && (cal.sub.len as u64) < n)
            || (cal.has_div && (cal.div.len as u64) < n)
        {
            return Err(PhotonError::InvalidParameter(
                "calibration buffers too small".into(),
            ));
        }
        let (hs, hd) = (u32::from(cal.has_sub), u32::from(cal.has_div));
        let mut b = self.stream.launch_builder(&self.kernels.calibrate);
        b.arg(&mut chunk.slice)
            .arg(&cal.sub.slice)
            .arg(&cal.div.slice)
            .arg(&hs)
            .arg(&hd)
            .arg(&div_floor)
            .arg(&frames)
            .arg(&n);
        // SAFETY: matches `ep_calibrate(float*, const float*, const float*, uint32_t, uint32_t,
        // float, uint32_t, uint64_t)`; chunk holds frames·n floats, sub/div hold n floats when
        // flagged on and are never read when off (checked above).
        unsafe { b.launch(self.launch_cfg(total)) }.map_err(cuda_err)?;
        Ok(())
    }
}
