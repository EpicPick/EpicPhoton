# ADR-002 — CUDA kernels in CUDA C++, shipped as PTX

**Status:** accepted · **Date:** 2026-11-28

## Context

ADR-001 requires real CUDA, `cudarc`, precompiled PTX/cubin where possible and no toolkit
installation on users' machines. The development machine initially had only the NVIDIA driver
(no `nvcc`, no NVRTC).

## Decision

- Kernels are written in CUDA C++ (`kernels/**/*.cu`), compiled by `nvcc --ptx -arch=compute_60
  -O3`. `crates/photon-cuda/build.rs` compiles them when a toolkit is found (`EPICPHOTON_NVCC`,
  `CUDA_PATH`, `PATH`) and otherwise uses the nvcc output committed in `kernels/*/generated/`.
  It warns when the committed PTX is stale.
- PTX is embedded in the binary and loaded with `cuModuleLoadData` (`cudarc` driver API,
  `dynamic-loading`): the driver JIT-compiles it for the installed GPU. Users need only a
  driver; nothing of the toolkit is redistributed.
- Virtual architecture `compute_60` (Pascal and newer). CUDA 12.9 warns that offline
  compilation for < 75 will be removed; when that happens, raise the floor in a new ADR.
- Toolkit used for development: CUDA 12.9.2 (nvcc 12.9.86), installed from NVIDIA's
  redistributable archives (SHA-256 verified against `redistrib_12.9.2.json`) into
  `E:\CUDA\v12.9`; host compiler MSVC 14.29 (VS 2019 Build Tools). 12.9 rather than 13.x because
  VS 2019 host support is guaranteed and `cudarc` 0.19 has `cuda-12090` bindings.
- `cudarc` 0.19.10, features `driver`, `dynamic-loading`, `cuda-12090`, `nvrtc` (only for the
  `Ptx` type; NVRTC is never called, so its DLL is never loaded).
- Statistics in FP64 (GA102 FP64 is 1/64 rate, but these kernels are memory- and
  transfer-bound); outputs FP32.

## Consequences

- Driver availability is checked with `is_culib_present()` before any call, and context
  creation is wrapped, so a machine without NVIDIA hardware gets `BackendUnavailable`, never a
  panic.
- Each kernel has a CPU mirror (`photon-cpu`) and GPU-vs-CPU tests.
- Pending: `compute-sanitizer` in CI on a GPU runner; cubin for common architectures to skip
  JIT on first launch (measure the JIT cost first).
