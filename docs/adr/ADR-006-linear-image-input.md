# ADR-006 — Linear image inputs beyond primary FITS

**Status:** Accepted · **Date:** 2026-11-28  
**Extends:** [ADR-001](ADR-001-epicphoton.md) and [ADR-003](ADR-003-fits-implementation.md)

## Decision

Folder scan, preview and stacking share the `photon_io::source::ImageReader` interface. The
reader validates geometry and file ranges before scheduling pixel reads, and emits rectangular
bands in planar, bottom-up project order. Formats with top-down rows (TIFF and XISF) are
reordered at the reader boundary. A band reader uses bounded scratch rather than loading a full
image into every stacking worker. Report the extra read bytes when channels are interleaved.
The existing raw CUDA upload stays exclusive to FITS; the other readers decode to FP32 on the
host and use the same CPU or CUDA stacking backends.

| Input | Implemented subset | Remaining |
|---|---|---|
| FITS `.fit`, `.fits`, `.fts` | Primary image, or first nonempty `IMAGE` extension when the primary has no data. Validate and skip other HDUs. Honor `INHERIT=T` for non-structural metadata. | `.fits.gz`, tile compression `.fits.fz`, explicit HDU selection and WCS transfer. |
| TIFF / BigTIFF `.tif`, `.tiff` | Single-image uncompressed grayscale or RGB, unsigned 16-bit or float32, strips or tiles, separate or interleaved channels. | Lossless compression, alternate orientations, color management and TIFF export. |
| XISF `.xisf` | Monolithic single-image 2D grayscale/RGB with a local, uncompressed, non-checksummed attachment, UInt8/UInt16/Float32/Float64, planar or interleaved. Read acquisition metadata from standard image types and legacy FITS keywords, subtract the declared pedestal. | Checksums, compressed blocks, WCS, export and broader metadata coverage. Layout/orientation for display and external blocks are not applied. |

TIFF has no frame role assigned in this increment. XISF calibration masters and maps are not
accepted as raw inputs. TIFF and XISF data must already be linear and use a common measurement
scale when calibrated or combined. The reader does not apply a display stretch, color conversion
or a normalized-range rescale to the data. Finite negatives are preserved; non-finite output samples
are missing. Export continues as FITS with a provenance sidecar.

## Implementation and validation

The independent FITS parser stays in place. The `tiff` crate reads the IFD; EpicPhoton checks the
strip/tile offsets and reads only required spans. `xisf-core` (MIT) parses the XML metadata, with
no file mapping, remote fetch or external block resolution in EpicPhoton. See the
[XISF 1.0 specification](https://pixinsight.com/doc/docs/XISF-1.0-spec/XISF-1.0-spec.html).
Tests cover HDU skipping and overflow, TIFF strip boundaries and truncation, XISF channel order,
pedestal and truncated attachments.

[ADR-007](ADR-007-camera-raw-import.md) describes optional decoding of camera RAW into the
scientific FITS path. For SER/video, the model needs frame identity within a single source and a policy for
tracking shared-file reads. Rendered image formats belong to the display path, with their own
color/profile handling.
