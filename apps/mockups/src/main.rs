//! Four layout directions for EpicPhoton, rendered with Rune for side-by-side review.
//! Static sample figures come from the 400 × 24 MP acceptance run; the picture is the real
//! stacked result. Render: `cargo run -p epicphoton-mockups -- --snap a.png --scene atelier --size 1600x1000`.

mod colour;
mod compare;
mod curves;
mod dualband;
mod help;
mod import;
mod layouts;
mod pack;

use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, font, gauge, logo_mark, metric_row, nav_tab, progress,
    section, segmented, sparkline, status, stepper,
};
use rune::{AppSpec, Cx, El, Pixels, SurfaceFit, col, el, row, text};

#[derive(Clone, Copy, PartialEq)]
enum Variant {
    Atelier,
    Focus,
    Pipeline,
    Mission,
    ImportA,
    ImportB,
    ImportC,
    CompareA,
    CompareB,
    CompareC,
    CurvesA,
    CurvesB,
    CurvesC,
    ColourA,
    ColourB,
    ColourC,
    PackA,
    PackB,
    PackC,
    HelpA,
    HelpB,
    HelpC,
    DualA,
    DualB,
    DualC,
}

#[derive(Clone, Copy, PartialEq)]
enum Algo {
    Mean,
    Sigma,
}

struct State {
    variant: Variant,
    light: bool,
    image: Pixels,
    /// Second rendering for the colour comparisons (`EPICPHOTON_MOCKUP_IMAGE_B`, a PNG).
    image_b: Pixels,
    /// Dual-band renderings (`EPICPHOTON_MOCKUP_DUAL`): as stacked, HOO, Hα, OIII.
    dual: Vec<Pixels>,
    algo: Algo,
}

const GIB: u64 = 1 << 30;

fn init() -> State {
    let path = std::env::var("EPICPHOTON_MOCKUP_IMAGE")
        .unwrap_or_else(|_| "datasets/smoke-out/stack.fits".into());
    // A developed PNG is shown as it is (cropped); anything else through the preview stretch.
    let image = if path.ends_with(".png") {
        colour::load_png(&path).unwrap_or_default()
    } else {
        let image = Pixels::new();
        if let Ok(p) = photon_app::services::preview_frame(std::path::Path::new(&path)) {
            image.set(p.width, p.height, (*p.rgba).clone());
        }
        image
    };
    let image_b = std::env::var("EPICPHOTON_MOCKUP_IMAGE_B")
        .ok()
        .and_then(|p| colour::load_png(&p))
        .unwrap_or_default();
    State {
        variant: Variant::Atelier,
        light: false,
        image,
        image_b,
        dual: dualband::load_all(),
        algo: Algo::Sigma,
    }
}

fn theme(s: &State) -> Theme {
    if s.light {
        Theme::light()
    } else {
        Theme::dark()
    }
}

// ---------- shared pieces ----------

fn brand(t: &Theme) -> El {
    row()
        .items_center()
        .gap(10.0)
        .child(logo_mark(t, 22.0))
        .child(text("EpicPhoton").font(font::BODY_STRONG).color(t.text))
}

pub(crate) fn top_bar(t: &Theme, tabs: &[(&str, bool)]) -> El {
    top_bar_titled(t, tabs, "M 31 · Session 2026-11-27")
}

/// [`top_bar`] with the session named on the right.
pub(crate) fn top_bar_titled(t: &Theme, tabs: &[(&str, bool)], session: &str) -> El {
    let mut nav = row().gap(2.0).items_center();
    for (i, (label, active)) in tabs.iter().enumerate() {
        nav = nav.child(nav_tab::<State>(
            t,
            &format!("tab{i}"),
            label,
            *active,
            |_| {},
        ));
    }
    row()
        .w_full()
        .h(44.0)
        .px(14.0)
        .items_center()
        .gap(20.0)
        .fill(t.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(brand(t))
        .child(nav)
        .child(el().grow(1.0))
        .child(text(session).font(font::LABEL).color(t.text2))
        .child(
            el().h(22.0)
                .px(8.0)
                .center()
                .radius(4.0)
                .border(1.0, t.border)
                .child(text("Ctrl K").font(font::DATA).color(t.text2)),
        )
}

fn status_bar(t: &Theme) -> El {
    let sep = || el().w(1.0).h(14.0).fill(t.border);
    row()
        .w_full()
        .h(30.0)
        .px(12.0)
        .items_center()
        .gap(14.0)
        .fill(t.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(status(t, Tone::Success, "CUDA · RTX 3090 · sm_86"))
        .child(sep())
        .child(
            text("VRAM 2.43 / 24.00 GiB · job 1.02 GiB")
                .font(font::DATA)
                .color(t.text2),
        )
        .child(sep())
        .child(text("RAM 16.4 / 31.9 GiB").font(font::DATA).color(t.text2))
        .child(sep())
        .child(text("54 °C · 212 W").font(font::DATA).color(t.text2))
        .child(el().grow(1.0))
        .child(status(t, Tone::Accent, "Stacking · band 23/37"))
        .child(
            el().w(140.0)
                .child(progress(t, "sb-prog", 0.62, Tone::Accent)),
        )
        .child(text("ETA 4.4 s").font(font::DATA).color(t.text2))
}

fn viewport(t: &Theme, s: &State, overlay: bool) -> El {
    viewport_at(t, s, overlay, 14.0)
}

fn viewport_at(t: &Theme, s: &State, overlay: bool, left: f32) -> El {
    let mut v = el()
        .w_full()
        .h_full()
        .fill(t.viewport)
        .clip_rounded(0.0)
        .child(
            el().w_full()
                .h_full()
                .padding(24.0)
                .child(el().w_full().h_full().pixels_fit(&s.image, SurfaceFit::Fit)),
        );
    if overlay {
        v = v
            .child(
                row()
                    .absolute(left, 14.0)
                    .gap(6.0)
                    .padding(4.0)
                    .radius(6.0)
                    .fill(t.panel.alpha(0.92))
                    .border(1.0, t.border)
                    .child(chip(t, "Fit", true))
                    .child(chip(t, "1:1", false))
                    .child(chip(t, "Linear", false))
                    .child(chip(t, "Auto stretch", true)),
            )
            .child(
                row()
                    .pin(None, None, Some(14.0), Some(14.0))
                    .gap(14.0)
                    .padding(6.0)
                    .px(10.0)
                    .radius(6.0)
                    .fill(t.panel.alpha(0.92))
                    .border(1.0, t.border)
                    .child(text("x 3012  y 1988").font(font::DATA).color(t.text2))
                    .child(text("1204.7 ADU").font(font::DATA).color(t.text))
                    .child(
                        text("Preview 1:2 · native 6000×4000")
                            .font(font::DATA)
                            .color(t.text2),
                    ),
            );
    }
    v
}

pub(crate) fn chip(t: &Theme, label: &str, on: bool) -> El {
    el().h(24.0)
        .px(9.0)
        .center()
        .radius(4.0)
        .fill(if on { t.raised } else { t.panel.alpha(0.0) })
        .child(
            text(label)
                .font(font::LABEL)
                .color(if on { t.text } else { t.text2 }),
        )
}

fn frames_list(t: &Theme, img: &Pixels, n: usize) -> El {
    let mut c = col().w_full();
    for i in 0..n {
        let rejected = i == 4;
        c = c.child(
            row()
                .w_full()
                .h(40.0)
                .px(14.0)
                .items_center()
                .gap(10.0)
                .fill(if i == 1 { t.raised } else { t.panel.alpha(0.0) })
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5))
                .child(
                    el().size(30.0, 22.0)
                        .radius(3.0)
                        .fill(t.viewport)
                        .border(1.0, t.border)
                        .clip_rounded(3.0)
                        .child(el().w_full().h_full().pixels_fit(img, SurfaceFit::Fill)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(2.0)
                        .child(
                            text(format!("Light_M31_{:04}.fits", 120 + i))
                                .font(font::BODY)
                                .color(t.text)
                                .truncate(),
                        )
                        .child(
                            text(if rejected {
                                "Excluded · trail (manual)".to_string()
                            } else {
                                "60 s · L · −10 °C · 6000×4000".to_string()
                            })
                            .font(font::LABEL)
                            .color(if rejected { t.warning } else { t.text2 })
                            .truncate(),
                        ),
                )
                .child(
                    text(format!("{:.2}\"", 2.1 + (i % 5) as f32 * 0.13))
                        .font(font::DATA)
                        .color(t.text2),
                ),
        );
    }
    c
}

fn library_panel(t: &Theme, img: &Pixels, w: f32) -> El {
    col()
        .w(w)
        .h_full()
        .fill(t.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .child(
            col()
                .w_full()
                .padding(14.0)
                .gap(10.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .child(text("Library").font(font::TITLE).color(t.text).grow(1.0))
                        .child(button::<State>(
                            t,
                            "imp",
                            "Import",
                            ButtonKind::Secondary,
                            true,
                            |_| {},
                        )),
                )
                .child(
                    row()
                        .gap(14.0)
                        .child(metric_small(t, "Frames", "400"))
                        .child(metric_small(t, "Excluded", "3"))
                        .child(metric_small(t, "Decoded", "38.4 GB")),
                ),
        )
        .child(frames_list(t, img, 14))
}

fn metric_small(t: &Theme, label: &str, value: &str) -> El {
    col()
        .gap(2.0)
        .child(text(label).font(font::LABEL).color(t.text2))
        .child(text(value).font(font::DATA).color(t.text))
}

fn stack_settings(t: &Theme, s: &State) -> Vec<El> {
    let mut v = vec![segmented::<State, Algo>(
        t,
        "algo",
        &[(Algo::Mean, "Mean"), (Algo::Sigma, "Sigma clipping")],
        s.algo,
        |s, a| s.algo = a,
    )];
    if s.algo == Algo::Sigma {
        v.push(stepper::<State>(
            t,
            "kl",
            "κ low",
            3.0,
            "3.0 σ".into(),
            0.5,
            10.0,
            0.5,
            |_, _| {},
        ));
        v.push(stepper::<State>(
            t,
            "kh",
            "κ high",
            3.0,
            "3.0 σ".into(),
            0.5,
            10.0,
            0.5,
            |_, _| {},
        ));
        v.push(stepper::<State>(
            t,
            "it",
            "Max iterations",
            10.0,
            "10".into(),
            1.0,
            50.0,
            1.0,
            |_, _| {},
        ));
    }
    v.push(segmented::<State, u8>(
        t,
        "be",
        &[(0, "CUDA"), (1, "CPU")],
        0,
        |_, _| {},
    ));
    v
}

fn preflight(t: &Theme) -> Vec<El> {
    vec![
        metric_row(t, "Estimated job peak", "1.01 – 1.03 GiB", Tone::Accent),
        metric_row(t, "Available now", "21.57 GiB", Tone::Neutral),
        metric_row(t, "Budget", "19.20 GiB", Tone::Neutral),
        gauge(
            t,
            "g-vram",
            Some(2_430_000_000),
            Some(GIB + GIB / 50),
            Some(19 * GIB + GIB / 5),
            Some(24 * GIB),
        ),
        metric_row(t, "RAM peak", "3.36 – 3.59 GiB", Tone::Neutral),
        metric_row(t, "Temporary disk", "0 B", Tone::Neutral),
        metric_row(t, "Output", "384 MB", Tone::Neutral),
        text("Out-of-core: 37 bands of 111 rows · 400 frames per band · exact global clipping")
            .font(font::LABEL)
            .color(t.text2)
            .w_full()
            .wrap(),
    ]
}

fn run_row(t: &Theme) -> El {
    row()
        .w_full()
        .gap(8.0)
        .child(button::<State>(t, "run", "Run stack", ButtonKind::Primary, true, |_| {}).grow(1.0))
        .child(button::<State>(
            t,
            "cancel",
            "Cancel",
            ButtonKind::Secondary,
            false,
            |_| {},
        ))
}

fn inspector(t: &Theme, s: &State, w: f32) -> El {
    col()
        .w(w)
        .h_full()
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(section(t, "s-alg", "Stack", stack_settings(t, s)))
        .child(section(t, "s-res", "Resources · preflight", preflight(t)))
        .child(
            col()
                .w_full()
                .padding(16.0)
                .gap(10.0)
                .child(run_row(t))
                .child(
                    text("Measured last run: 1.02 GiB peak · 11.6 s")
                        .font(font::LABEL)
                        .color(t.text2),
                ),
        )
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = theme(s);
    match s.variant {
        Variant::Atelier => layouts::atelier(&t, s),
        Variant::Focus => layouts::focus(&t, s),
        Variant::Pipeline => layouts::pipeline(&t, s),
        Variant::Mission => layouts::mission(&t, s),
        Variant::ImportA => import::checklist(&t),
        Variant::ImportB => import::session_folder(&t),
        Variant::ImportC => import::wizard(&t),
        Variant::CompareA => compare::toolbar_switch(&t, s),
        Variant::CompareB => compare::split(&t, s),
        Variant::CompareC => compare::side_by_side(&t, s),
        Variant::CurvesA => curves::sections(&t, s),
        Variant::CurvesB => curves::tabs(&t, s),
        Variant::CurvesC => curves::floating(&t, s),
        Variant::ColourA => colour::checkbox_split(&t, s),
        Variant::ColourB => colour::cards(&t, s),
        Variant::ColourC => colour::on_image(&t, s),
        Variant::PackA => pack::settings_section(&t, s),
        Variant::PackB => pack::offered_in_develop(&t, s),
        Variant::PackC => pack::status_chip(&t, s),
        Variant::HelpA => help::inline(&t, s),
        Variant::HelpB => help::tooltips(&t, s),
        Variant::HelpC => help::simple_expert(&t, s),
        Variant::DualA => dualband::section_split(&t, s),
        Variant::DualB => dualband::band_strip(&t, s),
        Variant::DualC => dualband::ask_once(&t, s),
    }
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[
            ("atelier", |s| s.variant = Variant::Atelier),
            ("focus", |s| s.variant = Variant::Focus),
            ("pipeline", |s| s.variant = Variant::Pipeline),
            ("mission", |s| s.variant = Variant::Mission),
            ("import-a", |s| s.variant = Variant::ImportA),
            ("import-b", |s| s.variant = Variant::ImportB),
            ("import-c", |s| s.variant = Variant::ImportC),
            ("curves-a", |s| s.variant = Variant::CurvesA),
            ("curves-b", |s| s.variant = Variant::CurvesB),
            ("curves-c", |s| s.variant = Variant::CurvesC),
            ("compare-a", |s| s.variant = Variant::CompareA),
            ("colour-a", |s| s.variant = Variant::ColourA),
            ("pack-a", |s| s.variant = Variant::PackA),
            ("help-a", |s| s.variant = Variant::HelpA),
            ("help-b", |s| s.variant = Variant::HelpB),
            ("help-c", |s| s.variant = Variant::HelpC),
            ("dual-a", |s| s.variant = Variant::DualA),
            ("dual-b", |s| s.variant = Variant::DualB),
            ("dual-c", |s| s.variant = Variant::DualC),
            ("dual-a-light", |s| {
                s.variant = Variant::DualA;
                s.light = true;
            }),
            ("dual-b-light", |s| {
                s.variant = Variant::DualB;
                s.light = true;
            }),
            ("dual-c-light", |s| {
                s.variant = Variant::DualC;
                s.light = true;
            }),
            ("help-a-light", |s| {
                s.variant = Variant::HelpA;
                s.light = true;
            }),
            ("help-c-light", |s| {
                s.variant = Variant::HelpC;
                s.light = true;
            }),
            ("pack-b", |s| s.variant = Variant::PackB),
            ("pack-c", |s| s.variant = Variant::PackC),
            ("pack-a-light", |s| {
                s.variant = Variant::PackA;
                s.light = true;
            }),
            ("colour-b", |s| s.variant = Variant::ColourB),
            ("colour-c", |s| s.variant = Variant::ColourC),
            ("colour-a-light", |s| {
                s.variant = Variant::ColourA;
                s.light = true;
            }),
            ("compare-b", |s| s.variant = Variant::CompareB),
            ("compare-c", |s| s.variant = Variant::CompareC),
            ("compare-a-light", |s| {
                s.variant = Variant::CompareA;
                s.light = true;
            }),
            ("import-a-light", |s| {
                s.variant = Variant::ImportA;
                s.light = true;
            }),
            ("import-b-light", |s| {
                s.variant = Variant::ImportB;
                s.light = true;
            }),
            ("import-c-light", |s| {
                s.variant = Variant::ImportC;
                s.light = true;
            }),
            ("atelier-light", |s| {
                s.variant = Variant::Atelier;
                s.light = true;
            }),
        ],
        min_size: Some((1100.0, 700.0)),
        ..AppSpec::new("EpicPhoton — layout mockups", (1600.0, 1000.0), init, view)
    });
}
