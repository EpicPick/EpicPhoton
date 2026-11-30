//! The four layout directions of ADR-004 (A Atelier, B Focus, C Pipeline, D Mission control),
//! built from the shared pieces in `main.rs`.

use super::*;

// ---------- A · Atelier ----------
pub(super) fn atelier(t: &Theme, s: &State) -> El {
    col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(top_bar(
            t,
            &[
                ("Library", false),
                ("Analyze", false),
                ("Calibrate", false),
                ("Align", false),
                ("Stack", true),
                ("Develop", false),
                ("Export", false),
            ],
        ))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(library_panel(t, &s.image, 300.0))
                .child(el().grow(1.0).h_full().child(viewport(t, s, true)))
                .child(inspector(t, s, 340.0)),
        )
        .child(status_bar(t))
}

// ---------- B · Focus ----------
pub(super) fn focus(t: &Theme, s: &State) -> El {
    let mut film = row()
        .w_full()
        .h(96.0)
        .px(14.0)
        .items_center()
        .gap(8.0)
        .fill(t.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    for i in 0..16 {
        film = film.child(
            el().size(96.0, 64.0)
                .radius(4.0)
                .fill(t.viewport)
                .border(
                    if i == 3 { 2.0 } else { 1.0 },
                    if i == 3 { t.accent } else { t.border },
                )
                .child(
                    el().w_full()
                        .h_full()
                        .pixels_fit(&s.image, SurfaceFit::Fill)
                        .opacity(if i == 7 { 0.35 } else { 0.9 }),
                ),
        );
    }
    let floating = col()
        .pin(None, Some(16.0), Some(16.0), None)
        .w(340.0)
        .radius(8.0)
        .fill(t.panel.alpha(0.97))
        .border(1.0, t.border)
        .shadow(
            8.0,
            24.0,
            rune::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.45,
            },
        )
        .child(
            row()
                .w_full()
                .padding(14.0)
                .items_center()
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
                .child(text("Stack").font(font::TITLE).color(t.text).grow(1.0))
                .child(text("400 frames").font(font::DATA).color(t.text2)),
        )
        .child(section(t, "f-alg", "Algorithm", stack_settings(t, s)))
        .child(section(t, "f-res", "Resources", preflight(t)))
        .child(col().w_full().padding(14.0).child(run_row(t)));
    let rail = col()
        .absolute(16.0, 16.0)
        .gap(4.0)
        .padding(4.0)
        .radius(8.0)
        .fill(t.panel.alpha(0.95))
        .border(1.0, t.border)
        .child(rail_btn(t, "Lib", false))
        .child(rail_btn(t, "Ana", false))
        .child(rail_btn(t, "Stk", true))
        .child(rail_btn(t, "Dev", false))
        .child(rail_btn(t, "Exp", false));
    col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(
            row()
                .w_full()
                .h(40.0)
                .px(14.0)
                .items_center()
                .gap(16.0)
                .fill(t.panel)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
                .child(brand(t))
                .child(el().grow(1.0))
                .child(
                    text("Every photon matters.")
                        .font(font::LABEL)
                        .color(t.text2),
                ),
        )
        .child(
            el().w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(viewport_at(t, s, true, 80.0))
                .child(rail)
                .child(floating),
        )
        .child(film)
        .child(status_bar(t))
}

fn rail_btn(t: &Theme, label: &str, on: bool) -> El {
    el().size(44.0, 40.0)
        .center()
        .radius(6.0)
        .fill(if on { t.raised } else { t.panel.alpha(0.0) })
        .child(
            text(label)
                .font(font::LABEL)
                .color(if on { t.accent } else { t.text2 }),
        )
}

// ---------- C · Pipeline ----------
pub(super) fn pipeline(t: &Theme, s: &State) -> El {
    let steps = [
        ("Import", "400 frames", Tone::Success),
        ("Analyze", "FWHM 2.4\" · 3 excluded", Tone::Success),
        ("Calibrate", "No masters (warned)", Tone::Warning),
        ("Align", "Not required (synthetic)", Tone::Neutral),
        ("Stack", "Ready · plan viable", Tone::Accent),
        ("Develop", "—", Tone::Neutral),
        ("Export", "—", Tone::Neutral),
    ];
    let mut rail = col()
        .w(240.0)
        .h_full()
        .padding(14.0)
        .gap(4.0)
        .fill(t.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .child(text("PIPELINE").font(font::SECTION).color(t.text2))
        .child(el().h(6.0));
    for (i, (name, sub, tone)) in steps.iter().enumerate() {
        let active = i == 4;
        rail = rail.child(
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
                        .child(
                            text(*name)
                                .font(if active {
                                    font::BODY_STRONG
                                } else {
                                    font::BODY
                                })
                                .color(t.text),
                        )
                        .child(text(*sub).font(font::LABEL).color(t.text2).truncate()),
                ),
        );
    }
    let resources = col()
        .w(380.0)
        .h_full()
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(section(t, "p-alg", "Stack settings", stack_settings(t, s)))
        .child(section(
            t,
            "p-res",
            "Resource plan",
            vec![
                big_metric(t, "Estimated job peak", "1.02 GiB", "of 19.20 GiB budget · 21.57 GiB free"),
                gauge(t, "pg", Some(2_430_000_000), Some(GIB), Some(19 * GIB), Some(24 * GIB)),
                metric_row(t, "RAM peak", "3.36 – 3.59 GiB", Tone::Neutral),
                metric_row(t, "Temporary disk", "0 B", Tone::Neutral),
                metric_row(t, "Bands × frames", "37 × 400", Tone::Neutral),
                banner(t, "pb", Tone::Accent, "Out-of-core, exact", "38.4 GB decoded exceeds RAM and VRAM. Results are identical to an in-memory stack."),
            ],
        ))
        .child(col().w_full().padding(16.0).child(run_row(t)));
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
                .child(rail)
                .child(el().grow(1.0).h_full().child(viewport(t, s, true)))
                .child(resources),
        )
        .child(status_bar(t))
}

fn big_metric(t: &Theme, label: &str, value: &str, sub: &str) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(text(label).font(font::LABEL).color(t.text2))
        .child(text(value).font(font::DATA_LARGE).color(t.accent))
        .child(text(sub).font(font::LABEL).color(t.text2))
}

// ---------- D · Mission control ----------
pub(super) fn mission(t: &Theme, s: &State) -> El {
    let hist: Vec<f32> = (0..60)
        .map(|i| 1.0 + ((i as f32 * 0.37).sin() * 0.2 + if i > 20 { 0.9 } else { 0.0 }))
        .collect();
    let card = |key: &str,
                label: &str,
                value: &str,
                sub: &str,
                tone: Tone,
                used: Option<u64>,
                job: Option<u64>,
                total: Option<u64>| {
        col()
            .key(key)
            .grow(1.0)
            .padding(14.0)
            .gap(8.0)
            .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
            .child(
                text(label.to_uppercase())
                    .font(font::SECTION)
                    .color(t.text2),
            )
            .child(text(value).font(font::DATA_LARGE).color(t.tone(tone)))
            .child(text(sub).font(font::LABEL).color(t.text2))
            .child(gauge(t, &format!("{key}-g"), used, job, None, total))
    };
    let strip = row()
        .w_full()
        .fill(t.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(card(
            "c1",
            "GPU memory",
            "2.43 GiB",
            "global · job 1.02 GiB · budget 19.2",
            Tone::Accent,
            Some(2_430_000_000),
            Some(GIB),
            Some(24 * GIB),
        ))
        .child(card(
            "c2",
            "System RAM",
            "16.4 GiB",
            "of 31.9 · job staging 3.3",
            Tone::Neutral,
            Some(16 * GIB),
            Some(3 * GIB),
            Some(32 * GIB),
        ))
        .child(card(
            "c3",
            "Scratch disk",
            "885 GB free",
            "E: · temp 0 B · out 384 MB",
            Tone::Success,
            Some(1_000 * GIB),
            None,
            Some(1_900 * GIB),
        ))
        .child(
            col()
                .grow(1.4)
                .padding(14.0)
                .gap(6.0)
                .child(
                    text("GPU UTILISATION · 60 s")
                        .font(font::SECTION)
                        .color(t.text2),
                )
                .child(sparkline(t, "sp", &hist, 2.2, Tone::Accent))
                .child(text("97 % · 54 °C · 212 W").font(font::DATA).color(t.text)),
        );
    let queue = col()
        .w_full()
        .h(150.0)
        .fill(t.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(
            row()
                .w_full()
                .px(14.0)
                .h(34.0)
                .items_center()
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
                .child(text("JOBS").font(font::SECTION).color(t.text2)),
        )
        .child(job_row(
            t,
            "Stack · sigma 3/3 · 400 frames",
            "Running",
            Tone::Accent,
            0.62,
            "band 23/37 · 1.66 GB/s · ETA 4.4 s",
        ))
        .child(job_row(
            t,
            "Stack · mean · 48 frames",
            "Completed",
            Tone::Success,
            1.0,
            "1.01 s · peak 358 MiB (est. 352–368)",
        ))
        .child(job_row(
            t,
            "Import · M 31 session 2",
            "Failed",
            Tone::Danger,
            0.3,
            "3 files truncated · see details",
        ));
    col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(top_bar(
            t,
            &[
                ("Library", false),
                ("Stack", true),
                ("Develop", false),
                ("Performance", false),
            ],
        ))
        .child(strip)
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(library_panel(t, &s.image, 420.0))
                .child(el().grow(1.0).h_full().child(viewport(t, s, true)))
                .child(inspector(t, s, 320.0)),
        )
        .child(queue)
}

fn job_row(t: &Theme, name: &str, state: &str, tone: Tone, frac: f32, detail: &str) -> El {
    row()
        .w_full()
        .h(38.0)
        .px(14.0)
        .items_center()
        .gap(14.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5))
        .child(
            text(name)
                .font(font::BODY)
                .color(t.text)
                .w(300.0)
                .truncate(),
        )
        .child(el().w(110.0).child(status(t, tone, state)))
        .child(
            el().w(200.0)
                .child(progress(t, &format!("jr-{name}"), frac, tone)),
        )
        .child(
            text(detail)
                .font(font::DATA)
                .color(t.text2)
                .grow(1.0)
                .truncate(),
        )
}
