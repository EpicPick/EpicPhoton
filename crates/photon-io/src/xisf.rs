//! Monolithic XISF 1.0 with an uncompressed attached image block. The XML parser comes from
//! xisf-core; data is read from the validated attachment without mapping or decoding the file
//! whole. External blocks are never followed.

use photon_core::{
    Band, FrameId, FrameInfo, FrameKind, ImageGeometry, PhotonError, Result, SampleFormat,
};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use xisf_core::block::{ByteOrder, Location};
use xisf_core::image::{ColorSpace, Image, ImageType, PixelStorage, SampleFormat as XisfSample};
use xisf_core::layout::{PREAMBLE_LEN, SIGNATURE};

pub struct XisfReader {
    file: File,
    info: FrameInfo,
    start: u64,
    order: ByteOrder,
    planar: bool,
}

impl XisfReader {
    pub fn open(path: &Path) -> Result<Self> {
        let io = |e| PhotonError::io(path, e);
        let unsupported = |reason: &str| PhotonError::Unsupported {
            path: path.into(),
            reason: reason.into(),
        };
        let invalid = |e: xisf_core::error::Error| PhotonError::format(path, e.to_string());
        let mut file = File::open(path).map_err(io)?;
        let file_bytes = file.metadata().map_err(io)?.len();
        let mut preamble = [0u8; PREAMBLE_LEN];
        file.read_exact(&mut preamble).map_err(io)?;
        if &preamble[..8] != SIGNATURE {
            return Err(unsupported("expected a monolithic XISF 1.0 file"));
        }
        let header_bytes =
            u32::from_le_bytes([preamble[8], preamble[9], preamble[10], preamble[11]]);
        let header_end = PREAMBLE_LEN as u64 + u64::from(header_bytes);
        if header_end > file_bytes {
            return Err(PhotonError::format(path, "XISF header exceeds file length"));
        }
        let mut xml = Vec::new();
        xml.try_reserve_exact(header_bytes as usize).map_err(|e| {
            PhotonError::InvalidParameter(format!(
                "{}: cannot allocate XISF header: {e}",
                path.display()
            ))
        })?;
        xml.resize(header_bytes as usize, 0);
        file.read_exact(&mut xml).map_err(io)?;
        let xml =
            std::str::from_utf8(&xml).map_err(|e| PhotonError::format(path, e.to_string()))?;
        let header = xisf_core::header::parse(xml).map_err(invalid)?;
        if header.version != "1.0" {
            return Err(unsupported("unsupported XISF version"));
        }
        let images = header.images();
        let [element] = images.as_slice() else {
            return Err(unsupported("XISF must contain a single image"));
        };
        let image = Image::parse(element).map_err(invalid)?;
        let kind = match image.image_type.as_ref() {
            Some(ImageType::Bias) => Some(FrameKind::Bias),
            Some(ImageType::Dark) => Some(FrameKind::Dark),
            Some(ImageType::Flat) => Some(FrameKind::Flat),
            Some(ImageType::Light | ImageType::MasterLight) => Some(FrameKind::Light),
            None | Some(ImageType::Other(_)) => None,
            _ => {
                return Err(unsupported(
                    "XISF master calibration images and maps are not input frames",
                ));
            }
        };
        let [width, height] = image.dimensions.as_slice() else {
            return Err(unsupported("only 2D XISF images are supported"));
        };
        let channels = match (image.color_space, image.channels) {
            (ColorSpace::Gray, 1) => 1,
            (ColorSpace::Rgb, 3) => 3,
            _ => {
                return Err(unsupported(
                    "XISF must be grayscale or RGB without extra channels",
                ));
            }
        };
        let geometry = ImageGeometry::new(*width, *height, channels)?;
        let sample = match image.sample_format {
            XisfSample::UInt8 => SampleFormat::U8,
            XisfSample::UInt16 => SampleFormat::U16,
            XisfSample::Float32 => SampleFormat::F32,
            XisfSample::Float64 => SampleFormat::F64,
            _ => {
                return Err(unsupported(
                    "XISF samples must be UInt8, UInt16, Float32 or Float64",
                ));
            }
        };
        if element.data.compression.is_some() || element.data.checksum.is_some() {
            return Err(unsupported(
                "compressed or checksummed XISF image data is not supported yet",
            ));
        }
        let Some(Location::Attachment { position, size }) = element.data.location else {
            return Err(unsupported("XISF requires an attached local image block"));
        };
        if size != geometry.bytes(sample.bytes())?
            || position < header_end
            || position
                .checked_add(size)
                .is_none_or(|end| end > file_bytes)
        {
            return Err(PhotonError::format(
                path,
                "XISF attachment is outside the file or has the wrong byte length",
            ));
        }
        let keyword = |key| {
            element
                .children_named("FITSKeyword")
                .find(|child| child.attr("name") == Some(key))
                .and_then(|child| child.attr("value"))
                .map(|value| value.trim().trim_matches('\'').trim())
                .filter(|value| !value.is_empty())
        };
        let number = |key| {
            keyword(key)
                .and_then(|value| value.replace(['D', 'd'], "E").parse::<f64>().ok())
                .filter(|value| value.is_finite())
        };
        let info = FrameInfo {
            id: FrameId(0),
            path: path.into(),
            geometry,
            sample,
            kind: kind
                .or_else(|| keyword("IMAGETYP").map(FrameKind::from_header))
                .unwrap_or(FrameKind::Unknown),
            exposure_s: number("EXPTIME"),
            gain: number("GAIN"),
            iso: keyword("ISOSPEED").and_then(|value| value.parse().ok()),
            camera: keyword("INSTRUME").map(str::to_owned),
            temperature_c: number("CCD-TEMP"),
            filter: keyword("FILTER").map(str::to_owned),
            object: keyword("OBJECT").map(str::to_owned),
            date_obs: keyword("DATE-OBS").map(str::to_owned),
            bayer_pattern: keyword("BAYERPAT").map(str::to_owned),
            file_bytes,
            bzero: -image.offset.unwrap_or(0.0),
            bscale: 1.0,
            blank: None,
            band_read_factor: if image.pixel_storage == PixelStorage::Planar {
                1
            } else {
                channels
            },
            black_level: None,
            white_level: None,
            color_matrix: None,
            pointing: None,
        };
        Ok(Self {
            file,
            info,
            start: position,
            order: element.data.byte_order,
            planar: image.pixel_storage == PixelStorage::Planar,
        })
    }

    pub fn geometry(&self) -> ImageGeometry {
        self.info.geometry
    }

    pub fn frame_info(&self, id: FrameId) -> FrameInfo {
        let mut info = self.info.clone();
        info.id = id;
        info
    }

    pub fn read_band(&mut self, band: &Band, out: &mut [f32]) -> Result<()> {
        let g = self.info.geometry;
        if band.channel >= g.channels
            || band.rows == 0
            || band.cols == 0
            || band
                .y0
                .checked_add(band.rows)
                .is_none_or(|end| end > g.height)
            || band
                .x0
                .checked_add(band.cols)
                .is_none_or(|end| end > g.width)
            || band.pixels_usize()? != out.len()
        {
            return Err(PhotonError::InvalidParameter(format!(
                "invalid XISF band {band:?} for {g}"
            )));
        }
        let sample_bytes = self.info.sample.bytes() as usize;
        let stride = sample_bytes * if self.planar { 1 } else { g.channels as usize };
        let plane = if self.planar {
            u64::from(band.channel) * g.plane_pixels()?
        } else {
            0
        };
        let component = if self.planar {
            0
        } else {
            band.channel as usize * sample_bytes
        };
        let io = |e| PhotonError::io(&self.info.path, e);
        let mut scratch = [0u8; 16 * 1024];
        let little = self.order == ByteOrder::Little;
        let max_pixels = scratch.len() / stride;
        for (dy, row) in out.chunks_exact_mut(band.cols as usize).enumerate() {
            let y = g.height - 1 - band.y0 - dy as u64;
            let first_pixel = plane + y * g.width + band.x0;
            self.file
                .seek(SeekFrom::Start(self.start + first_pixel * stride as u64))
                .map_err(io)?;
            for output in row.chunks_mut(max_pixels) {
                let bytes = &mut scratch[..output.len() * stride];
                self.file.read_exact(bytes).map_err(io)?;
                for (value, pixel) in output.iter_mut().zip(bytes.chunks_exact(stride)) {
                    let mut raw = [0; 8];
                    raw[..sample_bytes]
                        .copy_from_slice(&pixel[component..component + sample_bytes]);
                    if little {
                        raw[..sample_bytes].reverse();
                    }
                    let v = match self.info.sample {
                        SampleFormat::U8 => f64::from(raw[0]),
                        SampleFormat::U16 => f64::from(u16::from_be_bytes([raw[0], raw[1]])),
                        SampleFormat::F32 => {
                            f64::from(f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
                        }
                        SampleFormat::F64 => f64::from_be_bytes(raw),
                        _ => unreachable!("sample type validated at open"),
                    };
                    let physical = (self.info.bzero + v) as f32;
                    *value = if physical.is_finite() {
                        physical
                    } else {
                        f32::NAN
                    };
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "xisf/tests.rs"]
mod tests;
