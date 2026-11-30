// EpicPhoton stacking kernels (ADR-001 §6, §7).
//
// Layout conventions shared with the CPU reference (crates/photon-cpu):
// - A band is `n` pixels of one channel plane, contiguous.
// - A frame chunk is `frames` bands laid out frame-major: sample (f, i) at `f * n + i`, so
//   consecutive threads read consecutive addresses (coalesced).
// - NaN/Inf samples are missing data: never counted, never averaged, never confused with 0.
// - Statistics and accumulation are FP64; outputs are FP32.
//
// Every kernel is a grid-stride loop over pixels: correctness never depends on launch size.

#include <cstdint>

extern "C" {

// Weighted streaming mean, pass 1 of 2: for each pixel, adds `w * (x * scale + offset)` to
// `sum`, `w` to `wsum` and 1 to `count` for every finite sample of the chunk. Order of chunks
// changes the result only by FP64 rounding (associativity), which the tests bound.
__global__ void ep_mean_accumulate(const float* __restrict__ chunk,
                                   const float* __restrict__ weights,
                                   const float* __restrict__ scales,
                                   const float* __restrict__ offsets,
                                   double* __restrict__ sum,
                                   double* __restrict__ wsum,
                                   uint32_t* __restrict__ count,
                                   uint32_t frames,
                                   uint64_t n)
{
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        double s = sum[i];
        double ws = wsum[i];
        uint32_t c = count[i];
        for (uint32_t f = 0; f < frames; ++f) {
            const float x = chunk[(uint64_t)f * n + i];
            if (isfinite(x)) {
                const double w = (double)weights[f];
                const double v = (double)x * (double)scales[f] + (double)offsets[f];
                s = fma(w, v, s);
                ws += w;
                c += 1u;
            }
        }
        sum[i] = s;
        wsum[i] = ws;
        count[i] = c;
    }
}

// Weighted streaming mean, pass 2 of 2: `out = sum / wsum`, NaN where no sample contributed.
__global__ void ep_mean_finalize(const double* __restrict__ sum,
                                 const double* __restrict__ wsum,
                                 float* __restrict__ out,
                                 uint64_t n)
{
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        const double ws = wsum[i];
        out[i] = ws > 0.0 ? (float)(sum[i] / ws) : __int_as_float(0x7fc00000);
    }
}

// Iterative kappa-sigma clipping over ALL frames of each pixel (global, never per batch).
//
// Per pixel: values v_f = x_f * scale_f + offset_f over finite samples. Start with the
// interval (-inf, +inf). Each iteration computes the unweighted mean m and sample standard
// deviation s (n-1) of the values inside the current interval, then the new interval
// [m - klow*s, m + khigh*s]. Stops when the kept count no longer changes, when fewer than 3
// values remain, when s == 0, or after `max_iter` iterations. The output is the weighted mean
// of the kept values. `rej_low`/`rej_high` count finite values below/above the final interval;
// `kept` counts the values averaged. NaN where nothing is kept.
__global__ void ep_sigma_clip(const float* __restrict__ stack,
                              const float* __restrict__ weights,
                              const float* __restrict__ scales,
                              const float* __restrict__ offsets,
                              float* __restrict__ out,
                              uint32_t* __restrict__ rej_low,
                              uint32_t* __restrict__ rej_high,
                              uint32_t* __restrict__ kept,
                              uint32_t frames,
                              uint64_t n,
                              float klow,
                              float khigh,
                              uint32_t max_iter)
{
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        double lo = -INFINITY;
        double hi = INFINITY;
        uint32_t prev = 0xffffffffu;
        for (uint32_t it = 0; it < max_iter; ++it) {
            // Mean of kept values.
            double s = 0.0;
            uint32_t c = 0;
            for (uint32_t f = 0; f < frames; ++f) {
                const float x = stack[(uint64_t)f * n + i];
                if (!isfinite(x)) continue;
                const double v = (double)x * (double)scales[f] + (double)offsets[f];
                if (v >= lo && v <= hi) { s += v; c += 1u; }
            }
            if (c == prev || c < 3u) break;
            prev = c;
            const double m = s / (double)c;
            // Sample variance, second pass for stability.
            double q = 0.0;
            for (uint32_t f = 0; f < frames; ++f) {
                const float x = stack[(uint64_t)f * n + i];
                if (!isfinite(x)) continue;
                const double v = (double)x * (double)scales[f] + (double)offsets[f];
                if (v >= lo && v <= hi) { const double d = v - m; q = fma(d, d, q); }
            }
            const double sd = sqrt(q / (double)(c - 1u));
            if (sd == 0.0) break;
            lo = m - (double)klow * sd;
            hi = m + (double)khigh * sd;
        }
        double ws = 0.0, acc = 0.0;
        uint32_t nlo = 0, nhi = 0, nk = 0;
        for (uint32_t f = 0; f < frames; ++f) {
            const float x = stack[(uint64_t)f * n + i];
            if (!isfinite(x)) continue;
            const double v = (double)x * (double)scales[f] + (double)offsets[f];
            if (v < lo) { nlo += 1u; }
            else if (v > hi) { nhi += 1u; }
            else {
                const double w = (double)weights[f];
                acc = fma(w, v, acc);
                ws += w;
                nk += 1u;
            }
        }
        out[i] = ws > 0.0 ? (float)(acc / ws) : __int_as_float(0x7fc00000);
        rej_low[i] = nlo;
        rej_high[i] = nhi;
        kept[i] = nk;
    }
}

// Exact per-pixel median over ALL frames of each pixel (global, never per batch).
//
// Per pixel: values v_f = (float)(x_f * scale_f + offset_f) over finite samples (computed in
// f64 without FMA contraction, rounded to f32), compacted in place at the front of the pixel's column of `stack` (the
// band buffer is reloaded for every band). An in-place quickselect then finds the value of
// rank (k-1)/2; for an even count k the output is the f64 mean of that value and the smallest
// value above it. The median is unweighted. `kept` counts the finite values; NaN when k == 0.
__global__ void ep_median(float* __restrict__ stack,
                          const float* __restrict__ scales,
                          const float* __restrict__ offsets,
                          float* __restrict__ out,
                          uint32_t* __restrict__ kept,
                          uint32_t frames,
                          uint64_t n)
{
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        uint32_t k = 0;
        for (uint32_t f = 0; f < frames; ++f) {
            const float x = stack[(uint64_t)f * n + i];
            if (!isfinite(x)) continue;
            // Separately rounded multiply and add (no FMA contraction): bit-identical to the CPU.
            stack[(uint64_t)k * n + i] =
                (float)__dadd_rn(__dmul_rn((double)x, (double)scales[f]), (double)offsets[f]);
            k += 1u;
        }
        kept[i] = k;
        if (k == 0u) { out[i] = __int_as_float(0x7fc00000); continue; }
        const uint32_t r = (k - 1u) / 2u;
        int64_t lo = 0, hi = (int64_t)k - 1;
        while (lo < hi) {
            const float pivot = stack[(uint64_t)((lo + hi) / 2) * n + i];
            int64_t a = lo, b = hi;
            while (a <= b) {
                while (stack[(uint64_t)a * n + i] < pivot) ++a;
                while (stack[(uint64_t)b * n + i] > pivot) --b;
                if (a <= b) {
                    const float t = stack[(uint64_t)a * n + i];
                    stack[(uint64_t)a * n + i] = stack[(uint64_t)b * n + i];
                    stack[(uint64_t)b * n + i] = t;
                    ++a;
                    --b;
                }
            }
            if ((int64_t)r <= b) hi = b;
            else if ((int64_t)r >= a) lo = a;
            else break;
        }
        const float m1 = stack[(uint64_t)r * n + i];
        if (k & 1u) { out[i] = m1; continue; }
        float m2 = stack[(uint64_t)(r + 1u) * n + i];
        for (uint32_t j = r + 2u; j < k; ++j) m2 = fminf(m2, stack[(uint64_t)j * n + i]);
        out[i] = (float)(((double)m1 + (double)m2) * 0.5);
    }
}

// ---------------------------------------------------------------------------------------------
// FITS decoding on the device. `raw` holds `frames` band slices of big-endian samples exactly
// as stored in the files (frame-major, stride n samples); `out` receives physical f32 values.
// physical = (float)(bzero + bscale * stored), multiply and add rounded separately (the _rn
// intrinsics forbid contraction into an FMA) to match photon_io::fits::decode_samples bit for
// bit. Integer samples equal to BLANK, and non-finite floats, become NaN.
// Per-frame parameters: bzero[f], bscale[f], blank[f] (valid when has_blank[f] != 0).
// ---------------------------------------------------------------------------------------------

__device__ __forceinline__ float ep_phys(double v, double bz, double bs)
{
    return (float)__dadd_rn(__dmul_rn(bs, v), bz);
}

__device__ __forceinline__ uint32_t ep_bswap32(uint32_t x) { return __byte_perm(x, 0u, 0x0123u); }

#define EP_DECODE_LOOP(BODY)                                                                     \
    const uint64_t total = (uint64_t)frames * n;                                                 \
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;                                    \
    for (uint64_t k = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; k < total; k += stride) { \
        const uint32_t f = (uint32_t)(k / n);                                                    \
        BODY                                                                                     \
    }

__global__ void ep_decode_u8(const uint8_t* __restrict__ raw, float* __restrict__ out,
                             const double* __restrict__ bzero, const double* __restrict__ bscale,
                             const long long* __restrict__ blank, const uint8_t* __restrict__ has_blank,
                             uint32_t frames, uint64_t n)
{
    EP_DECODE_LOOP(
        const uint32_t v = raw[k];
        out[k] = (has_blank[f] && (long long)v == blank[f]) ? __int_as_float(0x7fc00000)
                                                           : ep_phys((double)v, bzero[f], bscale[f]);)
}

__global__ void ep_decode_i16(const uint16_t* __restrict__ raw, float* __restrict__ out,
                              const double* __restrict__ bzero, const double* __restrict__ bscale,
                              const long long* __restrict__ blank, const uint8_t* __restrict__ has_blank,
                              uint32_t frames, uint64_t n)
{
    EP_DECODE_LOOP(
        const uint16_t u = raw[k];
        const int16_t v = (int16_t)(uint16_t)((u >> 8) | (u << 8));
        out[k] = (has_blank[f] && (long long)v == blank[f]) ? __int_as_float(0x7fc00000)
                                                           : ep_phys((double)v, bzero[f], bscale[f]);)
}

__global__ void ep_decode_i32(const uint32_t* __restrict__ raw, float* __restrict__ out,
                              const double* __restrict__ bzero, const double* __restrict__ bscale,
                              const long long* __restrict__ blank, const uint8_t* __restrict__ has_blank,
                              uint32_t frames, uint64_t n)
{
    EP_DECODE_LOOP(
        const int32_t v = (int32_t)ep_bswap32(raw[k]);
        out[k] = (has_blank[f] && (long long)v == blank[f]) ? __int_as_float(0x7fc00000)
                                                           : ep_phys((double)v, bzero[f], bscale[f]);)
}

__global__ void ep_decode_f32(const uint32_t* __restrict__ raw, float* __restrict__ out,
                              const double* __restrict__ bzero, const double* __restrict__ bscale,
                              const long long* __restrict__ blank, const uint8_t* __restrict__ has_blank,
                              uint32_t frames, uint64_t n)
{
    (void)blank;
    (void)has_blank;
    EP_DECODE_LOOP(
        const float v = __int_as_float((int)ep_bswap32(raw[k]));
        out[k] = isfinite(v) ? ep_phys((double)v, bzero[f], bscale[f]) : __int_as_float(0x7fc00000);)
}

// ---------------------------------------------------------------------------------------------
// Calibration of `frames` band slices in place (frame-major, stride n):
//   x = (x - sub[i]) / div[i]
// `sub` is the master dark (raw, bias included) or the master bias; `div` the normalised
// master flat. Each term is optional. Missing input or master values, and flat values below
// `div_floor` (dead or vignetted to nothing), give NaN: missing, never 0 or infinity.
// Computed in f64 with separately rounded subtract and divide (matches photon_cpu::calibrate).
// Negative results are kept: no clipping of the signal.
// ---------------------------------------------------------------------------------------------
__global__ void ep_calibrate(float* __restrict__ chunk, const float* __restrict__ sub,
                             const float* __restrict__ div, uint32_t has_sub, uint32_t has_div,
                             float div_floor, uint32_t frames, uint64_t n)
{
    const uint64_t total = (uint64_t)frames * n;
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t k = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; k < total; k += stride) {
        const uint64_t i = k % n;
        const float x = chunk[k];
        if (!isfinite(x)) { chunk[k] = __int_as_float(0x7fc00000); continue; }
        double r = (double)x;
        if (has_sub) {
            const float s = sub[i];
            if (!isfinite(s)) { chunk[k] = __int_as_float(0x7fc00000); continue; }
            r = __dsub_rn(r, (double)s);
        }
        if (has_div) {
            const float d = div[i];
            if (!(d >= div_floor) || !isfinite(d)) { chunk[k] = __int_as_float(0x7fc00000); continue; }
            r = __ddiv_rn(r, (double)d);
        }
        chunk[k] = (float)r;
    }
}

// Phase-0 smoke kernel: y[i] = a * x[i] + y[i]. Validates module load, launch and transfers.
__global__ void ep_saxpy(float a, const float* __restrict__ x, float* __restrict__ y, uint64_t n)
{
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        y[i] = fmaf(a, x[i], y[i]);
    }
}

} // extern "C"
