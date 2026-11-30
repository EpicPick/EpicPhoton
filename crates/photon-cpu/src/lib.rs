//! CPU reference implementations of the stacking kernels.
//!
//! Each function mirrors a kernel of `kernels/stacking/stack.cu` operation for operation
//! (same data layout, same FP64 statistics, same rejection rule and stopping criteria). They
//! are the oracle for GPU tests and the explicit CPU backend; tolerances between the two come
//! only from floating-point contraction and summation order, never from a different algorithm.

#![forbid(unsafe_code)]

use rayon::prelude::*;

/// Pixels per parallel task: large enough to amortise scheduling, small enough to balance.
const TASK_PIXELS: usize = 4096;

/// Per-frame weight and normalisation: `value = x·scale + offset`.
#[derive(Clone, Copy, Debug)]
pub struct FrameParamsRef<'a> {
    pub weights: &'a [f32],
    pub scales: &'a [f32],
    pub offsets: &'a [f32],
}

impl FrameParamsRef<'_> {
    #[inline]
    fn value(&self, f: usize, x: f32) -> f64 {
        f64::from(x) * f64::from(self.scales[f]) + f64::from(self.offsets[f])
    }
}

/// Mirrors `ep_mean_accumulate`. `chunk` is frame-major with stride `n`.
pub fn mean_accumulate(
    chunk: &[f32],
    p: FrameParamsRef<'_>,
    sum: &mut [f64],
    wsum: &mut [f64],
    count: &mut [u32],
    frames: usize,
    n: usize,
) {
    assert!(chunk.len() >= frames * n && sum.len() >= n && wsum.len() >= n && count.len() >= n);
    sum[..n]
        .par_chunks_mut(TASK_PIXELS)
        .zip(wsum[..n].par_chunks_mut(TASK_PIXELS))
        .zip(count[..n].par_chunks_mut(TASK_PIXELS))
        .enumerate()
        .for_each(|(t, ((s, ws), c))| {
            let base = t * TASK_PIXELS;
            for j in 0..s.len() {
                let i = base + j;
                for f in 0..frames {
                    let x = chunk[f * n + i];
                    if x.is_finite() {
                        let w = f64::from(p.weights[f]);
                        s[j] = w.mul_add(p.value(f, x), s[j]);
                        ws[j] += w;
                        c[j] += 1;
                    }
                }
            }
        });
}

/// Mirrors `ep_mean_finalize`.
pub fn mean_finalize(sum: &[f64], wsum: &[f64], out: &mut [f32]) {
    out.par_iter_mut()
        .zip(sum.par_iter().zip(wsum.par_iter()))
        .for_each(|(o, (s, ws))| {
            *o = if *ws > 0.0 { (s / ws) as f32 } else { f32::NAN };
        });
}

/// Result of clipping one pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipResult {
    pub value: f32,
    pub rej_low: u32,
    pub rej_high: u32,
    pub kept: u32,
}

/// Mirrors one thread of `ep_sigma_clip`: iterative kappa-sigma clipping over all frames of
/// pixel `i` (unweighted mean and n−1 standard deviation of kept values, interval
/// `[m − klow·s, m + khigh·s]`, stop on no change, < 3 values, s = 0 or `max_iter`), then the
/// weighted mean of the kept values.
pub fn sigma_clip_pixel(
    stack: &[f32],
    p: FrameParamsRef<'_>,
    frames: usize,
    n: usize,
    i: usize,
    klow: f32,
    khigh: f32,
    max_iter: u32,
) -> ClipResult {
    let mut lo = f64::NEG_INFINITY;
    let mut hi = f64::INFINITY;
    let mut prev = u32::MAX;
    for _ in 0..max_iter {
        let (mut s, mut c) = (0.0f64, 0u32);
        for f in 0..frames {
            let x = stack[f * n + i];
            if !x.is_finite() {
                continue;
            }
            let v = p.value(f, x);
            if v >= lo && v <= hi {
                s += v;
                c += 1;
            }
        }
        if c == prev || c < 3 {
            break;
        }
        prev = c;
        let m = s / f64::from(c);
        let mut q = 0.0f64;
        for f in 0..frames {
            let x = stack[f * n + i];
            if !x.is_finite() {
                continue;
            }
            let v = p.value(f, x);
            if v >= lo && v <= hi {
                let d = v - m;
                q = d.mul_add(d, q);
            }
        }
        let sd = (q / f64::from(c - 1)).sqrt();
        if sd == 0.0 {
            break;
        }
        lo = m - f64::from(klow) * sd;
        hi = m + f64::from(khigh) * sd;
    }
    let (mut ws, mut acc) = (0.0f64, 0.0f64);
    let (mut nlo, mut nhi, mut nk) = (0u32, 0u32, 0u32);
    for f in 0..frames {
        let x = stack[f * n + i];
        if !x.is_finite() {
            continue;
        }
        let v = p.value(f, x);
        if v < lo {
            nlo += 1;
        } else if v > hi {
            nhi += 1;
        } else {
            let w = f64::from(p.weights[f]);
            acc = w.mul_add(v, acc);
            ws += w;
            nk += 1;
        }
    }
    ClipResult {
        value: if ws > 0.0 {
            (acc / ws) as f32
        } else {
            f32::NAN
        },
        rej_low: nlo,
        rej_high: nhi,
        kept: nk,
    }
}

/// Output slices of [`sigma_clip`], each at least `n` long.
pub struct ClipOutputs<'a> {
    pub values: &'a mut [f32],
    pub rej_low: &'a mut [u32],
    pub rej_high: &'a mut [u32],
    pub kept: &'a mut [u32],
}

/// Mirrors `ep_sigma_clip` over a band of `n` pixels.
#[allow(clippy::too_many_arguments)]
pub fn sigma_clip(
    stack: &[f32],
    p: FrameParamsRef<'_>,
    out: ClipOutputs<'_>,
    frames: usize,
    n: usize,
    klow: f32,
    khigh: f32,
    max_iter: u32,
) {
    assert!(stack.len() >= frames * n);
    out.values[..n]
        .par_chunks_mut(TASK_PIXELS)
        .zip(out.rej_low[..n].par_chunks_mut(TASK_PIXELS))
        .zip(out.rej_high[..n].par_chunks_mut(TASK_PIXELS))
        .zip(out.kept[..n].par_chunks_mut(TASK_PIXELS))
        .enumerate()
        .for_each(|(t, (((v, lo), hi), k))| {
            for j in 0..v.len() {
                let r = sigma_clip_pixel(
                    stack,
                    p,
                    frames,
                    n,
                    t * TASK_PIXELS + j,
                    klow,
                    khigh,
                    max_iter,
                );
                v[j] = r.value;
                lo[j] = r.rej_low;
                hi[j] = r.rej_high;
                k[j] = r.kept;
            }
        });
}

/// Mirrors one thread of `ep_median`: values `(f32)(x·scale + offset)` (f64, then rounded) over
/// the finite samples of pixel `i`; the value of rank `(k−1)/2`, or for an even count the f64 mean
/// of the two central values. Unweighted. Returns `(median, k)`, NaN when `k == 0`. `scratch` is
/// reused between pixels to avoid allocating.
pub fn median_pixel(
    stack: &[f32],
    p: FrameParamsRef<'_>,
    frames: usize,
    n: usize,
    i: usize,
    scratch: &mut Vec<f32>,
) -> (f32, u32) {
    scratch.clear();
    for f in 0..frames {
        let x = stack[f * n + i];
        if x.is_finite() {
            scratch.push(p.value(f, x) as f32);
        }
    }
    let k = scratch.len();
    if k == 0 {
        return (f32::NAN, 0);
    }
    let r = (k - 1) / 2;
    let (_, &mut m1, upper) = scratch.select_nth_unstable_by(r, f32::total_cmp);
    let value = if k % 2 == 1 {
        m1
    } else {
        let m2 = upper.iter().copied().fold(f32::INFINITY, f32::min);
        ((f64::from(m1) + f64::from(m2)) * 0.5) as f32
    };
    (value, k as u32)
}

/// Mirrors `ep_median` over a band of `n` pixels (`values` and `kept` at least `n` long).
pub fn median(
    stack: &[f32],
    p: FrameParamsRef<'_>,
    values: &mut [f32],
    kept: &mut [u32],
    frames: usize,
    n: usize,
) {
    assert!(stack.len() >= frames * n && values.len() >= n && kept.len() >= n);
    values[..n]
        .par_chunks_mut(TASK_PIXELS)
        .zip(kept[..n].par_chunks_mut(TASK_PIXELS))
        .enumerate()
        .for_each(|(t, (v, k))| {
            let mut scratch = Vec::with_capacity(frames);
            for j in 0..v.len() {
                (v[j], k[j]) = median_pixel(stack, p, frames, n, t * TASK_PIXELS + j, &mut scratch);
            }
        });
}

#[cfg(test)]
mod tests;

/// Mirrors `ep_calibrate`: for every frame slice of `chunk` (frame-major, stride `n`),
/// `x = (x − sub[i]) / div[i]` in f64 with separate rounding; NaN when the sample or a master
/// value is missing, or when the flat value is below `div_floor`. Negative results are kept.
pub fn calibrate(
    chunk: &mut [f32],
    sub: Option<&[f32]>,
    div: Option<&[f32]>,
    div_floor: f32,
    frames: usize,
    n: usize,
) {
    assert!(chunk.len() >= frames * n);
    assert!(sub.is_none_or(|s| s.len() >= n) && div.is_none_or(|d| d.len() >= n));
    chunk[..frames * n].par_chunks_mut(n).for_each(|frame| {
        for (i, x) in frame.iter_mut().enumerate() {
            *x = calibrate_one(*x, sub.map(|s| s[i]), div.map(|d| d[i]), div_floor);
        }
    });
}

#[inline]
pub fn calibrate_one(x: f32, sub: Option<f32>, div: Option<f32>, div_floor: f32) -> f32 {
    if !x.is_finite() {
        return f32::NAN;
    }
    let mut r = f64::from(x);
    if let Some(s) = sub {
        if !s.is_finite() {
            return f32::NAN;
        }
        r -= f64::from(s);
    }
    if let Some(d) = div {
        if !d.is_finite() || d < div_floor || div_floor.is_nan() {
            return f32::NAN;
        }
        r /= f64::from(d);
    }
    r as f32
}
