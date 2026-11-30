//! Exact robust statistics over the finite samples of a slice.
//!
//! The median and the MAD are computed exactly on every finite sample (no subsampling): callers
//! that need them on full frames account the scratch copy (`4 B × samples`) on their RAM ledger.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RobustStats {
    /// Finite samples used.
    pub count: u64,
    pub median: f64,
    /// Median absolute deviation from the median.
    pub mad: f64,
    /// Gaussian-consistent dispersion, `1.4826 × MAD`.
    pub sigma: f64,
    pub mean: f64,
}

/// Exact median of `v` (reordered in place), the mean of the two central values for an even
/// count; NaN for an empty slice. `v` must hold finite values only. (A parallel radix selection
/// was tried on 2026-11-30: same values, but slower inside the already parallel noise steps.)
pub fn median_in_place(v: &mut [f32]) -> f64 {
    let k = v.len();
    if k == 0 {
        return f64::NAN;
    }
    let r = (k - 1) / 2;
    let (_, &mut m1, upper) = v.select_nth_unstable_by(r, f32::total_cmp);
    if k % 2 == 1 {
        f64::from(m1)
    } else {
        let m2 = upper.iter().copied().fold(f32::INFINITY, f32::min);
        (f64::from(m1) + f64::from(m2)) * 0.5
    }
}

/// Median, MAD, σ and mean of the finite samples of `data`.
pub fn robust_stats(data: &[f32]) -> RobustStats {
    let mut v: Vec<f32> = data.iter().copied().filter(|x| x.is_finite()).collect();
    robust_stats_owned(&mut v)
}

/// As [`robust_stats`] on a scratch vector of finite samples, reordered in place.
pub fn robust_stats_owned(v: &mut [f32]) -> RobustStats {
    if v.is_empty() {
        return RobustStats {
            median: f64::NAN,
            mad: f64::NAN,
            sigma: f64::NAN,
            mean: f64::NAN,
            ..Default::default()
        };
    }
    let mean = v.iter().map(|&x| f64::from(x)).sum::<f64>() / v.len() as f64;
    let median = median_in_place(v);
    for x in v.iter_mut() {
        *x = (f64::from(*x) - median).abs() as f32;
    }
    let mad = median_in_place(v);
    RobustStats {
        count: v.len() as u64,
        median,
        mad,
        sigma: 1.4826 * mad,
        mean,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_and_mad_are_exact_and_skip_missing() {
        let s = robust_stats(&[5.0, 1.0, f32::NAN, 3.0, 100.0, f32::INFINITY]);
        assert_eq!(s.count, 4);
        assert_eq!(s.median, 4.0); // (3 + 5) / 2
        // |x − 4| = 1, 3, 1, 96 → median (1 + 3) / 2 = 2.
        assert_eq!(s.mad, 2.0);
        assert!((s.sigma - 2.9652).abs() < 1e-12);
        assert!(robust_stats(&[f32::NAN]).median.is_nan());
    }
}
