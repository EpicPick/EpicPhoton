//! Three directions for choosing the colour calibration in Develop (median star or Gaia
//! catalogue) and comparing both with the split handle. Real sample: M42 developed twice with
//! the automatic settings (`datasets/photometric/M42_median.png`, `M42_gaia.png`), shown on the
//! same crop. Render with `--scene colour-a|colour-b|colour-c` (and `-light`).
//! Checkbox and text field are drawn here; `photon-ui` has neither yet.

use crate::compare::rail;
use crate::{State, chip, top_bar};
use photon_ui::{ButtonKind, Theme, Tone, button, font, metric_row, section, status};
use rune::{El, Pixels, col, el, row, text};

/// Crop of the developed M42 shown in every direction (x, y, w, h): the nebula and the Running Man.
const CROP: [usize; 4] = [900, 800, 2550, 1700];

/// The PNG at `path` (any bit depth), cropped to [`CROP`], as RGBA 8-bit pixels.
pub(crate) fn load_png(path: &str) -> Option<Pixels> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    // A 16-bit RGBA development of 10 Mpx is ~80 MB, above the decoder's default limit.
    let mut dec = png::Decoder::new_with_limits(file, png::Limits { bytes: usize::MAX });
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    let [x0, y0, cw, ch_h] = CROP;
    if x0 + cw > w || y0 + ch_h > h || ch < 3 {
        return None;
    }
    let mut rgba = Vec::with_capacity(cw * ch_h * 4);
    for y in y0..y0 + ch_h {
        for x in x0..x0 + cw {
            let p = &buf[(y * w + x) * ch..][..ch];
            rgba.extend_from_slice(&[p[0], p[1], p[2], if ch == 4 { p[3] } else { 255 }]);
        }
    }
    let px = Pixels::new();
    px.set(cw as u32, ch_h as u32, rgba);
    Some(px)
}

/// Split view: `left` image left of the handle at `frac`, `right` beyond it, in an image box
/// of `w` px wide.
pub(crate) fn split_view(t: &Theme, s: &State, w: f32, frac: f32, left: &str, right: &str) -> El {
    let h = w * CROP[3] as f32 / CROP[2] as f32;
    let hx = w * frac;
    let tag = |label: &str| {
        el().padding(6.0)
            .px(10.0)
            .radius(4.0)
            .fill(t.panel.alpha(0.92))
            .border(1.0, t.border)
            .child(text(label).font(font::LABEL).color(t.text))
    };
    let mut pic = el()
        .size(w, h)
        .child(el().absolute(0.0, 0.0).size(w, h).pixels(&s.image_b))
        .child(
            el().absolute(0.0, 0.0)
                .size(hx, h)
                .clip_rounded(0.0)
                .child(el().size(w, h).pixels(&s.image)),
        )
        .child(el().absolute(hx - 1.0, 0.0).w(2.0).h(h).fill(t.accent))
        .child(
            el().absolute(hx - 14.0, h / 2.0 - 14.0)
                .size(28.0, 28.0)
                .radius(14.0)
                .fill(t.raised)
                .border(1.5, t.accent)
                .center()
                .child(text("⇔").font(font::LABEL).color(t.text)),
        );
    if !left.is_empty() {
        pic = pic
            .child(tag(left).absolute(12.0, 12.0))
            .child(tag(right).pin(None, Some(12.0), Some(12.0), None));
    }
    el().w_full().h_full().fill(t.viewport).center().child(pic)
}

pub(crate) fn checkbox(t: &Theme, label: &str, on: bool) -> El {
    row()
        .gap(10.0)
        .items_center()
        .child(
            el().size(18.0, 18.0)
                .radius(4.0)
                .fill(if on { t.accent } else { t.panel.alpha(0.0) })
                .border(1.5, if on { t.accent } else { t.text2 })
                .center()
                .child(
                    text(if on { "✓" } else { "" })
                        .font(font::LABEL)
                        .color(t.canvas),
                ),
        )
        .child(text(label).font(font::BODY).color(t.text))
}

pub(crate) fn field(t: &Theme, label: &str, value: &str, hint: &str) -> El {
    col()
        .gap(4.0)
        .w_full()
        .child(text(label).font(font::LABEL).color(t.text2))
        .child(
            row()
                .w_full()
                .h(30.0)
                .px(10.0)
                .radius(4.0)
                .fill(t.raised)
                .border(1.0, t.border)
                .items_center()
                .child(text(value).font(font::BODY).color(t.text).grow(1.0))
                .child(text(hint).font(font::LABEL).color(t.success)),
        )
}

pub(crate) fn note(t: &Theme, s: &str) -> El {
    text(s).font(font::LABEL).color(t.text2).w_full().wrap()
}

pub(crate) fn shell(t: &Theme, centre: El, panel: Vec<El>) -> El {
    let mut p = col()
        .w(380.0)
        .h_full()
        .padding(16.0)
        .gap(14.0)
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(text("Develop").font(font::TITLE).color(t.text));
    for e in panel {
        p = p.child(e);
    }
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
                .child(p),
        )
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

fn caption(t: &Theme, s: &str) -> El {
    row()
        .pin(None, None, Some(14.0), Some(14.0))
        .padding(6.0)
        .px(10.0)
        .radius(6.0)
        .fill(t.panel.alpha(0.92))
        .border(1.0, t.border)
        .child(text(s).font(font::DATA).color(t.text2))
}

fn other_settings(t: &Theme) -> El {
    section(
        t,
        "dev-other",
        "Detail and noise",
        vec![
            metric_row(t, "Noise reduction", "80 %", Tone::Neutral),
            metric_row(t, "Deconvolution", "20 iterations", Tone::Neutral),
            metric_row(t, "Star reduction", "50 %", Tone::Neutral),
        ],
    )
}

// ---------- A · a checkbox in the panel, the handle compares the two colourings ----------

pub fn checkbox_split(t: &Theme, s: &State) -> El {
    let centre = el()
        .w_full()
        .h_full()
        .child(split_view(
            t,
            s,
            820.0,
            0.5,
            "Median star white",
            "Gaia star colours",
        ))
        .child(toolbar(
            t,
            vec![
                chip(t, "Fit", true),
                chip(t, "1:1", false),
                el().w(1.0).h(24.0).fill(t.border),
                text("Compare").font(font::LABEL).color(t.text2).px(4.0),
                chip(t, "Before", false),
                chip(t, "Colour calibration", true),
            ],
        ))
        .child(caption(
            t,
            "Drag the handle · C switches the colour calibration",
        ));
    shell(
        t,
        centre,
        vec![
            section(
                t,
                "dev-colour",
                "Colour",
                vec![
                    checkbox(t, "Gaia star colours (catalogue)", true),
                    field(t, "Object", "M42", "RA 83.82° · Dec −5.39°"),
                    status(t, Tone::Success, "Solved: 2.73″/px · 394 stars matched"),
                    metric_row(t, "Colour from", "237 Gaia stars", Tone::Neutral),
                    metric_row(t, "Red / blue", "×0.45 / ×0.84", Tone::Neutral),
                    note(
                        t,
                        "Unchecked: the median star is made white. Only the object name and \
                         the field's position are sent online; Gaia DR3, ESA/Gaia/DPAC.",
                    ),
                ],
            ),
            other_settings(t),
        ],
    )
}

// ---------- B · two cards to choose from, compare on demand ----------

fn card(t: &Theme, title: &str, lines: &[&str], chosen: bool) -> El {
    let mut c = col()
        .grow(1.0)
        .gap(4.0)
        .padding(10.0)
        .radius(6.0)
        .fill(if chosen { t.raised } else { t.panel })
        .border(
            if chosen { 1.5 } else { 1.0 },
            if chosen { t.accent } else { t.border },
        )
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(
                    text(if chosen { "●" } else { "○" })
                        .font(font::LABEL)
                        .color(t.accent),
                )
                .child(text(title).font(font::BODY).color(t.text)),
        );
    for l in lines {
        c = c.child(text(*l).font(font::LABEL).color(t.text2));
    }
    c
}

pub fn cards(t: &Theme, s: &State) -> El {
    let centre = el()
        .w_full()
        .h_full()
        .child(split_view(t, s, 820.0, 0.42, "Median star", "Gaia"))
        .child(toolbar(
            t,
            vec![
                chip(t, "Fit", true),
                chip(t, "1:1", false),
                el().w(1.0).h(24.0).fill(t.border),
                chip(t, "Compare", true),
            ],
        ))
        .child(caption(
            t,
            "Comparing the two colour calibrations · Esc ends",
        ));
    shell(
        t,
        centre,
        vec![
            section(
                t,
                "dev-colour",
                "Colour calibration",
                vec![
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(card(
                            t,
                            "Median star",
                            &["1 462 stars", "×1.21 R · ×1.17 B", "offline"],
                            false,
                        ))
                        .child(card(
                            t,
                            "Gaia catalogue",
                            &["237 stars · M42", "×0.45 R · ×0.84 B", "2.73″/px"],
                            true,
                        )),
                    field(t, "Object (for Gaia)", "M42", "found"),
                    button::<State>(
                        t,
                        "dev-compare-colour",
                        "Compare both in the view",
                        ButtonKind::Secondary,
                        true,
                        |_| {},
                    ),
                ],
            ),
            other_settings(t),
        ],
    )
}

// ---------- C · the choice lives on the image: each side of the handle is a candidate ----------

pub fn on_image(t: &Theme, s: &State) -> El {
    let side = |label: &str, detail: &str, used: bool| {
        col()
            .gap(4.0)
            .padding(8.0)
            .px(12.0)
            .radius(6.0)
            .fill(t.panel.alpha(0.94))
            .border(
                if used { 1.5 } else { 1.0 },
                if used { t.accent } else { t.border },
            )
            .child(text(label).font(font::BODY).color(t.text))
            .child(text(detail).font(font::LABEL).color(t.text2))
            .child(if used {
                status(t, Tone::Accent, "In use")
            } else {
                chip(t, "Use this one", false).border(1.0, t.border)
            })
    };
    let centre = el()
        .w_full()
        .h_full()
        .child(split_view(t, s, 820.0, 0.55, "", ""))
        .child(
            row()
                .pin(Some(0.0), None, Some(0.0), Some(14.0))
                .px(14.0)
                .gap(12.0)
                .child(side("Median star white", "1 462 stars · offline", false))
                .child(el().grow(1.0))
                .child(side(
                    "Gaia star colours",
                    "237 stars · M42 · 2.73″/px",
                    true,
                )),
        )
        .child(toolbar(
            t,
            vec![
                chip(t, "Fit", true),
                chip(t, "1:1", false),
                el().w(1.0).h(24.0).fill(t.border),
                chip(t, "Before | After", false),
                chip(t, "Colour A | B", true),
            ],
        ));
    shell(
        t,
        centre,
        vec![
            section(
                t,
                "dev-colour",
                "Colour",
                vec![
                    checkbox(t, "Offer Gaia star colours", true),
                    field(t, "Object", "M42", "RA 83.82° · Dec −5.39°"),
                    note(
                        t,
                        "Both calibrations are rendered; pick the one to keep on the image.",
                    ),
                ],
            ),
            other_settings(t),
        ],
    )
}
