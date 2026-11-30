# ADR-010 — Photometric colour calibration (astrometry + star catalogue)

**Status:** Accepted (product owner, 2026-11-29), first increment implemented · **Date:** 2026-11-29

## Context

Develop calibrates colour today with what the image alone can tell (ADR-008 §Develop 4): the
camera's daylight matrix when the field's stars confirm it, otherwise the **median star made
white**. That rule is measured and generic, but it is an assumption about the field: the
median field star is a little warmer than the Sun, more so towards the galactic plane and
behind dust (IC 1805, the Orion complex), and a filter or a modified camera changes it again.
A photometric calibration replaces the assumption by a measurement: identify the stars of the
image in a catalogue that gives their true colours, then fit the camera's colour response on
them (PixInsight's SPCC, Siril's PCC/SPCC work this way).

It needs three things the project does not have: the sky coordinates of every star in the
image (**astrometry**, plate solving), a **star catalogue with colours** that EpicPhoton
can ship or download, and a **persistent format** for that catalogue on disk. Each is a
licence, size and external-data decision, which AGENTS.md reserves to an ADR.

## Options considered

### Astrometry

1. **Own blind solver**: quads or triangles of the brightest stars hashed against an index
   built from the catalogue (Lang et al. 2010, the astrometry.net method). The registration
   code already has triangle invariants, RANSAC and similarity/affine fitting
   (`photon_registration::matching`); what is new is the sky index and the projection (TAN,
   with SIP distortion terms for wide fields).
2. **astrometry.net** (`solve-field`): proven, but GPL-3 for parts of its tooling, a Unix
   toolchain (Cygwin/WSL on Windows), and index files of several GB. Rejected: licence and
   platform.
3. **Online solving** (nova.astrometry.net API): sends the user's image to a third party and
   needs an account and a network. Rejected as default (privacy, offline use); possible later
   as an explicit opt-in.
4. **FITS WCS from the capture software** (N.I.N.A., ASIAIR, Seestar write `RA`/`DEC`, focal
   length, pixel size; some write a full WCS): used as a **hint** to search only the right
   part of the sky; never trusted without a fit.

### Catalogue

| Catalogue | Colours | Coverage, depth | Licence | Size for G ≤ 15 |
|---|---|---|---|---|
| Gaia DR3 (G, BP, RP; XP spectra for G < 17.65) | BP−RP for all; synthetic photometry in any band from XP spectra | all sky, very deep | ESA/Gaia/DPAC, CC BY-SA 3.0 IGO (attribution, share-alike on the data) | ≈ 100 M stars; a few GB with BP−RP only |
| APASS DR10 (B, V, g, r, i) | multi-band photometry | all sky, V ≈ 10–17, gaps | free use with citation | ≈ 1–2 GB |
| Tycho-2 (BT, VT) | two bands | V < 11.5, 2.5 M stars | free with citation | ≈ 150 MB |

## Decision (proposed)

1. **Astrometry**: an own solver in a new crate `photon-astrometry` (blind, with the FITS
   header as a hint): quad hashing against a sky index, verification by the expected number
   of matched stars (false-positive odds as in Lang et al. 2010), TAN projection plus SIP
   polynomial up to order 3. Pure Rust, `#![forbid(unsafe_code)]`, deterministic.
2. **Catalogue**: **Gaia DR3**, as an **optional download** the user starts from Settings
   (never bundled, never fetched silently): position, G, BP−RP and, for the stars that have
   them, the XP-derived synthetic fluxes needed for the camera's bands. Attribution in the
   About box and in every report that used it (CC BY-SA 3.0 IGO).
3. **Format** (persistent, versioned): HEALPix level-6 tiles (49 152 tiles, ≈ 0.84 deg²), one
   little-endian binary file per tile with a fixed header (`EPCAT`, version, tile id, count)
   and records sorted by G, compressed with zstd; a manifest listing every tile's SHA-256.
   Only the tiles a field needs are read. Packs by depth (G ≤ 12, ≤ 15) so a short download
   covers wide fields.
4. **Calibration**: aperture photometry of the matched, unsaturated stars in each channel
   (the existing star-colour code), and a fit of the camera's 3 × 3 colour response to the
   catalogue's expected camera-band fluxes (synthetic photometry of the XP spectra through
   the camera's filter curves when known, else a white-balance-only fit on BP−RP via a
   blackbody approximation). Robust fit (iterative rejection), residuals reported per star;
   at least 30 matched stars or the step is skipped with a warning and the current rule
   (median star white) applies.
5. **Fallbacks**: no catalogue installed, no solution, or too few matches → the current
   measured rule, with the reason in the report. The automatic settings use the photometric
   calibration only when it succeeded.

## Consequences

- A real download of 0.5–5 GB depending on depth, stored where the user chooses; offline
  afterwards. The licence obliges attribution and share-alike on redistributed catalogue
  data (EpicPhoton redistributes nothing; the user downloads from the Gaia archive or a
  mirror the project names).
- New code: the solver (the largest piece), a HEALPix tile reader, filter curves for common
  cameras (Canon, Sony and ZWO sensors; Seestar), the fit, tests on synthetic fields with a
  known WCS and on the three test sessions (Orion, M31, IC 1805) whose WCS can be checked
  against their headers.
- Not decided here and needing the user's choice: the download source (ESA Gaia archive
  queries vs a prepared mirror), the default depth, and whether online solving may be offered
  as an opt-in.

## Decision taken (2026-11-29) and first increment

The product owner chose, after the sizes were corrected (the estimates above were too high):

1. **Catalogue colours on demand, online**: only the stars of the solved field's cone are
   requested from a public TAP service (coordinates leave the machine, never an image),
   then cached on disk (`%APPDATA%\EpicPhoton\gaia`). Measured on IC 1805 (4° × 2.2°, G ≤ 12):
   2 454 stars, 160 kB, 15 s, once. Services: GAVO Heidelberg `gaia.dr3lite`, then AIP
   Potsdam `gaiadr3.gaia_source`; the ESA archive's former TAP address returned a web page
   and VizieR did not answer from the test machine on that day. An optional offline pack
   (G ≤ 12, about 3 million stars, an estimated 30–50 MB; G ≤ 15 about 300–500 MB) remains
   to be built; nothing is bundled with the application.
2. **Depth** follows the field: G ≤ 12 above a 1.5° radius, 14 above 0.5°, 15 below.
3. **Plate solving local only**, guided by the header pointing; no astrometry.net.

Implemented (`photon-astrometry`, `photon_app::{gaia, photometric}`,
`photon_processing::starcolour`):

- The FITS reader records `RA`, `DEC`, `FOCALLEN`, `XPIXSZ` (`FrameInfo::pointing`; 0/0 is
  ignored); aligned intermediates carry the reference's, and the stack header gets the
  sources' median pointing and common optics (`stack_pointing`), also in `ExportReport`.
- Solver: catalogue projected (TAN) at the hinted centre and scale, triangle matching with
  RANSAC (direct and mirrored similarities, scale within ±30 %), then three least-squares
  refits of the tangent point and the full linear matrix on every catalogue star paired
  within 2 px; at least 12 pairs and RMS ≤ 1.5 px. No SIP distortion terms yet.
- Colour: BP − RP → Teff (Mucciarelli & Bellazzini 2020, valid 0.39–1.50, nothing outside),
  black body → CIE 1931 (Wyman et al. 2013 fit) → linear sRGB, relative to the Sun (G2V
  white); per star the multipliers that bring its aperture colour (local ring background,
  clipped stars rejected) to the expected one; medians over at least 30 stars, robust
  scatter reported. It replaces the matrix check and the median-star rule; any failure
  (no pointing, no scale, offline, no solution, too few stars) falls back to them with the
  reason in `color_note` (and a warning in `epicphoton auto`).
- Measured on IC 1805 (existing stack, header pointing of the lights): 811 stars paired,
  RMS 0.33 px, 3.66″/px solved (3.74 from the header), 0.26° from the header pointing;
  425 stars in the colour fit, ×0.941 R and ×0.957 B, scatter 0.037 / 0.057 dex. The
  median-star rule gave ×0.844 R there: in the galactic plane the median star is reddened,
  and making it white removed about 11 % of red that the stars' true colours keep.
- M31 is monochrome (no colour to calibrate); the Orion RAW session has no pointing in its
  headers, so it keeps the measured fallback.

## Amendment 2026-11-30 — see ADR-011

Images without a header pointing can now be calibrated when the target is named
(`--object`, position from CDS Sesame, scale searched from 0.3 to 60″/px), the solver fits SIP
distortion terms of orders 2–3 on wide fields, and an offline pack of the Gaia stars down to
G 12 has a format, a resumable build and a checksum-verified install. The offline pack
(item 1 above, "remains to be built") is specified there, including why building it from the
public services takes about 45 minutes and why users should install a prepared one; hosting
it would redistribute Gaia data (CC BY-SA 3.0 IGO), which this ADR excluded, and is open.

## Amendment 2026-11-30 — camera matrix checked before the Gaia fit

The Gaia fit is diagonal (red and blue multipliers) and ran on the image after the camera's
daylight matrix. On the Orion session (Canon 40D, modified: the median star needs ×0.29 R
under the daylight matrix, far outside the 1.6 tolerance) that matrix is wrong, and Gaia
corrected over it: the Running Man's blue reflection nebula turned lavender, hot stars
violet, the sky kept ~2/255 of red, and the star scatter was 0.037 / 0.027 dex (R / B).
Fitting on camera RGB without the matrix gave 0.023 / 0.030 dex, a blue reflection nebula,
a white-teal M42 core and a neutral sky (8-bit medians of three star-free patches 11/10/10,
8/9/9, 9/8/8). The matrix is now checked on the stars **first**, as without Gaia, and dropped
when they reject it; the note says so ("camera colour matrix not used (…); photometric: …").
A stock camera, whose stars confirm the matrix, keeps it under the Gaia fit. Comparison:
`datasets/photometric/matrix_{1_entier,2_coeur_1to1,3_running_man_1to1}.png`.
