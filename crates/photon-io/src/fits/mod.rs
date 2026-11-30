//! FITS primary-HDU images (FITS Standard 4.0, §4–§5).
//!
//! Supported: `BITPIX` 8, 16, 32, 64, -32, -64; `NAXIS` 2 or 3 (trailing axes of length 1
//! accepted); `BSCALE`/`BZERO`; integer `BLANK` mapped to NaN. Not yet supported (reported as
//! `Unsupported`, never misread): data only in extensions, tile-compressed images, random
//! groups. FITS stores the first row at the bottom of the picture by convention; the engine
//! keeps storage order and only the viewport flips.

mod header;
mod read;
mod write;

pub use header::{Card, FitsHeader, Value};
pub use read::{FitsReader, decode_samples};
pub use write::{FitsWriteOptions, write_fits_f32, write_fits_u16, write_fits_u32};

pub const BLOCK: usize = 2880;
pub const CARD: usize = 80;

#[cfg(test)]
mod tests;
