//! Calibration model (ADR-001 §6, ADR-005).
//!
//! Lights are calibrated as `(light − S) / F` where
//! - `S` is the master **dark** when there is one. Darks are raw (taken like the lights, so
//!   they contain the bias): the bias is then *not* subtracted again. Without a dark, `S` is the
//!   master **bias**. Without either, nothing is subtracted (warned, recorded in provenance).
//! - `F` is the master **flat**, normalised to a mean of 1 per channel. Flat values below
//!   `flat_floor` (dead or fully vignetted pixels) make the result missing (NaN), never ∞.
//!
//! Dark scaling to another exposure is not performed: a dark whose exposure differs from the
//! lights' by more than 2 % blocks the plan with a resolution instead of being silently scaled.

use photon_core::{FrameInfo, PhotonError, Result};
use photon_resources::Blocker;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MasterKind {
    Bias,
    Dark,
    DarkFlat,
    Flat,
}

impl MasterKind {
    pub fn keyword(self) -> &'static str {
        match self {
            MasterKind::Bias => "BIAS",
            MasterKind::Dark => "DARK",
            MasterKind::DarkFlat => "DARKFLAT",
            MasterKind::Flat => "FLAT",
        }
    }
    pub fn from_keyword(s: &str) -> Option<MasterKind> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "BIAS" => MasterKind::Bias,
            "DARK" => MasterKind::Dark,
            "DARKFLAT" => MasterKind::DarkFlat,
            "FLAT" => MasterKind::Flat,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            MasterKind::Bias => "Master bias",
            MasterKind::Dark => "Master dark",
            MasterKind::DarkFlat => "Master dark flat",
            MasterKind::Flat => "Master flat",
        }
    }
}

/// A master on disk with the metadata read from its header.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MasterRef {
    pub kind: MasterKind,
    pub path: PathBuf,
    pub info: FrameInfo,
    /// Frames combined into this master (`NCOMBINE`), when known.
    pub frames: Option<u64>,
}

impl MasterRef {
    /// A flat records the optics and the pixel response, which do not depend on ISO, gain or
    /// exposure: geometry, camera and CFA must match.
    pub fn matches_optics(&self, frame: &FrameInfo) -> bool {
        self.info.geometry == frame.geometry
            && !matches!((&self.info.camera, &frame.camera), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
            && !matches!((&self.info.bayer_pattern, &frame.bayer_pattern), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
    }

    /// The compatibility rule of this master's kind: optics for flats, sensor settings
    /// (ISO, gain) as well for bias and darks.
    pub fn matches(&self, frame: &FrameInfo) -> bool {
        match self.kind {
            MasterKind::Flat => self.matches_optics(frame),
            _ => self.matches_sensor(frame),
        }
    }

    pub fn matches_sensor(&self, frame: &FrameInfo) -> bool {
        self.info.geometry == frame.geometry
            && !matches!((self.info.gain, frame.gain), (Some(a), Some(b)) if a != b)
            && !matches!((self.info.iso, frame.iso), (Some(a), Some(b)) if a != b)
            && !matches!((&self.info.camera, &frame.camera), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
            && !matches!((&self.info.bayer_pattern, &frame.bayer_pattern), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
    }
}

/// Masters applied to the frames of a stack.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CalibrationSpec {
    pub bias: Option<MasterRef>,
    pub dark: Option<MasterRef>,
    pub flat: Option<MasterRef>,
    pub flat_floor: f32,
}

pub const DEFAULT_FLAT_FLOOR: f32 = 0.05;

impl CalibrationSpec {
    /// The master subtracted from the frames: the raw dark if present, else the bias.
    pub fn subtract(&self) -> Option<&MasterRef> {
        self.dark.as_ref().or(self.bias.as_ref())
    }
    pub fn is_empty(&self) -> bool {
        self.bias.is_none() && self.dark.is_none() && self.flat.is_none()
    }
    pub fn floor(&self) -> f32 {
        if self.flat_floor > 0.0 {
            self.flat_floor
        } else {
            DEFAULT_FLAT_FLOOR
        }
    }
    /// One line for provenance.
    pub fn describe(&self) -> String {
        let s = match (&self.dark, &self.bias) {
            (Some(d), Some(_)) => format!(
                "− dark {} (raw dark contains bias; bias not subtracted again)",
                d.path.display()
            ),
            (Some(d), None) => format!("− dark {}", d.path.display()),
            (None, Some(b)) => format!("− bias {}", b.path.display()),
            (None, None) => "no subtraction".into(),
        };
        let f = self
            .flat
            .as_ref()
            .map(|f| format!(" ÷ flat {}", f.path.display()))
            .unwrap_or_else(|| ", no flat".into());
        format!("{s}{f}")
    }

    /// Checks masters against the lights. Returns warnings and blockers; never adjusts anything.
    pub fn check(&self, lights: &[FrameInfo]) -> (Vec<String>, Vec<Blocker>) {
        let mut warnings = Vec::new();
        let mut blockers = Vec::new();
        let Some(first) = lights.first() else {
            return (warnings, blockers);
        };
        for m in [&self.bias, &self.dark, &self.flat].into_iter().flatten() {
            if lights.iter().any(|light| !m.matches(light)) {
                blockers.push(Blocker {
                    message: format!("{} ({}) does not match the geometry, camera, ISO, gain or CFA of some inputs.", m.kind.label(), m.path.display()),
                    resolution: "Use masters taken with the same camera settings, binning and crop as the inputs.".into(),
                });
            }
        }
        if self.dark.is_some() && self.bias.is_some() {
            warnings.push("Raw master dark already contains the bias: the master bias is not subtracted from the lights.".into());
        }
        if let Some(d) = &self.dark {
            if let Some(de) = d.info.exposure_s
                && let Some(bad) = lights
                    .iter()
                    .filter_map(|l| l.exposure_s)
                    .find(|e| (*e - de).abs() > 0.02 * de.max(1e-9))
            {
                blockers.push(Blocker {
                    message: format!("Master dark exposure is {de} s but some lights are {bad} s. Dark scaling is not enabled."),
                    resolution: "Use darks with the lights' exposure, or calibrate with the master bias only.".into(),
                });
            }
            if d.info.exposure_s.is_none() || lights.iter().any(|l| l.exposure_s.is_none()) {
                warnings.push(
                    "Exposure unknown for the dark or some lights: dark match not verified.".into(),
                );
            }
            if let (Some(dt), Some(lt)) = (d.info.temperature_c, first.temperature_c)
                && (dt - lt).abs() > 3.0
            {
                warnings.push(format!(
                    "Master dark at {dt:.1} °C, lights at {lt:.1} °C: dark current may not match."
                ));
            }
        }
        if let Some(f) = &self.flat
            && let Some(ff) = &f.info.filter
            && let Some(lf) = lights
                .iter()
                .filter_map(|l| l.filter.as_ref())
                .find(|lf| !ff.eq_ignore_ascii_case(lf))
        {
            blockers.push(Blocker {
                message: format!("Master flat filter is {ff} but the lights use {lf}."),
                resolution: "Use flats taken through the lights' filter.".into(),
            });
        }
        if self.flat.is_some()
            && (self.flat.as_ref().is_some_and(|f| f.info.filter.is_none())
                || lights.iter().any(|l| l.filter.is_none()))
        {
            warnings.push(
                "Filter unknown for the master flat or some lights: flat match not verified."
                    .into(),
            );
        }
        if self.subtract().is_none() && self.flat.is_some() {
            warnings.push("Flat without bias or dark: the offset is divided by the flat. Add a master bias or dark.".into());
        }
        if self.is_empty() {
            warnings.push("No calibration masters: frames are stacked uncalibrated (recorded in the manifest).".into());
        }
        (warnings, blockers)
    }
}

/// Reads a master's metadata from its FITS header (`MASTERTY` names the kind).
pub fn master_ref(path: &std::path::Path) -> Result<MasterRef> {
    let h = photon_io::FitsHeader::read(path)?;
    let kind = h
        .get("MASTERTY")
        .and_then(|v| v.as_str())
        .and_then(MasterKind::from_keyword)
        .ok_or_else(|| {
            PhotonError::format(path, "not an EpicPhoton master (no MASTERTY keyword)")
        })?;
    let frames = h.get("NCOMBINE").and_then(|v| v.as_f64()).map(|v| v as u64);
    Ok(MasterRef {
        kind,
        path: path.to_path_buf(),
        info: h.frame_info(photon_core::FrameId(0)),
        frames,
    })
}
