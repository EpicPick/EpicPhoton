//! 2-D convolution of real images with a fixed, centred-symmetric kernel by FFT (rustfft and
//! realfft), for kernels too wide for direct convolution (a Moffat PSF's wings).
//!
//! The image is padded to a fast FFT size (factors 2, 3, 5, 7) at least `kernel radius` wider
//! on each side; the padding mirrors the image (half from each edge, so the periodic domain
//! has no seam). Work runs on the padded domain ([`Convolver::pad`], [`Convolver::crop`]).
//! The kernel's transfer function is real (the kernel is symmetric in x and y), so the
//! adjoint convolution equals the convolution, as Richardson–Lucy needs.

use crate::deconvolve::mirror;
use rayon::prelude::*;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Smallest `m ≥ n` whose prime factors are 2, 3, 5 or 7.
pub(crate) fn fast_size(n: usize) -> usize {
    let mut m = n.max(1);
    loop {
        let mut k = m;
        for p in [2, 3, 5, 7] {
            while k.is_multiple_of(p) {
                k /= p;
            }
        }
        if k == 1 {
            return m;
        }
        m += 1;
    }
}

pub(crate) struct Convolver {
    w: usize,
    h: usize,
    /// Padded width and height.
    pub pw: usize,
    pub ph: usize,
    half: usize,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    col_fwd: Arc<dyn Fft<f32>>,
    col_inv: Arc<dyn Fft<f32>>,
    /// Transfer function, transposed layout (`half` rows of `ph`), scaled by `1 / (pw·ph)`.
    otf: Vec<f32>,
}

impl Convolver {
    /// `kernel`: `(2r + 1)²` values, row-major, symmetric, summing to 1.
    pub fn new(w: usize, h: usize, r: usize, kernel: &[f32]) -> Self {
        let (pw, ph) = (fast_size(w + 2 * r), fast_size(h + 2 * r));
        let half = pw / 2 + 1;
        let mut rp = RealFftPlanner::<f32>::new();
        let mut cp = FftPlanner::<f32>::new();
        let mut c = Self {
            w,
            h,
            pw,
            ph,
            half,
            r2c: rp.plan_fft_forward(pw),
            c2r: rp.plan_fft_inverse(pw),
            col_fwd: cp.plan_fft_forward(ph),
            col_inv: cp.plan_fft_inverse(ph),
            otf: Vec::new(),
        };
        // The kernel wrapped around the origin of the padded domain.
        let k = 2 * r + 1;
        let mut wrapped = vec![0f32; pw * ph];
        for dy in 0..k {
            for dx in 0..k {
                let y = (dy as i64 - r as i64).rem_euclid(ph as i64) as usize;
                let x = (dx as i64 - r as i64).rem_euclid(pw as i64) as usize;
                wrapped[y * pw + x] += kernel[dy * k + dx];
            }
        }
        let spec = c.forward(&wrapped);
        let scale = 1.0 / (pw * ph) as f32;
        c.otf = spec.iter().map(|z| z.re * scale).collect();
        c
    }

    /// The image (`w × h`) mirrored into the padded domain.
    pub fn pad(&self, src: &[f32]) -> Vec<f32> {
        let (w, h, pw, ph) = (self.w, self.h, self.pw, self.ph);
        let src_index = |i: usize, n: usize, p: usize| -> usize {
            if i < n {
                i
            } else if i - n < (p - n) / 2 {
                mirror(i as i64, n)
            } else {
                mirror(i as i64 - p as i64, n)
            }
        };
        let mut out = vec![0f32; pw * ph];
        out.par_chunks_mut(pw).enumerate().for_each(|(y, row)| {
            let sy = src_index(y, h, ph);
            let line = &src[sy * w..(sy + 1) * w];
            for (x, o) in row.iter_mut().enumerate() {
                *o = line[src_index(x, w, pw)];
            }
        });
        out
    }

    /// The image area of a padded buffer.
    pub fn crop(&self, padded: &[f32]) -> Vec<f32> {
        let mut out = vec![0f32; self.w * self.h];
        out.par_chunks_mut(self.w).enumerate().for_each(|(y, row)| {
            row.copy_from_slice(&padded[y * self.pw..y * self.pw + self.w]);
        });
        out
    }

    /// Spectrum of a padded real buffer, transposed (`half` rows of `ph`).
    fn forward(&self, x: &[f32]) -> Vec<Complex<f32>> {
        let (pw, ph, half) = (self.pw, self.ph, self.half);
        let mut rows = vec![Complex::new(0f32, 0f32); ph * half];
        rows.par_chunks_mut(half).enumerate().for_each_init(
            || (vec![0f32; pw], self.r2c.make_scratch_vec()),
            |(buf, scratch), (y, out)| {
                buf.copy_from_slice(&x[y * pw..(y + 1) * pw]);
                // Lengths are the planned ones: the transform cannot fail.
                let _ = self.r2c.process_with_scratch(buf, out, scratch);
            },
        );
        let mut cols = transpose(&rows, ph, half);
        cols.par_chunks_mut(ph).for_each_init(
            || vec![Complex::new(0f32, 0f32); self.col_fwd.get_inplace_scratch_len()],
            |scratch, col| self.col_fwd.process_with_scratch(col, scratch),
        );
        cols
    }

    /// Real padded buffer from a transposed spectrum (consumed).
    fn inverse(&self, mut cols: Vec<Complex<f32>>) -> Vec<f32> {
        let (pw, ph, half) = (self.pw, self.ph, self.half);
        cols.par_chunks_mut(ph).for_each_init(
            || vec![Complex::new(0f32, 0f32); self.col_inv.get_inplace_scratch_len()],
            |scratch, col| self.col_inv.process_with_scratch(col, scratch),
        );
        let mut rows = transpose(&cols, half, ph);
        drop(cols);
        let mut out = vec![0f32; pw * ph];
        out.par_chunks_mut(pw)
            .zip(rows.par_chunks_mut(half))
            .for_each_init(
                || self.c2r.make_scratch_vec(),
                |scratch, (o, spec)| {
                    // A real signal's DC (and Nyquist) bins are real; rounding leaves a tiny
                    // imaginary part, which the transform ignores anyway.
                    spec[0].im = 0.0;
                    if pw % 2 == 0 {
                        spec[half - 1].im = 0.0;
                    }
                    let _ = self.c2r.process_with_scratch(spec, o, scratch);
                },
            );
        out
    }

    /// Convolution of a padded buffer with the kernel (periodic on the padded domain).
    pub fn convolve(&self, x: &[f32]) -> Vec<f32> {
        let mut spec = self.forward(x);
        spec.par_iter_mut()
            .zip(self.otf.par_iter())
            .for_each(|(z, k)| *z *= *k);
        self.inverse(spec)
    }
}

/// `rows × cols` row-major → `cols × rows`, in parallel blocks of output rows.
fn transpose(src: &[Complex<f32>], rows: usize, cols: usize) -> Vec<Complex<f32>> {
    const B: usize = 32;
    let mut out = vec![Complex::new(0f32, 0f32); src.len()];
    out.par_chunks_mut(B * rows)
        .enumerate()
        .for_each(|(blk, chunk)| {
            let c0 = blk * B;
            let nc = chunk.len() / rows;
            for r in 0..rows {
                let line = &src[r * cols + c0..r * cols + c0 + nc];
                for (j, v) in line.iter().enumerate() {
                    chunk[j * rows + r] = *v;
                }
            }
        });
    out
}
