//! Frame analysis and registration (ADR-001 §6, ADR-008).
//!
//! - [`stars`]: local background and noise, star detection, centroids, FWHM, eccentricity,
//!   flux and SNR, and per-frame quality metrics.
//! - [`transform`]: 2-D affine transforms, least-squares similarity/affine fits.
//! - [`matching`]: star correspondences between frames from triangle invariants, RANSAC,
//!   then refinement on every matched star. Rotation, scale, translation and mirror flips are
//!   handled; failures are reported, never guessed.
//! - [`warp`]: reprojection of a frame onto the reference grid with a coverage mask (NaN
//!   outside), bilinear or clamped Lanczos-3 interpolation.

#![forbid(unsafe_code)]

pub mod matching;
pub mod stars;
pub mod transform;
pub mod warp;

pub use matching::{MatchOptions, Registration, register};
pub use stars::{DetectOptions, FrameMetrics, Star, analyze};
pub use transform::{Affine, TransformKind};
pub use warp::{Interpolation, warp, warp_source_rect, warp_window};
