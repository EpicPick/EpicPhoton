# ADR-011 — Offline Gaia pack, object names and plate solving without a pointing

**Status:** Accepted in part (product owner, 2026-11-29 and 2026-11-30); the pack's hosting is
open · **Date:** 2026-11-30 · Extends [ADR-010](ADR-010-photometric-colour-calibration.md)

## Context

ADR-010 calibrates colour on Gaia stars once the image is plate-solved, guided by the pointing
the capture software writes in the FITS headers. Sessions from DSLRs and mirrorless cameras
(camera RAW, the Orion test session) carry no pointing and no focal length: no position, no
scale, so the measured fallback (median star white) applied. Wide fields from short lenses
also showed distortion the linear solution could not follow. Three questions follow:

1. where the image is on the sky when no header says it;
2. at what scale, when no header gives a focal length and pixel size;
3. where the catalogue stars come from when many trial solutions are needed, or offline.

## Decision

### 1. Object name → position (CDS Sesame)

`photon_app::sesame`: the user (or the agent) names the object (`--object M42` on `auto` and
`develop`). The CDS Sesame resolver (SIMBAD, then NED, then VizieR; CDS Strasbourg, then its
Harvard mirror) returns its J2000 position. Only the **name** leaves the machine, never an
image or a path. Answers are cached in `%APPDATA%\EpicPhoton\sesame.json`; names are compared
without case or inner spaces ("m 42" = "M42"). `SkyHint.scale_arcsec = 0` means "scale
unknown". The Studio has the same choice in Develop: a "Gaia star colours" checkbox and an
Object field, with a split comparing median star and Gaia (ADR-004, amendment 2026-11-30).

### 2. Scale search (`photon_app::photometric::search_scale`)

Without a scale, the solver is tried at every scale from 0.3 to 60″/px, a factor 1.5 apart
(the solver accepts ±30 % around each, so the ladder has no gap), first at the object's
position, then, if none solves, at eight centres half a field away (the object need not be
centred). The solution with the most pairs wins, and a searched solution needs at least 25
pairs (12 with a header scale): many tries raise the odds of a chance match.

Without an offline pack each try would be a query to a public service (15–90 s each, up to
14 × 9 tries). **One covering cone per depth and ring of centres** is fetched instead, and
each try takes the stars of its own circle from it: exactly the stars a query of that circle
would return, in at most six queries. Covering cones are limited to 15° (G ≤ 12 holds
hundreds of thousands of stars beyond); the few tries beyond (second ring at the widest
scales) query their own cone. A cone answer that reaches the service's row limit (300 000) is
refused rather than used cut.

### 3. Distortion: SIP terms (`photon_astrometry::wcs::Sip`)

The refinement fits, with at least 60 pairs, the linear WCS jointly with SIP polynomials of
orders 2 and 3 (FITS `A_p_q`, `B_p_q`), kept only when they lower the RMS by 10 %. Test
`a_distorted_wide_field_is_solved_with_sip_terms` (synthetic wide field with a known
distortion). `separation_deg` gives great-circle distances.

### 4. Offline pack (`photon_app::gaia_pack`, `gaia_install`)

**Format** `*.epgaia`, version 1, little-endian, one file: magic `EPGAIA\0\x01`, G limit (f32),
zone count (u32), star count (u64); a `(first, count)` u32 pair per zone; 14-byte records
sorted by zone then G: RA and Dec as u32 fixed point (≈ 0.3 mas), G, BP, RP in
millimagnitudes (i16, `i16::MIN` when absent). Zones: 2° declination bands, each cut in RA
into bins about 2° wide on the sky (fewer near the poles); a cone reads only its zones.
Opening validates the magic, the zone layout and that every length matches the file before
anything is read; damaged packs are refused with the reason (tests).

**Building** (`epicphoton gaia-pack`, a maintainer's task): the whole sky in **magnitude
slices** from the TAP services (GAVO indexes G; declination bands of the whole sky timed out
at GAVO and AIP), halved until each holds at most 300 000 stars, each counted first and its
answer required to hold exactly that many rows, kept as CSV for resuming. Server errors (5xx,
cut connections) are retried twice, after 10 s and 30 s. **Measured** 2026-11-30: one
117 000-star slice took 86 s at GAVO, 85.5 s of it before the first byte (the transfer of its
7.6 MB took 0.4 s): the time is the service's, not the network's. VizieR did not answer from
the test machine and the ESA archive's TAP address returned a web page.
The G ≤ 12 pack built on 2026-11-30: **3 087 821 stars, 43 312 014 bytes**, SHA-256
`0fee689fc13e934ce4b0af52c48aad8191355efaf37a26d3cf3e7a2dd3c794a8`, from 16 slices (199 MB
of CSV kept for resuming). The last, resumed run took 28 min 52 s for 13 of the 16 slices
(1.5–3 min each); the 3 others came from earlier attempts, so the whole sky takes about
35 minutes at GAVO. Two earlier attempts stopped: a transient HTTP 500 (now retried) and
`Response::into_string` refusing answers above 10 MB (a 188 000-star slice; now read whole).

**Installing** (`epicphoton gaia-pack --install <file or URL> --sha256 <hex>`): users install
a **prepared** pack instead of building it: streamed into a temporary file while its SHA-256
is computed, refused (nothing left behind) when the checksum differs or the file is not a
valid pack, then renamed to `gaia-dr3-g<limit>.epgaia`. Tests: install byte for byte with a
checked checksum; wrong checksum, malformed checksum and a truncated file install nothing.

When a pack reaching a cone's depth is installed, `gaia::stars_in` reads it first, offline.

## Consequences and open points

- **Hosting the prepared pack is not decided** (product owner). Publishing it redistributes
  Gaia data: allowed under CC BY-SA 3.0 IGO with attribution, and the pack file itself is then
  under that licence (share-alike); ADR-010 said EpicPhoton redistributes nothing, which this
  would change. Until then, the online cones (one per field, cached) remain the default.
- Narrow fields need G 14–15 (ADR-010); the G ≤ 12 pack serves fields above 1.5° radius.
  A deeper pack (G ≤ 15, tens of millions of stars, hundreds of MB) would take hours to build
  from these services at the measured rate and is not planned.
- **Blind solving by quads** (no position at all, no name): done, see the amendment below
  (fields from about 0.7° across with the G ≤ 12 pack).
- The Studio has the Gaia checkbox and the Object field, and installs a pack from Settings
  with its checksum, in the background (ADR-004, amendments 2026-11-30).

## Amendment 2026-11-30 — blind solving by star quads

`photon_astrometry::blind` finds where an image points with no position and no scale, by
geometric hashing of star quadrilaterals (Lang et al. 2010):

- **Index** (`QuadIndex::build`, from every star of the installed pack): five size bands (pair
  distance |AB| from 0.5, 1, 2, 4, 8° to twice that); per band the 3 brightest stars per sky
  cell of the band's size are pair candidates, each star A with its 4 brightest partners B in
  the band; C, D are any two of the 3 brightest stars of the whole catalogue inside the circle
  of diameter AB (any two, so a swap of brightness order between image and catalogue still
  leaves a common quad). The code (C, D in the frame A = (0, 0), B = (1, 1), canonical
  x_C + x_D ≤ 1, x_C ≤ x_D) is invariant under translation, rotation and scale; codes are
  hashed on a 4-D grid (step 0.025, match tolerance 0.012).
- **Search**: the same quads among the image's 30 brightest stars, coded directly and
  mirrored; each match gives a similarity to the tangent plane (rejected when its residual
  exceeds 2 % of the quad), hence a centre and a scale; hypotheses within 0.1° and 2 % pool
  their votes. The 10 most voted are verified with the hinted solver (≥ 25 pairs, as for a
  scale search).
- **Measured** (release, RTX 3090 / Ryzen 9 3900X): the G ≤ 12 pack gives 7 492 751 quads,
  built in 13.1 s (145 s before the build was parallelised) with a peak working set of
  560 MB, once per process (not yet cached on disk, not yet accounted on a RAM ledger).
  Orion without position: 201 quads agreed, 390 pairs, the centre and scale of the
  Sesame path (the developed PNG identical byte for byte), 46 s for the whole develop.
  IC 1805 with its header pointing removed: 94 quads, 811 pairs, the header path's centre,
  scale and colour multipliers, 45 s. Synthetic fields (tests): direct and mirrored, 3, 5.5
  and 9″/px, any rotation, 20 % of stars lost, 10 % spurious, found within 0.05° and 2 %.
- **Use**: `epicphoton develop --photometric-colour --blind` (no header pointing, no
  `--object`); in the Studio, ticking Gaia colours with no position and no name solves blind
  when a pack is installed. The pack's depth limits it to fields from about 0.7° across.
- Open: caching the index on disk (a persistent format, its own ADR), its RAM on the ledger,
  deeper packs for narrow fields.

## Amendment 2026-11-30 — the pack is built into the executables

Decided by the product owner: the G ≤ 12 pack ships **inside** the Studio and the CLI (cargo
feature `embedded-gaia`, on by default in both; `photon_app::gaia_embedded`), so a shared
EpicPhoton works offline at once and nothing has to be hosted or downloaded. On first need the
built-in bytes are checked against their SHA-256 and written to the packs folder, then used as
an installed pack (a valid pack already there is kept). Measured: Studio 40.5 → 81.9 MB, CLI
15.0 → 56.7 MB (release); with the pack removed from disk, `develop --photometric-colour
--blind` on Orion rewrote it (same SHA-256) and solved, 20 s in all. The data file is under
CC BY-SA 3.0 IGO with ESA/Gaia/DPAC credited (`assets/gaia/NOTICE.md`, Settings, every report
that used it); EpicPhoton's code is not affected by the share-alike. This supersedes the
hosting question above and ADR-010's "EpicPhoton redistributes nothing". Settings now only
says the pack is built in (no address, no checksum to type); `epicphoton gaia-pack --install`
remains for other packs.
