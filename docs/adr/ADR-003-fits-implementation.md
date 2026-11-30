# ADR-003 — Own pure-Rust FITS reader/writer

**Status:** accepted · **Date:** 2026-11-28

## Context

ADR-001 §3 leaves the choice between a Rust FITS library and CFITSIO, subject to a spike on
headers, HDUs, BSCALE/BZERO, WCS and licence. §12 requires validating every size and offset
against the real file before allocating, with no frame-count cap.

## Decision

Implement primary-HDU image FITS in `photon-io` from the FITS 4.0 standard:

- Header: 2880-byte blocks, 80-character cards, strings with `''` escapes, logicals, integers,
  floats with `D` exponents; non-ASCII bytes rejected; END required before EOF.
- Data: BITPIX 8/16/32/64/−32/−64, NAXIS 2 or 3 (trailing length-1 axes accepted),
  BSCALE/BZERO (BSCALE = 0 rejected), integer BLANK → NaN, non-finite floats → NaN.
- Every derived size uses checked arithmetic; the declared data must fit in the file
  (truncation detected before reading pixels).
- Reading is by band (rows × columns of one plane) with one contiguous read for full-width
  bands. Writing: −32 images and u32 maps (BITPIX 32, BZERO 2³¹), provenance cards and HISTORY,
  via a temporary sibling + rename, refusing to overwrite unless asked.

Rejected: CFITSIO (a C dependency to build and ship, plus its own allocation behaviour to audit);
`fitsrs` (a reasonable candidate, but band-level partial reads and our validation rules would
still need a wrapper as large as the reader itself).

## Consequences

[ADR-006](ADR-006-linear-image-input.md) extends the reader to uncompressed `IMAGE` extensions
when the primary HDU is empty. Tile-compressed images (`.fz`), random groups and WCS keywords
beyond pass-through are still outside this implementation. Each parser addition comes with a
hostile-input test.
