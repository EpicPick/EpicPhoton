//! Launchers of the preparation kernels (`kernels/preparation/prepare.cu`).

use crate::{CudaDevice, DeviceBuffer, check_capacity, cuda_err};
use cudarc::driver::PushKernelArg;
use photon_core::{Band, PhotonError, Result, warp_source_rect};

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

    /// Bilinear demosaicing of channel `channel` (0 red, 1 green, 2 blue) of the rectangle
    /// `out_rect` of a `w × h` mosaic into `out`, from the window `src_rect` of the mosaic that
    /// `src` holds. Global coordinates: bit-identical to the same pixels of
    /// [`Self::demosaic_bilinear`] of the whole mosaic. `src_rect` must contain `out_rect` grown
    /// by 2 px and clamped to the mosaic (`photon_processing::cfa::demosaic_source_rect`).
    #[allow(clippy::too_many_arguments)]
    pub fn demosaic_window(
        &self,
        src: &DeviceBuffer<f32>,
        src_rect: &Band,
        pattern: &DeviceBuffer<u8>,
        side: (u32, u32),
        w: u32,
        h: u32,
        out: &mut DeviceBuffer<f32>,
        out_rect: &Band,
        channel: u32,
    ) -> Result<()> {
        let (cw, ch) = side;
        if w == 0 || h == 0 || cw == 0 || ch == 0 || channel > 2 {
            return Err(PhotonError::InvalidParameter(
                "invalid demosaic window geometry".into(),
            ));
        }
        let frame = Band {
            channel: 0,
            x0: 0,
            y0: 0,
            cols: u64::from(w),
            rows: u64::from(h),
        };
        let out_rect0 = Band {
            channel: 0,
            ..*out_rect
        };
        let src_rect = Band {
            channel: 0,
            ..*src_rect
        };
        // The 5 × 5 neighbourhood of the output clamped to the mosaic, as the CPU's
        // `demosaic_source_rect`; evaluated only once the output lies in the mosaic.
        let need = |o: &Band| {
            let (x0, y0) = (o.x0.saturating_sub(2), o.y0.saturating_sub(2));
            Band {
                channel: 0,
                x0,
                y0,
                cols: (o.x0 + o.cols + 2).min(frame.cols) - x0,
                rows: (o.y0 + o.rows + 2).min(frame.rows) - y0,
            }
        };
        if out_rect.cols == 0
            || out_rect.rows == 0
            || out_rect.x0.checked_add(out_rect.cols).is_none()
            || out_rect.y0.checked_add(out_rect.rows).is_none()
            || src_rect.x0.checked_add(src_rect.cols).is_none()
            || src_rect.y0.checked_add(src_rect.rows).is_none()
            || !frame.contains_rect(&out_rect0)
            || !frame.contains_rect(&src_rect)
            || !src_rect.contains_rect(&need(&out_rect0))
        {
            return Err(PhotonError::InvalidParameter(format!(
                "demosaic window {src_rect:?} of a {w}×{h} mosaic does not contain the samples output {out_rect:?} reads"
            )));
        }
        // Inside a u32 frame (checked above), so every coordinate fits in u32.
        let (sx0, sy0, sw) = (src_rect.x0 as u32, src_rect.y0 as u32, src_rect.cols as u32);
        let (dx0, dy0) = (out_rect.x0 as u32, out_rect.y0 as u32);
        let (dw, dh) = (out_rect.cols as u32, out_rect.rows as u32);
        check_capacity(src.len, src_rect.cols * src_rect.rows)?;
        check_capacity(pattern.len, u64::from(cw) * u64::from(ch))?;
        let n = u64::from(dw) * u64::from(dh);
        check_capacity(out.len, n)?;
        let mut b = self.stream.launch_builder(&self.kernels.demosaic_window);
        b.arg(&src.slice)
            .arg(&pattern.slice)
            .arg(&cw)
            .arg(&ch)
            .arg(&w)
            .arg(&h)
            .arg(&sx0)
            .arg(&sy0)
            .arg(&sw)
            .arg(&mut out.slice)
            .arg(&dx0)
            .arg(&dy0)
            .arg(&dw)
            .arg(&dh)
            .arg(&channel);
        // SAFETY: matches `ep_demosaic_window(const float*, const uint8_t*, uint32_t ×7, float*,
        // uint32_t ×5)`; `src` holds the sw·sh samples of `src_rect`, `pattern` cw·ch codes (read
        // modulo cw and ch) and `out` dw·dh elements (checked above). The kernel reads mosaic
        // pixels within 2 px of an output pixel, clamped to [0, w) × [0, h): all inside `need`,
        // which `src_rect` contains (checked above).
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
        let whole = |cols: u32, rows: u32| Band {
            channel: 0,
            x0: 0,
            y0: 0,
            cols: u64::from(cols),
            rows: u64::from(rows),
        };
        self.warp_window(
            src,
            &whole(w, h),
            w,
            h,
            planes,
            out,
            &whole(ow, oh),
            t,
            lanczos,
        )
    }

    /// Reprojects the output rectangle `out_rect` of `planes` planes. Each source plane in `src`
    /// holds the window `src_rect` of a `w × h` frame (contiguous planes of `src_rect` size); `out`
    /// receives `out_rect` of each plane. Bit-identical to the same samples of [`Self::warp`] of
    /// the whole frame. `src_rect` must contain [`photon_core::warp_source_rect`] of `out_rect`.
    #[allow(clippy::too_many_arguments)]
    pub fn warp_window(
        &self,
        src: &DeviceBuffer<f32>,
        src_rect: &Band,
        w: u32,
        h: u32,
        planes: u32,
        out: &mut DeviceBuffer<f32>,
        out_rect: &Band,
        t: Transform,
        lanczos: bool,
    ) -> Result<()> {
        if w == 0 || h == 0 || planes == 0 || t.iter().any(|v| !v.is_finite()) {
            return Err(PhotonError::InvalidParameter(
                "invalid warp geometry or transform".into(),
            ));
        }
        let frame = Band {
            channel: 0,
            x0: 0,
            y0: 0,
            cols: u64::from(w),
            rows: u64::from(h),
        };
        let u32_of = |v: u64| {
            u32::try_from(v).map_err(|_| PhotonError::Overflow {
                what: "warp window coordinate",
            })
        };
        let (ow, oh) = (u32_of(out_rect.cols)?, u32_of(out_rect.rows)?);
        let (ox0, oy0) = (u32_of(out_rect.x0)?, u32_of(out_rect.y0)?);
        u32_of(out_rect.x0 + out_rect.cols)?;
        u32_of(out_rect.y0 + out_rect.rows)?;
        if !frame.contains_rect(src_rect)
            || src_rect.cols == 0
            || src_rect.rows == 0
            || warp_source_rect(t, out_rect, frame.cols, frame.rows)
                .is_some_and(|need| !src_rect.contains_rect(&need))
        {
            return Err(PhotonError::InvalidParameter(format!(
                "warp window {src_rect:?} of a {w}×{h} frame does not contain the samples output {out_rect:?} reads"
            )));
        }
        let (sx0, sy0) = (src_rect.x0 as u32, src_rect.y0 as u32);
        let (sw, sh) = (src_rect.cols as u32, src_rect.rows as u32);
        check_capacity(src.len, u64::from(sw) * u64::from(sh) * u64::from(planes))?;
        let n = u64::from(ow) * u64::from(oh) * u64::from(planes);
        check_capacity(out.len, n)?;
        if n == 0 {
            return Ok(());
        }
        let flag = u32::from(lanczos);
        let mut b = self.stream.launch_builder(&self.kernels.warp);
        b.arg(&src.slice)
            .arg(&w)
            .arg(&h)
            .arg(&sx0)
            .arg(&sy0)
            .arg(&sw)
            .arg(&sh)
            .arg(&mut out.slice)
            .arg(&ox0)
            .arg(&oy0)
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
        // SAFETY: matches `ep_warp(const float*, uint32_t ×6, float*, uint32_t ×5, double ×6,
        // uint32_t)`; `src` holds planes·sw·sh and `out` planes·ow·oh elements (checked above).
        // The kernel reads only frame pixels inside [0, w) × [0, h) (bounds tested before
        // access) within the 2 px before / 3 px after Lanczos support of a source coordinate;
        // every such pixel lies in `warp_source_rect(out_rect)` (corner bounds plus a 1 px margin
        // for rounding of interior coordinates), which `src_rect` contains (checked above).
        unsafe { b.launch(self.launch_cfg(n)) }.map_err(cuda_err)?;
        Ok(())
    }
}
