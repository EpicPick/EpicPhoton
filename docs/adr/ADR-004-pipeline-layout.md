# ADR-004 — Studio layout: "Pipeline"

**Status:** accepted (chosen by the product owner on 2026-11-28) · **Date:** 2026-11-28

## Context

Four layout directions were rendered with Rune from real components and the real stacked
image (`docs/design-system/mockups/`): A Atelier (three panels), B Focus (full-bleed image,
floating inspector), C Pipeline (step rail, image, contextual panel with the resource plan),
D Mission control (resource strip, frame table, job queue).

## Decision

Layout C, "Pipeline":

- Top bar 44 dp: mark, Project / Performance / Settings, folder context.
- Left rail 240 dp: the pipeline steps Import → Analyze → Calibrate → Align → Stack → Develop →
  Export, each with a numbered marker, a one-line status, and its state told in text. Steps not
  built yet read "Planned · phase N" and open an explanation, not dead controls.
- Centre: the image viewport (fit, 100 %, wheel zoom at the cursor, drag to pan, linear value
  readout, preview downsampling stated).
- Right 380 dp: the selected step's panel. For Stack: settings, then the resource plan
  (estimated job peak, budget, available now, RAM, temporary disk, output, strategy, breakdown
  with confidence, warnings, blockers), then Run / Cancel, progress, and measured vs estimated.
- Status bar 30 dp: CUDA device, VRAM global and job, temperature and power, RAM, job state,
  progress and ETA.

## Consequences

Resource information stays next to the decision it informs, which ADR-001 §10.2 asks for. The
rail grows naturally into the editable DAG of phase 5. Pending: resizable and collapsible
panels, a filmstrip for long sessions (from mockup B), and an inspector overlay for narrow
windows.

## Amendment 2026-11-29 — guided import

The single "Import folder…" button, which asked for a frame type after the fact and made the
first RAW folder the session root, confused users. Three import directions were rendered with
Rune (`apps/mockups/src/import.rs`, captures in `docs/design-system/import-mockups/`): A
checklist, B session folder, C wizard. **A was chosen**: the Import step's centre shows the five
frame types in order, each with its own folder, state and explanation; the output folder is
the session root (converted RAW, masters, results), never next to the originals; FITS folders
are read in place with their header type (`photon_app::services::import_session`). Captures:
`docs/design-system/import-guided/`. A converted RAW line is replaced with **Replace…**: its
frames are set aside (renamed to a hidden `.epicphoton-raw-retired-…` folder that indexing
skips, never deleted) and the line is empty again. The parent of the output folder chosen
last is remembered in `%APPDATA%\EpicPhoton\studio.json` and proposed for the next session.
"New session" (with a confirmation) clears the project in the Studio and keeps the settings;
nothing is deleted on disk.

## Amendment 2026-11-29 — Develop comparison, star mask, import notes on their lines

Three directions for comparing the developed picture with the stack and showing the star mask
were rendered with Rune (`apps/mockups/src/compare.rs`, captures in
`docs/design-system/compare-mockups/`): A a view switch in the viewport toolbar, B a split
comparison with a handle, C two linked viewports side by side. **B was chosen** by the product
owner. The Develop preview carries two more layers rendered by the engine at the same size
(`PreviewImage::layers`): **Before** (the stack with the same crop and stretch, no processing)
and **Star mask** (the developed rendering with the measured stars' mask tinted in the theme's
accent; its caption gives the number of stars). The viewport toolbar shows **Compare** (B
toggles it): Before left of a draggable handle, the developed rendering (or the star mask)
right of it; a press within 14 pt of the handle moves it instead of panning. **Star mask**
toggles the mask. Zoom and the shown layer are kept across re-renders of the same image.
Captures: `docs/design-system/develop-compare/` (1280×720, 1920×1080, 3440×1440, both themes).

Indexing notes about one line's folder (a header naming another frame type than the line)
are shown on that line, "Checked for you" with the explanation; notes about a camera across
several lines (a stale mosaic) stay as a banner below the list. Captures from the real M31
session: `docs/design-system/import-notes/`. This change reuses existing components and was
not mocked up separately.

## Amendment 2026-11-29 — tone curves and edit history

Three directions were rendered with Rune (`apps/mockups/src/curves.rs`, captures in
`docs/design-system/curves-mockups/`): A sections in the Develop panel, B tabs in the panel,
C a floating curve card over the viewport with the history in the rail. **A was chosen** by
the product owner: below "Tone and colour", a **Curves** section (RGB / Red / Green / Blue,
Reset curve, the `photon_ui::curve_editor` over the rendering's brightness histogram: click
to add a point, drag to move it, double-click to remove it; the picture is rendered again
when the drag ends) and a **History** section (Undo Ctrl+Z, Redo Ctrl+Y or Ctrl+Shift+Z,
the latest 30 edits with readable labels, a click goes back to any of them; an edit after
undoing drops the undone ones). Captures: `docs/design-system/develop-curves/` (1280×720,
1920×1080, 3440×1440, both themes).

## Amendment 2026-11-30 — Gaia star colours in Develop

Three directions were rendered with Rune on the real M42 renderings (`apps/mockups/src/colour.rs`,
`docs/design-system/mockup-colour-{a,b,c}.png`): A a checkbox in a Colour section with the split
comparing the two calibrations, B two cards to choose from, C the choice made on the image.
**A was chosen** by the product owner, with this flow: a **Colour** section below Background
(colour stacks only) holds the checkbox "Gaia star colours (catalogue)" (`photon_ui::checkbox`,
needs star colour calibration), the **Object** field (`photon_ui::text_field`, shown when the
stack's header gives no position; Return looks the name up) and, once solved, the scale, the
matched stars, the stars used and the red / blue multipliers. Ticking keeps the shown
median-star rendering, looks the object up on the engine thread (`Command::ResolveObject`,
CDS Sesame) and renders with Gaia colours; when that rendering arrives the **split opens by
itself**, median star left, Gaia right, and the viewport toolbar switches the split between
"Before" and "Median | Gaia". Leaving the box ticked keeps Gaia (export and history follow
the settings: "Gaia star colours on / off"); unticking goes back. A failed calibration
(unknown object, field not solved, offline) unticks the box and shows the reason. Any other
edit drops the kept median rendering (it would be stale) and the split goes back to Before.
No "C" shortcut: typing a name (NGC…) in the field must not toggle the view. The automatic
settings keep the median star unless the stack's header gives a position (ADR-010).
Captures: `docs/design-system/studio-gaia-{1280,1920,3440}.png`, `studio-gaia-light-1920.png`,
`studio-gaia-off-1280.png`. Tests: `colour::tests` (ticking keeps the median and opens the split,
a failure unticks with the reason, another edit drops the median, no position asks for a name).

## Amendment 2026-11-30 — installing the Gaia pack

Three directions (`apps/mockups/src/pack.rs`, `docs/design-system/mockup-pack-{a,b,c}.png`):
A a "Star catalogue" section in Settings, B the offer made in Develop's Colour section when
Gaia colours are ticked without a pack, C Settings plus a status-bar chip during the download.
**C was chosen** by the product owner. Settings has a **Star catalogue (Gaia DR3)** section:
the installed pack (G limit, stars, size) or "not installed" with what that costs; a
**Pack file or address** field and the **SHA-256 published with the pack** (required), then
**Install pack** (or **Replace pack**). The engine downloads in the background
(`Command::InstallGaiaPack`, progress per MB, `Command::CancelGaiaPack`); the section shows
the progress with **Cancel**, the status bar a "Gaia pack 43 % · 18.6 / 43.3 MB" chip, and
Develop keeps working online meanwhile. Nothing is installed unless the checksum matches and
the file is a valid pack. The pack's hosting is still open (ADR-011), so no address is
pre-filled. The About text now says the network is used only for Gaia colours, on request.
Captures: `docs/design-system/studio-pack-{installed-1280,download-1920,download-3440,light-1920}.png`.
Superseded the same day: the pack is built into the Studio (ADR-011), so the section only shows
"Offline pack G ≤ 12 · built in" with its size and credit; no fields, button or status chip
(`docs/design-system/studio-pack-builtin-1280.png`). While a develop preview renders, a
"Rendering preview…" badge sits in the middle of the picture instead of a note at the end of the
panel, which was usually scrolled out of view (`studio-rendering-1280.png`).

## Amendment 2026-11-30 — "Choose the session folder…"

Asked by the product owner (no mock-ups: one button on the approved checklist). Above the five
lines, **Choose the session folder…** fills them all from the sub-folders' names, with the rules
of `epicphoton auto` (`auto::role_of`: lights/light/object/science, darks, flats, bias/offset,
dark flats). The engine lists the folder (`Command::DetectSession`, never the UI thread); a typed
folder chosen instead of its session reads its parent, and a folder holding one session one
level down (`Orion\Orion` beside `orionFinal`) reads that one. Lines found are inspected and
their RAW converted one after the other, as if chosen by hand; optional types not found are set
to "none"; a line already imported is kept; what was found and what was ignored is listed under
the button. Every line keeps its own "Choose folder…". Captures:
`docs/design-system/studio-import-detect-1280.png`, `studio-import-detect-parent-1280.png`.
Fix the same day: the remembered output base `testingPHOTON` made the session root
`testingPHOTON\OrionNebula`, the folder holding the originals and an `orionFinal` of old
results; indexing that root counted those results as lights (138 instead of 134, "lights mix
CFA patterns or mosaic and non-mosaic frames"). The default output now falls back to
`Pictures\EpicPhoton\<session>` whenever it would hold or lie inside a source folder, and a
folder chosen with **Change…** that does is refused with the reason (test
`the_output_never_holds_or_lies_inside_the_originals`).

## Amendment 2026-12-02 — Simple / Expert, explained settings, live preview

Beginners did not know what the settings of Align, Stack and Develop do. Three directions were
rendered (`apps/mockups`, `--scene help-a|help-b|help-c`: a sentence under every setting, a "?"
beside each label, a Simple / Expert switch); the product owner chose **Simple / Expert**.

- **Simple** (default) shows, per step, a card saying in plain words what will be done with the
  current settings ("What will be done", or "Measured on your image" for Develop's automatic
  settings), and only the essentials: none for Align and Stack, noise reduction, star
  reduction, background level and saturation for Develop, each with its sentence. "All
  settings" switches to Expert.
- **Expert** shows every setting with its one-line explanation; Align and Stack name the
  recommended choice ("✓ Recommended: …", text and mark, never colour alone).
- The switch is one state for the three steps (`Work::expert`).
- Stack's resource plan becomes **"Will it fit?"**: graphics memory, RAM and disk against the
  budgets with a verdict ("fits", "does not fit", "unknown"), one sentence on out-of-core bands
  ("…processed in 18 bands. The result is identical…"). The full figures with their sources stay
  in a **Details** section in Expert. Preflight warnings are titled "Note" (they were all titled
  "Out-of-core, exact", whatever they said).
- New `photon-ui` components: `mode_switch`, `setting_header`, `help_text`, `summary_card`,
  `fit_row`.

**Develop preview.** Every edit used to start a full render in a new thread; a burst of edits
ran stale renders in parallel, slowing each other. The engine now has one preview worker
(`photon_app::preview_worker`): the newest request wins, a request replacing one that waits
discards it, one arriving during a render cancels it at the next stage boundary, and edits
closer than 0.4 s apart give one render after a 0.4 s quiet time (a single edit after a pause
renders at once, so curves stay immediate). Develop has a **Live preview** tick box (ticked by
default, the product owner's choice) and a **Render preview** button; unticked, edits are
recorded in the history and the panel says "Changes not rendered yet" until the button is
pressed. Test: `a_burst_of_requests_renders_the_newest_and_skips_the_ones_replaced_while_waiting`.
