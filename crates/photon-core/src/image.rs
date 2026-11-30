use crate::{ImageGeometry, Result};

/// A planar linear `f32` image: plane `c`, row `y`, column `x` at `(c*height + y)*width + x`.
/// NaN marks a missing sample (no data, rejected everywhere, outside coverage). Black is 0.0
/// and is data. Display transforms never write here (ADR-001 §5).
#[derive(Clone, Debug)]
pub struct ImageF32 {
    pub geometry: ImageGeometry,
    pub data: Vec<f32>,
}

impl ImageF32 {
    pub fn new_nan(geometry: ImageGeometry) -> Result<Self> {
        Ok(ImageF32 {
            geometry,
            data: vec![f32::NAN; geometry.samples_usize()?],
        })
    }
    fn plane_len(&self) -> usize {
        (self.geometry.width * self.geometry.height) as usize
    }
    pub fn plane(&self, c: u32) -> &[f32] {
        let n = self.plane_len();
        &self.data[c as usize * n..(c as usize + 1) * n]
    }
    pub fn plane_mut(&mut self, c: u32) -> &mut [f32] {
        let n = self.plane_len();
        &mut self.data[c as usize * n..(c as usize + 1) * n]
    }
    pub fn stats(&self) -> PixelStats {
        PixelStats::of(&self.data)
    }
}

/// Counts and moments over finite samples; non-finite samples are counted, not hidden.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PixelStats {
    pub finite: u64,
    pub nan: u64,
    pub infinite: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub stddev: f64,
}

impl PixelStats {
    /// Welford in f64, so the mean of millions of samples does not drift.
    pub fn of(data: &[f32]) -> PixelStats {
        let mut s = PixelStats {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            ..Default::default()
        };
        let mut m2 = 0.0;
        for &v in data {
            if v.is_nan() {
                s.nan += 1;
            } else if v.is_infinite() {
                s.infinite += 1;
            } else {
                let x = f64::from(v);
                s.finite += 1;
                let d = x - s.mean;
                s.mean += d / s.finite as f64;
                m2 += d * (x - s.mean);
                s.min = s.min.min(x);
                s.max = s.max.max(x);
            }
        }
        if s.finite > 1 {
            s.stddev = (m2 / (s.finite - 1) as f64).sqrt();
        }
        if s.finite == 0 {
            s.min = f64::NAN;
            s.max = f64::NAN;
            s.mean = f64::NAN;
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_count_missing_separately_from_black() {
        let s = PixelStats::of(&[0.0, 0.0, f32::NAN, 2.0, f32::INFINITY]);
        assert_eq!((s.finite, s.nan, s.infinite), (3, 1, 1));
        assert!((s.mean - 2.0 / 3.0).abs() < 1e-12);
        assert_eq!(s.min, 0.0);
    }
}
