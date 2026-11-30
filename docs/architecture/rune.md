# Rune in EpicPhoton

- Repository: https://github.com/anomalyco/rune (MIT, © Anomaly). Not the Rune language.
- Pinned `dev` revision: `911058d72b96ae49664bee8b5afd9222012acd4e` (2026-11-28), on `rune` and on
  the eight `[patch.crates-io]` entries Rune requires at that revision: `winit`, `sctk-adwaita`,
  `parley_engine`, `wgpu-hal`, `naga`, `accesskit_windows`, `accesskit_macos`,
  `accesskit_atspi_common`.
- Features used: `native-file-dialog` (folder picker), `tooling` in the Studio (headless
  `--snap`/`--tree`/`--script` in release builds too).

## How the Studio uses it

| Need | Rune API |
|---|---|
| Views | `fn view(&App, &mut Cx<App>) -> El`, `row/col/el/text`, `.key`, `.on_press` |
| Background work | `AppSpec::setup` gives a `Waker`; the `Engine` calls it from its threads; `AppSpec::poll` drains events |
| Image | `Pixels::set(w, h, rgba)` from the event handler; `El::pixels_fit` / `El::pixels`; `ImageFilter::Nearest` at ≥ 200 % |
| Viewport input | `on_wheel`, `on_drag` (`Drag::{dx, dy, phase}`), `on_pointer_move_local` |
| Long lists | `growth(GrowthSpec)` + `virtual_rows` inside a `scroll` viewport |
| Vector marks | `canvas_with` + `Shape::{stroke, line, fill}` (logo, sparklines) |
| Dialogs, OS | `Tx::open_folder`, `Tx::reveal_path` |
| Accessibility | `.role`, `.label`, `.checked`, `.a11y_value`, `.focusable` (AccessKit) |
| Review | `--snap png --scene name --size WxH --settle`, `--tree json` |

## Limitations observed (to track or report upstream)

- `Pixels` images are limited to 8192 px per axis. The Studio previews at ≤ 4096 px per side,
  states the downsampling factor, and reads values from the full-resolution linear data. A
  tiled, LOD viewport (`photon-viewport`) is phase 4 work.
- `AppSpec::init` is a plain `fn`, so state that needs a waker (the `Engine`) is created in
  `setup`.
- No wgpu↔CUDA interop is assumed (ADR-001 §3); results reach the screen as CUDA → host →
  `Pixels` copies.
- Rune's default features bring MPL-2.0 crates (`symphonia`, `spellbook`) through audio and
  spellchecking that EpicPhoton does not use. Roadmap P1-12 removes them.

## Bumping

1. Read `Cargo.toml` at the new revision (`git show <rev>:Cargo.toml` in a Rune clone).
2. Update the `rev` on every line and match the `[patch.crates-io]` list.
3. `cargo check -p epicphoton-desktop`; fix "Patch … was not used" warnings.
4. Re-render the headless captures and compare.
