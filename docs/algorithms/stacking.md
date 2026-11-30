# Stacking algorithms (as implemented)

Notation: for pixel *i*, frames *f* with finite sample *x_f*, weight *w_f ≥ 0*, normalisation
*v_f = x_f·s_f + o_f* (currently *s = 1, o = 0*; the kernels already take both). Non-finite
samples (NaN from BLANK, NaN/Inf floats) are missing and never counted.

## Weighted mean

*out_i = Σ w_f v_f / Σ w_f* over finite samples, accumulated in FP64 with FMA, frame chunk by
frame chunk; NaN when *Σ w_f = 0*. Coverage map = number of samples averaged.
Exact for any chunking up to FP64 rounding; on the CPU, chunks are summed in frame order, so
band and chunk sizes give bit-identical results (tested).

## Iterative kappa-sigma clipping (global)

Per pixel, over **all** frames (never per batch):

1. Interval *(−∞, +∞)*.
2. Kept values = finite *v_f* inside the interval. If their count equals the previous
   iteration's, or is < 3, stop.
3. *m* = unweighted mean, *s* = sample standard deviation (*n − 1*, two-pass) of kept values;
   stop if *s = 0*.
4. New interval *[m − κ_low·s, m + κ_high·s]*; repeat up to *max_iter* times.
5. *out_i* = weighted mean of values inside the final interval; `rejected_low` / `rejected_high`
   count finite values below / above it; coverage = values kept.

Centre is the mean (classic kappa-sigma). A median-centred variant needs exact per-pixel
selection and is planned with the out-of-core median (phase 3).

Out-of-core: a band holds every frame for its pixels, so statistics are exact whatever the
band size; the band shrinks as frames grow (floor: one pixel column = *frames × 4 B*).

## Tolerances (tests)

| Comparison | Criterion |
|---|---|
| CPU, different bands/chunks | bit-identical |
| GPU vs CPU, mean | coverage identical; relative difference ≤ 1.2e-7 |
| GPU vs CPU, sigma clipping | rejection and coverage maps identical on fixtures; values ≤ 1.2e-7 |
| Sigma clipping vs ground truth (synthetic trails) | RMS error < ½ of the mean's and < 8 ADU at σ = 20 ADU, N = 20 |

## Display stretch (not science)

Auto stretch on a ≤ 2²⁰-sample subsample: black point *median − 2.8 × 1.4826·MAD*, midtones
transfer putting the median at 0.25, linked across channels. Applied only to screen and PNG
renderings; FITS outputs are linear.
