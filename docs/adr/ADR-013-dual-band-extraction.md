# ADR-013 — Dual-band (Hα + OIII) images of colour cameras

**Status:** Proposed (2026-12-07) · **Date:** 2026-12-07 · Amends
[ADR-008](ADR-008-preparation-registration-develop.md) (Develop) and
[ADR-009](ADR-009-autonomous-session-processing.md) (automatic develop)

## Context

Many colour-camera sessions are taken behind a dual-band filter: two narrow passbands around Hα
(656.3 nm) and OIII (500.7 nm). The built-in "LP" filter of the Seestar S50, S30 and S30 Pro is
one (the IC 1805 test session: 420 × 10 s, `FILTER = 'LP'`); Optolong L-eXtreme / L-eNhance,
Antlia ALP-T, IDAS NBZ and others are common on dedicated cameras. Developed as an ordinary RGB
image, such a stack is red nebulosity on a sky whose other colours mean little: the colour
calibration assumes broadband light (stars on Gaia's BP/RP, camera daylight matrices), and the
OIII signal, spread over green and blue, is drowned in the red of Hα.

Behind such a filter the Bayer filters separate the two lines: the red sites see Hα, the green and
blue sites see OIII. They also see part of Hα: the green and blue filters of colour sensors pass
a share of red light. On IC 1805, an OIII plane made of green and blue showed the Hα nebula almost
as strongly as the red plane (the Fish Head, an Hα region, plainly visible in it).

Broadband light-pollution filters (`L-Pro`, `UHC`, `CLS`) are not dual-band: M31's session
(`FILTER = 'L_Pro'`) must stay an RGB image.

## Decision

### 1. Extraction (linear, per sample)

From the stacked, demosaiced RGB image, after banding removal and background-gradient
subtraction on each plane (`photon_processing::narrowband`):

- `Hα = R`
- `OIII = (2·G + B) / 3 − leak · R`

`(2·G + B) / 3` is the mean of the three non-red sites of a 2 × 2 Bayer block (each bilinear
plane is interpolated from its own sites only); a missing plane leaves the mean of the present
ones, both missing leaves NaN. No sensor response curve is assumed. The colour planes are
aligned before (`align_channels`), so green and blue are combined in register with red.

### 2. The Hα leak: given, or measured on the nebula

`leak` (0 – 1) is the green and blue sites' response to Hα relative to the red sites'. Sensor
curves are not known here, so it is given (default 0) or **measured** (`estimate_leak`, named
"Hα leak measured on the nebula"): in 16 × 16 px blocks (medians: stars rejected), signals above
the sky (median of the darkest fifth of the Hα blocks) are compared where Hα is at least 100 noise
σ of a block median (the ratio's noise then under 0.01; at 40 σ it pulled the percentile down by 0.03 on IC 1805) (noise from differences of neighbouring pixels, insensitive to extended
structure). There `OIII / Hα = leak + OIII_true / Hα`: never below the leak, equal to it where
the nebula emits Hα only. The 5th percentile of those ratios is taken. It is an **upper bound**
that assumes some of the brightest Hα areas have no OIII, which holds for the emission nebulae
these filters are used for; where it does not, OIII is under-estimated (shown in the report's
median ratio, which stays above the leak where OIII is present). Fewer than 30 such blocks (no
bright nebula): no measurement, an error saying so; the automatic develop then removes no leak
and says why.

This is an approximation, so it is a named choice: CLI `--ha-leak auto` or a value; automatic
mode measures it.

### 3. Composition

`DevelopParams::dual_band`:

- `hoo`: Hα in red, OIII in green and blue (red where Hα dominates, teal where OIII does);
- `ha`, `oiii`: one band, mono;
- `off`: the colours as stacked (default).

The composed image goes through the rest of Develop unchanged. The camera colour matrix and the
photometric (Gaia) calibration are not applied: both describe broadband light. The star colour
calibration (median star white) balances the bands for equal response to a star's continuum
(R ×0.71 on IC 1805), a physical reference; the white balance after it is the user's OIII
strength (`--wb 1,k,k`). The PSF for deconvolution is measured on the composed image.

### 4. Detection

`narrowband::detect(filter, camera)`: dual-band when `FILTER` names a known dual-band filter, or
is `LP` on a Seestar (which writes its model as `CREATOR` and no `INSTRUME`: the FITS reader takes
that `CREATOR` as the camera). Stacks now carry `INSTRUME` when every source shares it, so a stack
says what it is. Automatic mode composes HOO with the leak measured when detection says so, and
records why in its report (`dual_band`). The CLI's `develop` takes `--dual-band
off|auto|hoo|ha|oiii` (default off) and warns when a forced mode does not match the headers.

### 5. Studio (design "B", chosen 2026-12-07)

Mockups: `docs/design-system/dualband-mockups` (A: a panel section and a split; B: the pictures
as a strip under the image; C: a question when Develop opens). B was chosen. The stack's export
report carries the `FILTER` and camera its sources share, so the Studio detects without reading
a file. A recognised stack starts in HOO with the leak measured; a card says why and what was
done; the strip under the image shows HOO, Hα, OIII and "as stacked" (small renderings made on
the engine from the stack reduced to ~360 px, with the full rendering's leak and without the
scale-dependent steps, so the full preview's caches are untouched) and a click shows that
picture; the panel's *Gases* section has the OIII strength (`white_balance` = 1, k, k on top of
the star calibration; the red and blue balance controls are hidden) and "Export HOO, Hα and
OIII" (three 16-bit PNG with sidecars, Hα and OIII grey). Expert adds the leak, measured or by
hand, and for a colour stack whose filter is not recognised a "Dual-band filter (Hα + OIII)"
box. The Gaia checkbox is hidden while dual-band is on. For beginners every picture is said in
plain words (ADR-004): a second line under each thumbnail ("Both gases in colour", "Hydrogen
only", …), a sentence under the strip explaining the picture shown and what the letters mean,
and a card that says what the filter keeps and what was done, without jargon.

## Verification

- Synthetic (`SYNTHETI`): bands recovered from known line fluxes with and without a leak; missing
  samples; compositions; refusal of mono images and bad leaks; detection of dual-band filter names,
  Seestar `LP`, and not of `L-Pro`, `UHC`, `LP` on other cameras; the leak measured within 0.03 of
  the truth (0, 0.15, 0.3) on a sky with stars, noise, an Hα-only and a mixed Hα + OIII nebula, no
  Hα left in OIII after it; no measurement without nebula; in Develop, composition before the
  colour steps, mono outputs, no camera matrix; Seestar `CREATOR` read as the camera.
- IC 1805 (420 × 10 s, `auto --backend cpu`, 2026-12-07): detected ("filter 'LP' of a ZWO Seestar
  S30 Pro"), the stack carries `INSTRUME`, `develop --dual-band auto` detects it from the header;
  leak measured 0.156 on 274 blocks (Hα ≥ 11.7 ADU above the sky, median OIII/Hα 0.225; 0.154 on
  the stack of 2026-12-02). With leak 0 the OIII image reproduced the Hα nebula; with 0.48 (the
  floor of ratios over bright *pixels*, mostly stars) OIII went black where Hα is bright; at 0.156
  neither. HOO: Hα structures red, the dark lanes and the cluster's surroundings teal. An OIII
  strength of 1.6 (`--wb 1,1.6,1.6`) shows more teal nebula but turns the stars cyan.
- Studio (`dual_band_tests.rs`): a recognised stack starts in HOO with the leak measured and no
  Gaia hint, an unrecognised one is left as stacked with Gaia; the Expert box turns dual-band on
  and off and restores the Gaia hint; picking a picture changes only the mode; stale thumbnail
  answers are dropped; the export status waits for the three files. Thumbnails: four pictures in
  order, mono ones grey, crop scaled (`photon_app::dual_band`). Captures at 1280 × 720,
  1920 × 1080 (Simple, Expert, light) and 3440 × 1440 on the IC 1805 stack
  (`docs/design-system/dualband-studio`).
- Orion (Canon 40D, broadband, no `FILTER`): not detected; a forced HOO "measures" a leak of 0.50,
  meaningless for broadband light (the CLI warns): a false-colour rendering, not line separation.

## Consequences

- Dual-band sessions get an HOO rendering and Hα / OIII images automatically; the colour of a
  dual-band picture is a convention (HOO), balanced on the stars, not a "true colour".
- The leak measurement relies on Hα-only areas in the bright nebula; for an object strong in OIII
  everywhere it removes real OIII. A camera response table (green/blue response at 656 nm per
  sensor) would replace it with a known constant: not done, no reliable published curves here.
- The red sites also pass a little OIII (not corrected), and `LP` filters of other makes are not
  assumed dual-band (only the Seestar's).
- Not done yet: tri-band filters' Hβ, SHO-like
  palettes from two bands, and extraction on the mosaic before demosaicing (half resolution, as
  some tools do; the bilinear planes carry the same samples).
