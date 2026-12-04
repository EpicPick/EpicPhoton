# ADR-007 — Camera RAW import into sensor FITS

**Status:** Accepted · **Date:** 2026-11-28

Camera RAW decoding is an explicit CLI or Studio import step. Use Rawler 0.8.0 behind the
`camera-raw` Cargo feature of `photon-app`. No decoder source is copied into EpicPhoton.

*Amended 2026-11-28:* the Studio always enables the feature and the CLI enables it by default,
so the Studio's import works for every format without a special build. Rawler is LGPL-2.1 and
is linked statically: **a binary built this way must not be redistributed** until the licence
and relinking review is done. Local development builds are not affected.

*Amended 2026-12-04 (licence review done):* binaries with Rawler may be redistributed when the
release carries what LGPL-2.1 §6(a) asks for, which `scripts/release.ps1` produces and checks:

- `rawler-<v>-source.tar.gz`: the crates.io package as linked, its SHA-256 checked against
  `Cargo.lock`;
- `EpicPhoton-v<v>-source.zip`: the complete source of the release (`git archive` of the tag, without the pictures under
  `docs/`);
  the script builds the programs from that extracted archive, so the source is exactly theirs;
- in the program archive: `LGPL-2.1.txt`, `RAWLER.md` (what Rawler is, the user's right to
  modify and relink, and the steps: a `[patch.crates-io]` path entry and `cargo build`; tested
  on 0.1.1 with a modified Rawler), `LICENSE-MIT`, `LICENSE-APACHE` and
  `THIRD-PARTY-LICENSES.txt` (every crate's licence and notice, `cargo about`).

The audit of both programs (`x86_64-pc-windows-msvc`, 373 crates with build dependencies)
found permissive licences only (MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0, Unicode-3.0,
CDLA-Permissive-2.0, CC0, 0BSD, Unlicense) plus Rawler. Rune's MPL-2.0 crates (`symphonia`,
`spellbook`) are compiled only on macOS and Linux, not into the Windows programs. `deny.toml`
(`cargo deny check licenses`) refuses any other copyleft licence; Rawler is its only exception.
Releases 0.1.0 and 0.1.1, published before this review without these files, were repackaged
with them (same executables, checked by SHA-256).

The command handles one file or one directory of a single acquisition role. It
accepts the modern extensions CR2, CR3, NEF, NRW, ARW, RAF, RW2, ORF, PEF, RWL and
DNG as candidates; support depends on the camera, firmware and compression mode
recognized by Rawler. It accepts a single image with one sample per pixel and
Bayer, X-Trans or mono data. Multi-image RAW and reduced RGB RAW variants are
outside this increment.

Decode one frame at a time. Reserve its source bytes and estimated decoded
working set against current RAM before the full decode, and check disk space
before writing. Rawler's internal scratch allocations are not individually
instrumented. Originals are read-only; outputs use a temporary sibling and never
intentionally replace an existing conversion.

Write unsigned 16-bit sensor samples using the FITS `BZERO` convention, or Float32
unchanged if the decoder supplies float data. Reverse the storage row order and
the CFA phase together. Record the camera, ISO, exposure, filter, declared
acquisition role and source path where applicable. Do not crop, black-subtract,
white-balance or demosaic. The converted FITS are ordinary Studio and CLI inputs.

Studio has a single **Import folder…** button for every format. The engine first classifies
the folder by file name (`services::inspect_import`, recursive, ignoring the session's
`EpicPhoton` output folder): exactly one format is accepted per import; mixed formats, RAW
files in subfolders and folders with no image are refused with the reason. FITS, XISF and TIFF
are indexed as before. For RAW, Studio asks for the acquisition role (pre-selected from the
folder name) because RAW files carry no frame-type field. The CLI converter also refuses a
folder mixing RAW formats.

Studio runs the same conversion service on the engine worker. It stages the RAW
group privately, publishes it by directory rename only after success, and then
reindexes the session. The source folder has one explicitly chosen acquisition
role. Reimporting the same source folder into the same session is blocked to
avoid duplicating samples. Cancellation is cooperative between frames and before
publishing a group.

For mosaic calibration, group and check known camera and ISO. Normalize the
combined flat per repeating CFA site (four Bayer sites or 36 X-Trans sites), and
carry the CFA pattern into the FITS stack. Alignment and demosaicing remain
separate features; stacking here combines frames in the existing sensor grid.

## Verification

The synthetic Bayer DNG test checks exact sensor values, FITS row order and CFA phase,
metadata, insufficient RAM and a truncated input. The CLI also converted these actual
[Raw Pixls](https://raw.pixls.us/) specimens successfully on Windows. Each download was
checked against the repository's SHA-256 before conversion.

| Type | Verified camera | Raw Pixls specimen ID |
|---|---|---:|
| CR2 | Canon EOS 7D | 131 |
| CR3 | Canon EOS R | 4515 |
| NEF | Nikon D7000 | 958 |
| NRW | Nikon Coolpix P330 | 912 |
| ARW | Sony ILCE-6000 | 1971 |
| RAF | Fujifilm X-T3 (X-Trans) | 2783 |
| RW2 | Panasonic DMC-GH4 | 2568 |
| ORF | Olympus E-M1 | 1051 |
| PEF | Pentax K-5 | 1480 |
| RWL | Leica D-LUX (Typ 109) | 807 |
| DNG | Leica M9 | 753 |
