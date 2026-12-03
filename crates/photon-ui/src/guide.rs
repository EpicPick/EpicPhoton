//! Guidance for beginners (ADR-004, amendment 2026-12-02): a Simple / Expert switch, the
//! header of a setting with its recommended choice, its one-line explanation, a card saying
//! what will be done, and a "does it fit" line. The recommendation is always written, never a
//! colour alone.

use crate::components::{segmented, status};
use crate::theme::{Theme, Tone, font};
use photon_design_system::{radius, space};
use rune::{El, col, row, text};

/// Simple (what will be done, the essentials) or Expert (every setting, explained).
pub fn mode_switch<S: 'static>(t: &Theme, key: &str, expert: bool, set: fn(&mut S, bool)) -> El {
    segmented::<S, bool>(t, key, &[(false, "Simple"), (true, "Expert")], expert, set)
}

/// The name of a setting, with "✓ Recommended: …" on its right when there is a recommendation.
pub fn setting_header(t: &Theme, label: &str, recommended: Option<&str>) -> El {
    let mut r = row()
        .w_full()
        .items_center()
        .gap(space::SM)
        .pt(space::XS)
        .child(
            text(label)
                .font(font::BODY_STRONG)
                .color(t.text)
                .grow(1.0)
                .truncate(),
        );
    if let Some(rec) = recommended {
        r = r.child(
            row()
                .gap(4.0)
                .items_center()
                .child(text("✓").font(font::LABEL).color(t.success))
                .child(
                    text(format!("Recommended: {rec}"))
                        .font(font::LABEL)
                        .color(t.text2)
                        .nowrap(),
                ),
        );
    }
    r
}

/// The plain-words explanation under a setting.
pub fn help_text(t: &Theme, s: impl Into<String>) -> El {
    text(s.into())
        .font(font::LABEL)
        .color(t.text2)
        .w_full()
        .wrap()
}

/// A raised card: a status badge, a title and a bulleted list (what will be done).
pub fn summary_card(t: &Theme, key: &str, badge: &str, title: &str, items: &[String]) -> El {
    let mut c = col()
        .key(key)
        .w_full()
        .gap(space::SM)
        .padding(space::MD)
        .radius(radius::LG)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(status(t, Tone::Success, badge))
        .child(text(title).font(font::BODY_STRONG).color(t.text));
    for i in items {
        c = c.child(
            row()
                .w_full()
                .gap(space::SM)
                .child(text("•").font(font::BODY).color(t.accent))
                .child(
                    text(i.clone())
                        .font(font::BODY)
                        .color(t.text)
                        .wrap()
                        .grow(1.0),
                ),
        );
    }
    c
}

/// A resource line: label, figure, and whether it fits (`None`: unknown, said as such).
pub fn fit_row(t: &Theme, label: &str, value: impl Into<String>, fits: Option<bool>) -> El {
    let (tone, verdict) = match fits {
        Some(true) => (Tone::Success, "fits"),
        Some(false) => (Tone::Danger, "does not fit"),
        None => (Tone::Neutral, "unknown"),
    };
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
        .child(text(value.into()).font(font::DATA).color(t.text).nowrap())
        .child(status(t, tone, verdict))
}
