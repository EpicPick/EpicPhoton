//! Three directions for explaining the settings to beginners in Align, Stack and Develop:
//! A a sentence under every setting, B a "?" beside each label that opens the explanation,
//! C a Simple / Expert switch (Simple says what will be done, with only the essentials).
//! Every direction marks the recommended choice and shows the resource plan in plain words.
//! Static sample values (Orion, 134 CR2). Render with `--scene help-a|help-b|help-c`
//! (and `-light`).

use crate::colour::note;
use crate::{State, top_bar};
use photon_ui::{ButtonKind, Theme, Tone, button, font, metric_row, segmented, status, stepper};
use rune::{El, col, el, row, text};

/// A choice between options; the first listed is not necessarily the recommended one.
struct Choice {
    label: &'static str,
    options: &'static [&'static str],
    selected: usize,
    recommended: usize,
    help: &'static str,
}

/// A numeric setting.
struct Number {
    label: &'static str,
    value: &'static str,
    help: &'static str,
}

const ALIGN: &[Choice] = &[
    Choice {
        label: "Registration",
        options: &["Register", "Stack as is"],
        selected: 0,
        recommended: 0,
        help: "Lines the frames up on their stars. Needed as soon as the mount drifted or dithered; \
               \"as is\" only for frames already aligned.",
    },
    Choice {
        label: "Transform",
        options: &["Similarity", "Affine"],
        selected: 0,
        recommended: 0,
        help: "Similarity: shift, rotation and a slight zoom — the normal case. Affine also \
               corrects shear: for distorting optics or frames from two instruments.",
    },
    Choice {
        label: "Interpolation",
        options: &["Lanczos-3", "Bilinear"],
        selected: 0,
        recommended: 0,
        help: "How pixels are recomputed when a frame moves. Lanczos keeps stars small; bilinear \
               is softer (slightly larger stars, slightly smoother noise).",
    },
    Choice {
        label: "Colour reconstruction",
        options: &["Bilinear", "Super-pixel"],
        selected: 0,
        recommended: 0,
        help: "Colour cameras only. Bilinear keeps the full resolution; super-pixel halves it \
               but invents no value.",
    },
    Choice {
        label: "Normalisation",
        options: &["Normalise", "No normalisation"],
        selected: 0,
        recommended: 0,
        help: "Brings every frame to the same brightness and sky level (haze, Moon, changing \
               transparency). Leave it on.",
    },
    Choice {
        label: "Weights",
        options: &["Noise weights", "Equal weights"],
        selected: 0,
        recommended: 0,
        help: "Cleaner frames count more in the result. Equal: every frame counts the same.",
    },
];

const STACK: &[Choice] = &[
    Choice {
        label: "Combination",
        options: &["Mean", "Sigma clipping", "Median"],
        selected: 1,
        recommended: 1,
        help: "How the frames are combined pixel by pixel. Sigma clipping averages after \
               dropping outliers (satellites, cosmic rays, hot pixels): the best choice in \
               general. Mean keeps satellite trails; median is robust but noisier.",
    },
    Choice {
        label: "Compute on",
        options: &["CUDA", "CPU"],
        selected: 0,
        recommended: 0,
        help: "The graphics card (fast) or the processor. Same result.",
    },
];

const KAPPA_HELP: &str = "How strict the rejection is: a value further than κ × the noise is \
                          dropped. Smaller rejects more defects but also some real signal; 3 \
                          suits almost every session.";

const DEVELOP: &[Choice] = &[
    Choice {
        label: "Background",
        options: &["None", "Gradient", "Curved", "Vignetting"],
        selected: 2,
        recommended: 2,
        help: "Removes light pollution, Moon glow and horizon gradients. Curved fits the usual \
               case; vignetting darkens corners when you have no flats.",
    },
    Choice {
        label: "Sky colour",
        options: &["Keep sky colour", "Neutralise sky"],
        selected: 1,
        recommended: 1,
        help: "Neutralise turns the empty sky neutral grey instead of orange or green.",
    },
];

const DEVELOP_NUMBERS: &[Number] = &[
    Number {
        label: "Noise reduction",
        value: "60 %",
        help: "Smooths the grain. Too strong looks plastic.",
    },
    Number {
        label: "Star reduction",
        value: "50 %",
        help: "Makes stars smaller so the nebula stands out; they do not disappear.",
    },
    Number {
        label: "Background level",
        value: "0.04",
        help: "How bright the empty sky is after stretching (0.04: a dark sky).",
    },
    Number {
        label: "Saturation",
        value: "1.0×",
        help: "How vivid the colours are.",
    },
];

const ADVANCED: &str = "Deconvolution · banding · colour planes · black point · green noise \
                        (SCNR) · stretch mode · colour balance";

// ---------- shared pieces ----------

fn recommended(t: &Theme, what: &str) -> El {
    row()
        .gap(4.0)
        .items_center()
        .child(text("✓").font(font::LABEL).color(t.success))
        .child(
            text(format!("Recommended: {what}"))
                .font(font::LABEL)
                .color(t.text2),
        )
}

fn label_row(t: &Theme, label: &str, right: El) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(label).font(font::BODY_STRONG).color(t.text).grow(1.0))
        .child(right)
}

fn options(t: &Theme, key: &str, c: &Choice) -> El {
    let opts: Vec<(u8, &str)> = c
        .options
        .iter()
        .enumerate()
        .map(|(i, o)| (i as u8, *o))
        .collect();
    segmented::<State, u8>(t, key, &opts, c.selected as u8, |_, _| {})
}

fn number(t: &Theme, key: &str, n: &Number) -> El {
    stepper::<State>(
        t,
        key,
        n.label,
        1.0,
        n.value.into(),
        0.0,
        2.0,
        1.0,
        |_, _| {},
    )
}

fn kappa(t: &Theme) -> Vec<El> {
    vec![
        stepper::<State>(
            t,
            "kl",
            "κ low",
            3.0,
            "3.0 σ".into(),
            0.5,
            10.0,
            0.5,
            |_, _| {},
        ),
        stepper::<State>(
            t,
            "kh",
            "κ high",
            3.0,
            "3.0 σ".into(),
            0.5,
            10.0,
            0.5,
            |_, _| {},
        ),
    ]
}

fn heading(t: &Theme, s: &str) -> El {
    text(s.to_uppercase())
        .font(font::SECTION)
        .color(t.text2)
        .w_full()
        .pt(6.0)
}

fn expander(t: &Theme, title: &str, detail: &str) -> El {
    col()
        .w_full()
        .gap(4.0)
        .padding(10.0)
        .radius(6.0)
        .border(1.0, t.border)
        .child(
            row()
                .w_full()
                .child(text(title).font(font::BODY_STRONG).color(t.text).grow(1.0))
                .child(text("▸").font(font::BODY).color(t.text2)),
        )
        .child(note(t, detail))
}

/// The resource plan in plain words: three figures with a verdict, one sentence, details folded.
fn plain_resources(t: &Theme) -> Vec<El> {
    let line = |label: &str, value: &str| {
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(text(label).font(font::BODY).color(t.text2).grow(1.0))
            .child(text(value).font(font::DATA).color(t.text))
            .child(status(t, Tone::Success, "fits"))
    };
    vec![
        heading(t, "Will it fit?"),
        line("Graphics memory", "1.1 of 19.2 GiB"),
        line("Memory (RAM)", "4.1 of 19.0 GiB"),
        line("Disk", "0.5 GB · result only"),
        note(
            t,
            "Your 134 frames (16.4 GB once decoded) do not fit in memory at once, so they are \
             processed in 18 bands. The result is identical; it only reads the disk a little \
             more.",
        ),
        expander(
            t,
            "Details",
            "Buffers, staging, bands and chunks, CUDA context — every figure with its source.",
        ),
    ]
}

fn run(t: &Theme) -> El {
    button::<State>(t, "run", "Run stack", ButtonKind::Primary, true, |_| {}).w_full()
}

fn column(t: &Theme, step: &str, title: &str, mut body: Vec<El>) -> El {
    let mut c = col()
        .w(533.0)
        .h_full()
        .gap(10.0)
        .padding(16.0)
        .fill(t.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .clip_rounded(0.0)
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(
                    el().size(24.0, 24.0)
                        .radius(12.0)
                        .border(1.5, t.accent)
                        .center()
                        .child(text(step).font(font::LABEL).color(t.accent)),
                )
                .child(text(title).font(font::TITLE).color(t.text)),
        );
    for b in body.drain(..) {
        c = c.child(b);
    }
    c
}

fn page(t: &Theme, banner_text: &str, cols: [El; 3]) -> El {
    let [a, b, c] = cols;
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
                .px(16.0)
                .py(8.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
                .child(text(banner_text).font(font::LABEL).color(t.text2)),
        )
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(a)
                .child(b)
                .child(c),
        )
}

// ---------- A · a sentence under every setting ----------

fn inline_choice(t: &Theme, key: &str, c: &Choice) -> Vec<El> {
    vec![
        label_row(t, c.label, recommended(t, c.options[c.recommended])),
        options(t, key, c),
        note(t, c.help),
    ]
}

pub fn inline(t: &Theme, _s: &State) -> El {
    let mut align = Vec::new();
    for (i, c) in ALIGN.iter().enumerate() {
        align.extend(inline_choice(t, &format!("a{i}"), c));
    }
    let mut stack = inline_choice(t, "s0", &STACK[0]);
    stack.extend(kappa(t));
    stack.push(note(t, KAPPA_HELP));
    stack.extend(inline_choice(t, "s1", &STACK[1]));
    stack.extend(plain_resources(t));
    stack.push(run(t));
    let mut develop = Vec::new();
    for (i, c) in DEVELOP.iter().enumerate() {
        develop.extend(inline_choice(t, &format!("d{i}"), c));
    }
    develop.push(heading(t, "Essentials"));
    for (i, n) in DEVELOP_NUMBERS.iter().enumerate() {
        develop.push(number(t, &format!("dn{i}"), n));
        develop.push(note(t, n.help));
    }
    develop.push(expander(t, "Advanced settings", ADVANCED));
    page(
        t,
        "A · A sentence under every setting, always visible · ✓ marks the recommended choice",
        [
            column(t, "4", "Align", align),
            column(t, "5", "Stack", stack),
            column(t, "6", "Develop", develop),
        ],
    )
}

// ---------- B · a "?" beside each label ----------

fn info_button(t: &Theme, open: bool) -> El {
    el().size(18.0, 18.0)
        .radius(9.0)
        .fill(if open { t.accent } else { t.panel.alpha(0.0) })
        .border(1.0, if open { t.accent } else { t.text2 })
        .center()
        .child(
            text("?")
                .font(font::LABEL)
                .color(if open { t.on_accent } else { t.text2 }),
        )
}

fn popover(t: &Theme, title: &str, body: &str) -> El {
    col()
        .w_full()
        .gap(4.0)
        .padding(12.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.accent.alpha(0.6))
        .child(text(title).font(font::BODY_STRONG).color(t.text))
        .child(note(t, body))
        .child(
            text("Shown on hover or click · Esc closes")
                .font(font::LABEL)
                .color(t.text2),
        )
}

fn tip_choice(t: &Theme, key: &str, c: &Choice, open: bool) -> Vec<El> {
    let right = row()
        .gap(8.0)
        .items_center()
        .child(
            text(format!("✓ {}", c.options[c.recommended]))
                .font(font::LABEL)
                .color(t.text2),
        )
        .child(info_button(t, open));
    let mut v = vec![label_row(t, c.label, right)];
    if open {
        v.push(popover(t, c.label, c.help));
    }
    v.push(options(t, key, c));
    v
}

fn tip_number(t: &Theme, key: &str, n: &Number) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(number(t, key, n).grow(1.0))
        .child(info_button(t, false))
}

pub fn tooltips(t: &Theme, _s: &State) -> El {
    let mut align = Vec::new();
    for (i, c) in ALIGN.iter().enumerate() {
        align.extend(tip_choice(t, &format!("a{i}"), c, i == 2));
    }
    let mut stack = tip_choice(t, "s0", &STACK[0], false);
    for k in kappa(t) {
        stack.push(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(k.grow(1.0))
                .child(info_button(t, false)),
        );
    }
    stack.extend(tip_choice(t, "s1", &STACK[1], false));
    stack.extend(plain_resources(t));
    stack.push(run(t));
    let mut develop = Vec::new();
    for (i, c) in DEVELOP.iter().enumerate() {
        develop.extend(tip_choice(t, &format!("d{i}"), c, i == 0));
    }
    develop.push(heading(t, "Essentials"));
    for (i, n) in DEVELOP_NUMBERS.iter().enumerate() {
        develop.push(tip_number(t, &format!("dn{i}"), n));
    }
    develop.push(expander(t, "Advanced settings", ADVANCED));
    page(
        t,
        "B · A \"?\" beside each setting opens its explanation (two shown open) · ✓ names the \
         recommended choice",
        [
            column(t, "4", "Align", align),
            column(t, "5", "Stack", stack),
            column(t, "6", "Develop", develop),
        ],
    )
}

// ---------- C · Simple / Expert ----------

fn mode(t: &Theme, key: &str) -> El {
    segmented::<State, u8>(t, key, &[(0, "Simple"), (1, "Expert")], 0, |_, _| {})
}

fn plan_card(t: &Theme, title: &str, items: &[&str]) -> El {
    let mut c = col()
        .w_full()
        .gap(6.0)
        .padding(12.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(status(t, Tone::Success, "Recommended settings"))
                .child(el().grow(1.0)),
        )
        .child(text(title).font(font::BODY_STRONG).color(t.text));
    for i in items {
        c = c.child(
            row()
                .w_full()
                .gap(8.0)
                .child(text("•").font(font::BODY).color(t.accent))
                .child(text(*i).font(font::BODY).color(t.text).wrap().grow(1.0)),
        );
    }
    c
}

fn to_expert(t: &Theme, what: &str) -> El {
    row()
        .w_full()
        .items_center()
        .child(note(t, what).grow(1.0))
        .child(button::<State>(
            t,
            "exp",
            "All settings",
            ButtonKind::Secondary,
            true,
            |_| {},
        ))
}

pub fn simple_expert(t: &Theme, _s: &State) -> El {
    let align = vec![
        mode(t, "m-a"),
        plan_card(
            t,
            "What will be done",
            &[
                "Frames lined up on their stars (shift, rotation, slight zoom).",
                "Colour rebuilt at full resolution.",
                "Brightness and sky level matched between frames.",
                "Cleaner frames count more.",
                "Frames that cannot be lined up are left out and listed.",
            ],
        ),
        to_expert(t, "6 settings, each explained, in Expert."),
    ];
    let mut stack = vec![
        mode(t, "m-s"),
        plan_card(
            t,
            "What will be done",
            &[
                "Frames combined pixel by pixel, dropping satellites, cosmic rays and hot \
                 pixels (sigma clipping, κ 3).",
                "Computed on the graphics card.",
            ],
        ),
        to_expert(t, "Combination, rejection strictness and device in Expert."),
    ];
    stack.extend(plain_resources(t));
    stack.push(run(t));
    let mut develop = vec![
        mode(t, "m-d"),
        plan_card(
            t,
            "Measured on your image",
            &[
                "Curved gradient removed, sky neutralised.",
                "Star colours calibrated on the stars themselves.",
                "Dark sky (level 0.04), stars reduced by half.",
            ],
        ),
        heading(t, "Adjust the look"),
    ];
    for (i, n) in DEVELOP_NUMBERS.iter().enumerate() {
        develop.push(number(t, &format!("dn{i}"), n));
        develop.push(note(t, n.help));
    }
    develop.push(metric_row(
        t,
        "Starting point",
        "automatic, from the measurements",
        Tone::Neutral,
    ));
    develop.push(to_expert(
        t,
        "Background, deconvolution, banding, curves… in Expert.",
    ));
    page(
        t,
        "C · Simple shows what will be done and only the essentials; Expert shows every setting \
         with its sentence (as A)",
        [
            column(t, "4", "Align", align),
            column(t, "5", "Stack", stack),
            column(t, "6", "Develop", develop),
        ],
    )
}
