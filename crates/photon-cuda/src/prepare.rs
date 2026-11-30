//! Launchers of the preparation kernels (`kernels/preparation/prepare.cu`).

use crate::{CudaDevice, DeviceBuffer, check_capacity, cuda_err};
use cudarc::driver::PushKernelArg;
use photon_core::{PhotonError, Result};

/// A reference → frame affine transform `(a, b, c, d, tx, ty)`.
pub type Transform = [f64; 6];

impl CudaDevice {
    /// Bilinear demosaicing of a `w × h` mosaic into three planes (R, G, B). `pattern` holds
    /// `cw × ch` colour codes (0, 1, 2) in storage order.
    #[allow(clippy::too_many_arguments)]
    pub fn demosaic_bilinear(
        &self,
        src: &DeviceBuffer<f32>,
        out: &mut DeviceBuffer<f32>,
        pattern: &DeviceBuffer<u8>,
        cw: u32,
        ch: u32,
        w: u32,
        h: u32,
    ) -> Result<()> {
        let n = u64::from(w) * u64::from(h);
        if w == 0 || h == 0 || cw == 0 || ch == 0 {
            return Err(PhotonError::InvalidParameter(
                "empty demosaic geometry".into(),
            ));
        }
        check_capacity(src.len, n)?;
        check_capacity(out.len, 3 * n)?;
        check_capacity(pattern.len, u64::from(cw) * u64::from(ch))?;
        let mut b = self.stream.launch_builder(&self.kernels.demosaic_bilinear);
        b.arg(&src.slice)
            .arg(&mut out.slice)
            .arg(&pattern.slice)
            .arg(&cw)
            .arg(&ch)
            .arg(&w)
            .arg(&h);
        // SAFETY: matches `ep_demosaic_bilinear(const float*, float*, const uint8_t*, uint32_t,
        // uint32_t, uint32_t, uint32_t)`; `src` holds w·h, `out` 3·w·h and `pattern` cw·ch
        // elements (checked above); the kernel reads the pattern modulo cw and ch only.
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }

    /// Mean of the three planes of `img` (`n` pixels each) into `lum`.
    pub fn luminance3(
        &self,
        img: &DeviceBuffer<f32>,
        lum: &mut DeviceBuffer<f32>,
        n: u64,
    ) -> Result<()> {
        check_capacity(img.len, 3 * n)?;
        check_capacity(lum.len, n)?;
        let mut b = self.stream.launch_builder(&self.kernels.luminance3);
        b.arg(&img.slice).arg(&mut lum.slice).arg(&n);
        // SAFETY: matches `ep_luminance3(const float*, float*, uint64_t)`; capacities of 3·n
        // and n checked above.
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }

    /// Reprojects `planes` planes `src` (`w × h` each, contiguous) onto `out` (`ow × oh` each)
    /// through `t` (output → source coordinates); clamped Lanczos-3 when `lanczos`, else
    /// bilinear. NaN outside.
    #[allow(clippy::too_many_arguments)]
    pub fn warp(
        &self,
        src: &DeviceBuffer<f32>,
        w: u32,
        h: u32,
        planes: u32,
        out: &mut DeviceBuffer<f32>,
        ow: u32,
        oh: u32,
        t: Transform,
        lanczos: bool,
    ) -> Result<()> {
        if w == 0 || h == 0 || planes == 0 || t.iter().any(|v| !v.is_finite()) {
            return Err(PhotonError::InvalidParameter(
                "invalid warp geometry or transform".into(),
            ));
        }
        check_capacity(src.len, u64::from(w) * u64::from(h) * u64::from(planes))?;
        let n = u64::from(ow) * u64::from(oh) * u64::from(planes);
        check_capacity(out.len, n)?;
        let flag = u32::from(lanczos);
        let mut b = self.stream.launch_builder(&self.kernels.warp);
        b.arg(&src.slice)
            .arg(&w)
            .arg(&h)
            .arg(&mut out.slice)
            .arg(&ow)
            .arg(&oh)
            .arg(&planes)
            .arg(&t[0])
            .arg(&t[1])
            .arg(&t[2])
            .arg(&t[3])
            .arg(&t[4])
            .arg(&t[5])
            .arg(&flag);
        // SAFETY: matches `ep_warp(const float*, uint32_t, uint32_t, float*, uint32_t, uint32_t,
        // uint32_t, double ×6, uint32_t)`; `src` holds planes·w·h and `out` planes·ow·oh
        // elements (checked above); the kernel only reads pixels inside [0, w) × [0, h) of each
        // source plane (bounds tested before access).
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }
}
