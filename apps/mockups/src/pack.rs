//! Three directions for installing the offline Gaia pack from the Studio (ADR-011): A a
//! "Star catalogue" section in Settings, B the offer made where it is needed (Develop's Colour
//! section, when Gaia colours are ticked without a pack), C Settings plus a download chip in
//! the status bar. Render with `--scene pack-a|pack-b|pack-c` (and `pack-a-light`).

use crate::colour::{checkbox, field, note, shell, split_view};
use crate::{State, chip, top_bar};
use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, font, metric_row, progress, section, status,
};
use rune::{El, col, el, row, text};

fn settings_page(t: &Theme, catalogue: El, bottom: Option<El>) -> El {
    let mut page = col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(top_bar(
            t,
            &[
                ("Project", false),
                ("Performance", false),
                ("Settings", true),
            ],
        ))
        .child(
            col().w_full().grow(1.0).min_h(0.0).items_center().child(
                col()
                    .w_full()
                    .max_w(640.0)
                    .py(24.0)
                    .gap(16.0)
                    .child(text("Settings").font(font::DISPLAY).color(t.text))
                    .child(
                        col()
                            .w_full()
                            .radius(8.0)
                            .fill(t.panel)
                            .border(1.0, t.border)
                            .child(section(
                                t,
                                "st-budget",
                                "Resource budgets",
                                vec![
                                    metric_row(t, "GPU budget cap", "80 %", Tone::Neutral),
                                    metric_row(t, "RAM budget cap", "60 %", Tone::Neutral),
                                ],
                            ))
                            .child(catalogue)
                            .child(section(
                                t,
                                "st-about",
                                "About",
                                vec![note(
                                    t,
                                    "Local processing. Network only for Gaia star colours: the \
                                     object's name and the field's position, on request.",
                                )],
                            )),
                    ),
            ),
        );
    if let Some(b) = bottom {
        page = page.child(b);
    }
    page
}

// ---------- A · a "Star catalogue" section in Settings ----------

pub fn settings_section(t: &Theme, _s: &State) -> El {
    let catalogue = section(
        t,
        "st-catalogue",
        "Star catalogue (Gaia DR3)",
        vec![
            status(t, Tone::Warning, "Offline pack not installed"),
            note(
                t,
                "Without it, Gaia colours fetch each new field online (15–90 s the first time, \
                 then cached). The pack holds every star to G 12 for wide fields offline.",
            ),
            field(
                t,
                "Pack file or address",
                "https://…/gaia-dr3-g12.epgaia",
                "43.3 MB",
            ),
            field(
                t,
                "SHA-256 (published with the pack)",
                "0fee689f…c794a8",
                "required",
            ),
            row()
                .gap(8.0)
                .child(button::<State>(
                    t,
                    "st-pack-install",
                    "Install pack",
                    ButtonKind::Primary,
                    true,
                    |_| {},
                ))
                .child(button::<State>(
                    t,
                    "st-pack-file",
                    "Choose file…",
                    ButtonKind::Secondary,
                    true,
                    |_| {},
                )),
            note(t, "Gaia DR3: ESA/Gaia/DPAC (CC BY-SA 3.0 IGO)."),
        ],
    );
    settings_page(t, catalogue, None)
}

// ---------- B · offered where it is needed ----------

pub fn offered_in_develop(t: &Theme, s: &State) -> El {
    let centre = el()
        .w_full()
        .h_full()
        .child(split_view(t, s, 820.0, 1.0, "", ""));
    shell(
        t,
        centre,
        vec![section(
            t,
            "dev-colour",
            "Colour",
            vec![
                checkbox(t, "Gaia star colours (catalogue)", true),
                field(t, "Object", "M42", "RA 83.82° · Dec −5.39°"),
                banner(
                    t,
                    "dev-pack",
                    Tone::Accent,
                    "Install the offline catalogue?",
                    "Online, this field's stars take 15–90 s to fetch the first time. The pack \
                     (43.3 MB, checksum verified) serves every field offline.",
                ),
                row()
                    .gap(8.0)
                    .child(button::<State>(
                        t,
                        "dev-pack-install",
                        "Install pack",
                        ButtonKind::Primary,
                        true,
                        |_| {},
                    ))
                    .child(button::<State>(
                        t,
                        "dev-pack-online",
                        "Fetch online",
                        ButtonKind::Secondary,
                        true,
                        |_| {},
                    )),
                col()
                    .gap(4.0)
                    .w_full()
                    .child(
                        row()
                            .w_full()
                            .child(
                                text("Downloading pack")
                                    .font(font::LABEL)
                                    .color(t.text2)
                                    .grow(1.0),
                            )
                            .child(text("18.6 / 43.3 MB").font(font::DATA).color(t.text2)),
                    )
                    .child(progress(t, "dev-pack-prog", 0.43, Tone::Accent)),
            ],
        )],
    )
}

// ---------- C · Settings plus a status-bar chip ----------

pub fn status_chip(t: &Theme, _s: &State) -> El {
    let catalogue = section(
        t,
        "st-catalogue",
        "Star catalogue (Gaia DR3)",
        vec![
            row()
                .w_full()
                .items_center()
                .child(
                    col()
                        .grow(1.0)
                        .gap(2.0)
                        .child(text("Offline pack G ≤ 12").font(font::BODY).color(t.text))
                        .child(
                            text("3 087 821 stars · 43.3 MB · wide fields offline")
                                .font(font::LABEL)
                                .color(t.text2),
                        ),
                )
                .child(button::<State>(
                    t,
                    "st-pack-cancel",
                    "Cancel",
                    ButtonKind::Ghost,
                    true,
                    |_| {},
                )),
            progress(t, "st-pack-prog", 0.43, Tone::Accent),
            note(
                t,
                "Downloading in the background; Develop keeps working online meanwhile. Checked \
                 against its SHA-256 before use.",
            ),
        ],
    );
    let bar = row()
        .w_full()
        .h(30.0)
        .px(12.0)
        .items_center()
        .gap(14.0)
        .fill(t.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(status(t, Tone::Success, "CUDA · RTX 3090 · sm_86"))
        .child(el().grow(1.0))
        .child(chip(t, "Gaia pack 43 % · 18.6 / 43.3 MB", true));
    settings_page(t, catalogue, Some(bar))
}
