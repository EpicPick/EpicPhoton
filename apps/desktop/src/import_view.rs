//! The checklist of the guided import (design A): one line per frame type, the output folder,
//! the notes of the last indexing and "New session". State and actions are in
//! [`crate::import_flow`].

use crate::import_flow::{KINDS, SlotState, busy, choose_output, output_movable, pick, replace};
use crate::state::{App, ImportState, Step};
use photon_app::FrameRow;
use photon_core::FrameKind;
use photon_ui::{ButtonKind, Theme, Tone, banner, button, font, progress, status};
use rune::{El, ScrollSpec, Tx, col, el, row, text};
use std::path::Path;

fn short(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .rev()
        .take(2)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    format!(
        "…\\{}",
        parts.into_iter().rev().collect::<Vec<_>>().join("\\")
    )
}

/// Frames of `kind` in the current index.
fn indexed(s: &App, kind: FrameKind) -> usize {
    s.rows
        .iter()
        .filter(|r| matches!(r, FrameRow::Frame(f) if f.kind == kind))
        .count()
}

fn number(t: &Theme, n: usize, tone: Tone) -> El {
    el().size(28.0, 28.0)
        .radius(14.0)
        .center()
        .border(1.5, t.tone(tone))
        .child(
            text(format!("{n}"))
                .font(font::BODY_STRONG)
                .color(t.tone(tone)),
        )
}

fn line(t: &Theme, s: &App, i: usize) -> El {
    let k = &KINDS[i];
    let slot = &s.import_flow.slots[i];
    let current = s.import_flow.current() == Some(i);
    let idle = !busy(s);
    let choose = |label: &str, kind: ButtonKind| {
        button::<App>(t, &format!("imp-pick{i}"), label, kind, idle, |_| {})
            .on_press_tx(move |s: &mut App, tx: &mut Tx| pick(s, tx, i))
    };
    let (tone, detail, right): (Tone, String, El) = match &slot.state {
        SlotState::Empty | SlotState::Failed(_) => {
            let detail = match &slot.state {
                SlotState::Failed(e) => e.clone(),
                _ => k.what.to_string(),
            };
            let tone = if matches!(slot.state, SlotState::Failed(_)) {
                Tone::Danger
            } else if current {
                Tone::Accent
            } else {
                Tone::Neutral
            };
            let mut r = row().items_center().gap(10.0);
            if !k.required {
                r = r.child(button::<App>(
                    t,
                    &format!("imp-skip{i}"),
                    &format!("No {}", k.name.to_lowercase()),
                    ButtonKind::Ghost,
                    idle,
                    move |s| s.import_flow.slots[i].state = SlotState::Skipped,
                ));
            }
            let label = if current {
                format!("Choose the {} folder…", k.name.to_lowercase())
            } else {
                "Choose folder…".into()
            };
            r = r.child(choose(
                &label,
                if current {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                },
            ));
            (tone, detail, r)
        }
        SlotState::Skipped => (
            Tone::Neutral,
            k.what.to_string(),
            row()
                .items_center()
                .gap(10.0)
                .child(status(t, Tone::Neutral, "None"))
                .child(choose("Choose folder…", ButtonKind::Ghost)),
        ),
        SlotState::Replacing => (
            Tone::Accent,
            slot.source.as_deref().map(short).unwrap_or_default(),
            status(t, Tone::Accent, "Setting the converted frames aside…"),
        ),
        SlotState::Checking => (
            Tone::Accent,
            slot.source.as_deref().map(short).unwrap_or_default(),
            status(t, Tone::Accent, "Checking the folder…"),
        ),
        SlotState::Converting => {
            let (done, total) = s
                .import_flow
                .active
                .as_ref()
                .map_or((0, 0), |a| (a.done, a.total));
            (
                Tone::Accent,
                format!(
                    "{} · converting to sensor FITS",
                    slot.source.as_deref().map(short).unwrap_or_default()
                ),
                row()
                    .items_center()
                    .gap(10.0)
                    .child(el().w(160.0).child(progress(
                        t,
                        &format!("imp-prog{i}"),
                        done as f32 / total.max(1) as f32,
                        Tone::Accent,
                    )))
                    .child(
                        text(format!("{done} / {total}"))
                            .font(font::DATA)
                            .color(t.text2),
                    )
                    .child(button::<App>(
                        t,
                        "imp-cancel",
                        "Cancel",
                        ButtonKind::Ghost,
                        true,
                        App::cancel_job,
                    )),
            )
        }
        SlotState::Ready { files, format } => {
            let n = indexed(s, k.kind);
            let label = if n > 0 {
                format!("{n} frames ready")
            } else {
                format!("{files} {format}")
            };
            let mut r = row()
                .items_center()
                .gap(10.0)
                .child(status(t, Tone::Success, label));
            if slot.raw {
                // Its frames are in the output folder: set them aside first (renamed, not
                // deleted), then the line is empty again and another folder can be chosen.
                r = r.child(button::<App>(
                    t,
                    &format!("imp-replace{i}"),
                    "Replace…",
                    ButtonKind::Ghost,
                    idle,
                    move |s| replace(s, i),
                ));
            } else {
                r = r.child(choose("Change…", ButtonKind::Ghost));
            }
            (
                Tone::Success,
                format!(
                    "{} · {files} {format}{}",
                    slot.source.as_deref().map(short).unwrap_or_default(),
                    if slot.raw {
                        " · converted"
                    } else {
                        " · read in place"
                    }
                ),
                r,
            )
        }
    };
    row()
        .key(format!("imp-line{i}"))
        .w_full()
        .items_center()
        .gap(16.0)
        .padding(16.0)
        .radius(8.0)
        .fill(if current { t.raised } else { t.panel })
        .border(1.0, if current { t.accent } else { t.border })
        .child(number(t, i + 1, tone))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(text(k.name).font(font::BODY_STRONG).color(t.text))
                        .child(
                            text(if k.required { "required" } else { "optional" })
                                .font(font::LABEL)
                                .color(t.text2),
                        ),
                )
                .child(text(detail).font(font::LABEL).color(t.text2).truncate())
                .children(line_notes(s, i).into_iter().map(|n| {
                    row()
                        .gap(8.0)
                        .items_start()
                        .child(status(t, Tone::Warning, "Checked for you"))
                        .child(text(n).font(font::LABEL).color(t.text).grow(1.0).wrap())
                })),
        )
        .child(right)
}

/// True once anything was chosen or indexed (there is something to start over from).
fn started(s: &App) -> bool {
    s.folder.is_some()
        || s.import_flow.output.is_some()
        || s.import_flow
            .slots
            .iter()
            .any(|sl| sl.state != SlotState::Empty)
}

/// The checklist, shown in the centre of the Import step.
pub fn checklist(t: &Theme, s: &App) -> El {
    let flow = &s.import_flow;
    let mut list = col().w_full().gap(10.0);
    for i in 0..KINDS.len() {
        list = list.child(line(t, s, i));
    }
    let mut content = col()
        .w_full()
        .max_w(980.0)
        .padding(32.0)
        .gap(20.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(10.0)
                        .child(
                            text("Import the session, one frame type at a time")
                                .font(font::TITLE)
                                .color(t.text)
                                .grow(1.0),
                        )
                        .child(button::<App>(
                            t,
                            "imp-new",
                            "New session",
                            ButtonKind::Ghost,
                            started(s) && !busy(s) && !flow.confirm_reset,
                            |s| s.import_flow.confirm_reset = true,
                        )),
                )
                .child(
                    text(
                        "Follow the list from top to bottom. For camera RAW the folder you choose decides the frame \
                         type: put each type in its own folder. Lights are required; the others improve the picture.",
                    )
                    .font(font::BODY)
                    .color(t.text2)
                    .w_full()
                    .wrap(),
                ),
        )
        .child(session_picker(t, s))
        .child(list);
    if flow.confirm_reset {
        let kept = match &flow.output {
            Some(p) => format!(
                "The list, frames, masters choice, stack and develop settings are cleared. Nothing is deleted on disk: converted frames and results stay in {}.",
                p.display()
            ),
            None => "The list, frames, stack and develop settings are cleared. Nothing is deleted on disk.".into(),
        };
        content = content.child(
            col()
                .w_full()
                .gap(10.0)
                .child(banner(
                    t,
                    "imp-reset",
                    Tone::Warning,
                    "Start a new session?",
                    &kept,
                ))
                .child(
                    row()
                        .gap(10.0)
                        .child(el().grow(1.0))
                        .child(button::<App>(
                            t,
                            "imp-reset-no",
                            "Keep working",
                            ButtonKind::Ghost,
                            true,
                            |s| s.import_flow.confirm_reset = false,
                        ))
                        .child(button::<App>(
                            t,
                            "imp-reset-yes",
                            "Start over",
                            ButtonKind::Danger,
                            !busy(s),
                            App::new_session,
                        )),
                ),
        );
    }
    if let Some(i) = flow.current() {
        let k = &KINDS[i];
        content = content.child(banner(
            t,
            "imp-tip",
            Tone::Accent,
            &format!("Step {} · {}", i + 1, k.name),
            k.why,
        ));
    }
    // Notes about one line's folder are shown on that line; the others (a camera's mosaic,
    // across several lines) here.
    let on_lines: Vec<String> = (0..KINDS.len()).flat_map(|i| line_notes(s, i)).collect();
    for (j, n) in flow
        .notes
        .iter()
        .filter(|n| !on_lines.iter().any(|l| n.ends_with(l.as_str())))
        .enumerate()
    {
        content = content.child(banner(
            t,
            &format!("imp-note{j}"),
            Tone::Warning,
            "Checked for you",
            n,
        ));
    }
    if let ImportState::Failed(e) = &s.import {
        content = content.child(banner(t, "imp-err", Tone::Danger, "Import failed", e));
    }
    let out = match &flow.output {
        Some(p) => p.display().to_string(),
        None => "chosen with the lights (or choose it now)".into(),
    };
    content = content
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(
                    text("Converted files and results go to")
                        .font(font::BODY)
                        .color(t.text2),
                )
                .child(
                    text(out)
                        .font(font::DATA)
                        .color(t.text)
                        .truncate()
                        .min_w(0.0),
                )
                .child(
                    button::<App>(
                        t,
                        "imp-out",
                        "Change…",
                        ButtonKind::Ghost,
                        output_movable(s) && !busy(s),
                        |_| {},
                    )
                    .on_press_tx(choose_output),
                )
                .child(el().grow(1.0))
                .child(status(t, Tone::Success, "originals only read")),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(el().grow(1.0))
                .child(button::<App>(
                    t,
                    "imp-next",
                    "Continue to Analyze",
                    ButtonKind::Primary,
                    flow.lights_ready() && !busy(s),
                    |s| s.step = Step::Analyze,
                )),
        );
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(row().w_full().justify_center().child(content))
}

/// The indexing notes about line `i`'s folder (they start with its path), without the path.
fn line_notes(s: &App, i: usize) -> Vec<String> {
    let Some(src) = s.import_flow.slots[i].source.as_deref() else {
        return Vec::new();
    };
    let prefix = format!("{}: ", src.display());
    s.import_flow
        .notes
        .iter()
        .filter_map(|n| n.strip_prefix(&prefix).map(str::to_string))
        .collect()
}

/// "Choose the session folder…": every line at once from the sub-folders' names, and what the
/// last detection found and ignored.
fn session_picker(t: &Theme, s: &App) -> El {
    let flow = &s.import_flow;
    let mut c = col().w_full().gap(6.0).child(
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                button::<App>(
                    t,
                    "imp-session",
                    "Choose the session folder…",
                    ButtonKind::Secondary,
                    !busy(s) && s.engine.is_some(),
                    |_| {},
                )
                .on_press_tx(|s: &mut App, tx: &mut Tx| crate::import_session::pick_session(s, tx)),
            )
            .child(
                text(
                    "Fills every line from its sub-folders: lights, darks, flats, bias (offset), \
                     dark flats. Each line can still be changed.",
                )
                .font(font::LABEL)
                .color(t.text2)
                .grow(1.0)
                .wrap(),
            ),
    );
    for line in &flow.detected {
        c = c.child(
            text(line.clone())
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        );
    }
    c
}
