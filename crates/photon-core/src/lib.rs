//! EpicPhoton domain model.
//!
//! This crate depends on neither Rune nor CUDA (ADR-001 §4). It defines the vocabulary every
//! other crate speaks: frame identity and metadata, image geometry with checked arithmetic,
//! planar `f32` images with explicit validity (NaN = missing, never confused with black),
//! byte units, cancellation and the error type.

#![forbid(unsafe_code)]

mod cancel;
mod error;
mod frame;
mod geometry;
mod image;
pub mod units;

pub use cancel::CancelToken;
pub use error::{PhotonError, Result};
pub use frame::{COLOR_MATRIX_KEYS, FrameId, FrameInfo, FrameKind, Pointing, SampleFormat};
pub use geometry::{Band, ImageGeometry, PlaneWindow, warp_source_rect};
pub use image::{ImageF32, PixelStats};

/// Engine version written into every artifact's provenance.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
