//! 16-bit display exports of a developed image (PNG and TIFF), written atomically.
//!
//! Samples are interleaved `u16`, already stretched (display-referred, sRGB-tagged PNG). An
//! alpha channel, when present, marks missing data as transparent instead of black.

use crate::atomic::write_atomic;
use photon_core::{PhotonError, Result};
use std::path::Path;

/// Interleaved 16-bit pixels.
pub struct Pixels16<'a> {
    pub width: u32,
    pub height: u32,
    /// 1 (grey) or 3 (RGB) colour channels.
    pub channels: u32,
    pub alpha: bool,
    pub samples: &'a [u16],
}

impl Pixels16<'_> {
    fn check(&self) -> Result<usize> {
        if !(self.channels == 1 || self.channels == 3) {
            return Err(PhotonError::InvalidParameter(format!(
                "export needs 1 or 3 channels, got {}",
                self.channels
            )));
        }
        let stride = self.channels as usize + usize::from(self.alpha);
        let n = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|p| p.checked_mul(stride))
            .ok_or(PhotonError::Overflow {
                what: "export samples",
            })?;
        if n != self.samples.len() {
            return Err(PhotonError::InvalidParameter(format!(
                "{} samples for {}×{}×{stride}",
                self.samples.len(),
                self.width,
                self.height
            )));
        }
        Ok(stride)
    }
}

/// Writes a 16-bit PNG (grey, grey+alpha, RGB or RGBA).
pub fn write_png16(path: &Path, px: &Pixels16<'_>, overwrite: bool) -> Result<()> {
    px.check()?;
    let color = match (px.channels, px.alpha) {
        (1, false) => png::ColorType::Grayscale,
        (1, true) => png::ColorType::GrayscaleAlpha,
        (_, false) => png::ColorType::Rgb,
        (_, true) => png::ColorType::Rgba,
    };
    let bytes: Vec<u8> = px.samples.iter().flat_map(|s| s.to_be_bytes()).collect();
    write_atomic(path, overwrite, |w| {
        let mut enc = png::Encoder::new(w, px.width, px.height);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Sixteen);
        enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut writer = enc.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(&bytes)
            .map_err(std::io::Error::other)?;
        writer.finish().map_err(std::io::Error::other)
    })
}

/// Writes an uncompressed 16-bit TIFF (grey, RGB or RGBA; grey+alpha is written as RGBA).
pub fn write_tiff16(path: &Path, px: &Pixels16<'_>, overwrite: bool) -> Result<()> {
    px.check()?;
    use tiff::encoder::{TiffEncoder, colortype};
    let (w, h) = (px.width, px.height);
    let expanded: Vec<u16>;
    let samples = if px.channels == 1 && px.alpha {
        expanded = px
            .samples
            .chunks(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect();
        &expanded[..]
    } else {
        px.samples
    };
    write_atomic(path, overwrite, |out| {
        let mut enc = TiffEncoder::new(out).map_err(std::io::Error::other)?;
        let r = match (px.channels, px.alpha) {
            (1, false) => enc.write_image::<colortype::Gray16>(w, h, samples),
            (_, false) => enc.write_image::<colortype::RGB16>(w, h, samples),
            (_, true) => enc.write_image::<colortype::RGBA16>(w, h, samples),
        };
        r.map_err(std::io::Error::other)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_and_tiff_round_trip_16_bit_samples() {
        let dir = tempfile::tempdir().unwrap();
        let samples: Vec<u16> = (0..4 * 3 * 4).map(|i| (i * 1361) as u16).collect();
        let px = Pixels16 {
            width: 4,
            height: 3,
            channels: 3,
            alpha: true,
            samples: &samples,
        };
        let p = dir.path().join("a.png");
        write_png16(&p, &px, false).unwrap();
        let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap()));
        let mut r = dec.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut buf).unwrap();
        let back: Vec<u16> = buf
            .chunks(2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(back, samples);
        let t = dir.path().join("a.tif");
        write_tiff16(&t, &px, false).unwrap();
        let mut d = tiff::decoder::Decoder::new(std::fs::File::open(&t).unwrap()).unwrap();
        match d.read_image().unwrap() {
            tiff::decoder::DecodingResult::U16(v) => assert_eq!(v, samples),
            _ => panic!("expected 16-bit samples"),
        }
        assert!(
            write_png16(&p, &px, false).is_err(),
            "no overwrite without consent"
        );
    }
}
