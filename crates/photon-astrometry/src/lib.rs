//! Plate solving (ADR-010): world coordinates ([`wcs`]) and a solver guided by the header
//! pointing ([`solve`]) against a star catalogue supplied by the caller (Gaia DR3).

#![forbid(unsafe_code)]

pub mod blind;
pub mod solve;
pub mod wcs;

pub use solve::{CatalogStar, Hint, Solution, solve};
pub use wcs::Wcs;
