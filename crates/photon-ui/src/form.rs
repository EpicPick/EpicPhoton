//! Form controls: a checkbox and a single-line text field.

use crate::theme::{Theme, font};
use photon_design_system::{layout, radius, space};
use rune::{El, TextEdit, col, el, row, text, text_input};

/// Checkbox with its label; the whole row toggles it. Checked state is shown by the box's
/// fill **and** a check mark, and announced as `checked`.
pub fn checkbox<S: 'static>(
    t: &Theme,
    key: &str,
    label: &str,
    on: bool,
    enabled: bool,
    on_toggle: impl Fn(&mut S, bool) + 'static,
) -> El {
    let mark = el()
        .size(18.0, 18.0)
        .radius(radius::SM)
        .fill(if on { t.accent } else { t.panel.alpha(0.0) })
        .border(1.5, if on { t.accent } else { t.text2 })
        .center()
        .child(
            text(if on { "✓" } else { "" })
                .font(font::LABEL)
                .color(t.on_accent),
        );
    let mut r = row()
        .key(key)
        .role("checkbox")
        .label(label)
        .checked(on)
        .focusable(enabled)
        .min_h(layout::CONTROL_HEIGHT)
        .gap(space::SM)
        .px(2.0)
        .radius(radius::SM)
        .items_center()
        .child(mark)
        .child(text(label).font(font::BODY).color(t.text).wrap().grow(1.0));
    if enabled {
        r = r
            .hover_fill(t.hover)
            .on_press(move |s: &mut S| on_toggle(s, !on));
    } else {
        r = r.disabled(true).opacity(0.45);
    }
    r
}

/// Single-line text field with a label above it and an optional status on its right (what
/// the value resolved to). Return calls `on_submit`.
#[allow(clippy::too_many_arguments)]
pub fn text_field<S: 'static>(
    t: &Theme,
    key: &str,
    label: &str,
    edit: &TextEdit,
    placeholder: &str,
    status: Option<&str>,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
    on_submit: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    let input = text_input(edit, font::BODY)
        .key(key)
        .label(label)
        .single_line()
        .grow(1.0)
        .color(t.text)
        .caret(t.accent, t.accent.alpha(0.3))
        .placeholder(placeholder, t.text2)
        .on_edit(on_edit)
        .on_submit(on_submit);
    let mut boxed = row()
        .w_full()
        .h(layout::CONTROL_HEIGHT)
        .px(space::SM)
        .gap(space::SM)
        .radius(radius::MD)
        .fill(t.canvas)
        .border(1.0, t.border)
        .items_center()
        .child(input);
    if let Some(s) = status {
        boxed = boxed.child(text(s).font(font::LABEL).color(t.text2).nowrap());
    }
    col()
        .w_full()
        .gap(4.0)
        .child(text(label).font(font::LABEL).color(t.text2))
        .child(boxed)
}
