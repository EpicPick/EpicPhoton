# Obsidian & Photon — design system

Source of truth: `crates/photon-design-system` (tokens; WCAG tests) and `crates/photon-ui`
(Rune components). Direction (ADR-001 §11): a contemporary scientific photo workshop, dense but
legible, large central image, discreet chrome, 1 dp lines, functional accent; no decorative
gradients, neon, glass or card mosaics.

## Tokens

Colours exactly as ADR-001 §11, plus `on_accent` (`#0B1F24` dark, `#FFFFFF` light) for text on
primary buttons. Every text role on canvas, panel and raised panel passes WCAG AA (≥ 4.5:1) in
both themes (`cargo test -p photon-design-system`). Spacing 4/8/12/16/24/32, radii 4/6/8,
type: Inter (bundled with Rune) 11–22 dp; data in the system monospace (Cascadia Mono on
Windows) with tabular figures. JetBrains Mono is not bundled yet (licence OFL, to add with its
notice).

## Components (`photon-ui`)

`button` (primary/secondary/ghost/danger, hover/press/focus/disabled), `segmented`, `stepper`
(bounds, step, unit, spinbutton semantics), `section`, `metric_row`, `status` (dot + text),
`gauge` (global use, job share, budget tick), `progress`, `banner` (alert with resolution),
`empty_state`, `sparkline`, `nav_tab`, `logo_mark`. Every interactive component has a role,
label and focus; status is always written as text.

`curve_editor` (tone curve over a histogram; gestures reported in curve coordinates).

Not built yet from ADR-001's list: Tooltip, Menu, CommandPalette, SplitPane, NumericField with
free typing, precise Slider, VirtualTable with columns, Filmstrip, Histogram, CurveEditor,
CompareSlider (the Develop comparison is built in the viewport), StarOverlay (the star mask is an engine layer), Toast, Dialog, Skeleton. Histogram and CurveEditor exist as `curve_editor`.

## Captures

- `mockups/`: the four layout directions (A Atelier, B Focus, C Pipeline, D Mission control)
  and A in light. C was chosen (ADR-004).
- `studio-*.png`: the real Studio rendered headlessly from real data (`EPICPHOTON_DEMO_DIR`).
- `compare-mockups/`: three directions for the Develop before/after comparison and star mask
  (A toolbar switch, B split with a handle, C side by side). B was chosen (ADR-004).
- `develop-compare/`: the Studio's Develop comparison and star mask on the Orion stack
  (1280×720, 1920×1080, 3440×1440, both themes).
- `import-notes/`: indexing notes shown on their import line, real M31 session.
- `curves-mockups/`: three directions for tone curves and the edit history (A panel sections,
  B tabs, C floating card + history in the rail). A was chosen (ADR-004).
- `develop-curves/`: the Studio's Curves and History sections on the Orion stack (1280×720,
  1920×1080, 3440×1440, both themes).
