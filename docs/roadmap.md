# EpicPhoton roadmap — technical tasks and acceptance criteria

Phases follow ADR-001 §15. Status: ✅ done and verified · 🟡 partial · ⬜ not started.
"Verified" means the stated acceptance check was run on the reference machine
(RTX 3090 24 GB, 32 GB RAM, NVMe, Windows 11, driver 610.88) unless noted.

## Phase 0 — spikes

| ID | Task | Acceptance criteria | Status |
|---|---|---|---|
| P0-1 | Rune builds on Windows, pinned rev, patches | `cargo build -p epicphoton-desktop` succeeds; no "patch not used" warnings | ✅ |
| P0-2 | Native window with an image | Studio opens a window and shows a FITS preview via `Pixels`; headless `--snap` captures match | ✅ |
| P0-3 | First real CUDA kernel | `ep_saxpy` + stacking kernels load from PTX and run on the GPU; GPU = CPU reference in tests | ✅ |
| P0-4 | NVML telemetry | GPU name, driver, VRAM total/used/free, temperature, power, utilisation sampled; unavailable values shown "—" | ✅ (per-process VRAM unavailable under WDDM, displayed as such) |
| P0-5 | CUDA→RAM→texture path | Result preview copied device→host→`Pixels`; no interop assumed | ✅ |
| P0-6 | Design system | Obsidian & Photon tokens, WCAG AA contrast tests, component catalogue, 4 layout mockups, layout chosen | ✅ (Pipeline, ADR-004) |
| P0-7 | FITS spike | Read BITPIX 8/16/32/64/−32/−64, BZERO/BSCALE, BLANK→NaN, NAXIS 2/3; hostile headers rejected; f32 round trip | ✅ (compression and WCS still pending) |
| P0-8 | CUDA toolkit pipeline | `.cu` → PTX by nvcc in build.rs, committed PTX fallback | ✅ (ADR-002) |
| P0-9 | Compute Sanitizer run | `compute-sanitizer --tool memcheck` on the GPU tests: 0 errors | ⬜ next |

## Phase 1 — vertical slice

| ID | Task | Acceptance criteria | Status |
|---|---|---|---|
| P1-1 | Folder import | Header-only scan, parallel; unreadable files listed with reason; no count cap | ✅ (100 000-entry metadata test ⬜) |
| P1-2 | Resource manager | Ledger reservations atomic + RAII; budget = min(cap, free − reserve) with attributed bytes added back; tests | ✅ |
| P1-3 | Preflight | Estimated VRAM/RAM/disk ranges with sources and confidence, availability, budgets, strategy, blockers + resolutions | ✅ |
| P1-4 | Out-of-core stacking | Mean + global sigma clipping over bands; band size never changes results (bit-identical CPU) | ✅ |
| P1-5 | Dataset larger than RAM and VRAM | 400 × 24 MP = 38.4 GB decoded, stacked under budget; measured peaks within estimates | ✅ 11.6 s, VRAM 1.02 GiB (est. 1.01–1.03) |
| P1-6 | CPU backend, explicit | Same algorithms, selectable, compared with CUDA | ✅ max rel. diff 0.0 on benchmark |
| P1-7 | Export | Linear FITS −32 + coverage/rejection maps (u32) + JSON manifest; atomic; no overwrite without consent | ✅ |
| P1-8 | CLI | doctor, synth, plan, stack, benchmark, `--json`, Ctrl+C cancellation, stable exit codes | ✅ |
| P1-9 | Studio vertical slice | Import → preview → preflight → run/cancel with progress → result preview → reveal output | ✅ (interactive run by a person ⬜) |
| P1-10 | Pinned staging and GPU FITS decoding | Bounded host prefetch; i16 uploads use 2 B/sample; exact decode tests and measured A/B against host decode | ✅ ([benchmarks](../benchmarks/README.md)) |
| P1-11 | Project storage (SQLite) | `project.sqlite` schema v1 (ADR-001 §8), migrations tested, keyset pagination | ⬜ |
| P1-12 | Drop MPL deps from the UI build | Build Rune without `ogg-audio`/`hunspell` if unused; licence audit has no MPL-2.0 | 🟡 audit done (ADR-007, 2026-12-04): the Windows programs contain no MPL-2.0 (Rune compiles `symphonia`/`spellbook` only on macOS/Linux), `cargo deny check licenses` enforces it; turning the features off for Linux builds pending |
| P1-13 | Overlap GPU upload and compute | Independent CUDA buffers/streams with event ownership; verify overlap in traces and measure end-to-end | ⬜ |

## Phase 2 — deep sky

| ID | Task | Acceptance criteria | Status |
|---|---|---|---|
| P2-1 | Masters (bias, dark, flat, dark flat) | Mean masters by compatibility group; flat median normalization; synthetic truth; CLI and Studio | ✅ ([ADR-005](adr/ADR-005-calibration.md); median combination P3-1) |
| P2-2 | FITS calibration | Additive/multiplicative per channel, invalid masks, preserved negatives, no double bias subtraction; CPU = GPU | ✅ (CFA-site normalization in P2-3) |
| P2-3 | RAW/CFA + demosaic | Camera RAW import, Bayer/X-Trans, CFA-site flat normalization, demosaic tests | ✅ RAW import (one Import button), CFA flats, bilinear and super-pixel demosaicing of Bayer and X-Trans before registration ([ADR-008](adr/ADR-008-preparation-registration-develop.md)); camera/mode coverage grows with Rawler |
| P2-4 | Frame analysis | Background, star detection, centroids, FWHM, eccentricity, SNR on injected stars; false-positive rate | ✅ mesh background, MAD noise, moments; injected stars within 0.2 px, 0 false positives on noise, hot pixels and trails rejected; CLI `analyze`, Studio Analyze |
| P2-5 | Registration | Star matching + RANSAC, similarity/affine, GPU reprojection with masks, composed transforms; known-transform tests | ✅ triangle matching, deterministic RANSAC, similarity/affine/mirror, plausibility checks, Lanczos-3/bilinear reprojection with NaN coverage on the GPU (`ep_warp`, GPU = CPU within 1 ulp); known transforms within 0.2 px; calibration, demosaicing and luminance also on the GPU; star detection still on the CPU |
| P2-11 | Autonomous session processing | One command from a session folder to a picture; roles from folder names; fallbacks recorded; JSON report; real session end to end | ✅ `epicphoton auto` ([ADR-009](adr/ADR-009-autonomous-session-processing.md)), 134/134 Canon 40D lights |
| P2-6 | Normalisation and weights | Robust background/scale on common valid area; weights explicit in manifest | ✅ photometric scale from matched stars, per-channel offsets on the exact common area, noise weights; in headers and manifest |
| P2-7 | Generic alignment control points | Accept manual or externally supplied correspondences in the same transform solver as star matches; validate known transforms, residuals and degenerate point sets | ⬜ |
| P2-8 | Linear TIFF input | Import 16-bit integer and 32-bit float linear TIFF with explicit channel/layout support and acquisition role assignment; validate linear round trips | 🟡 uncompressed TIFF/BigTIFF input implemented; compression and role assignment pending |
| P2-9 | XISF interchange | Read and write PixInsight files with common metadata, compression and checksum verification | 🟡 monolithic uncompressed input without checksums |
| P2-10 | FITS extensions and compression | Read IMAGE extensions and `.fits.gz`/`.fits.fz` with checked file and decoder budgets | 🟡 uncompressed IMAGE extensions |

## Phase 3 — robustness

| ID | Task | Acceptance criteria | Status |
|---|---|---|---|
| P3-1 | Exact median out-of-core | Per-pixel exact selection over all frames; invariance to bands | ✅ `ep_median` bit-identical to the CPU mirror, equal to a full sort, band-invariant, out-of-core on the GPU |
| P3-2 | Checkpoints, pause/resume | Atomic checkpoints with hashes; resume after kill gives identical output | ⬜ |
| P3-3 | OOM and disk-full injection | Recoverable OOM shrinks bands and replans at last checkpoint; disk-full suspends before writing | ⬜ |
| P3-4 | Leak checks | Ledgers at zero after N jobs and cancellations (unit-tested now for single jobs) | 🟡 |
| P3-5 | Streamed preparation (ADR-012) | No aligned intermediates on disk: each band prepared on the fly from source windows, bit-identical to the intermediates; measured disk peak and time on real sessions | ✅ bit-identical on CPU and GPU (calibrated Bayer, rotations, meridian flip, 8 bands per channel); measurements in the README; GPU demosaicing of band windows and two GPU streams: IC 1805 stack step 147.9 → 50.3 s, bit-identical (2026-12-03); passes 1 and 2 overlap up to six frames (reading, GPU, analysis): IC 1805 preparation 116.3 → 39.8 s, bit-identical (2026-12-04) |

## Phase 4 — studio

Develop 🟡 (arcsinh and MTF stretch with highlight protection, star colour calibration, colour-plane alignment, gradient/vignetting, banding removal, wavelet noise reduction (plus adaptive removal of visible colour noise and luminance grain), multiscale detail, SCNR, saturation, crop, 16-bit PNG/TIFF with sidecar are done; photometric colour calibration on Gaia DR3 stars (ADR-010: local plate solving from the header pointing, catalogue colours online and cached) done; without a pointing, `--object` (CDS Sesame) with a scale search, SIP distortion terms, and an offline Gaia pack format with build and verified install (ADR-011; pack hosting open), blind solving by star quads on the pack (fields from ~0.7°), pack install from Settings; in the Studio, a "Gaia star colours" checkbox with an Object field and a median star | Gaia split (ADR-004); tone curves (master + per channel, monotone) with a histogram, and the edit history with undo/redo done; camera colour matrices, adaptive background, black point control, star reduction and Richardson–Lucy deconvolution done and in the automatic settings (Moffat PSF measured per channel, background term, damping, flux-conserving wing guard; Detail keeps clear of the measured stars, star-reduction discs use each star's measured radius; checked at 1:1 on Orion, M31, IC 1805; Studio previews cached on three levels: on Orion 0.04 s after a curve edit, 2 s after star reduction or detail, 8–9 s after noise reduction or stretch, bit-identical to uncached; ADR-008 amendment 2026-11-30); before/after comparison and star mask in the Studio), compare
split/blink, TIFF 16/32 and PNG exports with profiles, command palette, panel resizing,
captures at 1280×720 → 5120×1440, keyboard-only walkthrough, input latency p95 < 100 ms during a
job. ⬜

| ID | Task | Acceptance criteria | Status |
|---|---|---|---|
| P4-1 | Vignetting correction without flats | Opt-in smooth multiplicative model; exclude stars and extended objects from fit; validate bias against synthetic truth and flat-calibrated data | 🟡 quadratic surface on robust cell medians, bright cells rejected (Develop · Vignetting); validation against flat-calibrated data pending |
| P4-2 | Background neutralization and color-preserving stretch | Use valid background samples; compare channel balance and hue before/after stretch; leave linear source untouched | 🟡 background neutralisation, gradient removal, linked/unlinked stretch on a copy; hue comparison test pending |
| P4-3 | SCNR | Opt-in chromatic noise reduction with adjustable strength; test preservation of genuine green signal and bright-star colors | 🟡 average-neutral SCNR with strength; only excess green is reduced (tested); star-colour validation pending |
| P4-4 | Star mask | Generate and display the mask; use it to protect stars during Develop operations; validate on synthetic stars and crowded fields | ✅ mask from measured stars (model radius, or the measured profile's end, at most 3×), used by star reduction (masked erosion floored at the local background) and kept out of Detail; displayed in the Studio (Develop · Star mask, with Compare before/after); synthetic tests, Orion, M31, IC 1805 checked at 1:1 |
| P4-5 | Guidance for beginners | Every setting of Align, Stack and Develop explained in plain words; recommended choices named; resource plan readable without jargon; Develop renders without stale work | ✅ Simple / Expert (ADR-004, 2026-12-02): what will be done, essentials only in Simple, every setting explained in Expert; "Will it fit?"; one preview render at a time, newest wins, Live preview tick box and Render button |
| P4-6 | Dual-band (Hα + OIII) colour sessions (ADR-013) | Detect dual-band filters (Seestar LP, L-eXtreme, …) and not broadband ones; extract Hα and OIII with the Hα leak given or measured; HOO and mono outputs; automatic mode; Studio controls after mockups | ✅ engine, CLI (`develop --dual-band`, `--ha-leak auto`), `auto` and the Studio (design B: strip of the four pictures, OIII strength, export of HOO, Hα and OIII; leak in Expert) done; tested on synthetic data, IC 1805 (detected, leak measured), Orion and M31 (not detected); tri-band Hβ and extraction on the mosaic not done |

## Comparison references

- [DeepSkyStacker](https://github.com/deepskystacker/DSS): compare calibration, registration and
  stacking on the same inputs with documented versions and settings.
- [GraXpert](https://github.com/Steffenhir/GraXpert): compare background extraction on the same data
  and assess what remains of an injected gradient and genuine nebulosity.

Use these GPL tools as behavioral and output references. Implement EpicPhoton independently without
copying source code. Record algorithm and setting differences when reporting comparisons.

## Format coverage

| Use | Formats still to cover |
|---|---|
| Scientific files | `.fits.gz`, `.fits.fz`; lossless TIFF compression and TIFF export; XISF checksummed/compressed blocks and export |
| Camera RAW (current focus) | `.cr2`, `.cr3`, `.nef`, `.nrw`, `.arw`, `.raf`, `.rw2`, `.orf`, `.pef`, `.rwl`, `.dng` are candidates for the CLI and Studio importer (built by default; not redistributable before the LGPL review). Demosaicing and broader model/mode coverage remain pending. |
| Planetary acquisition | `.ser`, `.avi` (uncompressed/lossless) |
| Display and sharing | `.png`, `.jpg`, `.jpeg`, `.webp`; color-managed import and export; existing PNG preview writing is not a complete workflow |
| Additional image and video | `.exr`, `.heif`, `.heic`, `.avif`, `.jxl`, `.mp4`, `.mov`; audit color and codec availability |

## Phases 5–6

Drizzle, mosaics, LRGB/narrowband, astrometry, batch, editable DAG; optional local AI,
Milky Way, planetary, multi-GPU — each with its own ADR. ⬜
