# ADR-005 — FITS calibration and master sets

**Status:** Accepted · **Date:** 2026-11-28  
**Extends:** [ADR-001 §6](ADR-001-epicphoton.md#6-pipeline-scientifique)

## Decision

- A master bias, dark or dark flat combines the raw inputs for its group. A master dark contains
  the bias (`DARKTYPE=RAW`); a dark flat also contains the bias. The CLI and Studio use a mean
  combination. Exact per-pixel median stacking remains P3-1.
- For each flat, subtract the master dark flat of the same sensor group and exposure, or the
  same-group bias if no such dark flat is available. With neither, combine the uncorrected flats.
  Scale each input by the reciprocal of the median of its finite calibrated samples (the upper
  middle sample for even counts). Combine using the stacking engine, then divide each output channel
  by its own finite mean (`FLATNORM=1`).
- Calibrate lights as `(light − S) / F` before stacking. Use the raw master dark for `S` if present;
  otherwise use the bias, otherwise omit subtraction. Use the normalized master flat for `F` if
  present. Preserve finite negative signals. A non-finite input or master sample, or a flat sample
  below 0.05 by default, yields NaN. Dark scaling is disabled.
- Groups are based on FITS type, geometry, gain and CFA pattern if recorded; darks, dark flats and
  flats are further grouped by exposure, and flats by case-insensitive filter. Automatic selection
  prefers compatible sensor metadata, then the closest known dark exposure and matching flat filter.
  For a stack, incompatible known geometry/gain/CFA, a dark exposure more than 2% from a light's
  exposure, or a mismatched known flat filter block the plan. Missing metadata and dark temperature
  differences above 3 °C can limit the strength of the match. Lights from different exposures or
  filters may need to be stacked separately.
- Masters are linear FP32 FITS with `MASTERTY`, `NCOMBINE`, combination method and common acquisition
  metadata where present. For the default session location, build in a temporary sibling directory
  and publish the complete set by rename. Reopening the session selects the latest published set.
  The stack manifest records the selected masters and actual subtraction/division. Source FITS
  files are read in place.

## Scope and verification

The CPU and CUDA execute the same arithmetic. Flat median measurement and final per-channel
normalization are host-side. The flat median pass requires enough RAM for a full flat and scratch;
it fails on a budget reservation rather than approximating the median. [ADR-007](ADR-007-camera-raw-import.md)
adds CFA-site flat normalization; RAW demosaicing remains pending. Gain, filter, exposure and geometry
are useful checks even though FITS headers do not always establish camera identity or acquisition
conditions. The synthetic session provides known bias, dark current, vignetting, dust and sky;
it is a fixture, not observational data.

The `masters_and_calibration_recover_the_ground_truth` test on the RTX 3090 (driver 610.88)
measured RMS error of 514.1 ADU before correction and 10.80 ADU after correction. The corner to
center background ratio went from 0.729 to 0.984 (truth: 1.000). This fixture uses sigma clipping
for master combination; the CLI and Studio default to mean.
