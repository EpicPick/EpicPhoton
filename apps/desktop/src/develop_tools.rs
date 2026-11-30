//! Develop panel sections chosen with mockup A (ADR-004): tone curves and the edit history.

use crate::state::App;
use crate::work::{CURVE_EDITOR_SIZE, curve_gesture};
use photon_processing::curves::eval;
use photon_ui::{ButtonKind, Theme, button, curve_editor, font, section, segmented};
use rune::{El, col, row, text};

/// Curve samples drawn by the editor.
const CURVE_SAMPLES: usize = 97;

/// Most history entries listed (the latest); older ones stay reachable with Undo.
const HISTORY_SHOWN: usize = 30;

pub fn curves_section(t: &Theme, s: &App) -> El {
    let colour = s
        .work
        .source
        .as_ref()
        .is_some_and(|(_, img)| img.geometry.channels == 3);
    let c = &s.work.develop.curves;
    let ch = if colour { s.work.curve_channel } else { 0 };
    let points = match ch {
        1 => &c.red,
        2 => &c.green,
        3 => &c.blue,
        _ => &c.master,
    };
    let samples: Vec<f32> = (0..CURVE_SAMPLES)
        .map(|i| eval(points, i as f64 / (CURVE_SAMPLES - 1) as f64) as f32)
        .collect();
    let mut head = row().w_full().gap(8.0).items_center();
    if colour {
        head = head.child(segmented::<App, usize>(
            t,
            "dev-curve-ch",
            &[(0, "RGB"), (1, "Red"), (2, "Green"), (3, "Blue")],
            ch,
            |s, v| s.work.curve_channel = v,
        ));
    }
    head = head.child(rune::el().grow(1.0)).child(button::<App>(
        t,
        "dev-curve-reset",
        "Reset curve",
        ButtonKind::Ghost,
        !points.is_empty(),
        |s| {
            s.curve_points().clear();
            s.develop_preview();
        },
    ));
    section(
        t,
        "dev-curves",
        "Curves",
        vec![
            head,
            curve_editor::<App>(
                t,
                "dev-curve",
                CURVE_EDITOR_SIZE,
                points,
                &samples,
                &s.work.histogram,
                curve_gesture,
            ),
            text("Click to add a point, drag to move it, double-click to remove it.")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        ],
    )
}

pub fn history_section(t: &Theme, s: &App) -> El {
    let h = &s.work.history;
    let buttons = row()
        .gap(8.0)
        .items_center()
        .child(button::<App>(
            t,
            "dev-undo",
            "Undo  Ctrl+Z",
            ButtonKind::Secondary,
            h.can_undo(),
            |s| s.develop_step_history(true),
        ))
        .child(button::<App>(
            t,
            "dev-redo",
            "Redo  Ctrl+Y",
            ButtonKind::Ghost,
            h.can_redo(),
            |s| s.develop_step_history(false),
        ));
    let total = h.entries().count();
    let first = total.saturating_sub(HISTORY_SHOWN);
    let mut list = col().w_full().gap(2.0);
    for (i, (label, current)) in h.entries().enumerate().skip(first) {
        let later = i > h.position();
        list = list.child(
            row()
                .key(format!("dev-hist{i}"))
                .role("button")
                .label(format!("Go back to: {label}"))
                .checked(current)
                .focusable(true)
                .w_full()
                .h(28.0)
                .px(10.0)
                .gap(10.0)
                .items_center()
                .radius(4.0)
                .fill(if current {
                    t.raised
                } else {
                    t.panel.alpha(0.0)
                })
                .hover_fill(t.hover)
                .on_press(move |s: &mut App| s.develop_go(i))
                .child(
                    text(format!("{}", i + 1))
                        .font(font::DATA)
                        .color(t.text2)
                        .w(22.0),
                )
                .child(
                    text(label)
                        .font(if current {
                            font::BODY_STRONG
                        } else {
                            font::BODY
                        })
                        .color(if later { t.text2 } else { t.text })
                        .grow(1.0)
                        .truncate(),
                ),
        );
    }
    let mut children = vec![buttons];
    if first > 0 {
        children.push(
            text(format!(
                "{first} earlier edits not listed (Undo reaches them)"
            ))
            .font(font::LABEL)
            .color(t.text2),
        );
    }
    children.push(list);
    section(t, "dev-history", "History", children)
}
