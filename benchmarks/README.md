# Benchmarks

Method: `epicphoton benchmark <folder> --algo <mean|sigma> --repeat 3` — one warm-up run, then
three measured runs per backend, median reported; end-to-end time including FITS decode, upload,
compute, download and assembly (export excluded). Results of both backends compared.

Machine: RTX 3090 24 GB (driver 610.88), 32 GB RAM, NVMe (E:), Windows 11 Pro 26200,
EpicPhoton 0.1.0 release build, PTX from nvcc 12.9.86. Data: synthetic 16-bit FITS
(`epicphoton synth`). OS file cache warm (inputs fit in RAM) unless stated.

## 2026-11-28 — FITS transfer comparison

Commands (release build):

```powershell
target\release\epicphoton.exe benchmark datasets\bench-48x24mp --algo mean --compare-transfers --repeat 3 --json
target\release\epicphoton.exe benchmark datasets\bench-48x24mp --algo sigma --compare-transfers --repeat 3 --json
target\release\epicphoton.exe benchmark datasets\accept-400x24mp --algo sigma --compare-transfers --repeat 3 --json
```

Reference machine as above, with AMD Ryzen 9 3900X and Rust 1.99.1. The same FITS inputs
are run in order: CUDA automatic (stored FITS samples and device decode), CUDA reference
(CPU decode and pageable FP32 upload), then CPU. One warm-up and three measured runs per mode;
indexing, CUDA initialization and export are outside the timer. Windows file cache was left in
its natural state after warm-up. The 48-frame input is 2.30 GB; cache residency was not verified
for the 19.20 GB input. The planner can choose different band sizes for each mode.

| Dataset | Algorithm | CUDA auto | CUDA host decode | CPU | Host decode / auto | CUDA auto VRAM |
|---|---|---:|---:|---:|---:|---:|
| 48 × 6000×4000 | Mean | 0.451 s | 1.204 s | 1.033 s | 2.67× | 0.95 GiB |
| 48 × 6000×4000 | Sigma κ3/3, ≤10 it. | 1.007 s | 1.668 s | 2.062 s | 1.66× | 3.19 GiB |
| 400 × 6000×4000 | Sigma κ3/3, ≤10 it. | 10.672 s | 11.629 s | 20.679 s | 1.09× | 3.03 GiB |

CUDA phase medians (measured separately, rounded to milliseconds):

| Dataset / algorithm | Mode | Pinned | Upload | Kernel | Download | Reader wait |
|---|---|:---:|---:|---:|---:|---:|
| 48 / Mean | Auto | yes | 0.161 s | 0.069 s | 0.029 s | 0.019 s |
| 48 / Mean | Host decode | no | 0.997 s | 0.044 s | 0.026 s | 0.049 s |
| 48 / Sigma | Auto | no | 0.359 s | 0.265 s | 0.071 s | 0.115 s |
| 48 / Sigma | Host decode | no | 0.925 s | 0.262 s | 0.056 s | 0.171 s |
| 400 / Sigma | Auto | no | 2.719 s | 3.271 s | 0.058 s | 4.269 s |
| 400 / Sigma | Host decode | no | 6.692 s | 3.060 s | 0.085 s | 1.502 s |

All comparisons gave zero maximum relative difference, identical missing-sample positions,
and identical coverage and rejection maps. The automatic path sends 2 B per i16 pixel instead
of 4 B, excluding transfer metadata; its extra raw device buffer raises peak VRAM. The two sigma
plans exceed the 2 GiB host-pinning cap and retain pageable staging with device decode. On 400
frames the reader wait rises in the automatic path, so lower upload time gives a modest
end-to-end speedup. Phase timings use synchronized CUDA calls; host read-ahead can overlap GPU
work, but GPU upload and kernels are serialized. The phase medians are not additive wall times.

Raw outputs: [48 / mean](2026-11-28-transfers-mean-48x24mp.json),
[48 / sigma](2026-11-28-transfers-sigma-48x24mp.json),
[400 / sigma](2026-11-28-transfers-sigma-400x24mp.json).

## 2026-11-28 — baseline before GPU FITS decode

| Dataset | Algorithm | CUDA median | CPU median | CPU/CUDA | Max rel. diff | VRAM peak |
|---|---|---|---|---|---|---|
| 48 × 6000×4000 mono (2.3 GB on disk) | mean | 1.01 s | 1.05 s | 1.04× | 0 | 358 MiB |
| 48 × 6000×4000 mono | sigma κ3/3, ≤10 it. | 1.52 s | 1.91 s | 1.25× | 0 | 1.09 GiB |
| 400 × 6000×4000 mono (19.2 GB on disk, 38.4 GB decoded, cold) | sigma κ3/3 | 11.6 s (1 run) | not run | — | — | 1.02 GiB (est. 1.01–1.03) |

Raw outputs: `2026-11-28-mean-48x24mp.txt`, `2026-11-28-sigma-48x24mp.txt`.

At baseline, decoding and pageable host→device copies limited the CUDA advantage. The 400-frame
baseline was a single cold-cache run; compare the transfer modes measured above rather than
treating the baseline and warm-up series as a controlled A/B. External-tool comparisons are
still pending.

## 2026-12-03 — streamed stack, GPU demosaicing and two streams (IC 1805)

`epicphoton stack <IC 1805, 420 Seestar FITS> -o <out>\stack.fits --register --algo sigma --json`,
v0.1.0 against branch `perf/gpu-warp-batching`, release builds; GPU idle before each run; one
warm-up per version, then three runs per version alternated; wall time from process start to
exit, disk free space sampled every 0.25 s, counters from `stack.manifest.json`
(`stats`, `preparation.streamed`). Raw rows: `2026-12-03-stream-gpu-ic1805.jsonl`. Results,
bit-identity of the outputs and analysis: [ADR-012, Measurements](../docs/adr/ADR-012-streamed-preparation.md#gpu-demosaicing-and-two-streams-2026-12-03).

| Median of 3 | v0.1.0 | branch |
|---|---:|---:|
| Wall time | 306.3 s | 173.3 s |
| Stack step | 147.9 s | 50.3 s |
| Preparation passes (unchanged code, difference not attributed) | 157.5 s | 121.6 s |

## 2026-12-04 — overlapped preparation passes (IC 1805)

v0.1.1 (published executable, SHA-256 `bb860a4b…`) against branch `perf/prepare-passes`, release
builds; GPU idle before each run (0–3 %); one warm-up per version, then three alternated runs;
`stack --register --algo sigma --json` on the 420 Seestar frames. Raw rows (with the per-pass
stage thread-seconds from the manifest, process peak working set and CPU time):
[`2026-12-04-prepare-pipeline-ic1805.jsonl`](2026-12-04-prepare-pipeline-ic1805.jsonl).

| Median of 3 (min–max) | v0.1.1 | branch |
|---|---:|---:|
| Wall time | 169.9 s (167.8–173.2) | 93.3 s (91.8–94.5) |
| Preparation passes | 116.3 s (116.1–119.4) | 39.8 s (39.2–40.4) |
| Pass 1 / pass 2 | — | 20.6 s / 19.1 s |
| Stack step | 52.2 s (50.5–52.5) | 52.1 s (51.3–52.6) |
| Process CPU time | 578.5 s | 721.1 s |
| Peak working set | 4926 MB | 4930 MB |
| VRAM peak | 1300 MB | 1300 MB |

Stacks, coverage and rejection maps bit-identical in all three pairs; frame reports, weights and
crop identical. Method and limits: ADR-012, "Overlapped preparation passes".
