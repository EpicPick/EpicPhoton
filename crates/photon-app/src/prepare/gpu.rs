//! Preparation on the GPU: calibration, bilinear demosaicing, luminance and reprojection run
//! as CUDA kernels (each with a CPU mirror and a GPU = CPU test); files are read and decoded
//! on the host. Buffers are allocated once per job on the device ledger.

use super::Masters;
use photon_core::{FrameInfo, ImageF32, ImageGeometry, PhotonError, Result};
use photon_cuda::{CalibBand, CudaDevice, DeviceBuffer};
use photon_processing::cfa::CfaPattern;
use photon_registration::{Affine, Interpolation};

pub(super) struct GpuPrep<'d> {
    dev: &'d CudaDevice,
    src: DeviceBuffer<f32>,
    rgb: Option<DeviceBuffer<f32>>,
    lum: DeviceBuffer<f32>,
    warped: DeviceBuffer<f32>,
    pattern: Option<(DeviceBuffer<u8>, u32)>,
    cal: Option<CalibBand>,
    floor: f32,
    g: ImageGeometry,
}

impl<'d> GpuPrep<'d> {
    /// Allocates the job's buffers for lights of geometry `g` and uploads the masters.
    pub fn new(
        dev: &'d CudaDevice,
        g: ImageGeometry,
        cfa: Option<&CfaPattern>,
        m: &Masters,
    ) -> Result<GpuPrep<'d>> {
        let n_in = g.samples_usize()?;
        let plane = g.plane_pixels_usize()?;
        let out_channels = if cfa.is_some() && g.channels == 1 {
            3
        } else {
            g.channels as usize
        };
        let src = dev.alloc_zeros::<f32>(n_in)?;
        let rgb = (out_channels == 3 && g.channels == 1)
            .then(|| dev.alloc_zeros::<f32>(3 * plane))
            .transpose()?;
        let lum = dev.alloc_zeros::<f32>(plane)?;
        let warped = dev.alloc_zeros::<f32>(out_channels * plane)?;
        let pattern = match cfa {
            Some(p) if g.channels == 1 => {
                let side = if p.is_bayer() { 2 } else { 6 };
                let codes: Vec<u8> = (0..side * side)
                    .map(|i| p.color(i % side, i / side))
                    .collect();
                let mut b = dev.alloc_zeros::<u8>(codes.len())?;
                dev.upload(&codes, &mut b)?;
                Some((b, side as u32))
            }
            _ => None,
        };
        let cal = if m.sub.is_some() || m.div.is_some() {
            let mut cb = CalibBand::alloc(dev, n_in, m.sub.is_some(), m.div.is_some())?;
            if let Some(s) = &m.sub {
                dev.upload(&s.data, &mut cb.sub)?;
            }
            if let Some(d) = &m.div {
                dev.upload(&d.data, &mut cb.div)?;
            }
            Some(cb)
        } else {
            None
        };
        Ok(GpuPrep {
            dev,
            src,
            rgb,
            lum,
            warped,
            pattern,
            cal,
            floor: m.floor,
            g,
        })
    }

    fn channels_out(&self) -> u32 {
        if self.rgb.is_some() {
            3
        } else {
            self.g.channels
        }
    }

    /// Reads, uploads, calibrates and demosaics one light on the device.
    pub fn load(&mut self, f: &FrameInfo) -> Result<()> {
        let img = crate::services::read_image(&f.path)?;
        self.load_image(f, &img)
    }

    /// Uploads, calibrates and demosaics one light already read from `f`.
    pub fn load_image(&mut self, f: &FrameInfo, img: &ImageF32) -> Result<()> {
        if img.geometry != self.g {
            return Err(PhotonError::Incompatible(format!(
                "{} is {} but the lights are {}",
                f.path.display(),
                img.geometry,
                self.g
            )));
        }
        let d = self.dev;
        d.upload(&img.data, &mut self.src)?;
        if let Some(cb) = &self.cal {
            d.calibrate(&mut self.src, cb, self.floor, 1, img.data.len() as u64)?;
        }
        if let (Some(rgb), Some((pat, side))) = (self.rgb.as_mut(), self.pattern.as_ref()) {
            d.demosaic_bilinear(
                &self.src,
                rgb,
                pat,
                *side,
                *side,
                self.g.width as u32,
                self.g.height as u32,
            )?;
        }
        Ok(())
    }

    fn planes(&self) -> &DeviceBuffer<f32> {
        self.rgb.as_ref().unwrap_or(&self.src)
    }

    /// Luminance (mean of the planes) of the loaded light.
    pub fn luminance(&mut self) -> Result<Vec<f32>> {
        let n = self.g.plane_pixels_usize()?;
        let mut out = vec![0f32; n];
        if self.channels_out() == 3 {
            let planes = self.rgb.as_ref().unwrap_or(&self.src);
            self.dev.luminance3(planes, &mut self.lum, n as u64)?;
            self.dev.download(&self.lum, &mut out)?;
        } else if self.channels_out() == 1 {
            self.dev.download(&self.src, &mut out)?;
        } else {
            let mut all = vec![0f32; n * self.channels_out() as usize];
            self.dev.download(self.planes(), &mut all)?;
            let img = ImageF32 {
                geometry: ImageGeometry::new(self.g.width, self.g.height, self.channels_out())?,
                data: all,
            };
            return Ok(super::luminance(&img));
        }
        Ok(out)
    }

    /// The loaded light, reprojected through `t` when given, back on the host.
    pub fn output(&mut self, t: Option<&Affine>, interp: Interpolation) -> Result<ImageF32> {
        let c = self.channels_out();
        let geometry = ImageGeometry::new(self.g.width, self.g.height, c)?;
        let mut data = vec![0f32; geometry.samples_usize()?];
        match t {
            Some(t) => {
                let (w, h) = (self.g.width as u32, self.g.height as u32);
                let src = self.rgb.as_ref().unwrap_or(&self.src);
                self.dev.warp(
                    src,
                    w,
                    h,
                    c,
                    &mut self.warped,
                    w,
                    h,
                    [t.a, t.b, t.c, t.d, t.tx, t.ty],
                    interp == Interpolation::Lanczos3,
                )?;
                self.dev.download(&self.warped, &mut data)?;
            }
            None => self.dev.download(self.planes(), &mut data)?,
        }
        Ok(ImageF32 { geometry, data })
    }
}
