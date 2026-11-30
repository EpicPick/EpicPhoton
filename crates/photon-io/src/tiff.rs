//! Linear, uncompressed TIFF/BigTIFF. The TIFF library parses the IFD. Pixel reads seek into
//! validated strips or tiles and use fixed-size scratch, regardless of the strip size.

use photon_core::{
    Band, FrameId, FrameInfo, FrameKind, ImageGeometry, PhotonError, Result, SampleFormat,
};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tiff::decoder::Decoder;
use tiff::tags::{ByteOrder, Tag};

pub struct TiffReader {
    file: File,
    path: PathBuf,
    file_bytes: u64,
    geometry: ImageGeometry,
    sample: SampleFormat,
    order: ByteOrder,
    width: u64,
    height: u64,
    across: u64,
    blocks_per_plane: u64,
    offsets: Vec<u64>,
    separate: bool,
}

impl TiffReader {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| PhotonError::io(path, e))?;
        let file_bytes = file.metadata().map_err(|e| PhotonError::io(path, e))?.len();
        let input = file.try_clone().map_err(|e| PhotonError::io(path, e))?;
        let invalid = |e: tiff::TiffError| PhotonError::format(path, e.to_string());
        let unsupported = |reason: &str| PhotonError::Unsupported {
            path: path.into(),
            reason: reason.into(),
        };
        let mut decoder = Decoder::new(BufReader::new(input)).map_err(invalid)?;
        let (width, height) = decoder.dimensions().map_err(invalid)?;
        let (channels, bits) = match decoder.colortype().map_err(invalid)? {
            tiff::ColorType::Gray(bits) => (1, bits),
            tiff::ColorType::RGB(bits) => (3, bits),
            _ => {
                return Err(unsupported(
                    "linear TIFF requires grayscale or RGB without alpha",
                ));
            }
        };
        let geometry = ImageGeometry::new(u64::from(width), u64::from(height), channels)?;
        let get = |decoder: &mut Decoder<BufReader<File>>, tag, default| {
            decoder
                .find_tag_unsigned::<u64>(tag)
                .map(|v| v.unwrap_or(default))
                .map_err(invalid)
        };
        let formats = decoder
            .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
            .map_err(invalid)?;
        let format = formats
            .as_ref()
            .and_then(|values| values.first().copied())
            .unwrap_or(1);
        if formats
            .as_ref()
            .is_some_and(|values| values.is_empty() || values.iter().any(|v| *v != format))
        {
            return Err(unsupported("mixed TIFF sample formats"));
        }
        let sample = match (bits, format) {
            (16, 1) => SampleFormat::U16,
            (32, 3) => SampleFormat::F32,
            _ => {
                return Err(unsupported(
                    "linear TIFF requires unsigned 16-bit or float32 samples",
                ));
            }
        };
        if get(&mut decoder, Tag::Compression, 1)? != 1
            || get(&mut decoder, Tag::Predictor, 1)? != 1
        {
            return Err(unsupported(
                "TIFF requires uncompressed samples without a predictor",
            ));
        }
        if get(&mut decoder, Tag::Orientation, 1)? != 1
            || !matches!(get(&mut decoder, Tag::PhotometricInterpretation, 0)?, 1 | 2)
            || get(&mut decoder, Tag::FillOrder, 1)? != 1
        {
            return Err(unsupported(
                "TIFF requires top-left, black-is-zero grayscale or RGB",
            ));
        }
        if decoder
            .find_tag(Tag::IccProfile)
            .map_err(invalid)?
            .is_some()
            || decoder
                .find_tag(Tag::Unknown(301))
                .map_err(invalid)?
                .is_some()
        {
            return Err(unsupported(
                "TIFF with an embedded color profile or transfer curve is not a verified linear input",
            ));
        }
        if decoder.more_images() {
            return Err(unsupported(
                "multi-page TIFF; export a single linear image per file",
            ));
        }
        let separate = match get(&mut decoder, Tag::PlanarConfiguration, 1)? {
            1 => false,
            2 => true,
            _ => return Err(unsupported("unknown TIFF planar configuration")),
        };
        let (block_w, block_h) = decoder.chunk_dimensions();
        let (width, height) = (u64::from(block_w), u64::from(block_h));
        if width == 0 || height == 0 {
            return Err(PhotonError::format(path, "zero-sized TIFF strip or tile"));
        }
        let tiled = decoder.get_chunk_type() == tiff::decoder::ChunkType::Tile;
        let (offsets_tag, counts_tag) = if tiled {
            (Tag::TileOffsets, Tag::TileByteCounts)
        } else {
            (Tag::StripOffsets, Tag::StripByteCounts)
        };
        let offsets = decoder.get_tag_u64_vec(offsets_tag).map_err(invalid)?;
        let counts = decoder.get_tag_u64_vec(counts_tag).map_err(invalid)?;
        let across = geometry.width.div_ceil(width);
        let down = geometry.height.div_ceil(height);
        let blocks_per_plane = across * down;
        let planes = if separate { u64::from(channels) } else { 1 };
        if offsets.len() != counts.len() || offsets.len() as u64 != blocks_per_plane * planes {
            return Err(PhotonError::format(
                path,
                "TIFF strip or tile count does not match dimensions",
            ));
        }
        let pixel_bytes = sample.bytes() * u64::from(if separate { 1 } else { channels });
        for (i, (&offset, &count)) in offsets.iter().zip(&counts).enumerate() {
            let row = (i as u64 % blocks_per_plane) / across;
            let rows = if tiled {
                height
            } else {
                height.min(geometry.height - row * height)
            };
            let expected = width
                .checked_mul(rows)
                .and_then(|n| n.checked_mul(pixel_bytes));
            if expected != Some(count)
                || offset.checked_add(count).is_none_or(|end| end > file_bytes)
            {
                return Err(PhotonError::format(
                    path,
                    format!("invalid byte range for TIFF strip or tile {i}"),
                ));
            }
        }
        Ok(Self {
            file,
            path: path.into(),
            file_bytes,
            geometry,
            sample,
            order: decoder.byte_order(),
            width,
            height,
            across,
            blocks_per_plane,
            offsets,
            separate,
        })
    }

    pub fn geometry(&self) -> ImageGeometry {
        self.geometry
    }

    pub fn frame_info(&self, id: FrameId) -> FrameInfo {
        FrameInfo {
            id,
            path: self.path.clone(),
            geometry: self.geometry,
            sample: self.sample,
            kind: FrameKind::Unknown,
            exposure_s: None,
            gain: None,
            iso: None,
            camera: None,
            temperature_c: None,
            filter: None,
            object: None,
            date_obs: None,
            bayer_pattern: None,
            file_bytes: self.file_bytes,
            bzero: 0.0,
            bscale: 1.0,
            blank: None,
            band_read_factor: if self.separate {
                1
            } else {
                self.geometry.channels
            },
            black_level: None,
            white_level: None,
            color_matrix: None,
            pointing: None,
        }
    }

    pub fn read_band(&mut self, band: &Band, out: &mut [f32]) -> Result<()> {
        let g = self.geometry;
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
                "invalid TIFF band {band:?} for {g}"
            )));
        }
        let sample_bytes = self.sample.bytes() as usize;
        let samples_per_pixel = if self.separate {
            1
        } else {
            g.channels as usize
        };
        let pixel_stride = sample_bytes * samples_per_pixel;
        let channel_offset = if self.separate {
            0
        } else {
            band.channel as usize * sample_bytes
        };
        let plane_offset = if self.separate {
            u64::from(band.channel) * self.blocks_per_plane
        } else {
            0
        };
        let mut scratch = [0u8; 16 * 1024];
        let scratch_pixels = scratch.len() / pixel_stride;
        for (dy, row) in out.chunks_exact_mut(band.cols as usize).enumerate() {
            // Project bands use the FITS bottom-up row convention.
            let y = g.height - 1 - band.y0 - dy as u64;
            let block_row = plane_offset + (y / self.height) * self.across;
            let row_offset = (y % self.height) * self.width;
            let mut x = band.x0;
            let mut dst = 0;
            while dst < row.len() {
                let block = block_row + x / self.width;
                let in_block = x % self.width;
                let n = (row.len() - dst)
                    .min(scratch_pixels)
                    .min((self.width - in_block) as usize);
                let offset =
                    self.offsets[block as usize] + (row_offset + in_block) * pixel_stride as u64;
                self.file
                    .seek(SeekFrom::Start(offset))
                    .map_err(|e| PhotonError::io(&self.path, e))?;
                let bytes = &mut scratch[..n * pixel_stride];
                self.file
                    .read_exact(bytes)
                    .map_err(|e| PhotonError::io(&self.path, e))?;
                for (value, pixel) in row[dst..dst + n]
                    .iter_mut()
                    .zip(bytes.chunks_exact(pixel_stride))
                {
                    let bytes = &pixel[channel_offset..];
                    *value = match self.sample {
                        SampleFormat::U16 => {
                            let b = [bytes[0], bytes[1]];
                            let v = match self.order {
                                ByteOrder::LittleEndian => u16::from_le_bytes(b),
                                ByteOrder::BigEndian => u16::from_be_bytes(b),
                            };
                            f32::from(v)
                        }
                        SampleFormat::F32 => {
                            let b = [bytes[0], bytes[1], bytes[2], bytes[3]];
                            let v = match self.order {
                                ByteOrder::LittleEndian => f32::from_le_bytes(b),
                                ByteOrder::BigEndian => f32::from_be_bytes(b),
                            };
                            if v.is_finite() { v } else { f32::NAN }
                        }
                        _ => unreachable!("sample type validated at open"),
                    };
                }
                dst += n;
                x += n as u64;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tiff/tests.rs"]
mod tests;
