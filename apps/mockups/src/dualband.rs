//! Three directions for dual-band (Hα + OIII) sessions in Develop (ADR-013). Real renderings
//! of IC 1805 (420 × 10 s, Seestar S30 Pro, filter "LP"), developed with the automatic settings:
//! as stacked (RGB), HOO with the measured leak, Hα alone and OIII alone; the folder is given by
//! `EPICPHOTON_MOCKUP_DUAL` (files `rgb.png`, `hoo.png`, `ha.png`, `oiii.png`, each 1817 × 3633).
//! Render with `--scene dual-a|dual-b|dual-c` (and `-light`).

use crate::colour::note;
use crate::{State, chip};
use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, font, help_text, metric_row, section, segmented,
    setting_header, status, stepper, summary_card,
};
use rune::{El, Pixels, col, el, row, text};

/// The heart of IC 1805 in the developed frames (x, y, w, h): landscape, for the viewport.
const CROP: [usize; 4] = [0, 1050, 1817, 1100];

/// Renderings in [`State::dual`]: as stacked, HOO, Hα, OIII.
pub(crate) const RGB: usize = 0;
pub(crate) const HOO: usize = 1;
pub(crate) const HA: usize = 2;
pub(crate) const OIII: usize = 3;

/// The PNG at `path` (any bit depth, grey or colour) cropped to [`CROP`], as RGBA 8-bit.
fn load(path: &std::path::Path) -> Option<Pixels> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut dec = png::Decoder::new_with_limits(file, png::Limits { bytes: usize::MAX });
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    let [x0, y0, cw, chh] = CROP;
    if x0 + cw > w || y0 + chh > h {
        return None;
    }
    let mut rgba = Vec::with_capacity(cw * chh * 4);
    for y in y0..y0 + chh {
        for x in x0..x0 + cw {
            let p = &buf[(y * w + x) * ch..][..ch];
            let (r, g, b) = if ch >= 3 {
                (p[0], p[1], p[2])
            } else {
                (p[0], p[0], p[0])
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let px = Pixels::new();
    px.set(cw as u32, chh as u32, rgba);
    Some(px)
}

/// The four renderings from `EPICPHOTON_MOCKUP_DUAL`; empty pictures when it is not set.
pub(crate) fn load_all() -> Vec<Pixels> {
    let dir = std::env::var_os("EPICPHOTON_MOCKUP_DUAL").map(std::path::PathBuf::from);
    ["rgb.png", "hoo.png", "ha.png", "oiii.png"]
        .iter()
        .map(|f| {
            dir.as_ref()
                .and_then(|d| load(&d.join(f)))
                .unwrap_or_default()
        })
        .collect()
}

fn ratio() -> f32 {
    CROP[3] as f32 / CROP[2] as f32
}

fn tag(t: &Theme, label: &str) -> El {
    el().padding(6.0)
        .px(10.0)
        .radius(4.0)
        .fill(t.panel.alpha(0.92))
        .border(1.0, t.border)
        .child(text(label).font(font::LABEL).color(t.text))
}

/// The pipeline rail of this session.
fn rail(t: &Theme) -> El {
    let steps = [
        ("Import", "420 lights · Seestar S30 Pro", Tone::Success),
        ("Analyze", "420 measured", Tone::Success),
        ("Calibrate", "No calibration frames", Tone::Warning),
        ("Align", "420 / 420 registered", Tone::Success),
        ("Stack", "Sigma clipping · done", Tone::Success),
        ("Develop", "Dual-band · HOO", Tone::Accent),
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

/// The Develop screen with this session's rail (the other mockups show another session's).
fn layout(t: &Theme, centre: El, panel: Vec<El>) -> El {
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
        .child(crate::top_bar_titled(
            t,
            &[
                ("Project", true),
                ("Performance", false),
                ("Settings", false),
            ],
            "IC 1805 · Session 2026-09-26",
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

/// Split view: `left` rendering left of the handle at `frac`, `right` beyond it.
fn split(t: &Theme, s: &State, w: f32, frac: f32, left: (usize, &str), right: (usize, &str)) -> El {
    let h = w * ratio();
    let hx = w * frac;
    let pic = el()
        .size(w, h)
        .child(el().absolute(0.0, 0.0).size(w, h).pixels(&s.dual[right.0]))
        .child(
            el().absolute(0.0, 0.0)
                .size(hx, h)
                .clip_rounded(0.0)
                .child(el().size(w, h).pixels(&s.dual[left.0])),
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
        )
        .child(tag(t, left.1).absolute(12.0, 12.0))
        .child(tag(t, right.1).pin(None, Some(12.0), Some(12.0), None));
    el().w_full().h_full().fill(t.viewport).center().child(pic)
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

#[derive(Clone, Copy, PartialEq)]
enum Pal {
    Hoo,
    Ha,
    Oiii,
    Off,
}

fn palette(t: &Theme, selected: Pal) -> El {
    segmented::<State, Pal>(
        t,
        "dual-palette",
        &[
            (Pal::Hoo, "HOO"),
            (Pal::Ha, "Hα"),
            (Pal::Oiii, "OIII"),
            (Pal::Off, "As stacked"),
        ],
        selected,
        |_, _| {},
    )
}

fn oiii_strength(t: &Theme) -> El {
    stepper::<State>(
        t,
        "dual-oiii",
        "OIII strength",
        1.0,
        "× 1.0".into(),
        0.5,
        3.0,
        0.1,
        |_, _| {},
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Leak {
    Measured,
    Manual,
}

fn leak_controls(t: &Theme) -> Vec<El> {
    vec![
        setting_header(t, "Hα leak into OIII", Some("Measured")),
        segmented::<State, Leak>(
            t,
            "dual-leak",
            &[(Leak::Measured, "Measured"), (Leak::Manual, "By hand")],
            Leak::Measured,
            |_, _| {},
        ),
        metric_row(t, "Measured on the nebula", "0.156", Tone::Neutral),
        metric_row(t, "Bright Hα blocks used", "274", Tone::Neutral),
        help_text(
            t,
            "The green and blue pixels also see a little Hα. This share is removed from OIII, \
             measured where the nebula shines in Hα only.",
        ),
    ]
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

// ---------- A · a "Dual-band filter" section in the panel; the handle compares ----------

pub fn section_split(t: &Theme, s: &State) -> El {
    let centre = el()
        .w_full()
        .h_full()
        .child(split(t, s, 860.0, 0.5, (RGB, "As stacked"), (HOO, "HOO")))
        .child(toolbar(
            t,
            vec![
                chip(t, "Fit", true),
                chip(t, "1:1", false),
                el().w(1.0).h(24.0).fill(t.border),
                text("Compare").font(font::LABEL).color(t.text2).px(4.0),
                chip(t, "Before", false),
                chip(t, "As stacked", true),
            ],
        ));
    let mut dual = vec![
        status(
            t,
            Tone::Success,
            "Detected: Seestar S30 Pro, filter LP (Hα + OIII)",
        ),
        setting_header(t, "Show as", Some("HOO")),
        palette(t, Pal::Hoo),
        help_text(
            t,
            "HOO: Hα in red, OIII in teal. Hα or OIII alone gives a grey image of that gas.",
        ),
        oiii_strength(t),
        help_text(
            t,
            "Recommended × 1.0: it balances the two gases on the stars. Higher shows more teal, and turns the \
             stars cyan.",
        ),
    ];
    dual.extend(leak_controls(t));
    layout(
        t,
        centre,
        vec![
            section(t, "dev-dual", "Dual-band filter", dual),
            other_settings(t),
        ],
    )
}

// ---------- B · the bands as a strip under the image: pick one, export them all ----------

fn thumb(t: &Theme, s: &State, i: usize, label: &str, chosen: bool) -> El {
    let w = 150.0;
    col()
        .gap(6.0)
        .padding(6.0)
        .radius(6.0)
        .fill(if chosen { t.raised } else { t.panel })
        .border(
            if chosen { 2.0 } else { 1.0 },
            if chosen { t.accent } else { t.border },
        )
        .child(el().size(w, w * ratio()).radius(3.0).pixels(&s.dual[i]))
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(
                    text(if chosen { "●" } else { "○" })
                        .font(font::LABEL)
                        .color(t.accent),
                )
                .child(text(label).font(font::LABEL).color(t.text)),
        )
}

pub fn band_strip(t: &Theme, s: &State) -> El {
    let w = 820.0;
    let picture = el().size(w, w * ratio()).pixels(&s.dual[HOO]);
    let strip = row()
        .gap(10.0)
        .padding(10.0)
        .radius(8.0)
        .fill(t.panel.alpha(0.94))
        .border(1.0, t.border)
        .child(thumb(t, s, HOO, "HOO", true))
        .child(thumb(t, s, HA, "Hα", false))
        .child(thumb(t, s, OIII, "OIII", false))
        .child(thumb(t, s, RGB, "As stacked", false));
    let centre = el()
        .w_full()
        .h_full()
        .fill(t.viewport)
        .child(
            col()
                .w_full()
                .h_full()
                .gap(16.0)
                .center()
                .child(picture)
                .child(strip),
        )
        .child(toolbar(
            t,
            vec![chip(t, "Fit", true), chip(t, "1:1", false)],
        ));
    layout(
        t,
        centre,
        vec![
            summary_card(
                t,
                "dual-card",
                "Dual-band filter detected",
                "Seestar S30 Pro · filter LP",
                &[
                    "Hα and OIII separated: pick the picture under the image.".into(),
                    "Hα leak measured on the nebula (0.156) and removed from OIII.".into(),
                    "The two gases balanced on the stars.".into(),
                ],
            ),
            section(
                t,
                "dev-dual",
                "Hα and OIII",
                vec![
                    oiii_strength(t),
                    help_text(
                        t,
                        "Recommended × 1.0 (balanced on the stars). Higher shows more teal nebula, and turns the stars cyan.",
                    ),
                    setting_header(t, "Export", None),
                    note(
                        t,
                        "The chosen picture, plus Hα and OIII as 16-bit grey images for other \
                         software.",
                    ),
                    button::<State>(
                        t,
                        "dual-export",
                        "Export HOO, Hα and OIII",
                        ButtonKind::Primary,
                        true,
                        |_| {},
                    ),
                ],
            ),
            other_settings(t),
        ],
    )
}

// ---------- C · asked once, on the image, when Develop opens a dual-band stack ----------

fn choice(t: &Theme, s: &State, i: usize, title: &str, detail: &str, rec: bool) -> El {
    let w = 200.0;
    col()
        .w(w + 20.0)
        .gap(6.0)
        .padding(10.0)
        .radius(8.0)
        .fill(if rec { t.raised } else { t.panel })
        .border(
            if rec { 2.0 } else { 1.0 },
            if rec { t.accent } else { t.border },
        )
        .child(el().size(w, w * ratio()).radius(4.0).pixels(&s.dual[i]))
        .child(text(title).font(font::BODY_STRONG).color(t.text))
        .child(
            text(detail)
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        )
        .child(if rec {
            status(t, Tone::Success, "Recommended")
        } else {
            el().h(14.0)
        })
}

pub fn ask_once(t: &Theme, s: &State) -> El {
    let w = 860.0;
    let dialog = col()
        .gap(14.0)
        .padding(18.0)
        .radius(10.0)
        .fill(t.panel.alpha(0.97))
        .border(1.0, t.border)
        .child(
            text("This session was taken through a dual-band filter")
                .font(font::TITLE)
                .color(t.text),
        )
        .child(
            text(
                "Seestar S30 Pro, filter LP: it lets through the light of hydrogen (Hα, red) and \
                 oxygen (OIII, teal) only. How should Develop show it?",
            )
            .font(font::BODY)
            .color(t.text2)
            .w(700.0)
            .wrap(),
        )
        .child(
            row()
                .gap(12.0)
                .child(choice(
                    t,
                    s,
                    HOO,
                    "HOO",
                    "Hydrogen red, oxygen teal, each gas where it is.",
                    true,
                ))
                .child(choice(
                    t,
                    s,
                    HA,
                    "Hα and OIII apart",
                    "Two grey images, one per gas, for further work.",
                    false,
                ))
                .child(choice(
                    t,
                    s,
                    RGB,
                    "As stacked",
                    "The camera's colours, as for a broadband filter.",
                    false,
                )),
        )
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(button::<State>(
                    t,
                    "dual-use",
                    "Use HOO",
                    ButtonKind::Primary,
                    true,
                    |_| {},
                ))
                .child(
                    text("You can change it later in the panel.")
                        .font(font::LABEL)
                        .color(t.text2),
                ),
        );
    let centre = el()
        .w_full()
        .h_full()
        .fill(t.viewport)
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(el().size(w, w * ratio()).pixels(&s.dual[RGB]).opacity(0.35)),
        )
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(dialog),
        );
    layout(
        t,
        centre,
        vec![
            banner(
                t,
                "dual-banner",
                Tone::Accent,
                "Dual-band filter detected",
                "Choose how to show it in the view; the other settings wait for your choice.",
            ),
            section(t, "dev-dual", "Dual-band filter", {
                let mut v = vec![palette(t, Pal::Hoo)];
                v.extend(leak_controls(t));
                v
            }),
            other_settings(t),
        ],
    )
}
