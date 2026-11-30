//! Three directions for the Develop step's before/after comparison and star mask display
//! (roadmap P4-4). Static sample: the stack shown in place of both renderings. Render with
//! `--scene compare-a|compare-b|compare-c` (and `-light`).

use crate::{State, chip, top_bar};
use photon_ui::{Theme, Tone, font, metric_row, section, status};
use rune::{El, SurfaceFit, col, el, row, text};

pub(crate) fn rail(t: &Theme) -> El {
    let steps = [
        ("Import", "134 lights · masters", Tone::Success),
        ("Analyze", "134 measured", Tone::Success),
        ("Calibrate", "Darks, flats, bias", Tone::Success),
        ("Align", "134 / 134 registered", Tone::Success),
        ("Stack", "Sigma clipping · done", Tone::Success),
        ("Develop", "Automatic settings", Tone::Accent),
    ];
    let mut c = col()
        .w(240.0)
        .h_full()
        .padding(14.0)
        .gap(4.0)
        .fill(t.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .child(text("PIPELINE").font(font::SECTION).color(t.text2))
        .child(el().h(6.0));
    for (i, (name, sub, tone)) in steps.iter().enumerate() {
        let active = i == 5;
        c = c.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(12.0)
                .radius(6.0)
                .fill(if active { t.raised } else { t.panel.alpha(0.0) })
                .child(
                    el().size(22.0, 22.0)
                        .radius(11.0)
                        .center()
                        .border(1.5, t.tone(*tone))
                        .child(
                            text(format!("{}", i + 1))
                                .font(font::LABEL)
                                .color(t.tone(*tone)),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(*name).font(font::BODY).color(t.text))
                        .child(text(*sub).font(font::LABEL).color(t.text2).truncate()),
                ),
        );
    }
    c
}

/// The Develop panel; `extra` is what a direction adds to it.
fn panel(t: &Theme, extra: Option<El>) -> El {
    let mut c = col()
        .w(380.0)
        .h_full()
        .padding(16.0)
        .gap(14.0)
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(text("Develop").font(font::TITLE).color(t.text));
    if let Some(e) = extra {
        c = c.child(e);
    }
    c.child(section(
        t,
        "dev-settings",
        "Settings",
        vec![
            metric_row(
                t,
                "Lift faint signal",
                "from 0.04 · used 0.04",
                Tone::Neutral,
            ),
            metric_row(t, "Noise reduction", "0.8 · colour adaptive", Tone::Neutral),
            metric_row(t, "Deconvolution", "20 iterations · Moffat", Tone::Neutral),
            metric_row(t, "Star reduction", "0.5", Tone::Neutral),
            metric_row(t, "Detail", "1.2", Tone::Neutral),
        ],
    ))
    .child(section(
        t,
        "dev-measured",
        "Measured",
        vec![
            metric_row(t, "PSF R / G / B", "5.22 / 3.93 / 4.45 px", Tone::Neutral),
            metric_row(t, "Stars in the mask", "4 812", Tone::Neutral),
            metric_row(t, "Colour noise at 16 px", "0.54 / 255", Tone::Neutral),
        ],
    ))
}

fn shell(t: &Theme, centre: El, extra: Option<El>) -> El {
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
                .child(rail(t))
                .child(el().grow(1.0).h_full().child(centre))
                .child(panel(t, extra)),
        )
}

pub(crate) fn picture(s: &State) -> El {
    el().w_full()
        .h_full()
        .padding(24.0)
        .child(el().w_full().h_full().pixels_fit(&s.image, SurfaceFit::Fit))
}

fn toolbar(t: &Theme, items: Vec<El>) -> El {
    let mut r = row()
        .absolute(14.0, 14.0)
        .gap(6.0)
        .padding(4.0)
        .radius(6.0)
        .fill(t.panel.alpha(0.92))
        .border(1.0, t.border)
        .items_center();
    for i in items {
        r = r.child(i);
    }
    r
}

fn info(t: &Theme, label: &str) -> El {
    row()
        .pin(None, None, Some(14.0), Some(14.0))
        .gap(14.0)
        .padding(6.0)
        .px(10.0)
        .radius(6.0)
        .fill(t.panel.alpha(0.92))
        .border(1.0, t.border)
        .child(text(label).font(font::DATA).color(t.text))
        .child(
            text("Preview 1:3 · native 3865×2561")
                .font(font::DATA)
                .color(t.text2),
        )
}

fn divider(t: &Theme) -> El {
    el().w(1.0).h(24.0).fill(t.border)
}

// ---------- A · view switch in the viewport toolbar ----------

pub fn toolbar_switch(t: &Theme, s: &State) -> El {
    let centre = el()
        .w_full()
        .h_full()
        .fill(t.viewport)
        .clip_rounded(0.0)
        .child(picture(s))
        .child(toolbar(
            t,
            vec![
                chip(t, "Fit", true),
                chip(t, "100 %", false),
                divider(t),
                chip(t, "Developed", true),
                chip(t, "Before", false),
                chip(t, "Star mask", false),
                text("B to toggle before / after")
                    .font(font::LABEL)
                    .color(t.text2)
                    .px(6.0),
            ],
        ))
        .child(info(t, "Developed · linear data untouched"));
    shell(t, centre, None)
}

// ---------- B · split comparison with a handle ----------

pub fn split(t: &Theme, s: &State) -> El {
    let handle = col()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .child(el().w(2.0).grow(1.0).fill(t.accent))
        .child(
            el().size(28.0, 28.0)
                .radius(14.0)
                .fill(t.raised)
                .border(1.5, t.accent)
                .center()
                .child(text("⇔").font(font::LABEL).color(t.text)),
        )
        .child(el().w(2.0).grow(1.0).fill(t.accent));
    let tag = |label: &str, left: bool| {
        let e = el()
            .padding(6.0)
            .px(10.0)
            .radius(4.0)
            .fill(t.panel.alpha(0.92))
            .border(1.0, t.border)
            .child(text(label).font(font::LABEL).color(t.text));
        if left {
            e.absolute(24.0, 56.0)
        } else {
            e.pin(Some(56.0), Some(24.0), None, None)
        }
    };
    let centre = el()
        .w_full()
        .h_full()
        .fill(t.viewport)
        .clip_rounded(0.0)
        .child(picture(s))
        .child(handle)
        .child(tag("Before", true))
        .child(tag("Developed", false))
        .child(toolbar(
            t,
            vec![
                chip(t, "Fit", true),
                chip(t, "100 %", false),
                divider(t),
                chip(t, "Compare", true),
                chip(t, "Star mask", false),
            ],
        ))
        .child(info(t, "Drag the handle · left: before, right: developed"));
    shell(t, centre, None)
}

// ---------- C · side by side, mask in the panel ----------

pub fn side_by_side(t: &Theme, s: &State) -> El {
    let half = |label: &str| {
        el().grow(1.0)
            .h_full()
            .fill(t.viewport)
            .clip_rounded(0.0)
            .child(picture(s))
            .child(
                el().absolute(14.0, 14.0)
                    .padding(6.0)
                    .px(10.0)
                    .radius(4.0)
                    .fill(t.panel.alpha(0.92))
                    .border(1.0, t.border)
                    .child(text(label).font(font::LABEL).color(t.text)),
            )
    };
    let centre = row()
        .w_full()
        .h_full()
        .gap(1.0)
        .fill(t.border)
        .child(half("Before"))
        .child(half("Developed · zoom and pan linked"));
    let extra = section(
        t,
        "dev-view",
        "View",
        vec![
            row()
                .gap(8.0)
                .items_center()
                .child(chip(t, "Side by side", true))
                .child(chip(t, "Developed only", false)),
            row()
                .gap(8.0)
                .items_center()
                .child(chip(t, "Show star mask", false))
                .child(status(t, Tone::Neutral, "4 812 stars")),
        ],
    );
    shell(t, centre, Some(extra))
}
