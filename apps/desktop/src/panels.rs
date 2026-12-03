//! Right-hand panel for each pipeline step.

use crate::state::{App, ImportState, Step};
use photon_app::{FrameRow, JobState};
use photon_core::units::{decimal, duration};
use photon_ui::{ButtonKind, Theme, Tone, banner, button, font, metric_row, progress, section};
use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};

const WIDTH: f32 = 380.0;

pub fn panel(t: &Theme, s: &App) -> El {
    let body = match s.step {
        Step::Import => import(t, s),
        Step::Stack => crate::stack::stack(t, s),
        Step::Export => export(t, s),
        Step::Analyze => crate::steps::analyze(t, s),
        Step::Calibrate => calibrate(t, s),
        Step::Align => crate::align::align(t, s),
        Step::Develop => crate::develop::develop(t, s),
    };
    col()
        .key("panel")
        .w(WIDTH)
        .h_full()
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(body)
}

fn calibrate(t: &Theme, s: &App) -> El {
    let job = s
        .job
        .as_ref()
        .filter(|j| j.kind == crate::state::JobKind::Masters);
    let mut view = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Calibrate").font(font::TITLE).color(t.text))
        .child(
            text(format!(
                "{} lights · {} calibration groups",
                s.frames.len(),
                s.calibration_groups.len()
            ))
            .font(font::LABEL)
            .color(t.text2),
        )
        .child(button::<App>(
            t,
            "build-masters",
            "Build masters",
            ButtonKind::Primary,
            !s.job_running() && !s.calibration_groups.is_empty(),
            App::build_masters,
        ));
    if let Some(j) = job {
        view = view.child(metric_row(
            t,
            "Master build",
            j.state.label(),
            Tone::Neutral,
        ));
        if !j.state.is_terminal() {
            if let Some(p) = &j.progress {
                view = view.child(metric_row(
                    t,
                    "Current group",
                    format!("{} / {} work units", p.done_units, p.total_units),
                    Tone::Accent,
                ));
            }
            view = view.child(button::<App>(
                t,
                "cancel-masters",
                "Cancel build",
                ButtonKind::Secondary,
                j.state != JobState::Cancelling,
                App::cancel_job,
            ));
        }
        if let Some(error) = &j.error {
            view = view.child(banner(
                t,
                "master-error",
                Tone::Danger,
                "Cannot build masters",
                error,
            ));
        }
    }
    let mut selected = Vec::new();
    if s.calibration.is_empty() {
        selected.push(
            text("No masters selected. Stacking will use the uncalibrated lights.")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        );
    } else {
        for (label, master) in [
            ("Subtract", s.calibration.subtract()),
            ("Divide", s.calibration.flat.as_ref()),
        ] {
            if let Some(master) = master {
                selected.push(metric_row(t, label, master.info.file_name(), Tone::Accent));
            }
        }
        let (warnings, blockers) = &s.calibration_issues;
        for (i, b) in blockers.iter().enumerate() {
            selected.push(banner(
                t,
                &format!("cal-block-{i}"),
                Tone::Danger,
                &b.message,
                &b.resolution,
            ));
        }
        for (i, warning) in warnings.iter().enumerate() {
            selected.push(banner(
                t,
                &format!("cal-warn-{i}"),
                Tone::Warning,
                "Calibration note",
                warning,
            ));
        }
    }
    view = view.child(section(t, "cal-selected", "Masters for Stack", selected));
    let groups = col().w_full().growth(GrowthSpec::default()).virtual_rows(
        s.calibration_groups.len(),
        48.0,
        |_: &App, i| format!("cal-group-{i}").into(),
        |s: &App, i| {
            let t = crate::theme(s);
            let (kind, sample, count) = &s.calibration_groups[i];
            let mut details = vec![sample.geometry.to_string()];
            if let Some(exp) = sample.exposure_s {
                details.push(format!("{exp} s"));
            }
            if let Some(filter) = &sample.filter {
                details.push(filter.clone());
            }
            if let Some(gain) = sample.gain {
                details.push(format!("gain {gain}"));
            }
            if let Some(cfa) = &sample.bayer_pattern {
                details.push(cfa.clone());
            }
            col()
                .w_full()
                .h(48.0)
                .gap(2.0)
                .child(metric_row(
                    &t,
                    kind.label(),
                    format!("{count} frames"),
                    Tone::Neutral,
                ))
                .child(
                    text(details.join(" · "))
                        .font(font::LABEL)
                        .color(t.text2)
                        .truncate(),
                )
        },
    );
    view.child(section(t, "cal-groups", "Detected groups", vec![groups]))
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

fn import(t: &Theme, s: &App) -> El {
    let header = col()
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(text("Library").font(font::TITLE).color(t.text).grow(1.0)),
        );
    let decoded: u64 = s
        .frames
        .iter()
        .filter_map(|f| f.geometry.bytes(4).ok())
        .sum();
    let header = match &s.import {
        ImportState::Idle => header.child(
            text("Frames of the session appear here as each line of the checklist is imported. Formats: FITS, XISF, TIFF or camera RAW (CR2, CR3, NEF, ARW, RAF, RW2, ORF, PEF, DNG…).")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        ),
        ImportState::Scanning { done, total } => header
            .child(
                text(format!("Reading headers · {done} / {total}"))
                    .font(font::LABEL)
                    .color(t.text2),
            )
            .child(progress(
                t,
                "scan",
                if *total > 0 {
                    *done as f32 / *total as f32
                } else {
                    0.0
                },
                Tone::Accent,
            )),
        ImportState::Failed(e) => {
            header.child(banner(t, "imp-err", Tone::Danger, "Import failed", e))
        }
        ImportState::Done { elapsed_s } => header.child(
            row()
                .gap(16.0)
                .child(small(t, "Frames", &s.frames.len().to_string()))
                .child(small(t, "Unreadable", &s.failed_rows().to_string()))
                .child(small(t, "Decoded", &decimal(decoded)))
                .child(small(t, "Indexed in", &duration(*elapsed_s))),
        ),
    };
    let list = col()
        .key("frames")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.rows.len(),
            44.0,
            |s: &App, i| format!("r{i}-{}", s.rows.len()).into(),
            |s: &App, i| frame_row(s, i),
        );
    col().w_full().h_full().min_h(0.0).child(header).child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
    )
}

fn small(t: &Theme, label: &str, value: &str) -> El {
    col()
        .gap(2.0)
        .child(text(label).font(font::LABEL).color(t.text2))
        .child(text(value).font(font::DATA).color(t.text))
}

fn frame_row(s: &App, i: usize) -> El {
    let t = crate::theme(s);
    let sel = s.selected == Some(i);
    let (name, sub, warn) = match &s.rows[i] {
        FrameRow::Frame(f) => {
            let mut parts = vec![f.kind.label().to_string()];
            if let Some(e) = f.exposure_s {
                parts.push(format!("{e} s"));
            }
            if let Some(fl) = &f.filter {
                parts.push(fl.clone());
            }
            if let Some(c) = f.temperature_c {
                parts.push(format!("{c:.0} °C"));
            }
            parts.push(f.geometry.to_string());
            (f.file_name(), parts.join(" · "), false)
        }
        FrameRow::Failed { path, reason } => (
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            reason.clone(),
            true,
        ),
    };
    let mut r = row()
        .key(format!("frame-{i}"))
        .role("button")
        .label(name.clone())
        .w_full()
        .h(44.0)
        .px(16.0)
        .items_center()
        .gap(10.0)
        .fill(if sel { t.raised } else { t.panel.alpha(0.0) })
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(name).font(font::BODY).color(t.text).truncate_middle())
                .child(
                    text(sub)
                        .font(font::LABEL)
                        .color(if warn { t.warning } else { t.text2 })
                        .truncate(),
                ),
        );
    if !warn {
        r = r
            .focusable(true)
            .hover_fill(t.hover)
            .on_press(move |s: &mut App| s.select_frame(i));
    }
    r
}

fn export(t: &Theme, s: &App) -> El {
    let mut c = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Results").font(font::TITLE).color(t.text));
    if s.artifacts.is_empty() {
        c = c.child(text("Run a stack to create results. Each one is a linear 32-bit float FITS, with coverage and rejection maps and a JSON provenance manifest beside it.").font(font::BODY).color(t.text2).w_full().wrap());
    }
    for (i, a) in s.artifacts.iter().enumerate() {
        let path = a.image.clone();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        c = c.child(
            col()
                .key(format!("art{i}"))
                .w_full()
                .gap(6.0)
                .padding(12.0)
                .radius(6.0)
                .fill(t.raised)
                .child(
                    text(name)
                        .font(font::BODY_STRONG)
                        .color(t.text)
                        .truncate_middle(),
                )
                .child(
                    text(format!(
                        "{} maps · manifest · {}",
                        a.maps.len(),
                        decimal(a.bytes_written)
                    ))
                    .font(font::LABEL)
                    .color(t.text2),
                )
                .child(
                    button::<App>(
                        t,
                        &format!("reveal{i}"),
                        "Show in folder",
                        ButtonKind::Ghost,
                        true,
                        |_| {},
                    )
                    .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                        if let Err(e) = tx.reveal_path(&path) {
                            s.notice = Some(format!("Cannot reveal: {e:?}"));
                        }
                    }),
                ),
        );
    }
    c.child(el().h(4.0)).child(text("TIFF 16/32-bit and PNG export of developed images arrive with the Develop step (phase 4).").font(font::LABEL).color(t.text2).w_full().wrap())
}
