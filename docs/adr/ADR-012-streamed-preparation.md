# ADR-012 — Streamed preparation: no aligned intermediates on disk

**Status:** Accepted (product owner, 2026-12-02) · **Date:** 2026-12-02 · Amends
[ADR-008](ADR-008-preparation-registration-develop.md) (preparation, normalisation)

## Context

ADR-008 prepared every light into an aligned 32-bit float RGB FITS intermediate, then stacked
the intermediates. The intermediates take `frames × width × height × 3 × 4` bytes whatever the
sources weigh: about 40.5 GB for the IC 1805 test session (420 Seestar frames, 6.49 GB of
16-bit sources, ~6× the originals) and 16.4 GB for the Orion session (134 CR2, ~10× the RAW
files). Writing them, then reading them back band by band, is also most of the I/O of a run.

The stacker never needs a whole prepared frame: it works band by band (rows of one channel),
every frame contributing the same band, so per-pixel statistics stay exact (ADR-001 §6). A band
of a prepared frame depends only on a small window of its source.

## Decision

### 1. The stack prepares each band on the fly

`photon_app::prepare::stream::StreamSource` implements `photon_stacking::BandSource`: the
executor asks it for a band of a run of frames instead of reading files. For an output band `O`
of channel `c` and a light registered through `T` (reference → frame):

1. `D = warp_source_rect(T, O)`: the demosaiced rectangle the reprojection reads (the image of
   `O`'s corners, the Lanczos-3 support of 2 px before and 3 after, one more pixel each side for
   the rounding of interior coordinates, clamped to the frame); `None` when `O` maps entirely
   outside the frame (the band is missing, NaN).
2. `S = demosaic_source_rect(D)`: the mosaic rectangle demosaicing reads (2 px around for
   bilinear, the blocks for super-pixel).
3. Only `S` is read from the file, calibrated with the same rectangle of the masters
   (`photon_cpu::calibrate_one`), demosaiced into channel `c` of `D`
   (`photon_processing::cfa::demosaic_window`), reprojected into `O`
   (`photon_registration::warp_window`, or the `ep_warp` kernel on a window), normalised.

Every step computes with the frame's **global** coordinates (`photon_core::PlaneWindow`): the
same function produces a pixel whether it reads the whole frame or a window, so a band is
**bit-identical** to the same pixels of the whole prepared frame. The `ep_warp` kernel takes a
source window and an output window (the whole frame is the window covering it); its launcher
checks, before launching, that the source window contains `warp_source_rect` of the output.

Calibration runs on the CPU (bit-identical to its kernel, tested in `photon-cuda`). When pass 2
ran on the GPU, the rest of a moved frame's band runs there too, on **sibling streams** of the
job's device (`CudaDevice::sibling`: same context, kernels and VRAM ledger, own stream) so it
overlaps the stacker's kernels: the calibrated mosaic window `S` is uploaded, demosaiced into
channel `c` of `D` by `ep_demosaic_window` (bilinear, global coordinates: the same function as
`ep_demosaic_bilinear` on the whole frame), reprojected by `ep_warp` and downloaded. Two
streams (`GPU_STREAMS`) take frames as they come, so one uploads or downloads while the other
computes. Super-pixel demosaicing, the reference frame and the CPU path demosaic on the CPU
(`demosaic_window`, bit-identical); without a GPU the reprojection runs on the CPU too.
(Amended 2026-12-03: demosaicing first ran on the CPU and a single locked stream did every
reprojection; see Measurements.)

Frames of a chunk are prepared in parallel, in groups whose source and demosaiced windows fit
the source's own RAM ledger: masters plus four whole-frame working sets (band windows are
usually a fraction of a frame, so many more frames run at once). Each GPU stream holds a mosaic
window, a demosaiced window and a band (three output planes at most; bilinear demosaicing keeps
the mosaic's size) and the CFA codes; `stream::vram_bytes` reserves them in the preflight.

### 2. Backgrounds on the frame's own samples

The normalisation offsets need each frame's sky background over the area every included frame
covers (ADR-008). It was the exact median of the **reprojected** frame over that polygon, which
required reprojecting every frame once to measure it, then again to stack it. It is now the
exact median of the frame's **own samples** (calibrated, demosaiced, not reprojected) over the
same polygon **mapped into the frame** by `T` (`area::map`). Same sky, same estimator, native
samples instead of interpolated ones; no reprojection in pass 2. Both modes (streamed and kept
intermediates) use this definition, so they give the same stack.

### 3. Intermediates only on request

`keep_intermediates` (CLI `stack --keep-aligned`, `auto --keep-work`) still writes the aligned
FITS frames (with `EPREGIST = T`), stacks them and keeps them. Without it nothing is written
between the steps. The preflight shows the streamed source's RAM (masters and working sets) and
VRAM as their own lines, takes them off the stack's budgets (`services::Reserved`), and shows
**0** temporary disk; the manifest's `preparation.streamed` records the device used (and
whether demosaicing ran there), the source's measured RAM peak, the thread-seconds spent
reading, calibrating and demosaicing on the CPU, reprojecting and waiting for a free GPU
stream, and for the GPU path the host seconds uploading, waiting for the kernels and
downloading, the device seconds of the kernels (CUDA events) and the number of device calls.

## Verification

- Windows bit-identical to whole frames: demosaicing (Bayer, X-Trans, bilinear and super-pixel,
  missing samples, edges and corners), CPU reprojection (dither, 30° rotation, meridian flip,
  partly outside), GPU reprojection on a sibling stream; GPU demosaicing of a window
  (`ep_demosaic_window`: Bayer and X-Trans, edges, corners, missing samples, every channel)
  equal to the CPU window and to the whole-frame demosaic; windows missing needed samples and
  outputs outside the mosaic are refused (CPU and launchers).
- End to end (`stream_tests.rs`): calibrated Bayer lights with a dark, a flat, dead pixels,
  dither, 1.5° and 25° rotations and a meridian flip, 8 bands per channel: the streamed stack is
  bit-identical to the stack of the written intermediates, pixel values and kept counts, on the
  CPU and on the GPU (RTX 3090, with GPU demosaicing asserted); RAM and VRAM ledgers return to
  zero.

## Measurements

IC 1805 (420 Seestar frames, 6.49 GB; RTX 3090, Ryzen 9 3900X, 32 GB, NVMe; `stack --register
--algo sigma`; free space of the output volume sampled every 0.25 s; one warm-up, then three runs
per mode, alternated):

- disk peak, result included: **42.2 GB** with intermediates, **0.4 GB** streamed;
- stacks bit-identical in all three pairs (0 of 24.9 M samples);
- streamed source RAM peak 0.27 GB;
- wall time, median of three: 653 s with intermediates, 488 s streamed. The machine ran other
  GPU work at the same time (one streamed run: 745 s, twice the GPU wait of the others), so this
  is reported as "not slower", not as a speed-up.

Against the previous version (`auto` on IC 1805, same settings, only change: section 2):
per-frame offsets moved by 0.005 σ of the frame noise (median, max 0.015 σ), the stack by a
uniform −0.08 to −0.10 σ of its noise, 99 % of pixels by less than 0.18 σ beyond that shift and
0.003 % by more than 1 σ (sigma-clipping decisions at the limit); no visible difference at 1:1
in the developed images.

### GPU demosaicing and two streams (2026-12-03)

Same session and command; v0.1.0 (single locked stream, CPU demosaicing) against this change,
both release builds of Rust 1.99.1, PTX from nvcc 12.9.86, driver 610.88; GPU idle before each
run (0 %, P0–P2, nothing else on the GPU but the desktop; nobody playing); no compilation during
the runs; OS file cache warm; one warm-up per version, then three runs per version, alternated;
median (min–max). Raw rows: `benchmarks/2026-12-03-stream-gpu-ic1805.jsonl`.

First, instrumented v0.1.0 (one run): the stack waited 140 s of its 148 s for the source.
Demosaicing on the CPU took 2069 thread-seconds (≥ 86 s of wall time on 24 threads), the
locked GPU section 55 s (upload 8.6 s, kernels 40.6 s, download 5.1 s), and because the frames
of a group wait for each other the two added up. Demosaicing, not the FP64 kernel, was the
bottleneck.

| | v0.1.0 | this change |
|---|---:|---:|
| Wall time | 306.3 s (300.6–308.0) | **173.3 s** (173.1–173.5) |
| Stack step | 147.9 s (147.4–148.2) | **50.3 s** (50.1–50.3) |
| … of which waiting for the source | 139.5 s | 43.0 s |
| … of which stacker compute | 8.0 s | 7.1 s |
| Preparation passes 1 + 2 (code unchanged) | 157.5 s (151.4–158.4) | 121.6 s (121.5–121.8) |
| CPU calibration + demosaicing (thread-s) | 2061.9 | 0.6 (none to calibrate) |
| Reading source windows (thread-s) | 176.7 | 202.6 |
| GPU device calls | 17 253 | 17 253 |
| GPU kernels, device time (both streams) | — (40.6 s instrumented) | 58.8 s |
| GPU upload / kernel wait / download, host s | — (8.6 / 41.2 / 5.1 s) | 17.7 / 60.3 / 5.0 s |
| VRAM peak = preflight estimate | 1108 MB | 1240 MB |
| RAM: staging peak / source peak | 3442 / 265 MB | 3442 / 265 MB |
| Disk peak | 0.4 GB | 0.4 GB |
| Output (stack, coverage, low and high rejection maps) | — | **bit-identical in all three pairs** (0 of 24 883 200 words each) |

The stack step is 2.94× faster (−97.6 s). The preparation passes also measured 36 s shorter
although their code did not change: pass 1 alone (`analyze --register`, four alternated runs per
version) takes 60.5–61.4 s in both versions with identical output, and the whole-frame
demosaicing kernel takes 1.85 ms in both. The cause is not identified, so that difference is not
claimed as a gain of this change; the attributable gain is the stack step's.

What bounds the stack step now: the Lanczos-3 kernel (FP64, 24 `sin` per pixel; 58.8
device-seconds over two concurrent streams, about 40 s of GPU time) and pageable copies. The
FP64 arithmetic is kept: lower precision would change the result.

## Consequences

- Temporary disk of a prepared stack: the result and its maps only.
- Each band reads a window of every source; with strong field rotation (alt-azimuth mounts) a
  band's window spans more rows, so sources are read several times over a run. Reads stay far
  below the former write + read of float32 RGB intermediates, and repeated reads of the same
  session are served by the operating system's file cache when it fits in RAM.
- The background offsets differ slightly from ADR-008's (native instead of interpolated
  samples of the same sky); results of earlier versions are not reproduced bit for bit.
- Not covered: camera RAW lights are still converted to 16-bit FITS at import (decoding a RAW
  per band would be far slower); that conversion is the remaining temporary disk of a RAW
  session.
- Limits of the GPU path (2026-12-03): each channel's band recomputes the Lanczos weights of
  the same output pixels (three times per frame and row range; sharing them needs the stacker
  to ask for the three channels together); copies use pageable memory; calibration and
  super-pixel demosaicing stay on the CPU; the preparation passes (122–158 s on IC 1805) are
  now most of a run. Measured on one session and one machine only.
