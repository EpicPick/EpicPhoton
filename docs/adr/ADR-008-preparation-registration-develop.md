# ADR-008 — Light preparation, registration, normalisation, median and Develop

**Status:** Accepted · **Date:** 2026-11-28

## Context

Stacks were combined in the sensor grid: dithered or drifting sessions blurred, CFA mosaics
stayed grey, and there was no way to go from a linear stack to a viewable image. ADR-001 §6
plans analysis, registration (star matching, RANSAC, reprojection with masks), normalisation and
weights, an exact median and a non-destructive Develop step.

## Decision

### Preparation (`photon_app::prepare`)

Before stacking, lights may be *prepared* into aligned 32-bit float FITS intermediates, which
the existing engine then stacks (any algorithm, CUDA or CPU, out-of-core, unchanged budgets).

1. **Pass 1** reads each light once: calibration with the session's masters (the stacker's
   formula, `photon_cpu::calibrate_one`), demosaicing of CFA frames, star detection on the
   luminance and frame metrics.
2. **Reference**: the user's choice, else the frame with the most stars per FWHM².
3. **Registration** of every frame on the reference; failures (too few stars, no consistent
   pattern, implausible solution) **exclude the frame with its reason**, listed in the manifest
   and the Studio. A frame is never stacked misaligned.
4. **Pass 2**: calibrate, demosaic, reproject on the reference grid (NaN outside coverage),
   normalise, write the intermediate. The reference is processed first.
5. The intermediates carry `EPREGIST = T` (import ignores them), live in
   `<output folder>/aligned-<stamp>` and are deleted after the stack, on failure or on
   cancellation, unless the user keeps them.

> **Amended by [ADR-012](ADR-012-streamed-preparation.md) (2026-12-02):** by default nothing is
> written. Pass 2 only measures the backgrounds; the stack prepares each band on the fly from a
> window of every light, bit-identical to the intermediates. Intermediates are written only when
> the user keeps them.

Preparation runs whenever registration is enabled or the lights are CFA mosaics. The preflight
adds the per-frame working set (RAM, exact) and the intermediates (disk, exact) to the stack
plan computed on stand-ins of the intermediates; either one not fitting is a blocker. At run
time the stack is re-planned on the real intermediates.

### Demosaicing (`photon_processing::cfa`)

Explicit user choice: **bilinear** (same-colour 3×3 neighbour mean, 5×5 fallback for X-Trans;
exactly classic bilinear for Bayer) or **super-pixel** (one RGB pixel per 2×2 Bayer or 3×3
X-Trans block, no interpolation, reduced resolution; refused for patterns whose aligned blocks
lack a colour). Missing samples are skipped; no finite source gives NaN.

### Analysis (`photon_registration::stars`)

Mesh background (exact cell medians, bilinear), noise σ = 1.4826·MAD of the
background-subtracted plane, strict 3×3 local maxima above k·σ, moment-based centroid, FWHM and
eccentricity, flux and background-limited SNR (no gain assumed). Rejected and counted: border
or missing windows, FWHM below 1 px (hot pixels), eccentricity above 0.8 (trails), saturated
peaks. Validated on injected stars: recall, sub-0.2 px centroids, zero false positives on noise.

### Registration (`photon_registration::matching`, `warp`)

Triangle invariants of the 35 brightest stars, mutual-best votes, exhaustive (deterministic)
RANSAC over candidate pairs for direct and mirrored similarities, then least-squares refinement
of a similarity or affine model on mutual nearest neighbours among the 800 brightest stars.
Plausibility: scale within ±20 % and RMS ≤ 2 px, otherwise refused (real DSLR frames show about 1 px of per-star residual from centroid noise and distortion; a 1 px limit rejected 131 of 134 correct registrations of a Canon 40D session). Reprojection is
bilinear or clamped Lanczos-3 (default).

### Preparation on the GPU (`kernels/preparation/prepare.cu`, `photon_app::prepare::gpu`)

With a CUDA device, calibration (the stacking calibration kernel), bilinear demosaicing
(`ep_demosaic_bilinear`, Bayer and X-Trans), the luminance used for star detection
(`ep_luminance3`) and the multi-plane reprojection (`ep_warp`, bilinear or Lanczos-3) run on the
GPU; star detection, matching, normalisation statistics and file I/O stay on the CPU. The device
buffers (one raw frame, RGB planes, luminance, warped output, masters) are allocated once per
job on the device ledger, whose budget is set from the policy before the preparation (the stack
plan sets its own budget afterwards). Each kernel has a CPU mirror and a GPU-vs-CPU test:
demosaicing and luminance are bit-identical, reprojection within one f32 ulp (only `sin`/`cos`
may differ). Super-pixel demosaicing, or a GPU that cannot be set up within the budget, falls
back to the CPU path (logged).

### Normalisation and weights

One scale per frame, `1 / median(flux_frame / flux_reference)` over matched stars
(transparency, exposure), applied to all channels; one offset per channel so the sky background,
the exact median over the area **every included frame covers** (convex polygon intersection),
equals the reference's. *Since ADR-012 the median is taken over the frame's own samples of that
area (the polygon mapped into the frame), before reprojection.* Weights: equal, or `1 / (σ·scale)²` normalised to a maximum of 1. Scales,
offsets and weights are written in the intermediates' headers and the stack manifest.

### Exact median (`ep_median`, `photon_cpu::median`)

Per pixel over all frames (never per batch), unweighted, the f64 mean of the two central values
for an even count. GPU: compaction of the finite normalised values in place and quickselect,
with separately rounded multiply and add (no FMA) so it is **bit-identical** to the CPU mirror.
It uses the sigma-clipping layout (all frames of a band at once), so it is out-of-core by bands.

### Develop (`photon_processing::develop`, `photon_app::develop`)

On a copy of the linear stack, in this order:

1. **Crop** (automatic: the largest rectangle at least half of the included frames cover, so
   the noise at its edge is at most √2 × the fully covered noise; `area::covered_rect`). The
   area *every* frame covers, used before, lost half the width of a Seestar (alt-az) session
   with 17.8° of field rotation. Normalisation statistics still use the area every frame covers.
2. **Banding removal** (opt-in): per column then per row, the median of the samples below
   sky + 20 σ is compared with its ±15 neighbours and only that narrow offset is subtracted;
   gradients and nebulae, wider than the window, are untouched.
3. **Background model** (opt-in): polynomial surface on robust cell medians with rejection of
   bright cells, subtracted (gradient) or divided (vignetting); then **neutralisation** of the
   sky per channel. The sky level of a channel is its median over the darker half of the
   smoothed luminance (the same pixels for every channel), both for neutralisation and as the
   pivot of every white balance (`bg + (x − bg)·k`). Until 2026-11-30 neutralisation equalised
   the mean of a fitted surface and the white balance pivoted on the plane's median: where a
   nebula fills much of the frame both lie above the sky. Orion, dark sky R / G / B in 8-bit
   levels (medians of three star-free patches): median-star rule 7–9 / 9–11 / 8–11 before,
   8–10 / 8–11 / 8–11 after; photometric ×0.445 R 9–12 / 7–9 / 8–9 (red) before, 3–6 / 11–13 /
   10–12 (cyan) with only the white-balance pivot fixed, 9–11 / 7–9 / 8–9 after both: a red
   excess of about 2 levels remains with the photometric multipliers, not yet explained. Tests `white_balance_keeps_the_dark_sky_neutral_beside_a_large_nebula`,
   `neutralisation_equalises_the_sky_beside_a_large_red_nebula`.
4. **Colour**: colour-plane alignment (done first, on the whole stack: red and blue registered
   on green by their stars, similarity, scale within 1 %: lateral chromatic aberration,
   dispersion). **Camera colour** (`photon_processing::colour`): for RAW sources, the import
   computes a camera RGB → linear sRGB matrix with daylight (D65) white from the camera's
   colour matrix (Rawler's DNG-style `XYZ → camera` table, dcraw's method) and writes it as
   `CCM11`…`CCM33`; intermediates and the stack inherit it when every source agrees, and
   Develop applies it right after banding removal. **Star colour calibration** (multipliers
   making the *median* unsaturated star white, from aperture photometry on a first linear pass
   without noise reduction, at least 20 stars). With both, the stars check the matrix: if the
   median star needs more than a factor 1.6 on any channel under the daylight matrix (a
   modified camera without its IR-cut filter, a filter, strong extinction), the matrix is
   dropped and the stars calibrate; the choice and its reason are in `color_note`. Then the
   manual white balance (around the sky) and SCNR.
5. **Deconvolution** (opt-in, iterations, `photon_processing::deconvolve`, revised 2026-11-29):
   damped Richardson–Lucy with a background term, **one PSF per channel**, by FFT (`rustfft`
   and `realfft`, MIT/Apache-2.0 and MIT, pure Rust). Each step answers a measured defect:
   - **PSF** (`photon_app::psf`, `photon_processing::psf`): stars detected on the luminance;
     isolated (no star above 5 % of its flux within 4 FWHM + 2 FWHM), round, unsaturated ones
     (≤ 200, highest SNR) are sampled out to 4 FWHM in each channel and fitted with a Moffat
     (FWHM, β; free amplitude and background per star); the Gaussian is kept when it fits as
     well. The old Gaussian PSF is wider than real stars at the shoulders, which RL can only
     explain with a negative ring. Measured: Orion R 5.22 / G 3.93 / B 4.45 px (β 20 / 7.8 /
     4.6), IC 1805 3.04 / 2.73 / 3.22 px, M31 (mono, binned) 1.70 px. The channels differ
     (chromatic blur): with one luminance PSF the blue wing of a star survived as a blue ring.
   - **Background term** `d ≈ K⊛u + b` (Snyder et al. 1993), `b` the local background (masked
     Gaussian mean of the pixels outside star areas) or the pixel where lower: without it RL
     moves the sky around a star into its core (−2.5 σ ring on synthetic Moffat stars, and the
     red sky of Orion pushed 15 units under its background).
   - **Damping** (White 1994) on the PSF-filtered residual in its own noise units: noise is
     not fitted, systematic wing residuals are (per-pixel damping gained 3–5 % flux).
   - **Where**: structures (PSF-filtered plane 4–12 σ above the sky) and the PSF's whole support
     (99.5 % of its flux) around stars detected **once on the luminance** (opening top-hat,
     6 σ): per-channel detection sharpened single-channel noise peaks into coloured dots.
   - **Guards**: RL's change is applied at 70 % (a blend of two flux-conserving images): bright
     stars have halos wider than the measured PSF, and a fully emptied inner wing read as a gap
     between core and halo; no pixel is lowered under its local background; clipped cores (and
     two FWHM around) are untouched.
   Tests: synthetic Moffat stars narrower than with a Gaussian PSF of the same FWHM, flux within
   5 % (measured +3.5 %), no annulus 1–4 FWHM under −0.3 σ, also per channel with a star wider
   in blue; FFT convolution equal to direct convolution. Real data (20 iterations, crops at 1:1,
   radial profiles per channel): no ring of its own on Orion, M31, IC 1805; stars visibly
   tighter. Cost on the CPU: about +17 s on Orion (10 Mpx, 3 channels), +4 s on M31, +12 s
   on IC 1805 (single runs, Ryzen 9 3900X). **In the automatic settings since 2026-11-29**
   (20 iterations), once two neighbouring steps stopped turning sharper stars into rings: the
   Detail step dug a dark moat around them and the star-reduction disc, sized for a Gaussian,
   covered only their narrow core and left a grey ring at its edge (both visible at 1:1 on
   IC 1805, both fixed in 7 and 8 below).
6. **Noise reduction** (0–1): à-trous wavelets (scales 1–8 px), soft thresholds at a multiple
   of each layer's measured noise, on the luminance (same additive change on every channel)
   and on the chrominance planes at 1.5× strength, faded out from 3 to 10 σ above the sky of
   the smoothed luminance so stars and bright structures keep their colour. Before and after
   it, **isolated dips** up to 3 px wide are filled with the median of the 16-pixel ring 2 px
   around them when they are more than 5 σ below it, σ being the spread of `pixel − ring
   median` (local noise): soft thresholding otherwise leaves the strongest negative noise as
   black dots (IC 1805: 2351 dots → 1). Peaks (stars) are never touched.
   **Adaptive colour noise** (`adaptive_noise`, automatic settings; `photon_processing::noise`):
   the colour noise the chosen stretch will show at the sky is measured, then removed where
   visible. Per à-trous layer (1–16 px) of each `channel − L` plane, the robust σ on the darker
   half of the image (one pixel in 7) is converted to display levels by the curve's `y / x` at
   the sky; a layer above 0.75/255 (a perceptual limit, the same for every image) is
   soft-thresholded at the level that leaves 0.75/255 of Gaussian noise (closed-form residual
   of soft thresholding), measured again, at most 3 passes. Stars and bright structures keep
   their colour (the same fade as above) and the luminance is unchanged. Measured with the
   automatic settings: Orion 0.33 / 0.54 at 8 / 16 px, under the limit, untouched; IC 1805
   (background lifted to 0.16) 1.24 → 0.73 and 1.80 → 0.88. 32 px layers are not cleaned: a
   nebula's real colour spreads over ~64 px of the sky around it there (a synthetic red patch
   read as 3.7/255 of "noise"). Cost about 2 s on 10 Mpx (single run). A pixel missing in
   only one channel (the 1 px edge left by the alignment of the colour planes) is left as it
   is: it once made the whole wavelet neighbourhood's chrominance NaN, a ~60 px transparent
   frame in the Studio when nothing was cropped (test `a_pixel_missing_in_one_channel_does_not_spread`).
   **Adaptive luminance grain** (same switch, after the colour clean-up;
   `photon_processing::lumnoise`, `DevelopReport.luma_cleanup`): the same measure on the
   à-trous layers (1–32 px) of the luminance **with its stars replaced by the local
   background**, converted to display levels by the curve's slope at the sky; layers from 4 px
   up above 1.0/255 are soft-thresholded down to it (1–2 px stay the fixed noise reduction's
   job, else the sky turns plastic), at most 3 passes. Where the next larger scale of the
   star-free plane stands 2–4 of its σ away from the sky, **above or below** (nebulae, dust
   lanes), the change fades out. The change is added to every channel alike. Measured with
   the automatic settings (levels /255, layers 1…32 px): IC 1805 before 0.35 / 0.42 / 0.55 /
   0.83 / 1.03 / 1.07, after at most ~1.0; Orion and M31 at most 0.34, untouched. A first
   version measured with the stars in drew a dark bubble around every star (the negative
   ring of their 16–32 px coefficients was thresholded): rejected. **Finding**: measured
   without stars, IC 1805's luminance grain is already at the limit; its "grainy" look comes
   from the dense field of faint stars and from small, strongly coloured stars, whose colour
   noise the 3–10 σ colour protection keeps (open).
7. **Star reduction** (0–1, `photon_processing::starmask`): stars detected on the developed
   luminance (saturated ones included) are drawn as discs out to the larger of two radii:
   where their Gaussian profile falls to 2 σ of the sky (peak, or flux for clipped stars), and
   where their **measured** azimuthal profile ends (`measured_radius`): it falls to 0.5 σ above
   the local background (the median of a 4 px band at 8 FWHM, at most 48 px) or stops
   decreasing (less than 0.1 σ over 2 px: a nebula or gradient under the star, which the outer
   band does not reach; without this test discs grew over whole nebulae, as the Studio's star
   mask view showed on Orion), at most 3 model radii. Real stars have wings
   a Gaussian of the same FWHM has not (deconvolved stars, halos), and a disc covering only
   the core left a ring. Soft edge; inside, two passes of 1 px grey erosion blended by
   `mask · strength`, never below the local background (a Gaussian mean of the star-free
   pixels around), so a removed star leaves the surrounding sky or nebula and never a dark
   hole. Erosion commutes with the tone curve, so linear and stretched reductions agree.
   Automatic: 0.5; at 1.0 dense clusters turn into streaks.
8. **Detail** (0–2): multiscale enhancement of the luminance measured on the linear data,
   before the stretch, in a compressed space `asinh((L − sky) / 3σ)`; applied only on
   structures (mask from sky + 5 σ to + 25 σ), deringing floor 75 % of the signal, hues kept.
   **Stars are kept out of it** (the star-reduction discs of the measured stars, also built
   when only Detail is on): off the stars, the layers come from the luminance with its stars
   replaced by the local background, since a compact star's ring of negative fine layers dug
   a moat into the nebula around it (synthetic test: the star changed its surroundings by up
   to 21 % of their signal, 0.85 % with the mask); on the stars only the positive part of
   their own layers is applied (brighter cores, nothing darkened). Peaks found by an opening
   with a square window are not used for this: on a galaxy's cusp (M31) its corners left
   straight streaks in the mask.
9. **Stretch**: arcsinh (Lupton et al. 2004) driven by the luminance, hue-preserving, black
   point median + k·σ (Studio: "Black point", −5 to 0 σ) but never clipping more than 0.1 % of
   the pixels, white point the 99.99th percentile, β solved so the sky lands on the target;
   pixels that would exceed 1 are scaled as a whole. **Adaptive background**
   (`asinh::adaptive_target`, Studio "Lift faint signal"): the extended signal is the 95th
   percentile of 8 × 8 px block medians (stars rejected) above their median; the background
   level is the lowest ≥ the chosen minimum (0.04 in auto) at which that signal renders 0.10
   of full scale above the sky, at most 0.16 (noise grain limit). Measured: Orion 0.04, M31
   0.04, IC 1805 (Seestar, 70 min) 0.16, where the fixed 0.04 hid the nebula.
   **Highlight protection**: near a channel's saturation plateau (clipped star cores) the
   pixel blends to neutral white. The earlier MTF auto stretch and a manual stretch remain
   available.
10. Saturation in the stretched space.
11. **Curves** (`photon_processing::curves`, manual; none in the automatic settings): a master
    curve on every channel, then one per channel, on the 16-bit rendering after the stretch
    (a display adjustment; the linear data are never changed). Monotone cubic Hermite
    interpolation (Fritsch & Carlson 1980) through at most 16 points per curve, (0, 0) and
    (1, 1) implied: rising points give a rising curve with no overshoot between them
    (tested), applied through 16-bit lookup tables. The Studio's histogram behind the
    editor is the rendering's brightness before the curves.

Rendered as 16-bit PNG or TIFF with an alpha channel where data is missing (never black), plus a
`.develop.json` sidecar with parameters and measurements; the FITS orientation (row 0 at the
bottom) is flipped for display. The Studio previews every change; the linear FITS is never
written. The automatic settings are those of ADR-009.

## Consequences

- Dithered sessions keep the single-frame sharpness: on 24 synthetic 2048×1536 frames dithered
  by ±15 px and ±0.3°, the registered stack has FWHM 4.38 px (single frame 4.44) and SNR 50.8,
  the unregistered one FWHM 6.25 px, eccentricity 0.50 and SNR 9.9 (RTX 3090, release build,
  `epicphoton analyze`).
- Preparation needs temporary disk (the preflight states it) and reads the lights twice.
- Calibration, demosaicing, luminance and reprojection run on the GPU; star detection,
  matching and normalisation statistics on the CPU. The GPU preparation has not been
  benchmarked against the CPU path (a run on the reference machine was abandoned), so no
  speed-up is claimed. Drizzle and manual control points (P2-7) remain open.

## Amendment 2026-11-29 — Develop cost

Measured on Orion (3908 × 2602 × 3, automatic settings, release build, RTX 3090 / Ryzen 9
3900X, single runs): a full develop took 37.8 s, of which deconvolution 14.3 s, noise reduction
4.6 s, colour clean-up 2.1 s, alignment + PSF + colour calibration about 4.9 s, two colour
probes 3.7 s each (3.4 s of it a colour clean-up the probe does not need, now skipped), star
mask 1.3 s, render 2.5 s. The Studio keeps one cache entry (`photon_app::develop`, bounded to
one image of the source size) with the result of every step up to the deconvolution, keyed
by a hash of the source and of the settings those steps read; the "Before" layer is cached
likewise. A Studio preview of Orion now takes 34.6 s the first time and 10.9–11.2 s after a
change of noise reduction, detail, star reduction, stretch or saturation (38 s before).
Cached and uncached renders are bit-identical (test).

Star detection on the GPU was considered: `analyze` takes 0.14 s on a 10 Mpx luminance (median
of 3 runs, same machine), so a GPU version would save at most about a minute on the 420-frame
IC 1805 session; not done.

## Amendment 2026-11-30 — Studio preview speed

Measured with `crates/photon-app/examples/preview_steps.rs` (release build, RTX 3090 /
Ryzen 9 3900X, warm-up then median of 3 runs, nothing else running), whole Studio preview
after one setting changed, first cache level warm:

| change | Orion before | Orion after | IC 1805 after |
|---|---|---|---|
| curve point | 27.7 s | 0.036 s | 0.030 s |
| star reduction, detail | 11.5 s | 2.0 s | 1.65 s |
| saturation | 11.5 s | 2.8 s | 2.2 s |
| noise reduction | 11.6 s | 8.4 s | 8.1 s |
| black point (stretch) | 12.8 s | 9.4 s | 8.6 s |

What changed, every result bit-identical to the former code (fingerprints of the image after
each noise step equal on Orion and IC 1805; `bitexact_tests` records them on a synthetic field;
`develop_cache_tests` compares cached and uncached previews over a sequence of edits, and
the render with a reused stretch basis with the former render):

- **Two more cache levels** (`photon_app::develop_cache`): after noise reduction and the colour
  and luminance clean-up with the star mask (key: first level + noise reduction, adaptive
  noise, stretch), and the rendering before the curves (+ star reduction, detail,
  saturation). One entry each.
- **Two cache-key defects found by the tests and fixed**: the first-level key included the
  curves, so every curve point recomputed the deconvolution (27.7 s); the "Before" layer's key
  left out stretch and saturation, so a change of either could show a stale "Before".
- **Noise reduction**: the luminance and the three chrominance planes are denoised
  concurrently; the median used to fill missing samples is skipped when none is missing.
- **Colour and luminance clean-up**: each cleaning pass used to recompute the layers its
  measuring pass had just computed; the change is now prepared with the measurement (and
  dropped when the pass stops), and the three colour channels run concurrently.
- **Stretch measures** (`asinh::AsinhBasis`): median, σ, black and white points and the
  saturation plateaux (13 exact selections on the full image) were measured four times per
  preview on two images; now once per image, the plateaux of the channels concurrently.
- Tried and dropped: a parallel radix selection for exact medians gave the same values but was
  slower (4.2 → 3.6 s against 2.9 s for noise reduction) inside the already parallel steps.

The caches hold about one source-sized image per level plus a star mask and a 16-bit rendering
(≈ 0.5 GB for a 10 Mpx RGB stack); like the first level they are not yet accounted on a RAM
ledger. Opening a stack (deconvolution, ~14 s on Orion) is unchanged.

## Amendment 2026-11-30 — faint-star colour specks (tried, not kept)

IC 1805 shows many small red, green and blue specks among its faint stars. Tried: on the
measured stars (Develop's star mask), each pixel's chrominance replaced by its signal times
the local colour per unit of signal (`G(chroma) / G(signal)`, σ 1.5 px), from 5–10 σ of the
smoothed signal. On a synthetic field it halves the star colour scatter and keeps each
star's colour; on IC 1805 (automatic settings) the scatter on the star discs went from 0.099
to 0.114 (0.146 before the significance guard) and saturated bright pixels in a 1600 × 3000 px
area from 86 589 to 83 082 (−4 %, nebula included): no visible gain at 1:1. Not kept. The
specks are mostly not on the measured stars: stars too faint to be detected, or noise peaks
protected by the 3–10 σ colour protection. Open.

## Amendment 2026-11-30 — star mask on an uncropped stack (tried, not kept)

Without the automatic crop (Studio demo scene, Orion), the star mask draws a column of discs
along the right border, where few frames overlap, and merged blobs inside M42 and the Running
Man. Measured with a development tool on Orion (15 037 detections, median FWHM 6.3 px): all
detections have FWHM ≤ 1.25× the median (FWHM does not separate them); the nebula core holds
fewer detections per area than the field (its blobs are large measured discs of real stars of
the Orion Nebula Cluster merging, not a crowd of false stars); the right 30 px band holds 370
detections against 175 on the left. Two filters on a local noise per 32 px block were tried:

- MAD of the samples: 9 382 detections kept, the blobs gone, but the MAD is inflated by
  nebulae and halos and the rejected detections had a median SNR of 63 (bright stars lost).
- Pixel-difference noise (MAD of neighbour differences / √2) with the detector's amplitude:
  14 639 kept, the border band unchanged (363 of 370): the border noise comes from the
  registration's interpolation and is correlated, invisible to neighbour differences.

Neither kept. The automatic settings crop to the area every frame covers, so the border case
does not occur there; the fix is to read the stack's coverage map (`*_coverage.fits`) and leave
low-coverage areas out of detection. Open, with the disc size of stars on bright nebulae.
