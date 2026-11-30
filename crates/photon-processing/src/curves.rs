//! Tone curves on the rendered (display) values: a master curve on every channel, then one
//! per channel (red, green, blue). Applied after the stretch, on the 16-bit rendering: a
//! display adjustment like any photo editor's, never on the linear data.
//!
//! A curve is a list of control points in [0, 1]² (input, output), sorted by input; (0, 0)
//! and (1, 1) are implied unless a point sits at that input. Between points: monotone cubic
//! Hermite interpolation (Fritsch & Carlson 1980, SIAM J. Numer. Anal. 17, 238), which never
//! overshoots: a rising set of points gives a rising curve, with no ripples between them.

use photon_core::{PhotonError, Result};
use serde::{Deserialize, Serialize};

/// The develop step's tone curves. Empty lists are the identity.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Curves {
    #[serde(default)]
    pub master: Vec<[f32; 2]>,
    #[serde(default)]
    pub red: Vec<[f32; 2]>,
    #[serde(default)]
    pub green: Vec<[f32; 2]>,
    #[serde(default)]
    pub blue: Vec<[f32; 2]>,
}

/// Most control points per curve.
pub const MAX_POINTS: usize = 16;

impl Curves {
    pub fn is_identity(&self) -> bool {
        [&self.master, &self.red, &self.green, &self.blue]
            .iter()
            .all(|c| c.iter().all(|p| p[0] == p[1]))
    }

    /// Checks every curve: at most [`MAX_POINTS`] points, in [0, 1]², strictly increasing
    /// inputs.
    pub fn validate(&self) -> Result<()> {
        for (name, c) in [
            ("master", &self.master),
            ("red", &self.red),
            ("green", &self.green),
            ("blue", &self.blue),
        ] {
            if c.len() > MAX_POINTS {
                return Err(PhotonError::InvalidParameter(format!(
                    "{name} curve: at most {MAX_POINTS} points"
                )));
            }
            if c.iter().flatten().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(PhotonError::InvalidParameter(format!(
                    "{name} curve: points must lie in [0, 1]"
                )));
            }
            if c.windows(2).any(|w| w[1][0] <= w[0][0]) {
                return Err(PhotonError::InvalidParameter(format!(
                    "{name} curve: inputs must increase strictly"
                )));
            }
        }
        Ok(())
    }
}

/// The curve's knots: the control points with the implied end points.
fn knots(points: &[[f32; 2]]) -> Vec<[f64; 2]> {
    let mut k: Vec<[f64; 2]> = points
        .iter()
        .map(|p| [f64::from(p[0]), f64::from(p[1])])
        .collect();
    if k.first().is_none_or(|p| p[0] > 0.0) {
        k.insert(0, [0.0, 0.0]);
    }
    if k.last().is_none_or(|p| p[0] < 1.0) {
        k.push([1.0, 1.0]);
    }
    k
}

/// Evaluates a curve at `x` in [0, 1] (monotone cubic Hermite through the knots).
pub fn eval(points: &[[f32; 2]], x: f64) -> f64 {
    let k = knots(points);
    let n = k.len();
    if n < 2 {
        return x;
    }
    // Secants and Fritsch–Carlson tangents.
    let d: Vec<f64> = k
        .windows(2)
        .map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0]))
        .collect();
    let mut m = vec![0.0; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        m[i] = if d[i - 1] * d[i] <= 0.0 {
            0.0
        } else {
            (d[i - 1] + d[i]) / 2.0
        };
    }
    for i in 0..n - 1 {
        if d[i] == 0.0 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
            continue;
        }
        let (a, b) = (m[i] / d[i], m[i + 1] / d[i]);
        let s = a * a + b * b;
        if s > 9.0 {
            let t = 3.0 / s.sqrt();
            m[i] = t * a * d[i];
            m[i + 1] = t * b * d[i];
        }
    }
    let x = x.clamp(0.0, 1.0);
    let i = k.partition_point(|p| p[0] <= x).clamp(1, n - 1) - 1;
    let (x0, x1) = (k[i][0], k[i + 1][0]);
    let hx = x1 - x0;
    let t = (x - x0) / hx;
    let (t2, t3) = (t * t, t * t * t);
    let y = (2.0 * t3 - 3.0 * t2 + 1.0) * k[i][1]
        + (t3 - 2.0 * t2 + t) * hx * m[i]
        + (-2.0 * t3 + 3.0 * t2) * k[i + 1][1]
        + (t3 - t2) * hx * m[i + 1];
    y.clamp(0.0, 1.0)
}

/// 16-bit lookup table of a curve.
fn lut(points: &[[f32; 2]]) -> Vec<u16> {
    (0..=u16::MAX)
        .map(|v| (eval(points, f64::from(v) / 65535.0) * 65535.0).round() as u16)
        .collect()
}

/// Applies the curves to interleaved 16-bit samples (`channels` colour samples per pixel,
/// plus an untouched alpha sample when `alpha`). Mono renderings get the master curve only.
pub fn apply(samples: &mut [u16], channels: usize, alpha: bool, c: &Curves) -> Result<()> {
    c.validate()?;
    if c.is_identity() {
        return Ok(());
    }
    let master = lut(&c.master);
    let per: Vec<Vec<u16>> = [&c.red, &c.green, &c.blue]
        .iter()
        .map(|pts| {
            let own = lut(pts);
            // Master first, then the channel's own curve.
            master.iter().map(|&m| own[usize::from(m)]).collect()
        })
        .collect();
    let stride = channels + usize::from(alpha);
    for px in samples.chunks_exact_mut(stride) {
        for (ch, v) in px[..channels].iter_mut().enumerate() {
            *v = if channels == 3 {
                per[ch][usize::from(*v)]
            } else {
                master[usize::from(*v)]
            };
        }
    }
    Ok(())
}

/// Smallest input gap kept between neighbouring points (and the implied ends).
const MIN_GAP: f32 = 0.01;

/// Index of the point within `tol` of `at` (nearest), or a new point inserted at `at` (kept
/// sorted; refused at the ends, next to another point or past [`MAX_POINTS`]).
pub fn grab(points: &mut Vec<[f32; 2]>, at: [f32; 2], tol: f32) -> Option<usize> {
    let d2 = |p: &[f32; 2]| (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2);
    if let Some((i, p)) = points
        .iter()
        .enumerate()
        .min_by(|a, b| d2(a.1).total_cmp(&d2(b.1)))
        && d2(p) <= tol * tol
    {
        return Some(i);
    }
    let x = at[0];
    if points.len() >= MAX_POINTS
        || x < MIN_GAP
        || x > 1.0 - MIN_GAP
        || points.iter().any(|p| (p[0] - x).abs() < MIN_GAP)
    {
        return None;
    }
    let i = points.partition_point(|p| p[0] < x);
    points.insert(i, [x, at[1].clamp(0.0, 1.0)]);
    Some(i)
}

/// Moves point `i` to `at`, its input kept strictly between its neighbours'.
pub fn drag_to(points: &mut [[f32; 2]], i: usize, at: [f32; 2]) {
    if i >= points.len() {
        return;
    }
    let lo = if i == 0 { 0.0 } else { points[i - 1][0] } + MIN_GAP;
    let hi = if i + 1 == points.len() {
        1.0
    } else {
        points[i + 1][0]
    } - MIN_GAP;
    points[i] = [at[0].clamp(lo, hi.max(lo)), at[1].clamp(0.0, 1.0)];
}

/// Removes the point within `tol` of `at` (nearest); true when one was removed.
pub fn remove_near(points: &mut Vec<[f32; 2]>, at: [f32; 2], tol: f32) -> bool {
    let d2 = |p: &[f32; 2]| (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2);
    match points
        .iter()
        .enumerate()
        .min_by(|a, b| d2(a.1).total_cmp(&d2(b.1)))
    {
        Some((i, p)) if d2(p) <= tol * tol => {
            points.remove(i);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_end_points() {
        for x in [0.0, 0.1, 0.5, 0.93, 1.0] {
            assert!((eval(&[], x) - x).abs() < 1e-12);
        }
        let mut s = vec![0u16, 1000, 30000, 65535, 77, 88, 99, 100];
        let before = s.clone();
        apply(&mut s, 3, true, &Curves::default()).unwrap();
        assert_eq!(s, before);
        // A raised midtone keeps the ends.
        let c = [[0.5, 0.7]];
        assert!(eval(&c, 0.0).abs() < 1e-12 && (eval(&c, 1.0) - 1.0).abs() < 1e-12);
        assert!((eval(&c, 0.5) - 0.7).abs() < 1e-6);
    }

    #[test]
    fn rising_points_give_a_rising_curve_without_overshoot() {
        // An S-curve with a steep step: no output outside the knots' range between them.
        let c = [[0.2, 0.1], [0.3, 0.6], [0.35, 0.62], [0.8, 0.95]];
        let mut prev = -1.0;
        for i in 0..=1000 {
            let x = f64::from(i) / 1000.0;
            let y = eval(&c, x);
            assert!(y >= prev - 1e-12, "not monotone at {x}");
            prev = y;
        }
        let between = (0..=100).map(|i| eval(&c, 0.3 + 0.05 * f64::from(i) / 100.0));
        assert!(
            between
                .clone()
                .all(|y| (0.6 - 1e-6..=0.62 + 1e-6).contains(&y))
        );
    }

    #[test]
    fn channel_curves_follow_the_master_and_alpha_is_kept() {
        let c = Curves {
            master: vec![[0.5, 0.6]],
            red: vec![[0.5, 0.4]],
            ..Default::default()
        };
        let mut s = vec![32768u16, 32768, 32768, 12345];
        apply(&mut s, 3, true, &c).unwrap();
        let m = (eval(&c.master, 32768.0 / 65535.0) * 65535.0).round();
        let r = (eval(&c.red, m / 65535.0) * 65535.0).round() as u16;
        assert_eq!(s, vec![r, m as u16, m as u16, 12345]);
        let bad = Curves {
            master: vec![[0.6, 0.1], [0.5, 0.2]],
            ..Default::default()
        };
        assert!(apply(&mut s, 3, true, &bad).is_err());
    }

    #[test]
    fn points_are_grabbed_inserted_dragged_and_removed_in_order() {
        let mut p: Vec<[f32; 2]> = vec![[0.5, 0.6]];
        // Near an existing point: that point.
        assert_eq!(grab(&mut p, [0.51, 0.59], 0.03), Some(0));
        // Elsewhere: inserted in order.
        assert_eq!(grab(&mut p, [0.2, 0.1], 0.03), Some(0));
        assert_eq!(p, vec![[0.2, 0.1], [0.5, 0.6]]);
        // Not at the ends, not on top of another input.
        assert_eq!(grab(&mut p, [0.005, 0.3], 0.001), None);
        assert_eq!(grab(&mut p, [0.205, 0.9], 0.001), None);
        // A drag cannot cross a neighbour.
        drag_to(&mut p, 0, [0.9, 1.4]);
        assert!(p[0][0] < p[1][0] && p[0][1] == 1.0);
        assert!(
            Curves {
                master: p.clone(),
                ..Default::default()
            }
            .validate()
            .is_ok()
        );
        assert!(remove_near(&mut p, [0.5, 0.6], 0.03));
        assert!(!remove_near(&mut p, [0.9, 0.1], 0.03));
        assert_eq!(p.len(), 1);
    }
}
