//! Image processing on linear `f32` data (ADR-001 §6, ADR-008).
//!
//! - [`cfa`]: colour filter array patterns and demosaicing of sensor mosaics (Bayer 2×2,
//!   X-Trans 6×6) into RGB.
//! - [`stats`]: exact robust statistics (median, MAD) over finite samples.
//! - [`develop`]: non-destructive develop operations (background neutralisation, colour balance,
//!   stretch) rendered to 8/16-bit outputs; the linear source is never modified.
//!
//! Missing samples are NaN everywhere: an operation never turns missing data into black.

#![forbid(unsafe_code)]

pub mod asinh;
pub mod background;
pub mod cfa;
pub mod colour;
pub mod curves;
pub mod deconvolve;
pub mod denoise;
pub mod develop;
mod fft;
pub mod lumnoise;
pub mod narrowband;
pub mod noise;
pub mod psf;
pub mod starcolour;
pub mod starmask;
pub mod stats;

#[cfg(test)]
mod bitexact_tests;

pub use cfa::{CfaPattern, DemosaicMethod, demosaic};
pub use stats::{RobustStats, robust_stats};
