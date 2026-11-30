//! File-format dispatch for the linear image pipeline.

use crate::FitsReader;
use crate::tiff::TiffReader;
use crate::xisf::XisfReader;
use photon_core::{Band, FrameId, FrameInfo, ImageGeometry, PhotonError, Result};
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceFormat {
    Fits,
    Tiff,
    Xisf,
}

pub const FITS_EXTENSIONS: &[&str] = &["fit", "fits", "fts"];

/// Camera RAW extensions accepted as conversion candidates (ADR-007). Decoding lives in
/// `photon-app` behind the `camera-raw` feature; this list only classifies folders.
pub const RAW_EXTENSIONS: &[&str] = &[
    "cr2", "cr3", "nef", "nrw", "arw", "raf", "rw2", "orf", "pef", "rwl", "dng",
];

/// The camera RAW extension of `path`, lowercased, if it is a conversion candidate.
pub fn raw_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    RAW_EXTENSIONS
        .iter()
        .find(|known| ext.eq_ignore_ascii_case(known))
        .copied()
}

impl SourceFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fits => "FITS",
            Self::Tiff => "TIFF",
            Self::Xisf => "XISF",
        }
    }

    pub fn of_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if FITS_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x)) {
            Some(Self::Fits)
        } else if ext.eq_ignore_ascii_case("tiff") || ext.eq_ignore_ascii_case("tif") {
            Some(Self::Tiff)
        } else if ext.eq_ignore_ascii_case("xisf") {
            Some(Self::Xisf)
        } else {
            None
        }
    }
}

// One reader per open file, never stored in bulk: the size difference is irrelevant.
#[allow(clippy::large_enum_variant)]
pub enum ImageReader {
    Fits(FitsReader),
    Tiff(TiffReader),
    Xisf(XisfReader),
}

impl ImageReader {
    pub fn open(path: &Path) -> Result<Self> {
        match SourceFormat::of_path(path) {
            Some(SourceFormat::Fits) => FitsReader::open(path).map(Self::Fits),
            Some(SourceFormat::Tiff) => TiffReader::open(path).map(Self::Tiff),
            Some(SourceFormat::Xisf) => XisfReader::open(path).map(Self::Xisf),
            None => Err(PhotonError::Unsupported {
                path: path.into(),
                reason: "expected a FITS, XISF or linear TIFF image".into(),
            }),
        }
    }

    pub fn frame_info(&self, id: FrameId) -> FrameInfo {
        match self {
            Self::Fits(r) => r.header.frame_info(id),
            Self::Tiff(r) => r.frame_info(id),
            Self::Xisf(r) => r.frame_info(id),
        }
    }

    pub fn geometry(&self) -> ImageGeometry {
        match self {
            Self::Fits(r) => r.header.geometry,
            Self::Tiff(r) => r.geometry(),
            Self::Xisf(r) => r.geometry(),
        }
    }

    pub fn read_band_raw(&mut self, band: &Band, out: &mut [u8]) -> Result<()> {
        match self {
            Self::Fits(r) => r.read_band_raw(band, out),
            Self::Tiff(_) | Self::Xisf(_) => Err(PhotonError::InvalidParameter(
                "raw FITS transfer requires a FITS reader".into(),
            )),
        }
    }

    pub fn read_band(&mut self, band: &Band, out: &mut [f32]) -> Result<()> {
        match self {
            Self::Fits(r) => r.read_band(band, out),
            Self::Tiff(r) => r.read_band(band, out),
            Self::Xisf(r) => r.read_band(band, out),
        }
    }

    pub fn read_plane(&mut self, channel: u32, out: &mut [f32]) -> Result<()> {
        let g = self.geometry();
        self.read_band(
            &Band {
                channel,
                x0: 0,
                y0: 0,
                cols: g.width,
                rows: g.height,
            },
            out,
        )
    }
}
