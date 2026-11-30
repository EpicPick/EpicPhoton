use crate::ImageGeometry;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Stable frame identity within a session or project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FrameId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FrameKind {
    Light,
    Bias,
    Dark,
    Flat,
    DarkFlat,
    Unknown,
}

impl FrameKind {
    /// From a FITS `IMAGETYP`/`FRAME` value; unknown spellings stay `Unknown`, never guessed.
    pub fn from_header(value: &str) -> FrameKind {
        let v = value.trim().to_ascii_lowercase();
        match v.as_str() {
            "light" | "light frame" | "object" | "science" => FrameKind::Light,
            "bias" | "bias frame" | "offset" | "zero" => FrameKind::Bias,
            "dark" | "dark frame" => FrameKind::Dark,
            "flat" | "flat field" | "flat frame" => FrameKind::Flat,
            "darkflat" | "dark flat" | "flatdark" | "flat dark" => FrameKind::DarkFlat,
            _ => FrameKind::Unknown,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FrameKind::Light => "Light",
            FrameKind::Bias => "Bias",
            FrameKind::Dark => "Dark",
            FrameKind::Flat => "Flat",
            FrameKind::DarkFlat => "Dark flat",
            FrameKind::Unknown => "Unknown",
        }
    }
}

/// Stored sample type of a source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SampleFormat {
    U8,
    U16,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl SampleFormat {
    pub fn bytes(self) -> u64 {
        match self {
            SampleFormat::U8 => 1,
            SampleFormat::U16 | SampleFormat::I16 => 2,
            SampleFormat::I32 | SampleFormat::F32 => 4,
            SampleFormat::I64 | SampleFormat::F64 => 8,
        }
    }
    pub fn bitpix(self) -> i64 {
        match self {
            SampleFormat::U8 => 8,
            SampleFormat::U16 | SampleFormat::I16 => 16,
            SampleFormat::I32 => 32,
            SampleFormat::I64 => 64,
            SampleFormat::F32 => -32,
            SampleFormat::F64 => -64,
        }
    }
    pub fn from_bitpix(bitpix: i64) -> Option<SampleFormat> {
        Some(match bitpix {
            8 => SampleFormat::U8,
            16 => SampleFormat::I16,
            32 => SampleFormat::I32,
            64 => SampleFormat::I64,
            -32 => SampleFormat::F32,
            -64 => SampleFormat::F64,
            _ => return None,
        })
    }
}

/// Metadata of one source frame, read from its header only: pixels are decoded on demand.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrameInfo {
    pub id: FrameId,
    pub path: PathBuf,
    pub geometry: ImageGeometry,
    pub sample: SampleFormat,
    pub kind: FrameKind,
    pub exposure_s: Option<f64>,
    pub gain: Option<f64>,
    #[serde(default)]
    pub iso: Option<u32>,
    #[serde(default)]
    pub camera: Option<String>,
    pub temperature_c: Option<f64>,
    pub filter: Option<String>,
    pub object: Option<String>,
    pub date_obs: Option<String>,
    pub bayer_pattern: Option<String>,
    /// Size of the file on disk (bytes).
    pub file_bytes: u64,
    /// Physical value = `bzero + bscale × stored` (FITS BZERO/BSCALE).
    pub bzero: f64,
    pub bscale: f64,
    /// Integer value marking a missing sample (FITS BLANK).
    pub blank: Option<i64>,
    /// Stored samples a band read consumes per requested sample. This is the channel count
    /// for interleaved containers, otherwise 1.
    #[serde(default = "one_channel")]
    pub band_read_factor: u32,
    /// Camera black level (ADU) recorded at RAW import: the sensor offset in every sample.
    #[serde(default)]
    pub black_level: Option<f64>,
    /// Camera white level (ADU): samples at or above it are saturated.
    #[serde(default)]
    pub white_level: Option<f64>,
    /// Camera RGB → linear sRGB (D65) matrix, row-major, white-balanced for daylight: a
    /// daylight-white sensor response `(1/wb)` maps to `(1, 1, 1)`. From the camera's colour
    /// matrix at RAW import (FITS `CCM11`…`CCM33`); `None` for other sources.
    #[serde(default)]
    pub color_matrix: Option<[f64; 9]>,
    /// Where the telescope pointed and its optics, from the header (FITS `RA`, `DEC`, `FOCALLEN`,
    /// `XPIXSZ`): a hint for plate solving, never trusted as a measurement.
    #[serde(default)]
    pub pointing: Option<Pointing>,
}

/// Header pointing of a frame (ADR-010): the plate solver's starting point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pointing {
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub focal_mm: Option<f64>,
    /// Pixel size as recorded (binning included), µm.
    pub pixel_um: Option<f64>,
}

impl Pointing {
    /// Image scale in arcseconds per pixel, when focal length and pixel size are known.
    pub fn scale_arcsec(&self) -> Option<f64> {
        match (self.focal_mm, self.pixel_um) {
            (Some(f), Some(p)) if f > 0.0 && p > 0.0 => Some(206.264_806 * p / f),
            _ => None,
        }
    }
}

/// FITS keywords of [`FrameInfo::color_matrix`], row-major.
pub const COLOR_MATRIX_KEYS: [&str; 9] = [
    "CCM11", "CCM12", "CCM13", "CCM21", "CCM22", "CCM23", "CCM31", "CCM32", "CCM33",
];

fn one_channel() -> u32 {
    1
}

impl FrameInfo {
    pub fn band_bytes_per_sample(&self) -> u64 {
        self.sample.bytes() * u64::from(self.band_read_factor)
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}
