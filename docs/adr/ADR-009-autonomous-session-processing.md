# ADR-009 — Autonomous session processing for agents

**Status:** Accepted · **Date:** 2026-11-29

## Context

Every step of the pipeline (import, masters, preparation, stacking, Develop) is available in the
CLI and the Studio, but each needs choices: which folder is which role, which master matches,
which algorithm, which develop settings. An agent or a script driving EpicPhoton has nobody to
ask. It needs one command that goes from a session folder to a finished picture, never stops on
a question, and says exactly what it decided and why, so the result can be checked, reproduced
or redone by hand.

## Decision

`epicphoton auto <session> -o <output> [--name N] [--backend cuda|cpu] [--json]`
(`photon_app::auto::run_auto`, CLI wrapper `apps/cli/src/auto.rs`).

1. **Discover.** Each sub-folder's role comes from its name (`lights`, `darks`,
   `bias`/`offset`, `flats`, `darkflats`/`flatdarks`, `object`, `science`; case and
   punctuation ignored); its format from its files (one format per folder, as in the Import
   step). Images at the root are lights only when no role folder exists.
2. **Convert** camera RAW groups to sensor FITS (ADR-007) in `<output>/<name>_work`. The
   originals are only read.
3. **Masters** (ADR-005) from the calibration groups, reusing compatible masters already on
   disk. A master that does not match the lights is **dropped with a warning** instead of
   blocking (the interactive path blocks).
4. **Stack** with preparation (ADR-008): calibration, demosaicing, registration, normalisation,
   noise weights. Algorithm from the number of lights: sigma clipping from 10, exact median from
   3, mean below. Budgets from the default policy (or `--gpu-budget-gib`, `--ram-budget-gib`);
   the preflight runs first and a non-viable plan is an error with its blockers and resolutions.
5. **Develop** with `auto_develop()`: crop to the largest rectangle at least half of the frames cover
   (`Event::Prepared::common_rect`), banding removal, quadratic background model, sky
   neutralisation, colour-plane alignment; colour from the camera's daylight matrix when the
   stack carries one and the field's stars confirm it, otherwise star colour calibration
   (median star white) — ADR-008 §Develop; when the stack header gives a sky position and an
   image scale, or `--object` names the target (position from CDS Sesame, scale searched;
   ADR-011), the photometric calibration on Gaia DR3 stars replaces both (ADR-010; a
   warning says when it was not attempted or fell back); arcsinh stretch (adaptive background from 0.04, a dark sky, up to 0.16 for faint nebulae; black
   point −2.8 σ) with highlight protection, à-trous noise reduction 0.8 then removal of the colour noise, then of the luminance grain (4–32 px, measured without
   the stars), the stretch would show at the sky (measured per scale, ADR-008 §6; stars keep their
   colour), multiscale detail 1.2 (stars kept out of it), star reduction 0.5 (discs out to each
   star's measured radius), damped Richardson–Lucy deconvolution, 20 iterations, with a Moffat
   PSF measured per channel (ADR-008 §5; turned off with a warning when fewer than 10
   isolated stars give no PSF). The Studio applies the same settings after each stack; its
   full-resolution previews cost about 16 s more on Orion with the deconvolution. Every rule is a measurement
   on the data (sky noise, star colours, coverage), never a constant tuned on one target.
6. **Export** the linear stack (FITS, coverage and rejection maps, manifest), a 16-bit PNG and
   TIFF with alpha, and `<name>_report.json` (which holds the develop parameters and
   measurements; no separate `.develop.json`).

### Fallbacks (never silent)

| Situation | Fallback | Recorded as |
|---|---|---|
| Master incompatible with the lights | master not used | warning |
| Too few stars to register | lights stacked unregistered | warning |
| File header names another role than its folder (FITS `IMAGETYP`) | header followed | warning per folder |
| Frames declare a Bayer pattern but their pixels hold none (binned/resampled data: `R − Ḡ` and `B − Ḡ` within 20 standard errors of 0 on a flat or light, `photon_app::cfa_check`) | the whole camera/geometry group, calibration frames included, processed as monochrome | warning with the measured differences |
| Camera colour matrix contradicted by the stars (factor > 1.6 on a channel) | matrix dropped, star calibration | warning with the measured factors |
| Photometric colour calibration impossible (no header pointing and no `--object`, offline, no plate solution, fewer than 30 usable Gaia stars) | camera matrix check, else median star white | warning with the reason |
| Deconvolution, colour-plane alignment, star colour calibration, background model or neutralisation fails | that step turned off, render retried (at most 5 times) | warning naming the step and the error |
| GPU preparation cannot start (budget, driver, non-bilinear demosaic) | preparation on the CPU | log line when GPU setup fails (super-pixel is CPU by design); the stack still uses the chosen backend |

Fallbacks only ever **turn a step off**; none substitutes an approximate algorithm, so ADR-001's
"no silent quality loss" holds: a dropped step is in the report.

### Report (`epicphoton.auto/1`)

`<name>_report.json` (and stdout with `--json`): session, outputs, discovered groups (folder,
role, format, count), masters used, calibration summary, lights / stacked / excluded with
reasons, reference, algorithm, stack statistics (peaks, transfers), the develop parameters
actually used and their measurements, warnings, and seconds per step (`discover and convert`,
`masters`, `prepare and stack`, `develop and export`, `total`). Exit code 0 on success,
non-zero with a typed, actionable error otherwise.

## Consequences

- Real session (134 Canon 40D CR2 lights, darks, bias, flats; RTX 3090, Ryzen 9 3900X,
  32 GB, release build): 134/134 stacked; the per-step seconds are in `M42_report.json`.
  Single runs only: no speed-up of the GPU preparation is claimed (not measured, see ADR-008).
- FITS files written top-down (`ROWORDER = 'TOP-DOWN'`, N.I.N.A., PixInsight) are presented
  bottom-up by `FitsReader`, with their CFA phase adjusted, so pictures are no longer mirrored.
  Siril stacks (`STACKCNT`) are ignored by recursive imports like other results.
- Checked on a second session (M31, 10 PixInsight-binned FITS lights, flats, darks, dark flats
  in a folder named `biases`): the binned mosaic and the folder/header disagreement are both
  reported; the picture is monochrome because the files hold no colour.
- For camera RAW, folder naming is the only role signal (`epicphoton auto --help` explains
  the layout). Sessions with unusual names need the interactive path
  (or renamed folders); a header-based role guess is a later option.
- The automatic develop settings were checked on one real session (a Canon 40D, most likely astro-modified, where
  the star check correctly rejects the stock daylight matrix) plus synthetic data. Other
  cameras, mono/filter sessions and narrowband data still need real test sessions; the
  settings are editable in the Studio and recorded in the report.
