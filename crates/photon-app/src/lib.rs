//! Application services (ADR-001 §4, §9).
//!
//! - [`services`]: synchronous operations (import, preflight, run, export, doctor) used directly
//!   by the CLI and by the engine's workers. One implementation, two front ends.
//! - [`Engine`]: the asynchronous facade for the UI. Commands go in; typed [`Event`]s come out
//!   on a channel, and a caller-supplied `notify` wakes the UI. CUDA work runs on one dedicated
//!   worker thread that owns the device context; imports run on their own thread; telemetry is
//!   sampled at 4 Hz on another. The UI thread never blocks on any of them.

#![forbid(unsafe_code)]

pub mod auto;
pub mod calibration;
pub mod cfa_check;
pub mod develop;
mod develop_cache;
pub mod dual_band;
mod engine;
mod events;
pub mod gaia;
pub mod gaia_embedded;
pub mod gaia_install;
pub mod gaia_pack;
pub mod photometric;
pub mod pipeline;
pub mod prepare;
mod preview_worker;
pub mod psf;
#[cfg(feature = "camera-raw")]
pub mod raw;
pub mod services;
pub mod sesame;

pub use engine::Engine;
pub use events::{
    Command, Event, FrameRow, JobId, JobState, PackInfo, PreviewImage, PreviewLayer, ResourceView,
};
