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

Calibration and demosaicing run on the CPU (bit-identical to their kernels, tested in
`photon-cuda`). The reprojection runs on the GPU when pass 2 ran there, on a **sibling stream**
of the job's device (`CudaDevice::sibling`: same context, kernels and VRAM ledger, own stream)
so it overlaps the stacker's kernels; otherwise on the CPU.

Frames of a chunk are prepared in parallel, in groups whose source and demosaiced windows fit
the source's own RAM ledger: masters plus four whole-frame working sets (band windows are
usually a fraction of a frame, so many more frames run at once). The GPU path holds one
demosaiced window and one band on the device (two output planes at most).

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
**0** temporary disk; the manifest's `preparation.streamed` records the device used, the
source's measured RAM peak and the thread-seconds spent reading, calibrating and demosaicing,
and reprojecting.

## Verification

- Windows bit-identical to whole frames: demosaicing (Bayer, X-Trans, bilinear and super-pixel,
  missing samples, edges and corners), CPU reprojection (dither, 30° rotation, meridian flip,
  partly outside), GPU reprojection on a sibling stream; windows missing needed samples are
  refused (CPU and launcher).
- End to end (`stream_tests.rs`): calibrated Bayer lights with a dark, a flat, dead pixels,
  dither, 1.5° and 25° rotations and a meridian flip, 8 bands per channel: the streamed stack is
  bit-identical to the stack of the written intermediates, pixel values and kept counts, on the
  CPU and on the GPU (RTX 3090); RAM and VRAM ledgers return to zero.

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
