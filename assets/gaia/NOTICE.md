# Gaia DR3 star pack (`gaia-dr3-g12.epgaia`)

This file holds the position and the G, BP and RP magnitudes of every Gaia DR3 star brighter
than G = 12 (3 087 821 stars), in EpicPhoton's `.epgaia` format (ADR-011). It is built into the
EpicPhoton executables so photometric colour calibration and blind plate solving work offline.

- **Source**: European Space Agency (ESA) mission Gaia (https://www.cosmos.esa.int/gaia),
  data processed by the Gaia Data Processing and Analysis Consortium (DPAC). Gaia
  Collaboration, Vallenari et al. 2023, A&A 674, A1 (Gaia Data Release 3). Retrieved on
  2026-11-30 from the GAVO Data Center (`gaia.dr3lite`), Heidelberg.
- **Licence of this data file**: Creative Commons Attribution-ShareAlike 3.0 IGO
  (CC BY-SA 3.0 IGO, https://creativecommons.org/licenses/by-sa/3.0/igo/). The conversion to
  `.epgaia` (fixed-point positions, magnitudes in millimagnitudes, zones of 2°) is an
  adaptation and is shared under the same licence. EpicPhoton's code is not affected.
- **Integrity**: 43 312 014 bytes, SHA-256
  `0fee689fc13e934ce4b0af52c48aad8191355efaf37a26d3cf3e7a2dd3c794a8`.
- **Rebuild**: `epicphoton gaia-pack` (about 35 minutes from the public services).
