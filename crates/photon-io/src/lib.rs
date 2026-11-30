//! EpicPhoton file formats.
//!
//! FITS is implemented here from the FITS 4.0 standard rather than wrapping CFITSIO: the
//! reader only needs primary-HDU images, and owning the parser lets every size, offset and
//! multiplication be validated against the real file length before any allocation
//! (ADR-001 §12). Originals are opened read-only; outputs are written to a temporary file in
//! the destination folder and renamed into place.

#![forbid(unsafe_code)]

pub mod atomic;
pub mod export;
pub mod fits;
pub mod preview;
pub mod scan;
pub mod source;
pub mod synthetic;
mod tiff;
mod xisf;

pub use fits::{FitsHeader, FitsReader, FitsWriteOptions, write_fits_f32};
pub use scan::{FormatCensus, ScanEntry, ScanOutcome, format_census, scan_folder};
