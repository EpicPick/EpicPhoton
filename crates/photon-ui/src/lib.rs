//! EpicPhoton components on Rune (ADR-001 §11).
//!
//! Every component takes its colours from [`Theme`] (built from `photon-design-system`
//! tokens), states status with text as well as colour, exposes an accessible role and label,
//! and is keyboard focusable when interactive. Handlers are plain `Fn(&mut S)` so components
//! work with any app state.

#![forbid(unsafe_code)]

mod components;
mod curve;
mod form;
mod guide;
mod theme;

pub use components::*;
pub use curve::{CurveGesture, GRAB_RADIUS, curve_editor};
pub use form::{checkbox, text_field};
pub use guide::{fit_row, help_text, mode_switch, setting_header, summary_card};
pub use theme::{Theme, Tone, font};
