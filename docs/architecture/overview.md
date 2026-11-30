# Architecture overview (as built)

```text
EpicPhoton Studio (Rune)          epicphoton CLI
   │ Command / Event + waker          │ direct calls
   ▼                                  ▼
photon-app ── Engine: GPU worker thread (owns CudaDevice) · import thread · telemetry 4 Hz
   │          services: import_folder · preview · plan_stack · run_stack · doctor
   ▼
photon-stacking ── plan(): budgets → chunk/band sizes → Preflight (ranges, sources, blockers)
   │               execute(): producer thread (parallel band decode, bounded queue)
   │                          → backend (CUDA | CPU) → scatter → output + maps
   │               export_stack(): FITS −32 + u32 maps + manifest.json (atomic)
   ├── photon-cuda (cudarc driver API, PTX module, ledger-tracked buffers)
   ├── photon-cpu  (reference mirrors of each kernel)
   ├── photon-io   (FITS, scan, display stretch, synthetic fixtures)
   └── photon-resources (Ledger, BudgetPolicy, Preflight) ← photon-telemetry (NVML, OS)
photon-core: geometry, frames, images, errors, units, cancellation (no Rune, no CUDA)
```

## Data flow of a stack

1. **Import**: header-only, parallel; `FrameInfo` per file, failures kept with a reason.
2. **Plan**: telemetry snapshot → `Availability`; `BudgetPolicy` → budgets; per-pixel costs of
   the algorithm decide chunk and band; every buffer is accounted exactly; blockers if even one
   pixel column cannot fit.
3. **Run** (worker): re-plan against free memory now; set ledger budgets; allocate device
   buffers once (2 MiB granules); producer decodes bands of every frame in parallel into one of
   three staging buffers; consumer uploads, launches, downloads, scatters; cancellation between
   units; buffers released on every exit path.
4. **Export**: image, coverage, rejection maps, manifest; preview event to the UI.

## Threads

UI (Rune main thread) · GPU worker (one per device, owns the context) · import · telemetry ·
decode producer per job + Rayon pool. The UI thread performs no file I/O, decoding or CUDA.
