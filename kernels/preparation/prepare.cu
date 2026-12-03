// EpicPhoton preparation kernels (ADR-008): demosaicing, luminance and reprojection.
//
// Each kernel mirrors a CPU function operation for operation, so GPU and CPU agree:
// - ep_demosaic_bilinear, ep_demosaic_window ↔ photon_processing::cfa (DemosaicMethod::Bilinear)
// - ep_luminance3         ↔ photon_app::prepare::luminance (three planes)
// - ep_warp               ↔ photon_registration::warp::sample
// f64 products and sums use the _rn intrinsics (no FMA contraction), like Rust.
// NaN marks missing samples; every kernel is a grid-stride loop.

#include <cstdint>

#define EP_NAN __int_as_float(0x7fc00000)

extern "C" {

// Mean of the finite samples of colour `col` within `r` px of the global pixel (x, y) of the
// w × h mosaic, read from the window of sw columns at (sx0, sy0) that `src` holds (the whole
// frame when the window is the frame). Returns 1 with the mean in *res, 2 when the colour exists
// there but has no finite sample (*res = NaN), 0 when the colour does not occur in the window.
__device__ int ep_neighbour_mean(const float* src, const uint8_t* pat, uint32_t cw, uint32_t ch,
                                 uint32_t w, uint32_t h, uint32_t sx0, uint32_t sy0, uint32_t sw,
                                 uint32_t x, uint32_t y, uint8_t col, uint32_t r, float* res)
{
    const uint32_t y0 = y > r ? y - r : 0, y1 = (y + r < h - 1) ? y + r : h - 1;
    const uint32_t x0 = x > r ? x - r : 0, x1 = (x + r < w - 1) ? x + r : w - 1;
    double sum = 0.0;
    uint32_t count = 0;
    int any = 0;
    for (uint32_t yy = y0; yy <= y1; ++yy) {
        for (uint32_t xx = x0; xx <= x1; ++xx) {
            if (pat[(yy % ch) * cw + (xx % cw)] != col) continue;
            any = 1;
            const float v = src[(uint64_t)(yy - sy0) * sw + (xx - sx0)];
            if (isfinite(v)) { sum = __dadd_rn(sum, (double)v); count += 1u; }
        }
    }
    if (count > 0u) { *res = (float)(sum / (double)count); return 1; }
    if (any) { *res = EP_NAN; return 2; }
    return 0;
}

// Bilinear value of colour `c` at the global pixel (x, y) of the w × h mosaic (window as in
// ep_neighbour_mean): the sample itself for its own colour (NaN if not finite), else the mean of
// the colour within 1 px, else within 2 px, else NaN. Mirrors photon_processing::cfa::bilinear_at.
__device__ float ep_cfa_bilinear_at(const float* src, const uint8_t* pat, uint32_t cw, uint32_t ch,
                                    uint32_t w, uint32_t h, uint32_t sx0, uint32_t sy0,
                                    uint32_t sw, uint32_t x, uint32_t y, uint8_t c)
{
    float v;
    if (c == pat[(y % ch) * cw + (x % cw)]) {
        v = src[(uint64_t)(y - sy0) * sw + (x - sx0)];
        return isfinite(v) ? v : EP_NAN;
    }
    if (ep_neighbour_mean(src, pat, cw, ch, w, h, sx0, sy0, sw, x, y, c, 1u, &v) != 0) return v;
    if (ep_neighbour_mean(src, pat, cw, ch, w, h, sx0, sy0, sw, x, y, c, 2u, &v) != 0) return v;
    return EP_NAN;
}

// One-plane mosaic `src` (w × h) to three planes `out` (R, G, B). `pat` holds cw × ch colour
// codes (0 red, 1 green, 2 blue) in storage order, repeated from the origin.
__global__ void ep_demosaic_bilinear(const float* __restrict__ src, float* __restrict__ out,
                                     const uint8_t* __restrict__ pat, uint32_t cw, uint32_t ch,
                                     uint32_t w, uint32_t h)
{
    const uint64_t n = (uint64_t)w * h;
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        const uint32_t x = (uint32_t)(i % w), y = (uint32_t)(i / w);
        for (uint8_t c = 0; c < 3; ++c)
            out[c * n + i] = ep_cfa_bilinear_at(src, pat, cw, ch, w, h, 0u, 0u, w, x, y, c);
    }
}

// Colour `c` of the output rectangle dw × dh at (dx0, dy0) of the w × h mosaic, read from the
// window sw × sh at (sx0, sy0) that `src` holds (global coordinates: bit-identical to the same
// pixels of ep_demosaic_bilinear). The window must contain the rectangle grown by 2 px, clamped
// to the mosaic (the host checks it: `demosaic_source_rect`).
__global__ void ep_demosaic_window(const float* __restrict__ src, const uint8_t* __restrict__ pat,
                                   uint32_t cw, uint32_t ch, uint32_t w, uint32_t h,
                                   uint32_t sx0, uint32_t sy0, uint32_t sw,
                                   float* __restrict__ out, uint32_t dx0, uint32_t dy0,
                                   uint32_t dw, uint32_t dh, uint32_t c)
{
    const uint64_t n = (uint64_t)dw * dh;
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        const uint32_t x = dx0 + (uint32_t)(i % dw), y = dy0 + (uint32_t)(i / dw);
        out[i] = ep_cfa_bilinear_at(src, pat, cw, ch, w, h, sx0, sy0, sw, x, y, (uint8_t)c);
    }
}

// Mean of three planes, f32 adds in channel order (NaN propagates).
__global__ void ep_luminance3(const float* __restrict__ img, float* __restrict__ lum, uint64_t n)
{
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t i = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; i < n; i += stride) {
        float s = 0.0f;
        s = __fadd_rn(s, img[i]);
        s = __fadd_rn(s, img[n + i]);
        s = __fadd_rn(s, img[2 * n + i]);
        lum[i] = __fdiv_rn(s, 3.0f);
    }
}

__device__ double ep_lanczos3(double x)
{
    if (x == 0.0) return 1.0;
    if (fabs(x) >= 3.0) return 0.0;
    const double px = __dmul_rn(3.141592653589793, x);
    return __ddiv_rn(__dmul_rn(__dmul_rn(3.0, sin(px)), sin(__ddiv_rn(px, 3.0))), __dmul_rn(px, px));
}

// Sample of the w × h frame at the global pixel (x, y), read from the window of sw columns
// starting at (sx0, sy0) that `src` holds (the whole frame when the window is the frame).
#define EP_AT(x, y) src[(uint64_t)((y) - sy0) * sw + ((x) - sx0)]

// Bilinear sample at (sx, sy) inside the frame; v, lo, hi as the CPU's `bilinear`.
__device__ void ep_bilinear(const float* src, uint32_t w, uint32_t h, uint32_t sx0, uint32_t sy0,
                            uint32_t sw, double sx, double sy, float* v, float* lo, float* hi)
{
    const uint32_t x0 = (uint32_t)floor(sx), y0 = (uint32_t)floor(sy);
    const uint32_t x1 = x0 + 1 < w - 1 ? x0 + 1 : w - 1, y1 = y0 + 1 < h - 1 ? y0 + 1 : h - 1;
    const double fx = __dsub_rn(sx, (double)x0), fy = __dsub_rn(sy, (double)y0);
    const float s0 = EP_AT(x0, y0), s1 = EP_AT(x1, y0);
    const float s2 = EP_AT(x0, y1), s3 = EP_AT(x1, y1);
    if (!isfinite(s0) || !isfinite(s1) || !isfinite(s2) || !isfinite(s3)) {
        *v = EP_NAN; *lo = EP_NAN; *hi = EP_NAN;
        return;
    }
    const double gx = __dsub_rn(1.0, fx), gy = __dsub_rn(1.0, fy);
    const double top = __dadd_rn(__dmul_rn((double)s0, gx), __dmul_rn((double)s1, fx));
    const double bot = __dadd_rn(__dmul_rn((double)s2, gx), __dmul_rn((double)s3, fx));
    *v = (float)__dadd_rn(__dmul_rn(top, gy), __dmul_rn(bot, fy));
    *lo = fminf(fminf(s0, s1), fminf(s2, s3));
    *hi = fmaxf(fmaxf(s0, s1), fmaxf(s2, s3));
}

// Reprojection of `planes` planes: output pixel (ox0 + i, oy0 + j) of each ow × oh output window
// samples the w × h source frame at (a·x + b·y + tx, c·x + d·y + ty), global coordinates. NaN
// outside the frame. Each source plane holds the sw × sh window at (sx0, sy0) of the frame (the
// whole frame when the window is the frame), which must contain every sample read (the host
// computes it: `warp_source_rect`). lanczos = 1: clamped Lanczos-3 with bilinear near the border
// or when the 6×6 support has a missing sample.
__global__ void ep_warp(const float* __restrict__ srcs, uint32_t w, uint32_t h, uint32_t sx0,
                        uint32_t sy0, uint32_t sw, uint32_t sh, float* __restrict__ out,
                        uint32_t ox0, uint32_t oy0, uint32_t ow, uint32_t oh, uint32_t planes,
                        double a, double b, double c, double d, double tx, double ty,
                        uint32_t lanczos)
{
    const uint64_t n_out = (uint64_t)ow * oh;
    const uint64_t n = n_out * planes;
    const uint64_t stride = (uint64_t)blockDim.x * gridDim.x;
    for (uint64_t k = (uint64_t)blockIdx.x * blockDim.x + threadIdx.x; k < n; k += stride) {
        const uint64_t i = k % n_out;
        const float* src = srcs + (k / n_out) * ((uint64_t)sw * sh);
        const double x = (double)(ox0 + (uint32_t)(i % ow));
        const double y = (double)(oy0 + (uint32_t)(i / ow));
        const double sx = __dadd_rn(__dadd_rn(__dmul_rn(a, x), __dmul_rn(b, y)), tx);
        const double sy = __dadd_rn(__dadd_rn(__dmul_rn(c, x), __dmul_rn(d, y)), ty);
        if (!(sx >= 0.0 && sy >= 0.0 && sx <= (double)(w - 1) && sy <= (double)(h - 1))) {
            out[k] = EP_NAN;
            continue;
        }
        float bv, lo, hi;
        ep_bilinear(src, w, h, sx0, sy0, sw, sx, sy, &bv, &lo, &hi);
        if (!lanczos) { out[k] = bv; continue; }
        const int64_t ix = (int64_t)floor(sx), iy = (int64_t)floor(sy);
        if (ix < 2 || iy < 2 || ix + 3 >= (int64_t)w || iy + 3 >= (int64_t)h) { out[k] = bv; continue; }
        const double fx = __dsub_rn(sx, (double)ix), fy = __dsub_rn(sy, (double)iy);
        double wx[6], wy[6];
        for (int q = 0; q < 6; ++q) {
            wx[q] = ep_lanczos3(__dsub_rn(fx, (double)q - 2.0));
            wy[q] = ep_lanczos3(__dsub_rn(fy, (double)q - 2.0));
        }
        double acc = 0.0, wsum = 0.0;
        int missing = 0;
        for (int j = 0; j < 6 && !missing; ++j) {
            const int64_t yy = iy - 2 + j;
            for (int q = 0; q < 6; ++q) {
                const float v = EP_AT(ix - 2 + q, yy);
                if (!isfinite(v)) { missing = 1; break; }
                const double wgt = __dmul_rn(wx[q], wy[j]);
                acc = __dadd_rn(acc, __dmul_rn(wgt, (double)v));
                wsum = __dadd_rn(wsum, wgt);
            }
        }
        if (missing || fabs(wsum) < 1e-12 || !isfinite(bv)) { out[k] = bv; continue; }
        out[k] = fminf(fmaxf((float)__ddiv_rn(acc, wsum), lo), hi);
    }
}

} // extern "C"
