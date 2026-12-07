# EpicPhoton

**A native, local, GPU-first astrophotography studio.** Rust engine · NVIDIA CUDA · [Rune](https://github.com/anomalyco/rune) native UI. *Every photon matters.*

🇫🇷 [Version française](README.fr.md) · Specification: [ADR-001](docs/adr/ADR-001-epicphoton.md) · Decisions: [docs/adr](docs/adr/README.md) · Status: [roadmap](docs/roadmap.md)

![M42 developed by EpicPhoton with Gaia star colours](docs/images/m42-gaia.jpg)
*M42 and the Running Man: 134 × 30 s, Canon 40D (modified), calibrated, registered, sigma-clipped and developed automatically; colours calibrated on 238 Gaia DR3 stars after the field was plate-solved blind.*

EpicPhoton takes a session folder (lights, darks, flats, bias) to a finished picture: RAW conversion, calibration masters, demosaicing, star registration, exact stacking on the GPU, and a non-destructive Develop step. It runs fully offline, never modifies the originals, never hides a quality trade-off, and reports what it measured. Every number on this page was measured on the machine described in [Measurements](#measurements), with its method.

---

## Contents

- [Results on real sessions](#results-on-real-sessions)
- [The Studio](#the-studio)
- [Pipeline](#pipeline)
- [How it works — the computations](#how-it-works--the-computations)
- [Measurements](#measurements)
- [Principles](#principles)
- [Build and use](#build-and-use)
- [Limitations and what is next](#limitations-and-what-is-next)
- [Credits and licences](#credits-and-licences)

---

## Results on real sessions

All three were processed by `epicphoton auto` (no manual setting), the reference on the left being the author's own earlier processing of the same data with other software.

**M42 — 134 × 30 s, Canon EOS 40D (modified), CR2**

![Orion: reference vs EpicPhoton](docs/images/compare-orion.jpg)

**IC 1805 (Heart Nebula) — 420 × 10 s, Seestar, light-pollution filter, FITS**

![IC 1805: reference vs EpicPhoton](docs/images/compare-ic1805.jpg)

The automatic stretch measured a faint extended signal and raised the background to 0.16 of full scale (instead of 0.04 on Orion) so the nebula renders 10 % above the sky; colours come from 425 Gaia stars.

**M31 — 10 frames, binned (the files declare a GBRG mosaic their pixels no longer hold, which EpicPhoton detected and processed as monochrome)**

![M31: reference vs EpicPhoton](docs/images/compare-m31.jpg)

<details>
<summary>Full-size results</summary>

![IC 1805](docs/images/ic1805.jpg)
![M31](docs/images/m31.jpg)
![M42, automatic colour (median star)](docs/images/m42-auto.jpg)

</details>

---

## The Studio

The desktop application (Rune, native, no web view): a pipeline rail (Import → Analyze → Calibrate → Align → Stack → Develop → Export), the viewport, and the panel of the current step. Heavy work runs on an engine thread; the UI never reads files or waits.

| | |
|---|---|
| ![Develop with the median-star / Gaia split](docs/images/studio-gaia-split.jpg) **Develop**: ticking "Gaia star colours" renders both calibrations and opens a split, median star left, Gaia right. | ![Stack preflight](docs/images/studio-stack.jpg) **Stack**: the preflight shows estimated VRAM, RAM and disk peaks against the budgets before anything runs. |
| ![Before / after](docs/images/studio-before-after.jpg) **Compare** with the unprocessed stack (B). | ![Star mask](docs/images/studio-star-mask.jpg) **Star mask**: the measured stars kept out of Detail and eroded by star reduction. |
| ![Curves and history](docs/images/studio-curves.jpg) **Curves** (monotone cubic) over the histogram, with undo/redo history. | ![Import](docs/images/studio-import.jpg) **Import**: one button reads the session folder and fills every frame type from the sub-folder names. |
| ![Rendering](docs/images/studio-rendering.jpg) Previews render in the background; a curve edit takes 0.04 s. | ![Settings](docs/images/studio-settings.jpg) **Settings**: budgets, theme, the built-in Gaia catalogue. |

---

## Pipeline

```mermaid
flowchart LR
  A["Session folder<br/>lights · darks · flats · bias"] --> B["RAW → sensor FITS<br/>16-bit CFA"]
  B --> C["Masters<br/>bias · dark · flat"]
  C --> D["Calibrate<br/>(L − D) / F"]
  D --> E["Demosaic<br/>Bayer / X-Trans"]
  E --> F["Analyze<br/>stars · FWHM · noise"]
  F --> G["Register<br/>triangles + RANSAC<br/>Lanczos-3"]
  G --> H["Normalise + weights"]
  H --> I["Stack on CUDA<br/>mean · σ-clip · exact median<br/>out-of-core bands"]
  I --> J["Develop<br/>background · colour · deconvolution<br/>noise · stretch · curves"]
  J --> K["16-bit PNG / TIFF<br/>+ linear FITS + manifest"]
```

Calibration, demosaicing, luminance, reprojection and stacking run on the GPU; every kernel has a CPU mirror (`photon-cpu`) and a GPU-vs-CPU test.

---

## How it works — the computations

### 1. Calibration ([ADR-005](docs/adr/ADR-005-calibration.md))

Masters are combined per group (FITS type, geometry, gain, CFA pattern, exposure, filter). Each flat is corrected by its dark flat (or bias), scaled by the reciprocal of its median, combined, then each channel divided by its own mean, so the master flat $\hat F$ has mean 1. Lights are calibrated as

$$L' = \frac{L - D}{\hat F}$$

with $D$ the raw master dark (which already holds the bias) or, without darks, the master bias. Negative values are kept; a non-finite sample or a flat value below 0.05 becomes **NaN** (missing), never 0. On a synthetic session with known bias, dark current, vignetting and dust, the RMS error falls from 514.1 ADU to 10.80 ADU and the corner/centre background ratio from 0.729 to 0.984 (truth 1.000).

### 2. Star analysis

A background mesh of exact 64 px cell medians (bilinear) and its noise σ; detection at 5 σ; per star, background-subtracted flux, peak, the second moments $\mu_{xx}, \mu_{yy}, \mu_{xy}$ whose eigenvalues $\lambda_1 \ge \lambda_2$ give

$$\mathrm{FWHM} = 2\sqrt{2\ln 2}\,\sqrt{\tfrac{\lambda_1+\lambda_2}{2}}, \qquad e = \sqrt{1 - \lambda_2/\lambda_1}$$

Hot pixels (FWHM < 1 px), trails (e > 0.8), stars touching the border or missing samples, and candidates inside a brighter star's window are rejected and counted; SNR is background-limited, $\text{flux}/(\sigma\sqrt{n_{pix}})$.

### 3. Registration ([ADR-008](docs/adr/ADR-008-preparation-registration-develop.md))

Triangles of the brightest stars are described by their side ratios (invariant under translation, rotation and scale); matches vote in a deterministic RANSAC for a similarity (or affine, or mirrored for meridian flips), refined by least squares on every pair. Frames are reprojected with **Lanczos-3**, $L(x)=\mathrm{sinc}(x)\,\mathrm{sinc}(x/3)$ for $|x|<3$, clamped against ringing, on the GPU; pixels outside a frame are NaN, and a coverage map is kept. **Nothing is written between preparation and stacking** ([ADR-012](docs/adr/ADR-012-streamed-preparation.md)): for each band the stacker reads only the window of every source that band needs, then calibrates, demosaics, reprojects and normalises it on the fly. Every step works in the frame's global coordinates, so the result is bit-identical to stacking aligned intermediates written to disk; those are written only on request (`--keep-aligned`). On 24 synthetic frames dithered by ±15 px and ±0.3°, the registered stack keeps FWHM 4.38 px (single frame 4.44) and SNR 50.8; unregistered it would be FWHM 6.25 px, SNR 9.9.

### 4. Normalisation and weights

One photometric scale per frame from matched stars, $s_i = 1/\mathrm{median}(F_{i,k}/F_{\mathrm{ref},k})$ (transparency, exposure); one offset per channel so the exact sky median over the area **every frame covers** (convex-polygon intersection), taken on each frame's own samples of that area before reprojection, equals the reference's. Weights are equal or $w_i = 1/(\sigma_i s_i)^2$, normalised to a maximum of 1. All are written in the manifest.

### 5. Stacking ([ADR-001 §6](docs/adr/ADR-001-epicphoton.md))

Per pixel over **all** frames, never per batch:

- **Sigma clipping** (κ_low = κ_high = 3, ≤ 10 iterations): mean $m$ and $n-1$ standard deviation $s$ of the kept values, keep $[m-\kappa_{low}s,\ m+\kappa_{high}s]$, stop when nothing changes, fewer than 3 values remain or $s=0$; output the **weighted** mean $\sum w_i x_i / \sum w_i$ of the kept values. Statistics in FP64, output FP32.
- **Exact median**: GPU compaction and quickselect with separately rounded operations (no FMA), **bit-identical** to the CPU mirror.
- **Out-of-core**: when the decoded input exceeds the memory budget, the image is cut into horizontal bands; each band holds every frame's rows, so rejection is exact. Results are bit-identical whatever the band size (tested). Orion, for instance: 16.35 GB decoded, 18 bands.

GPU vs CPU tolerance: rejection decisions identical, values within one FP32 ulp (1.2 × 10⁻⁷ relative); measured differences in the benchmarks: **0**.

### 6. Develop (non-destructive)

On a copy of the linear stack, in order:

**Background.** A polynomial surface (degree 1 or 2) fitted on robust cell medians, bright cells rejected, subtracted (or divided for vignetting). **Neutralisation** equalises each channel's **sky level**, its median over the darker half of the smoothed luminance (the same pixels for every channel); a white balance pivots on that sky, $x' = b + (x-b)\,k$, so a neutral sky stays neutral. (Using the plane median instead left Orion's sky cyan or red: the nebula raises the median.)

**Dual-band filters** ([ADR-013](docs/adr/ADR-013-dual-band-extraction.md)). Behind an Hα + OIII filter (Seestar "LP", L-eXtreme, ALP-T, …; detected from `FILTER` and the camera), the red sites see Hα and the green and blue ones OIII, plus a share of Hα. After the background step, $\mathrm{H\alpha} = R$ and $\mathrm{OIII} = (2G+B)/3 - \ell R$, where the leak $\ell$ is given or measured on the nebula: in 16 px block medians (stars rejected), $\mathrm{OIII}/\mathrm{H\alpha} = \ell + \mathrm{OIII_{true}}/\mathrm{H\alpha}$ over the bright Hα areas, whose 5th percentile is taken (an upper bound, exact where the nebula emits Hα only). The bands are composed as HOO (Hα red, OIII teal) or kept alone (mono); the camera matrix and Gaia, made for broadband light, are skipped, and the median star balances the bands. On IC 1805 the OIII plane without the leak reproduced the Hα nebula; the measured leak removes it. In the Studio, a strip under the image shows HOO, Hα, OIII and the colours as stacked; one click shows a picture, one button exports HOO, Hα and OIII.

**Colour.** Colour planes are first registered on green (lateral chromatic aberration). Then one of:

- *Camera matrix*: RAW sources carry a camera-RGB → sRGB daylight matrix; it is kept only if the stars confirm it (the median star needs less than ×1.6 per channel). A modified camera fails this test.
- *Median star white*: the multipliers that make the median unsaturated star neutral.
- *Gaia photometric calibration* ([ADR-010](docs/adr/ADR-010-photometric-colour-calibration.md)): the field is plate-solved, every matched star's Gaia colour $BP-RP$ gives its temperature (Mucciarelli & Bellazzini 2020), a black body gives its CIE 1931 chromaticity (Wyman et al. 2013 fit), converted to linear sRGB relative to the Sun (G2V white). Per star, the multipliers that bring its measured aperture colour to the expected one; the result is the median over ≥ 30 stars, with its scatter. On Orion: 238 stars, scatter 0.023 / 0.030 dex (R / B).

**Deconvolution** (Richardson–Lucy with a background term, per-channel PSF): a Moffat PSF $I(r) = I_0\,[1+(r/\alpha)^2]^{-\beta}$ fitted on isolated stars ($\mathrm{FWHM} = 2\alpha\sqrt{2^{1/\beta}-1}$), then 20 iterations of

$$u \leftarrow u \cdot K^{\top} \circledast \frac{d}{K \circledast u + b}$$

with White's damping on the PSF-filtered residual, $U(x)=x^{N-1}\,[N-(N-1)x]$, $x = (K\circledast(d-\text{model}))^2/(T\,\sigma\,\lVert K\rVert_2)^2$, T = 2, N = 10 (noise is left alone), an anti-ringing floor at the local background, and clipped cores left untouched. 30 % of each wing is kept so bright stars never get a dark gap between core and halo.

![Deconvolution, earlier vs current](docs/images/deconvolution-v7-vs-v9.jpg)

**Noise.** À-trous wavelets: $c_{j+1} = c_j \circledast h_j$ with the B3-spline $h=[1,4,6,4,1]/16$ dilated by $2^j$, layers $w_j = c_j - c_{j+1}$. Each layer is soft-thresholded at $t_j = k_j\,\cdot \text{strength}\cdot\sigma_j$, $\sigma_j = 1.4826\,\mathrm{MAD}(w_j)$ (exact), on the luminance and on the chrominance planes $x-L$. Then the **adaptive** clean-up measures, per layer, the noise the chosen stretch will *show* at the sky in display levels ($255\,\sigma_j\,\mathrm{d}y/\mathrm{d}x$) and removes only what exceeds a perceptual limit (0.75/255 for colour, 1.0/255 for luminance from 4 px up), using the closed-form residual of soft thresholding on Gaussian noise. IC 1805: colour mottle at 8 / 16 px 1.24 → 0.73 and 1.80 → 0.88 (/255); Orion is already below the limit and left as it is.

**Stretch** (Lupton et al. 2004), colour-preserving:

$$y = \frac{\mathrm{asinh}(\beta x)}{\mathrm{asinh}\beta},\qquad x = \frac{L-\text{black}}{\text{white}-\text{black}}$$

applied to the luminance $L$, every channel scaled by $y/x$ so hues are kept. Black point = median + (−2.8)·σ but never clipping more than 0.1 % of pixels; white point = 99.99th percentile; β solved by bisection so the sky lands on the target. The **adaptive** target raises the background (0.04 → at most 0.16) until the faint extended signal (95th percentile of 8 × 8 block medians) renders 10 % above the sky. Highlight protection blends clipped star cores to neutral white.

**Detail, star reduction, curves.** Multiscale sharpening in $\mathrm{asinh}((L-\text{sky})/3\sigma)$ on structures only, the measured stars kept out of it (no dark moats); star reduction by grey erosion inside discs out to each star's measured radius, never below the local background; monotone cubic curves (Fritsch–Carlson) on the 16-bit rendering.

### 7. Plate solving and the Gaia catalogue ([ADR-011](docs/adr/ADR-011-offline-catalogue-and-sky-position.md))

- **Gnomonic (TAN) projection** about the field centre, $\xi, \eta$ from (α, δ), plus **SIP** distortion polynomials of orders 2–3 for wide fields, kept only when they lower the RMS by 10 %.
- **Position**: from the FITS header, from an object name (CDS Sesame: only the name leaves the machine), or **blind**.
- **Blind solving** (Lang et al. 2010): quads of stars are coded by the positions of C and D in the frame where A = (0, 0) and B = (1, 1), made canonical — a 4-number code invariant under translation, rotation and scale. The index holds 7 492 751 quads of the whole sky in five size bands (0.5–16°); the image's brightest 30 stars give quads coded directly and mirrored; every match gives a similarity, hence a centre and a scale; the most voted hypotheses are verified by the full solver (≥ 25 pairs). Orion without any position: 201 quads agreed, 390 stars paired, 2.73″/px — the same answer as with the object's name. IC 1805 with its header pointing removed: 94 quads, 811 pairs, the header's solution.
- **Built-in catalogue**: every Gaia DR3 star brighter than G = 12 (3 087 821 stars, 43.3 MB, CC BY-SA 3.0 IGO) is **inside the executable**, so all of this works offline. Fainter stars for narrow fields are fetched online per field and cached.

### 8. Resource Manager ([ADR-001](docs/adr/ADR-001-epicphoton.md))

Every large allocation (device buffers, host staging, outputs) reserves its bytes on a ledger **before** allocating; a plan that does not fit the budgets is refused with the reason and a resolution, never degraded silently. The preflight shows estimated peaks, available memory, budgets and disk; the run reports measured peaks. Live telemetry (NVML + OS) never attributes other applications' memory to EpicPhoton.

---

## Measurements

Machine: NVIDIA RTX 3090 24 GB (driver 610.88), AMD Ryzen 9 3900X, 32 GB RAM, NVMe, Windows 11, release build, Rust 1.99.1, PTX from nvcc 12.9. Method for timings: one warm-up run, then the median of three, unless stated.

**Stacking** (synthetic 16-bit FITS, end to end including decode and transfers; [benchmarks](benchmarks/README.md)):

| Data | Algorithm | CUDA | CPU | CPU / CUDA | Max difference |
|---|---|---:|---:|---:|---:|
| 48 × 6000×4000 | mean | 0.451 s | 1.033 s | 2.3× | 0 |
| 48 × 6000×4000 | σ-clip κ 3/3 | 1.007 s | 2.062 s | 2.0× | 0 |
| 400 × 6000×4000 (19.2 GB) | σ-clip κ 3/3 | 10.672 s | 20.679 s | 1.9× | 0 |

**Whole sessions** with `epicphoton auto` (single runs, wall time):

| Session | Frames | Total | Notes |
|---|---|---:|---|
| IC 1805 (Seestar FITS) | 420 × 10 s | 394 s | prepare + stack 349 s, develop 45 s |
| M42 (Canon CR2) | 134 × 30 s | 309 s | RAW conversion 31 s; other jobs ran at the same time, so this is an upper bound |
| M31 (binned FITS) | 10 | 13 s | |

**Disk of a prepared stack** (IC 1805, 420 × 2117×3799 Seestar FITS, 6.49 GB; `stack --register --algo sigma`; free space of the output volume sampled every 0.25 s; one warm-up run, then three runs per mode, alternated):

| | Aligned intermediates (`--keep-aligned`) | Bands prepared on the fly (default, [ADR-012](docs/adr/ADR-012-streamed-preparation.md)) |
|---|---:|---:|
| Disk peak (result included) | 42.2 GB | **0.4 GB** |
| Stacked image | — | bit-identical (0 of 24.9 M samples differ, all three runs) |
| Extra RAM of the preparation | one frame at a time | 0.27 GB (measured ledger peak) |
| Wall time, median of 3 | 653 s | 488 s |

The machine was used for other GPU work during these runs (one streamed run took 745 s), so the times show "not slower", not a measured speed-up. Against the previous version (`auto`, same settings), the only numerical change is the background measured on native samples: per-frame offsets moved by 0.005 σ (median), the stack by a uniform −0.08 to −0.10 σ, and 0.003 % of pixels by more than 1 σ (sigma-clipping decisions at the limit); the developed images show no visible difference at 1:1.

**Streamed stack on the GPU** (same session and command, 2026-12-03; GPU idle, one warm-up then three runs per version, alternated, median; [method and every counter](docs/adr/ADR-012-streamed-preparation.md#gpu-demosaicing-and-two-streams-2026-12-03)): bands are now demosaiced on the GPU too, and two GPU streams overlap copies with kernels.

| | v0.1.0 | Now |
|---|---:|---:|
| Stack step | 147.9 s | **50.3 s** (2.94×) |
| … waiting for the prepared bands | 139.5 s | 43.0 s |
| CPU demosaicing (thread-seconds) | 2062 | 0 |
| Whole run (wall time) | 306.3 s | **173.3 s** |
| VRAM peak (= preflight) | 1108 MB | 1240 MB |
| Result (stack and its three maps) | — | bit-identical, all three pairs |

The whole run includes the preparation passes, which also measured 36 s shorter (157.5 → 121.6 s) although their code did not change and their first pass times the same in both versions; that part is not claimed as a gain.

**Overlapped preparation passes** (same session and command, 2026-12-04; same method; [details](docs/adr/ADR-012-streamed-preparation.md#overlapped-preparation-passes-2026-12-04)): passes 1 and 2 read the next lights, do the GPU work of the current one and analyse up to six frames at once, instead of one frame at a time.

| | v0.1.1 | Now |
|---|---:|---:|
| Preparation passes 1 + 2 | 116.3 s | **39.8 s** (2.92×) |
| … pass 1 (stars) / pass 2 (backgrounds) | — | 20.6 s / 19.1 s |
| Stack step (unchanged) | 52.2 s | 52.1 s |
| Whole run (wall time) | 169.9 s | **93.3 s** (1.82×) |
| RAM for frames in flight | one frame | 1792 MB (6 frames) |
| Process peak working set | 4926 MB | 4930 MB |
| Result (stack, maps, frame reports) | — | bit-identical, all three pairs |

**Studio preview after one edit** (Orion, 3865 × 2561 RGB, deconvolution cached), all bit-identical to an uncached render:

| Edit | Before optimisation | Now |
|---|---:|---:|
| curve point | 27.7 s | **0.036 s** |
| star reduction / detail | 11.5 s | **2.0 s** |
| saturation | 11.5 s | **2.8 s** |
| noise reduction | 11.6 s | **8.4 s** |
| black point | 12.8 s | **9.4 s** |

**Gaia**: blind index of the built-in pack built in 13.1 s (peak working set 560 MB); the pack itself took about 35 minutes to download once from the public TAP services, which is why it ships inside the program.

**Tests**: 183 automated tests (GPU vs CPU, out-of-core invariance, streamed vs written intermediates, cached vs uncached bit identity with recorded fingerprints, hostile file inputs, ledger accounting), `cargo clippy` without warnings.

---

## Principles

1. **Real science only** — no simulated algorithm or mocked metric in a production path; synthetic data is labelled and lives in tests.
2. **No silent quality loss** — if an exact plan does not fit, it is refused with a reason; approximations need a decision and a user choice. Medians are never averaged over batches.
3. **No artificial limits** — no cap on frame count or image size; physical limits are explicit errors.
4. **Originals are read-only** — outputs go to a temporary sibling and are renamed; results never go inside the source folders.
5. **Missing ≠ black** — missing samples are NaN end to end; display transforms never touch the linear data.
6. **Never claim untested success** — no speed-up without a measurement, and every number comes with its method and hardware.

---

## Build and use

Requirements: Rust 1.99 (MSVC), Visual Studio C++ build tools, an NVIDIA driver supporting CUDA 12.9. The CUDA toolkit is needed only to change kernels (the PTX is committed).

```powershell
cargo build --release -p epicphoton-cli -p epicphoton-desktop
target\release\epicphoton-studio.exe            # the Studio
target\release\epicphoton.exe doctor            # GPU, driver, budgets
```

**A whole session in one command** (sub-folders `lights`, `darks`, `flats`, `bias`/`offset`, `darkflats`):

```powershell
target\release\epicphoton.exe auto D:\session -o D:\session-out --json
```

**Step by step:**

```powershell
target\release\epicphoton.exe stack D:\session\lights -o out\stack.fits --algo sigma --register
target\release\epicphoton.exe develop out\stack.fits -o out\stack.png --background gradient --neutralize `
    --star-color --photometric-colour --blind
```

Inputs: FITS (8/16/32/64-bit, float, BZERO/BSCALE, BLANK, IMAGE extensions), uncompressed TIFF/BigTIFF, monolithic XISF, and camera RAW (CR2, CR3, NEF, ARW, RAF, RW2, ORF, PEF, DNG…). Outputs: linear 32-bit FITS with coverage and rejection maps and a JSON provenance manifest; 16-bit PNG/TIFF with a parameters sidecar.

---

## Limitations and what is next

- Deconvolution (~14 s on 10 Mpx, once per stack) and noise reduction run on the CPU; a GPU version needs its own FFT and exact selection.
- Blind solving needs fields wider than about 0.7° with the built-in G ≤ 12 catalogue.
- Not yet: project database, checkpoints and resume, drizzle, mosaics, narrowband/LRGB combination.
- Full list and status: [roadmap](docs/roadmap.md); design decisions and every negative result: [ADRs](docs/adr/README.md).

---

## Credits and licences

- Code: MIT OR Apache-2.0 ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)). The dependencies of the programs are under permissive licences, checked by `cargo deny check licenses` ([deny.toml](deny.toml)), except camera RAW decoding: **Rawler** (dnglab project) under the **LGPL 2.1**, linked statically. Each release therefore carries Rawler's source, the complete source of that release and the steps to rebuild EpicPhoton with a modified Rawler ([licenses/RAWLER.md](licenses/RAWLER.md), [ADR-007](docs/adr/ADR-007-camera-raw-import.md)); the program archive includes `THIRD-PARTY-LICENSES.txt`.
- Star catalogue: **Gaia DR3**, European Space Agency mission Gaia, processed by the Gaia Data Processing and Analysis Consortium (DPAC); Gaia Collaboration, Vallenari et al. 2023, A&A 674, A1. The built-in pack (`assets/gaia/`) is shared under **CC BY-SA 3.0 IGO** — see [its notice](assets/gaia/NOTICE.md).
- Name resolution: CDS Sesame (Strasbourg).
- Methods: Richardson 1972, Lucy 1974, White 1994, Snyder et al. 1993 (deconvolution); Lupton et al. 2004 (arcsinh stretch); Lang et al. 2010 (blind astrometry); Mucciarelli & Bellazzini 2020 (colour–temperature); Wyman et al. 2013 (CIE fit); Fritsch & Carlson 1980 (monotone curves).
