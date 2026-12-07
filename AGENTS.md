# AGENTS.md — EpicPhoton

Instructions for every agent and developer working in this repository. Read this file, then
[`docs/adr/ADR-001-epicphoton.md`](docs/adr/ADR-001-epicphoton.md) (the reference architecture,
functional, scientific and design specification), then the ADR index in
[`docs/adr/README.md`](docs/adr/README.md). When this file and an ADR disagree, the most recent
accepted ADR wins; record the disagreement.

EpicPhoton is a native, local, GPU-first astrophotography studio: Rust engine, NVIDIA CUDA
compute, [Rune](https://github.com/anomalyco/rune) native UI. *Every photon matters.*

## Non-negotiables

1. **UI is Rune.** Never Tauri, Electron, a WebView or any web framework. Rune is pinned to one
   `dev` revision (see "Rune" below).
2. **Real science only.** No simulated algorithm, mocked metric or fake acceleration in
   production paths. Fixtures and synthetic data are labelled (`SYNTHETI = T`) and live in
   tests, `photon_io::synthetic`, `apps/mockups` and `datasets/`.
3. **No silent quality loss.** If an exact plan does not fit the budgets, refuse with a blocker
   and a resolution. Approximate algorithms need an ADR, an explicit name and a user choice.
   Never average batch medians, never clip per batch.
4. **No artificial limits.** No cap on frame count or image size. Physical limits (overflow,
   disk, a `frames × 4 B` pixel column fitting the budget) are explicit errors with reasons.
5. **Resource Manager first.** Every large allocation (device buffers, host staging, output
   images) reserves its bytes on a `photon_resources::Ledger` *before* allocating and releases
   on drop. Preflight shows estimated peak / available / budget / disk before a run; the run
   reports measured peaks. Never attribute other applications' memory to EpicPhoton.
6. **Originals are read-only.** Outputs are written to a temporary sibling and renamed. No
   overwrite without explicit consent.
7. **Missing ≠ black.** NaN marks missing samples (BLANK, no coverage, all rejected). Display
   transforms never modify linear data.
8. **Never claim untested success.** Report tests not run and why. No speed-up claims before
   measurements; publish method, hardware and versions with every number.

## Repository layout

```text
apps/cli/            epicphoton: doctor, synth, masters, import-raw, analyze, plan, stack, develop, auto, benchmark (--json)
apps/desktop/        EpicPhoton Studio (Rune): pipeline rail, viewport, step panels, performance, settings
apps/mockups/        layout explorations rendered with Rune (static sample figures; not the product)
crates/photon-core/        domain model: FrameInfo, ImageGeometry (checked arithmetic), ImageF32, errors, units, CancelToken
crates/photon-io/          FITS read/write (own parser), atomic writes, folder scan, display stretch/PNG, synthetic fixtures
crates/photon-resources/   Ledger (atomic, RAII), BudgetPolicy/Budgets, Preflight types
crates/photon-telemetry/   NVML + OS sampling (4 Hz thread), "—" for unavailable values
crates/photon-cuda/        CUDA context/stream/module, ledger-tracked DeviceBuffer, kernel launchers, build.rs (nvcc → PTX)
crates/photon-cpu/         CPU reference implementations mirroring each kernel (FP64 statistics)
crates/photon-processing/  demosaicing (Bayer/X-Trans), exact robust statistics, background models, Develop
                           (asinh stretch, wavelet denoise, banding, detail), dual-band Hα/OIII extraction (narrowband, ADR-013)
crates/photon-registration/ star detection and metrics, transforms, triangle matching + RANSAC, reprojection
crates/photon-astrometry/  TAN world coordinates, plate solver guided by the header pointing (ADR-010)
crates/photon-stacking/    planner (preflight, bands, chunks), executor (bounded prefetch), backends, export + manifest
crates/photon-app/         services shared by CLI and UI; Engine (GPU worker thread, events, telemetry);
                           prepare (+ prepare/gpu.rs), develop, auto (autonomous session processing, ADR-009),
                           gaia (online Gaia DR3 cones, cached), photometric (colour calibration, ADR-010),
                           dual_band (dual-band settings and band thumbnails, ADR-013)
crates/photon-design-system/  Obsidian & Photon tokens + WCAG contrast tests
crates/photon-ui/          Rune component catalogue built from the tokens
kernels/stacking/          stack.cu (source of truth) + generated/stack.ptx (nvcc output, committed)
kernels/preparation/       prepare.cu (demosaic, luminance, warp) + generated/prepare.ptx
docs/                      adr/, architecture/, algorithms/, design-system/, roadmap.md
benchmarks/                dated benchmark outputs with method
datasets/                  generated data (git-ignored)
```

Crates planned by ADR-001 but not created yet (no empty shells): `photon-calibration`,
`photon-storage`, `photon-scheduler`, `photon-viewport`. Create each when its first real feature lands.

Dependency direction: `core` ← `io`, `resources`, `processing` ← `registration` ← `astrometry`; `cuda`, `cpu`,
`telemetry` ← `stacking` ← `app` ← `apps/*`. `photon-core` depends on neither Rune nor CUDA. UI crates never call kernels;
they send `photon_app::Command`s and apply `photon_app::Event`s.

## Toolchain

- Rust 1.99.1 MSVC (`x86_64-pc-windows-msvc`), Visual Studio 2019 Build Tools (C++).
- NVIDIA driver with CUDA ≥ 12.9 support (tested: 610.88, RTX 3090, sm_86).
- CUDA Toolkit 12.9.2 for **development only** (kernels → PTX), installed from NVIDIA's
  redistributable archives in `E:\CUDA\v12.9`; `.cargo/config.toml` sets `CUDA_PATH` to it
  unless the environment defines one. Without a toolkit, builds use the committed PTX. End
  users need only the driver.

## Commands

```powershell
cargo build                                   # engine + CLI (no Rune)
cargo test                                    # all default members; GPU tests run if a GPU is present
$env:EPICPHOTON_REQUIRE_GPU=1; cargo test     # GPU runner: missing GPU becomes a failure
cargo build --release -p epicphoton-desktop   # the Studio (Rune)
cargo build --release -p epicphoton-cli
cargo fmt --all; cargo clippy --workspace --all-targets
target\release\epicphoton.exe doctor
target\release\epicphoton.exe synth datasets\demo --frames 64 --width 2048 --height 1536
target\release\epicphoton.exe stack datasets\demo -o datasets\demo-out\stack.fits --algo sigma
target\release\epicphoton.exe benchmark datasets\demo --algo sigma --repeat 3
target\release\epicphoton.exe synth datasets\dither --frames 24 --width 2048 --height 1536 --dither 15
target\release\epicphoton.exe stack datasets\dither -o datasets\dither-out\stack.fits --register --algo median
target\release\epicphoton.exe develop datasets\dither-out\stack.fits -o datasets\dither-out\stack.png --background gradient
target\release\epicphoton.exe auto D:\session -o datasets\session-auto --json   # whole session, JSON report (ADR-009)
target\release\epicphoton.exe analyze datasets\dither --backend cpu   # force the CPU preparation path
powershell -File scripts\build-kernels.ps1    # regenerate kernels/*/generated/*.ptx after editing a .cu
cargo deny check licenses                     # licence policy (deny.toml; cargo install cargo-deny)
powershell -File scripts\release.ps1 -Ref v0.1.3   # release files (ADR-007): programs, sources, notices, sums
```

Headless UI review (Rune tooling; debug builds or release with the `tooling` feature):

```powershell
$env:EPICPHOTON_DEMO_DIR="datasets\smoke"
target\debug\epicphoton-studio.exe --snap docs\design-system\studio-stack.png --scene stack --size 1600x1000 --settle
```

Scenes (`import`, `import-light`, `import-raw` (guided import, half done), `import-notes` (real
session in `EPICPHOTON_DEMO_SESSION`, notes on their lines), `analyze`, `calibrate`, `calibrate-light`, `align`, `stack`, `stack-light`, `develop`, `develop-light`, `empty`, `settings`; `develop` reads `EPICPHOTON_DEMO_STACK`, `EPICPHOTON_DEMO_COMPARE=1` and
`EPICPHOTON_DEMO_LAYER` (1 before, 2 star mask), `EPICPHOTON_DEMO_EDITS=1` (an S curve and one more edit in the
history) and `EPICPHOTON_DEMO_PANEL_BOTTOM=1` (the end of the panel); a dual-band stack (its `FILTER` and
`INSTRUME` recognised, ADR-013) opens with the HOO settings and the strip of the four pictures) run the real services
synchronously. Check every UI change at 1280×720, 1920×1080 and 3440×1440 and in both themes.

## Working rules

- **Kernels**: edit `kernels/**/*.cu`, then regenerate PTX (`scripts/build-kernels.ps1`) and
  commit both; `build.rs` warns when the committed PTX is stale. Every kernel has a CPU mirror
  in `photon-cpu` and a GPU-vs-CPU test with a documented tolerance. Kernels are grid-stride
  loops (correct for any launch size) with FP64 statistics. Launch only through
  `CudaDevice` methods that check buffer capacities.
- **Unsafe** exists only in `photon-cuda` kernel launches, each with a `SAFETY:` comment naming
  the kernel signature and the capacity checks. Every other crate has `#![forbid(unsafe_code)]`.
- **Allocations**: GPU memory only via `CudaDevice::alloc_zeros` (ledger, 2 MiB granules).
  Large host buffers reserve on the job's RAM ledger.
- **Parsers** validate dimensions, offsets and sizes with checked arithmetic against the real
  file length before allocating. Add a hostile-input test with every new format feature.
- **UI thread**: no file I/O, no decoding, no CUDA, no blocking waits. Work goes through the
  `Engine`; results arrive as events drained in `poll`. Bound every cache in bytes.
- **Design**: only tokens from `photon-design-system`, only components from `photon-ui` (add
  one there before inventing a style). Status never by colour alone. Features not built yet
  are shown as *planned*, never as dead controls.
- **Errors** are typed (`PhotonError`) and actionable: what failed, on which input, what to do.
- **Files** stay under ~800 lines; tests in `tests.rs` / `tests/`.
- **Docs**: update `docs/roadmap.md` status, the relevant ADR and `README.md` with each
  increment. Major stack, algorithm, licence, persistent-format or scope changes need a new ADR.
- **Dependencies and releases**: `cargo deny check licenses` passes before a new dependency
  lands (no copyleft beyond Rawler, ADR-007). Publish release files only from
  `scripts/release.ps1`: never a program archive without its sources and notices.

## Tests and tolerances

- GPU vs CPU (same algorithm): rejection/coverage decisions identical on fixtures; values within
  1.2e-7 relative (one f32 ulp; FP64 accumulation, FP32 output).
- Out-of-core invariance: band and chunk sizes must give bit-identical CPU results.
- Resource acceptance: measured ledger peak ≤ budget and ≤ preflight high estimate; ledgers
  return to zero after jobs, failures and cancellations.
- Benchmarks: warm-up + ≥ 3 runs, median reported, cache state stated, results compared.

## Rune

- Pinned revision: `911058d72b96ae49664bee8b5afd9222012acd4e` (dev, 2026-11-28) on `rune` and on
  every `[patch.crates-io]` entry in the root `Cargo.toml`. Bump all lines together after
  reading Rune's root `Cargo.toml` at the new revision, then `cargo check` for
  "Patch … was not used" warnings. See [`docs/architecture/rune.md`](docs/architecture/rune.md).
- Use only APIs that exist at the pinned revision (read the source in
  `~/.cargo/git/checkouts/rune-*/`). Missing capability → document it, work around it in
  `photon-ui`, open an upstream issue; never swap frameworks.

## Definition of done

Builds, `cargo fmt` clean, `cargo clippy` without new warnings, tests pass (GPU tests run on the
reference machine), docs and roadmap updated, limitations written down, numbers measured, UI
captures checked when the UI changed.
