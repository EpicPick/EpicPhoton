use crate::theme::{Theme, Tone, font};
use photon_design_system::{layout, radius, space};
use rune::{El, LineCap, Shape, canvas_with, col, el, row, text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// Button with primary / secondary / ghost / danger variants and hover, press, focus and
/// disabled states. A disabled button keeps its label legible and announces it.
pub fn button<S: 'static>(
    t: &Theme,
    key: &str,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let (fill, fg, border) = match kind {
        ButtonKind::Primary => (t.accent, t.on_accent, t.accent),
        ButtonKind::Secondary => (t.raised, t.text, t.border),
        ButtonKind::Ghost => (t.panel.alpha(0.0), t.text, t.panel.alpha(0.0)),
        ButtonKind::Danger => (t.danger.alpha(0.14), t.danger, t.danger.alpha(0.45)),
    };
    let mut b = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .h(layout::CONTROL_HEIGHT)
        .px(space::MD)
        .center()
        .radius(radius::MD)
        .fill(fill)
        .border(1.0, border)
        .child(text(label).font(font::BODY_STRONG).color(fg).nowrap());
    if enabled {
        b = b.hover_fill(t.hover).press_fill(t.press).on_press(on_press);
    } else {
        b = b.disabled(true).opacity(0.45);
    }
    b
}

/// Segmented control: one choice among a few. The selected segment is marked with fill,
/// weight and the accessible `checked` state, not colour alone.
pub fn segmented<S: 'static, T: Copy + PartialEq + 'static>(
    t: &Theme,
    key: &str,
    options: &[(T, &str)],
    selected: T,
    on_select: fn(&mut S, T),
) -> El {
    let mut r = row()
        .key(key)
        .role("radiogroup")
        .h(layout::CONTROL_HEIGHT)
        .padding(2.0)
        .gap(2.0)
        .radius(radius::MD)
        .fill(t.canvas)
        .border(1.0, t.border);
    for (i, (value, label)) in options.iter().enumerate() {
        let on = *value == selected;
        let v = *value;
        let seg = el()
            .key(format!("{key}-{i}"))
            .role("radio")
            .label(*label)
            .checked(on)
            .focusable(true)
            .grow(1.0)
            .h_full()
            .px(space::SM)
            .center()
            .radius(radius::SM)
            .fill(if on { t.raised } else { t.canvas.alpha(0.0) })
            .hover_fill(t.hover)
            .on_press(move |s: &mut S| on_select(s, v))
            .child(
                text(*label)
                    .font(if on { font::BODY_STRONG } else { font::BODY })
                    .color(if on { t.text } else { t.text2 })
                    .nowrap(),
            );
        r = r.child(seg);
    }
    r
}

/// Numeric stepper with unit, bounds and a fixed step. Values are shown with tabular figures.
#[allow(clippy::too_many_arguments)]
pub fn stepper<S: 'static>(
    t: &Theme,
    key: &str,
    label: &str,
    value: f64,
    display: String,
    min: f64,
    max: f64,
    step: f64,
    set: fn(&mut S, f64),
) -> El {
    let btn = |k: &str, glyph: &str, target: f64, enabled: bool| {
        let mut b = el()
            .key(k)
            .role("button")
            .label(format!("{label} {glyph}"))
            .focusable(enabled)
            .size(26.0, 24.0)
            .center()
            .radius(radius::SM);
        if enabled {
            b = b
                .hover_fill(t.hover)
                .press_fill(t.press)
                .on_press(move |s: &mut S| set(s, target));
        } else {
            b = b.disabled(true).opacity(0.35);
        }
        b.child(text(glyph).font(font::BODY_STRONG).color(t.text))
    };
    let dec = ((value - step) * 1e6).round() / 1e6;
    let inc = ((value + step) * 1e6).round() / 1e6;
    row()
        .key(key)
        .w_full()
        .items_center()
        .gap(space::SM)
        .child(
            text(label)
                .font(font::BODY)
                .color(t.text2)
                .grow(1.0)
                .truncate(),
        )
        .child(
            row()
                .role("spinbutton")
                .label(label)
                .a11y_value(display.clone())
                .h(layout::CONTROL_HEIGHT)
                .items_center()
                .padding(2.0)
                .radius(radius::MD)
                .fill(t.canvas)
                .border(1.0, t.border)
                .child(btn(
                    &format!("{key}-dec"),
                    "−",
                    dec.max(min),
                    value - step >= min - 1e-9,
                ))
                .child(
                    text(display)
                        .font(font::DATA)
                        .color(t.text)
                        .w(48.0)
                        .center(),
                )
                .child(btn(
                    &format!("{key}-inc"),
                    "+",
                    inc.min(max),
                    value + step <= max + 1e-9,
                )),
        )
}

/// A titled inspector section: uppercase section label, 1 dp separator, content.
pub fn section(t: &Theme, key: &str, title: &str, children: Vec<El>) -> El {
    let mut c = col()
        .key(key)
        .w_full()
        .gap(space::SM)
        .padding(space::LG)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    c = c.child(
        text(title.to_uppercase())
            .font(font::SECTION)
            .color(t.text2)
            .role("heading"),
    );
    for ch in children {
        c = c.child(ch);
    }
    c
}

/// Label on the left, value (monospace, tabular) on the right, optional tone.
pub fn metric_row(t: &Theme, label: &str, value: impl Into<String>, tone: Tone) -> El {
    let v: String = value.into();
    row()
        .w_full()
        .items_center()
        .gap(space::SM)
        .child(
            text(label)
                .font(font::BODY)
                .color(t.text2)
                .grow(1.0)
                .truncate(),
        )
        .child(
            text(v)
                .font(font::DATA)
                .color(if tone == Tone::Neutral {
                    t.text
                } else {
                    t.tone(tone)
                })
                .nowrap(),
        )
}

/// A small status indicator: dot + text (status is never colour-only).
pub fn status(t: &Theme, tone: Tone, label: impl Into<String>) -> El {
    row()
        .items_center()
        .gap(6.0)
        .child(el().size(7.0, 7.0).radius(3.5).fill(t.tone(tone)))
        .child(text(label.into()).font(font::LABEL).color(t.text2).nowrap())
}

/// Horizontal resource gauge: total capacity, used by everything, and the job's share drawn
/// on top. Values in bytes; `None` used = unknown ("—"), shown empty with text.
pub fn gauge(
    t: &Theme,
    key: &str,
    used: Option<u64>,
    job: Option<u64>,
    budget: Option<u64>,
    total: Option<u64>,
) -> El {
    let frac = |v: Option<u64>| match (v, total) {
        (Some(v), Some(tot)) if tot > 0 => (v as f32 / tot as f32).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let (u, j, b) = (frac(used), frac(job), frac(budget));
    let mut track = el()
        .key(key)
        .w_full()
        .h(6.0)
        .radius(3.0)
        .fill(t.raised)
        .clip_rounded(3.0);
    track = track.child(
        el().absolute(0.0, 0.0)
            .h(6.0)
            .w_frac(u)
            .fill(t.text2.alpha(0.55)),
    );
    if j > 0.0 {
        track = track.child(el().absolute(0.0, 0.0).h(6.0).w_frac(j).fill(t.accent));
    }
    if budget.is_some() && b > 0.0 {
        // Budget marker: a 2 dp tick at the budget position.
        track = track.child(
            el().absolute(0.0, 0.0)
                .w_frac(b)
                .h(6.0)
                .border_sides([0.0, 2.0, 0.0, 0.0], t.warning),
        );
    }
    track.role("meter").label("resource usage")
}

/// Determinate progress bar with accessible value.
pub fn progress(t: &Theme, key: &str, frac: f32, tone: Tone) -> El {
    let f = if frac.is_finite() {
        frac.clamp(0.0, 1.0)
    } else {
        0.0
    };
    el().key(key)
        .role("progressbar")
        .label("progress")
        .a11y_value(format!("{:.0} %", f * 100.0))
        .w_full()
        .h(4.0)
        .radius(2.0)
        .fill(t.raised)
        .clip_rounded(2.0)
        .child(el().absolute(0.0, 0.0).h(4.0).w_frac(f).fill(t.tone(tone)))
}

/// Message banner for warnings and errors, with the resolution the user can act on.
pub fn banner(t: &Theme, key: &str, tone: Tone, title: &str, detail: &str) -> El {
    let c = t.tone(tone);
    col()
        .key(key)
        .role("alert")
        .w_full()
        .gap(4.0)
        .padding(space::MD)
        .radius(radius::MD)
        .fill(c.alpha(0.10))
        .border_sides([0.0, 0.0, 0.0, 2.0], c)
        .child(
            text(title)
                .font(font::BODY_STRONG)
                .color(t.text)
                .w_full()
                .wrap(),
        )
        .child(text(detail).font(font::BODY).color(t.text2).w_full().wrap())
}

/// Empty state: what this area shows and the one action that fills it.
pub fn empty_state(t: &Theme, key: &str, title: &str, body: &str, action: Option<El>) -> El {
    let mut c = col()
        .key(key)
        .w_full()
        .h_full()
        .center()
        .gap(space::SM)
        .padding(space::XL)
        .child(text(title).font(font::TITLE).color(t.text).center())
        .child(
            text(body)
                .font(font::BODY)
                .color(t.text2)
                .center()
                .max_w(360.0),
        );
    if let Some(a) = action {
        c = c.child(el().h(space::SM)).child(a);
    }
    c
}

/// Sparkline of recent samples in `[0, max]`, drawn as a vector stroke (no raster).
pub fn sparkline(t: &Theme, key: &str, values: &[f32], max: f32, tone: Tone) -> El {
    let vals: Vec<f32> = values.to_vec();
    let color = t.tone(tone);
    let base = t.border;
    canvas_with(move |[w, h], _| {
        let mut s = Shape::new().line([0.0, h - 0.5], [w, h - 0.5], 1.0, LineCap::Butt, base);
        if vals.len() >= 2 && max > 0.0 {
            let step = w / (vals.len() - 1) as f32;
            let pts: Vec<[f32; 2]> = vals
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    [
                        i as f32 * step,
                        h - 1.0 - (v / max).clamp(0.0, 1.0) * (h - 2.0),
                    ]
                })
                .collect();
            s = s.stroke(pts, 1.5, color);
        }
        s
    })
    .key(key)
    .w_full()
    .h(36.0)
    .role("img")
    .label("recent history")
}

/// The EpicPhoton mark: an abstract photon crossing an aperture (ring + converging ray).
pub fn logo_mark(t: &Theme, size: f32) -> El {
    let (accent, spectral) = (t.accent, t.spectral);
    canvas_with(move |[w, h], _| {
        let (cx, cy, r) = (w * 0.5, h * 0.5, w.min(h) * 0.36);
        let ring: Vec<[f32; 2]> = (0..=48)
            .map(|i| {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                [cx + r * a.cos(), cy + r * a.sin()]
            })
            .collect();
        Shape::new()
            .stroke(ring, 1.6, accent)
            .line(
                [w * 0.06, h * 0.82],
                [cx, cy],
                1.6,
                LineCap::Round,
                spectral,
            )
            .line([cx, cy], [w * 0.94, h * 0.18], 1.6, LineCap::Round, accent)
            .fill(
                (0..=16)
                    .map(|i| {
                        let a = i as f32 / 16.0 * std::f32::consts::TAU;
                        [cx + 2.2 * a.cos(), cy + 2.2 * a.sin()]
                    })
                    .collect::<Vec<_>>(),
                accent,
            )
    })
    .size(size, size)
    .role("img")
    .label("EpicPhoton")
}

/// Navigation tab in the top bar.
pub fn nav_tab<S: 'static>(
    t: &Theme,
    key: &str,
    label: &str,
    active: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    el().key(key)
        .role("tab")
        .label(label)
        .checked(active)
        .focusable(true)
        .h(28.0)
        .px(space::MD)
        .center()
        .radius(radius::MD)
        .fill(if active { t.raised } else { t.panel.alpha(0.0) })
        .hover_fill(t.hover)
        .on_press(on_press)
        .child(
            text(label)
                .font(if active {
                    font::BODY_STRONG
                } else {
                    font::BODY
                })
                .color(if active { t.text } else { t.text2 }),
        )
}
