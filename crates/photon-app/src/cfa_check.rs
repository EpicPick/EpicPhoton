//! Detection of stale CFA keywords: frames that declare a Bayer pattern (`BAYERPAT`) but whose
//! pixels are no longer a colour mosaic, typically because a tool binned or resampled them
//! (each pixel then mixes R, G and B). Demosaicing such frames invents colours and blurs them;
//! they must be processed as monochrome.
//!
//! Test, independent of any pedestal (bias, offset, dark): over every 2×2 Bayer block, the
//! medians of `R − Ḡ` and `B − Ḡ` (with `Ḡ` the block's mean green). On a real mosaic they are
//! far from 0: the sky, the target and the flat field all have a colour. On a mosaic-free image
//! they are 0 within their standard error, measured from `G₁ − G₂` (same colour, so pure noise
//! plus structure). Undecided (too little signal) keeps the pattern.

use crate::FrameRow;
use photon_core::{FrameInfo, FrameKind, Result};
use photon_processing::{CfaPattern, robust_stats};
use std::collections::BTreeMap;

/// How many standard errors a colour difference must reach for the mosaic to be real.
const SIGNIFICANCE: f64 = 20.0;

/// Outcome of the test on one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CfaEvidence {
    /// Medians of `R − Ḡ` and `B − Ḡ`, in data units.
    pub red_minus_green: f64,
    pub blue_minus_green: f64,
    /// Standard error of those medians.
    pub standard_error: f64,
}

impl CfaEvidence {
    /// True when neither colour differs from green: the declared mosaic is not in the pixels.
    pub fn is_stale(&self) -> bool {
        self.standard_error > 0.0
            && self.red_minus_green.abs() < SIGNIFICANCE * self.standard_error
            && self.blue_minus_green.abs() < SIGNIFICANCE * self.standard_error
    }
}

/// Measures [`CfaEvidence`] on a one-channel Bayer image. `None` for X-Trans or tiny images.
pub fn cfa_evidence(
    plane: &[f32],
    width: usize,
    height: usize,
    pattern: &CfaPattern,
) -> Option<CfaEvidence> {
    if !pattern.is_bayer() || width < 64 || height < 64 || plane.len() != width * height {
        return None;
    }
    let (mut rg, mut bg, mut gg) = (Vec::new(), Vec::new(), Vec::new());
    for y in (0..height - 1).step_by(2) {
        for x in (0..width - 1).step_by(2) {
            let (mut r, mut b, mut g) = (f32::NAN, f32::NAN, [f32::NAN; 2]);
            let mut gi = 0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let v = plane[(y + dy) * width + x + dx];
                match pattern.color(x + dx, y + dy) {
                    0 => r = v,
                    2 => b = v,
                    _ if gi < 2 => {
                        g[gi] = v;
                        gi += 1;
                    }
                    _ => {}
                }
            }
            if [r, b, g[0], g[1]].iter().all(|v| v.is_finite()) {
                let gm = 0.5 * (g[0] + g[1]);
                rg.push(r - gm);
                bg.push(b - gm);
                gg.push(g[0] - g[1]);
            }
        }
    }
    if gg.len() < 10_000 {
        return None;
    }
    let n = gg.len() as f64;
    // σ(R − Ḡ) = √(1 + ½)·σ_px and σ(G₁ − G₂) = √2·σ_px. The location is a 25 % trimmed mean
    // (continuous, unlike the median of integer data, and robust to stars and hot pixels); its
    // standard error is below the median's 1.2533·σ/√n, used as a conservative bound.
    let sigma_px = robust_stats(&gg).sigma / std::f64::consts::SQRT_2;
    let standard_error = 1.2533 * (1.5f64).sqrt() * sigma_px / n.sqrt();
    Some(CfaEvidence {
        red_minus_green: trimmed_mean(&mut rg),
        blue_minus_green: trimmed_mean(&mut bg),
        standard_error,
    })
}

/// Mean of the central half of `v` (reordered).
fn trimmed_mean(v: &mut [f32]) -> f64 {
    v.sort_unstable_by(f32::total_cmp);
    let q = v.len() / 4;
    let mid = &v[q..v.len() - q];
    mid.iter().map(|x| f64::from(*x)).sum::<f64>() / mid.len().max(1) as f64
}

/// Tests one frame of each (camera, geometry, pattern) group, a flat (the most signal) or else a
/// light: frames without light (darks, bias, dark flats) have no colour on any sensor and
/// cannot be judged. A stale group loses its pattern; a group without light frames follows the
/// verdict of a judged group of the same camera and geometry, if any. Returns one note per
/// stripped group.
pub fn strip_stale_cfa(rows: &mut [FrameRow]) -> Result<Vec<String>> {
    let mut groups: BTreeMap<(String, String, String), Vec<usize>> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        if let FrameRow::Frame(f) = row
            && let Some(p) = &f.bayer_pattern
        {
            let key = (
                f.camera.clone().unwrap_or_default(),
                f.geometry.to_string(),
                p.clone(),
            );
            groups.entry(key).or_default().push(i);
        }
    }
    let mut notes = Vec::new();
    // (camera, geometry) → stale, from the groups that could be judged.
    let mut verdicts: BTreeMap<(String, String), bool> = BTreeMap::new();
    let mut unjudged = Vec::new();
    for ((camera, geometry, pattern), members) in groups {
        let frame_of = |i: &usize| match &rows[*i] {
            FrameRow::Frame(f) => Some(f.clone()),
            FrameRow::Failed { .. } => None,
        };
        let pick = |kind: FrameKind| members.iter().filter_map(frame_of).find(|f| f.kind == kind);
        let Some(probe) = pick(FrameKind::Flat).or_else(|| pick(FrameKind::Light)) else {
            unjudged.push((camera, geometry, pattern, members));
            continue;
        };
        let Some(evidence) = evidence_of(&probe)? else {
            continue;
        };
        let stale = evidence.is_stale();
        let v = verdicts.entry((camera, geometry.clone())).or_insert(stale);
        *v = *v && stale; // any group showing a real mosaic wins
        if stale {
            strip(rows, &members);
            notes.push(format!(
                "{} frames {geometry} declare the {pattern} mosaic but their pixels hold none \
                 (R−G {:.3}, B−G {:.3}, standard error {:.4}, measured on {}): binned or resampled \
                 data, processed as monochrome",
                members.len(),
                evidence.red_minus_green,
                evidence.blue_minus_green,
                evidence.standard_error,
                probe.file_name()
            ));
        }
    }
    for (camera, geometry, pattern, members) in unjudged {
        if verdicts.get(&(camera, geometry.clone())) == Some(&true) {
            strip(rows, &members);
            notes.push(format!(
                "{} calibration frames {geometry} ({pattern}) processed as monochrome, like the \
                 lights or flats of the same camera",
                members.len()
            ));
        }
    }
    Ok(notes)
}

fn strip(rows: &mut [FrameRow], members: &[usize]) {
    for i in members {
        if let FrameRow::Frame(f) = &mut rows[*i] {
            f.bayer_pattern = None;
        }
    }
}

fn evidence_of(f: &FrameInfo) -> Result<Option<CfaEvidence>> {
    let Some(p) = f.bayer_pattern.as_deref() else {
        return Ok(None);
    };
    let Ok(pattern) = CfaPattern::parse(p) else {
        return Ok(None);
    };
    if f.geometry.channels != 1 {
        return Ok(None);
    }
    let img = crate::services::read_image(&f.path)?;
    Ok(cfa_evidence(
        &img.data,
        f.geometry.width as usize,
        f.geometry.height as usize,
        &pattern,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: &mut u64) -> f32 {
        // Sum of uniforms ≈ Gaussian, σ ≈ 1.
        (0..12)
            .map(|_| {
                *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (*seed >> 40) as f32 / (1u64 << 24) as f32
            })
            .sum::<f32>()
            - 6.0
    }

    fn mosaic(colour: [f32; 3], seed: u64) -> Vec<f32> {
        let p = CfaPattern::parse("RGGB").unwrap();
        let mut s = seed;
        (0..256 * 256)
            .map(|i| {
                let (x, y) = (i % 256, i / 256);
                // Pedestal 500, a gradient, 5 σ of noise.
                500.0 + 0.05 * x as f32 + colour[p.color(x, y) as usize] + 5.0 * noise(&mut s)
            })
            .collect()
    }

    #[test]
    fn a_real_mosaic_is_kept_and_a_binned_one_is_detected() {
        let p = CfaPattern::parse("RGGB").unwrap();
        // A faint coloured sky: R 3 ADU and B 2 ADU below green.
        let real = cfa_evidence(&mosaic([37.0, 40.0, 38.0], 1), 256, 256, &p).unwrap();
        assert!(!real.is_stale(), "{real:?}");
        // Binned: every site sees the same light.
        let binned = cfa_evidence(&mosaic([40.0, 40.0, 40.0], 2), 256, 256, &p).unwrap();
        assert!(binned.is_stale(), "{binned:?}");
        // X-Trans and tiny images are not judged.
        assert!(cfa_evidence(&[0.0; 32 * 32], 32, 32, &p).is_none());
    }
}
