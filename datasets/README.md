# datasets/

Generated data only (git-ignored). Create synthetic fixtures with known ground truth:

```powershell
target\release\epicphoton.exe synth datasets\smoke --frames 32 --width 1024 --height 768
target\release\epicphoton.exe synth datasets\accept-400x24mp --frames 400 --width 6000 --height 4000   # 19.2 GB on disk, 38.4 GB decoded
```

Every generated file carries `SYNTHETI = T` and `OBJECT = 'EpicPhoton synthetic'`. Real,
licensed observation datasets will be referenced here with their licences (ADR-001 §16).
