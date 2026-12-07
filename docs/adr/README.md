# Architecture decision records

| ADR | Title | Status |
|---|---|---|
| [ADR-001](ADR-001-epicphoton.md) | EpicPhoton — GPU-accelerated astrophotography studio (reference) | Accepted as reference |
| [ADR-002](ADR-002-cuda-kernels-ptx.md) | CUDA kernels in CUDA C++, shipped as PTX, toolkit for development only | Accepted |
| [ADR-003](ADR-003-fits-implementation.md) | Own pure-Rust FITS reader/writer | Accepted |
| [ADR-004](ADR-004-pipeline-layout.md) | Studio layout: "Pipeline" | Accepted |
| [ADR-005](ADR-005-calibration.md) | FITS calibration and master sets | Accepted |
| [ADR-006](ADR-006-linear-image-input.md) | Linear image inputs beyond primary FITS | Accepted |
| [ADR-007](ADR-007-camera-raw-import.md) | Camera RAW import into sensor FITS | Accepted |
| [ADR-008](ADR-008-preparation-registration-develop.md) | Light preparation, registration, normalisation, median and Develop | Accepted |
| [ADR-009](ADR-009-autonomous-session-processing.md) | Autonomous session processing for agents (`epicphoton auto`) | Accepted |
| [ADR-010](ADR-010-photometric-colour-calibration.md) | Photometric colour calibration (astrometry + Gaia catalogue) | Accepted |
| [ADR-011](ADR-011-offline-catalogue-and-sky-position.md) | Offline Gaia pack, object names, plate solving without a pointing | Accepted in part (hosting open) |
| [ADR-012](ADR-012-streamed-preparation.md) | Streamed preparation: no aligned intermediates on disk | Accepted |
| [ADR-013](ADR-013-dual-band-extraction.md) | Dual-band (Hα + OIII) images of colour cameras: extraction, leak, HOO | Proposed |

The original ADR-001 file at the repository root is kept unchanged; `ADR-001-epicphoton.md` is its copy.
