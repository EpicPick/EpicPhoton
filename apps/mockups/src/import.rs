//! Three directions for a guided session import (review mockups, static sample figures from
//! the Orion session: 134 Canon 40D CR2 lights). Render with `--scene import-a|import-b|import-c`.

use crate::{State, top_bar};
use photon_ui::{ButtonKind, Theme, Tone, banner, button, font, segmented, status};
use rune::{El, col, el, row, text};

/// One acquisition type of a session, in import order.
struct Kind {
    name: &'static str,
    folder_hint: &'static str,
    what: &'static str,
    required: bool,
}

const KINDS: [Kind; 5] = [
    Kind {
        name: "Lights",
        folder_hint: "lights",
        what: "Sky frames of the target. Required.",
        required: true,
    },
    Kind {
        name: "Darks",
        folder_hint: "darks",
        what: "Lens cap on, same exposure, ISO/gain and temperature as the lights.",
        required: false,
    },
    Kind {
        name: "Flats",
        folder_hint: "flats",
        what: "Evenly lit frames, same optics and focus as the lights.",
        required: false,
    },
    Kind {
        name: "Bias",
        folder_hint: "bias / offsets",
        what: "Lens cap on, shortest exposure.",
        required: false,
    },
    Kind {
        name: "Dark flats",
        folder_hint: "darkflats",
        what: "Lens cap on, same exposure as the flats.",
        required: false,
    },
];

fn rail(t: &Theme) -> El {
    let steps = [
        ("Import", "Choosing the frames", Tone::Accent),
        ("Analyze", "—", Tone::Neutral),
        ("Calibrate", "—", Tone::Neutral),
        ("Align", "—", Tone::Neutral),
        ("Stack", "—", Tone::Neutral),
        ("Develop", "—", Tone::Neutral),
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
        c = c.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(12.0)
                .radius(6.0)
                .fill(if i == 0 { t.raised } else { t.panel.alpha(0.0) })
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
                                .font(if i == 0 {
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
    c
}

fn shell(t: &Theme, content: El) -> El {
    col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(top_bar(
            t,
            &[
                ("Library", true),
                ("Stack", false),
                ("Develop", false),
                ("Performance", false),
            ],
        ))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(rail(t))
                .child(content),
        )
}

fn title_block(t: &Theme, title: &str, lead: &str) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(text(title).font(font::TITLE).color(t.text))
        .child(text(lead).font(font::BODY).color(t.text2).w_full().wrap())
}

fn number(t: &Theme, n: usize, tone: Tone) -> El {
    el().size(28.0, 28.0)
        .radius(14.0)
        .center()
        .border(1.5, t.tone(tone))
        .child(
            text(format!("{n}"))
                .font(font::BODY_STRONG)
                .color(t.tone(tone)),
        )
}

fn output_line(t: &Theme) -> El {
    row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(
            text("Converted files and results go to")
                .font(font::BODY)
                .color(t.text2),
        )
        .child(
            text("E:\\…\\EpicPhoton\\datasets\\OrionNebula")
                .font(font::DATA)
                .color(t.text),
        )
        .child(button::<State>(
            t,
            "out",
            "Change…",
            ButtonKind::Ghost,
            true,
            |_| {},
        ))
        .child(el().grow(1.0))
        .child(status(t, Tone::Success, "originals only read"))
}

// ---------- A · checklist ----------

/// Per kind: done (count, detail), active, or waiting.
enum Row {
    Done(&'static str, &'static str),
    Active,
    Waiting,
    Skipped,
}

pub fn checklist(t: &Theme) -> El {
    let rows = [
        Row::Done(
            "134 CR2",
            "…\\OrionNebula\\lights · Canon EOS 40D · ISO 800 · 30 s",
        ),
        Row::Done(
            "16 CR2",
            "…\\OrionNebula\\darks · ISO 800 · 30 s · matches the lights",
        ),
        Row::Active,
        Row::Waiting,
        Row::Skipped,
    ];
    let mut list = col().w_full().gap(10.0);
    for (i, (k, r)) in KINDS.iter().zip(rows).enumerate() {
        let (tone, right): (Tone, El) = match r {
            Row::Done(count, _) => (
                Tone::Success,
                row()
                    .items_center()
                    .gap(10.0)
                    .child(status(t, Tone::Success, format!("{count} imported")))
                    .child(button::<State>(
                        t,
                        &format!("a-chg{i}"),
                        "Change…",
                        ButtonKind::Ghost,
                        true,
                        |_| {},
                    )),
            ),
            Row::Active => (
                Tone::Accent,
                row()
                    .items_center()
                    .gap(10.0)
                    .child(button::<State>(
                        t,
                        &format!("a-skip{i}"),
                        "No flats",
                        ButtonKind::Ghost,
                        true,
                        |_| {},
                    ))
                    .child(button::<State>(
                        t,
                        &format!("a-pick{i}"),
                        "Choose the flats folder…",
                        ButtonKind::Primary,
                        true,
                        |_| {},
                    )),
            ),
            Row::Waiting => (
                Tone::Neutral,
                button::<State>(
                    t,
                    &format!("a-pick{i}"),
                    "Choose folder…",
                    ButtonKind::Secondary,
                    true,
                    |_| {},
                ),
            ),
            Row::Skipped => (Tone::Neutral, status(t, Tone::Neutral, "None (optional)")),
        };
        let detail = match r {
            Row::Done(_, d) => d,
            _ => k.what,
        };
        let active = matches!(r, Row::Active);
        list = list.child(
            row()
                .w_full()
                .items_center()
                .gap(16.0)
                .padding(16.0)
                .radius(8.0)
                .fill(if active { t.raised } else { t.panel })
                .border(1.0, if active { t.accent } else { t.border })
                .child(number(t, i + 1, tone))
                .child(
                    col()
                        .grow(1.0)
                        .gap(3.0)
                        .child(
                            row()
                                .gap(8.0)
                                .items_center()
                                .child(text(k.name).font(font::BODY_STRONG).color(t.text))
                                .child(
                                    text(if k.required { "required" } else { "optional" })
                                        .font(font::LABEL)
                                        .color(t.text2),
                                ),
                        )
                        .child(text(detail).font(font::LABEL).color(t.text2).truncate()),
                )
                .child(right),
        );
    }
    let content = col()
        .grow(1.0)
        .h_full()
        .padding(32.0)
        .gap(20.0)
        .max_w(980.0)
        .child(title_block(
            t,
            "Import the session, one frame type at a time",
            "Follow the list from top to bottom. For camera RAW the folder you choose decides the frame type: \
             put each type in its own folder. Lights are required; the others improve the picture.",
        ))
        .child(list)
        .child(banner(
            t,
            "a-tip",
            Tone::Accent,
            "Step 3 · Flats",
            "Flats correct vignetting and dust. Pick the folder that holds only flats (here: …\\OrionNebula\\flats).",
        ))
        .child(output_line(t))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(el().grow(1.0))
                .child(button::<State>(t, "a-next", "Continue to Calibrate", ButtonKind::Primary, true, |_| {})),
        );
    shell(t, row().grow(1.0).h_full().justify_center().child(content))
}

// ---------- B · session folder ----------

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Light,
    Dark,
    Flat,
    Bias,
    DarkFlat,
    Ignore,
}

const ROLES: [(Role, &str); 6] = [
    (Role::Light, "Lights"),
    (Role::Dark, "Darks"),
    (Role::Flat, "Flats"),
    (Role::Bias, "Bias"),
    (Role::DarkFlat, "Dark flats"),
    (Role::Ignore, "Ignore"),
];

pub fn session_folder(t: &Theme) -> El {
    let found = [
        (
            "lights",
            Role::Light,
            "134 CR2",
            "from the folder name",
            Tone::Success,
        ),
        (
            "darks",
            Role::Dark,
            "16 CR2",
            "from the folder name",
            Tone::Success,
        ),
        (
            "flats",
            Role::Flat,
            "20 CR2",
            "from the folder name",
            Tone::Success,
        ),
        (
            "biases",
            Role::Bias,
            "30 CR2",
            "from the folder name",
            Tone::Success,
        ),
        (
            "old-tests",
            Role::Ignore,
            "3 JPG",
            "not an acquisition folder",
            Tone::Neutral,
        ),
    ];
    let mut table = col()
        .w_full()
        .radius(8.0)
        .border(1.0, t.border)
        .fill(t.panel)
        .child(
            row()
                .w_full()
                .padding(12.0)
                .gap(16.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
                .child(text("FOLDER").font(font::SECTION).color(t.text2).w(140.0))
                .child(
                    text("FRAME TYPE")
                        .font(font::SECTION)
                        .color(t.text2)
                        .w(470.0),
                )
                .child(text("FILES").font(font::SECTION).color(t.text2).w(90.0))
                .child(text("WHY").font(font::SECTION).color(t.text2).grow(1.0)),
        );
    for (i, (folder, role, files, why, tone)) in found.into_iter().enumerate() {
        table = table.child(
            row()
                .w_full()
                .padding(12.0)
                .gap(16.0)
                .items_center()
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5))
                .child(text(folder).font(font::DATA).color(t.text).w(140.0))
                .child(el().w(470.0).child(segmented::<State, Role>(
                    t,
                    &format!("b-r{i}"),
                    &ROLES,
                    role,
                    |_, _| {},
                )))
                .child(text(files).font(font::DATA).color(t.text).w(90.0))
                .child(el().grow(1.0).child(status(t, tone, why))),
        );
    }
    let content = col()
        .grow(1.0)
        .h_full()
        .padding(32.0)
        .gap(20.0)
        .max_w(1180.0)
        .child(title_block(
            t,
            "Session folder",
            "Choose the folder that holds the whole night. EpicPhoton recognises the sub-folders by their \
             name (lights, darks, flats, bias, darkflats). Check each line and correct it if needed.",
        ))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(text("E:\\EpicPick Projects\\testingPHOTON\\OrionNebula\\OrionNebula").font(font::DATA).color(t.text))
                .child(button::<State>(t, "b-chg", "Change folder…", ButtonKind::Secondary, true, |_| {})),
        )
        .child(table)
        .child(banner(
            t,
            "b-raw",
            Tone::Warning,
            "Camera RAW: only the folder name tells the frame type",
            "A CR2 file does not record whether it is a light, dark or flat. A wrong type here means a wrong calibration.",
        ))
        .child(output_line(t))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(el().grow(1.0))
                .child(button::<State>(t, "b-imp", "Import 4 groups", ButtonKind::Secondary, true, |_| {}))
                .child(button::<State>(t, "b-auto", "Import and process automatically", ButtonKind::Primary, true, |_| {})),
        );
    shell(t, row().grow(1.0).h_full().justify_center().child(content))
}

// ---------- C · wizard ----------

pub fn wizard(t: &Theme) -> El {
    let current = 2; // Flats
    let mut chips = row().w_full().gap(8.0).items_center();
    for (i, k) in KINDS.iter().enumerate() {
        let (tone, label) = match i.cmp(&current) {
            std::cmp::Ordering::Less => (Tone::Success, format!("✓ {}", k.name)),
            std::cmp::Ordering::Equal => (Tone::Accent, k.name.to_string()),
            std::cmp::Ordering::Greater => (Tone::Neutral, k.name.to_string()),
        };
        chips = chips.child(
            row()
                .items_center()
                .gap(8.0)
                .padding(8.0)
                .px(14.0)
                .radius(16.0)
                .fill(if i == current { t.raised } else { t.panel })
                .border(1.0, if i == current { t.accent } else { t.border })
                .child(number(t, i + 1, tone))
                .child(
                    text(label)
                        .font(if i == current {
                            font::BODY_STRONG
                        } else {
                            font::BODY
                        })
                        .color(t.text),
                ),
        );
        if i + 1 < KINDS.len() {
            chips = chips.child(el().w(18.0).h(1.0).fill(t.border));
        }
    }
    let k = &KINDS[current];
    let card = col()
        .w_full()
        .gap(16.0)
        .padding(28.0)
        .radius(10.0)
        .fill(t.panel)
        .border(1.0, t.border)
        .child(text(format!("Step {} of 5 · {}", current + 1, k.name)).font(font::SECTION).color(t.text2))
        .child(text("Where are your flats?").font(font::DISPLAY).color(t.text))
        .child(text(k.what).font(font::BODY).color(t.text2))
        .child(text(format!("Usually a folder named “{}”.", k.folder_hint)).font(font::LABEL).color(t.text2))
        .child(
            text("Choose the folder that holds only flats. Its name does not matter here: you are telling EpicPhoton \
                  what it contains.")
                .font(font::BODY)
                .color(t.text2)
                .w_full()
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .padding(14.0)
                .radius(8.0)
                .fill(t.raised)
                .child(text("…\\OrionNebula\\flats").font(font::DATA).color(t.text).grow(1.0))
                .child(status(t, Tone::Success, "20 CR2 · Canon EOS 40D · ISO 100"))
                .child(button::<State>(t, "c-chg", "Choose folder…", ButtonKind::Secondary, true, |_| {})),
        )
        .child(banner(t, "c-why", Tone::Accent, "Why flats?", "They correct vignetting and dust shadows. Without them the corners stay darker."));
    let content = col()
        .grow(1.0)
        .h_full()
        .padding(32.0)
        .gap(24.0)
        .max_w(1000.0)
        .child(chips)
        .child(card)
        .child(output_line(t))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(button::<State>(
                    t,
                    "c-back",
                    "Back",
                    ButtonKind::Ghost,
                    true,
                    |_| {},
                ))
                .child(el().grow(1.0))
                .child(button::<State>(
                    t,
                    "c-skip",
                    "I have no flats",
                    ButtonKind::Secondary,
                    true,
                    |_| {},
                ))
                .child(button::<State>(
                    t,
                    "c-next",
                    "Next: Bias",
                    ButtonKind::Primary,
                    true,
                    |_| {},
                )),
        );
    shell(t, row().grow(1.0).h_full().justify_center().child(content))
}
