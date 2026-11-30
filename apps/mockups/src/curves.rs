//! Three directions for the Develop step's tone curves and edit history. Static sample: an
//! S-curve on the master channel over a histogram, and six edits. Render with
//! `--scene curves-a|curves-b|curves-c` (and `-light`).

use crate::compare::{picture, rail};
use crate::{State, chip, top_bar};
use photon_processing::curves::eval;
use photon_ui::{ButtonKind, Theme, Tone, button, font, metric_row, section};
use rune::{El, LineCap, Shape, canvas_with, col, el, row, text};

const POINTS: [[f32; 2]; 2] = [[0.25, 0.18], [0.7, 0.8]];

/// A plausible stretched-image histogram (dark sky peak, long tail).
fn histogram() -> Vec<f32> {
    (0..64)
        .map(|i| {
            let x = i as f32 / 63.0;
            (-(x - 0.12).powi(2) / 0.002).exp() + 0.12 * (-(x - 0.35).powi(2) / 0.03).exp()
        })
        .collect()
}

/// The curve editor: histogram, grid, identity diagonal, curve and its points.
fn editor(t: &Theme, size: f32) -> El {
    let (grid, text2, accent, raised, hist) = (
        t.border,
        t.text2.alpha(0.5),
        t.accent,
        t.raised,
        t.text2.alpha(0.18),
    );
    let bars = histogram();
    canvas_with(move |[w, h], _| {
        let mut s = Shape::new().rect([0.0, 0.0, w, h], raised);
        let bw = w / bars.len() as f32;
        for (i, b) in bars.iter().enumerate() {
            let bh = b.min(1.0) * h * 0.9;
            s = s.rect([i as f32 * bw, h - bh, bw - 1.0, bh], hist);
        }
        for k in 1..4 {
            let f = k as f32 / 4.0;
            s = s
                .line([f * w, 0.0], [f * w, h], 1.0, LineCap::Butt, grid)
                .line([0.0, f * h], [w, f * h], 1.0, LineCap::Butt, grid);
        }
        s = s.line([0.0, h], [w, 0.0], 1.0, LineCap::Butt, text2);
        let pts: Vec<[f32; 2]> = (0..=96)
            .map(|i| {
                let x = f64::from(i) / 96.0;
                [x as f32 * w, h - eval(&POINTS, x) as f32 * h]
            })
            .collect();
        s = s.stroke(pts, 2.0, accent);
        for p in [[0.0, 0.0], POINTS[0], POINTS[1], [1.0, 1.0]] {
            let (cx, cy) = (p[0] * w, h - p[1] * h);
            s = s.rounded_rect([cx - 5.0, cy - 5.0, 10.0, 10.0], 5.0, accent);
        }
        s
    })
    .w(size)
    .h(size)
    .role("img")
    .label("Tone curve editor")
}

fn channel_row(t: &Theme) -> El {
    row()
        .gap(6.0)
        .items_center()
        .child(chip(t, "RGB", true))
        .child(chip(t, "Red", false))
        .child(chip(t, "Green", false))
        .child(chip(t, "Blue", false))
        .child(el().grow(1.0))
        .child(button::<State>(
            t,
            "c-reset",
            "Reset curve",
            ButtonKind::Ghost,
            true,
            |_| {},
        ))
}

const EDITS: [(&str, &str); 6] = [
    ("Automatic settings", "auto"),
    ("Deconvolution", "20 → 15 iterations"),
    ("Noise reduction", "80 → 60 %"),
    ("Curve · RGB", "2 points"),
    ("Saturation", "1.0 → 1.15×"),
    ("Curve · Red", "1 point"),
];

fn history_list(t: &Theme, current: usize) -> El {
    let mut c = col().w_full().gap(2.0);
    for (i, (what, how)) in EDITS.iter().enumerate() {
        let on = i == current;
        let later = i > current;
        c = c.child(
            row()
                .w_full()
                .h(30.0)
                .px(10.0)
                .gap(10.0)
                .items_center()
                .radius(4.0)
                .fill(if on { t.raised } else { t.panel.alpha(0.0) })
                .child(
                    text(format!("{}", i + 1))
                        .font(font::DATA)
                        .color(t.text2)
                        .w(18.0),
                )
                .child(
                    text(*what)
                        .font(if on { font::BODY_STRONG } else { font::BODY })
                        .color(if later { t.text2 } else { t.text })
                        .grow(1.0)
                        .truncate(),
                )
                .child(text(*how).font(font::DATA).color(t.text2)),
        );
    }
    c
}

fn undo_row(t: &Theme) -> El {
    row()
        .gap(8.0)
        .items_center()
        .child(button::<State>(
            t,
            "h-undo",
            "Undo  Ctrl+Z",
            ButtonKind::Secondary,
            true,
            |_| {},
        ))
        .child(button::<State>(
            t,
            "h-redo",
            "Redo  Ctrl+Y",
            ButtonKind::Ghost,
            true,
            |_| {},
        ))
}

fn shell(t: &Theme, left: El, centre: El, panel: El) -> El {
    col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(top_bar(
            t,
            &[
                ("Project", true),
                ("Performance", false),
                ("Settings", false),
            ],
        ))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(left)
                .child(el().grow(1.0).h_full().child(centre))
                .child(panel),
        )
}

fn viewport(t: &Theme, s: &State) -> El {
    el().w_full()
        .h_full()
        .fill(t.viewport)
        .clip_rounded(0.0)
        .child(picture(s))
}

fn panel_frame(t: &Theme) -> El {
    col()
        .w(380.0)
        .h_full()
        .padding(16.0)
        .gap(14.0)
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(text("Develop").font(font::TITLE).color(t.text))
}

fn settings_summary(t: &Theme) -> El {
    section(
        t,
        "c-settings",
        "Settings",
        vec![
            metric_row(t, "Noise reduction", "60 %", Tone::Neutral),
            metric_row(t, "Deconvolution", "15 iterations", Tone::Neutral),
            metric_row(t, "Saturation", "1.15×", Tone::Neutral),
        ],
    )
}

// ---------- A · curves and history as panel sections ----------

pub fn sections(t: &Theme, s: &State) -> El {
    let panel = panel_frame(t)
        .child(settings_summary(t))
        .child(section(
            t,
            "c-curves",
            "Curves",
            vec![channel_row(t), editor(t, 318.0)],
        ))
        .child(section(
            t,
            "c-history",
            "History",
            vec![undo_row(t), history_list(t, 4)],
        ));
    shell(t, rail(t), viewport(t, s), panel)
}

// ---------- B · tabs in the panel ----------

pub fn tabs(t: &Theme, s: &State) -> El {
    let tab_row = row()
        .gap(4.0)
        .child(chip(t, "Settings", false))
        .child(chip(t, "Curves", true))
        .child(chip(t, "History · 6", false));
    let panel = panel_frame(t)
        .child(tab_row)
        .child(channel_row(t))
        .child(editor(t, 346.0))
        .child(
            text("Click to add a point, drag to move it, double-click to remove it.")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        )
        .child(el().grow(1.0))
        .child(undo_row(t));
    shell(t, rail(t), viewport(t, s), panel)
}

// ---------- C · floating curves, history in the rail ----------

pub fn floating(t: &Theme, s: &State) -> El {
    let card = col()
        .pin(Some(14.0), None, None, Some(14.0))
        .w(300.0)
        .padding(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(t.panel.alpha(0.95))
        .border(1.0, t.border)
        .child(text("Curves").font(font::BODY_STRONG).color(t.text))
        .child(
            row()
                .gap(4.0)
                .child(chip(t, "RGB", true))
                .child(chip(t, "R", false))
                .child(chip(t, "G", false))
                .child(chip(t, "B", false)),
        )
        .child(editor(t, 276.0));
    let centre = viewport(t, s).child(card);
    let left = col().h_full().child(rail(t)).child(
        col()
            .w(240.0)
            .padding(14.0)
            .gap(8.0)
            .fill(t.panel)
            .border_sides([1.0, 1.0, 0.0, 0.0], t.border)
            .child(text("HISTORY").font(font::SECTION).color(t.text2))
            .child(history_list(t, 4))
            .child(undo_row(t)),
    );
    let panel = panel_frame(t).child(settings_summary(t));
    shell(t, left, centre, panel)
}
