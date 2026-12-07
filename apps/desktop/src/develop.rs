//! The Develop step: background, detail and noise, tone and colour; Simple or Expert
//! (ADR-004, amendment 2026-12-02). Simple says what the automatic settings do and shows the
//! essentials; Expert shows every setting with its explanation. "Live preview" renders after
//! every edit (default); unticked, edits wait for "Render preview".

use crate::state::App;
use crate::steps::{name, note};
use photon_processing::background::SurfaceDegree;
use photon_processing::develop::{BackgroundModel, DevelopParams, StretchMode};
use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, checkbox, font, help_text, mode_switch, section,
    segmented, status, stepper, summary_card,
};
use rune::{El, GrowthSpec, ScrollSpec, col, row, text};

/// Stretch settings read from the current mode: (target, linked, colour-preserving, adaptive,
/// black point).
fn stretch_of(d: &DevelopParams) -> (f32, bool, bool, bool, f32) {
    match d.stretch {
        StretchMode::Asinh {
            target,
            adaptive,
            shadows_sigma,
        } => (target, false, true, adaptive, shadows_sigma),
        StretchMode::Auto {
            target,
            linked,
            shadows_sigma,
        } => (target, linked, false, false, shadows_sigma),
        StretchMode::Manual { .. } => (0.12, false, false, false, -2.8),
    }
}

fn noise_stepper(t: &Theme, d: &DevelopParams) -> El {
    stepper::<App>(
        t,
        "dev-noise",
        "Noise reduction",
        f64::from(d.noise_reduction),
        format!("{:.0} %", d.noise_reduction * 100.0),
        0.0,
        1.0,
        0.1,
        |s, v| {
            s.work.develop.noise_reduction = v as f32;
            s.develop_preview();
        },
    )
}

fn stars_stepper(t: &Theme, d: &DevelopParams) -> El {
    stepper::<App>(
        t,
        "dev-stars",
        "Star reduction",
        f64::from(d.star_reduction),
        if d.star_reduction == 0.0 {
            "Off".into()
        } else {
            format!("{:.0} %", d.star_reduction * 100.0)
        },
        0.0,
        1.0,
        0.1,
        |s, v| {
            s.work.develop.star_reduction = v as f32;
            s.develop_preview();
        },
    )
}

fn target_stepper(t: &Theme, target: f32, adaptive: bool) -> El {
    stepper::<App>(
        t,
        "dev-target",
        if adaptive {
            "Minimum background level"
        } else {
            "Background level"
        },
        f64::from(target),
        format!("{target:.2}"),
        0.02,
        0.4,
        0.02,
        |s, v| {
            if let StretchMode::Asinh { target, .. } | StretchMode::Auto { target, .. } =
                &mut s.work.develop.stretch
            {
                *target = v as f32;
            }
            s.develop_preview();
        },
    )
}

fn saturation_stepper(t: &Theme, d: &DevelopParams) -> El {
    stepper::<App>(
        t,
        "dev-sat",
        "Saturation",
        f64::from(d.saturation),
        format!("{:.1}×", d.saturation),
        0.0,
        3.0,
        0.1,
        |s, v| {
            s.work.develop.saturation = v as f32;
            s.develop_preview();
        },
    )
}

const NOISE_HELP: &str = "Smooths the grain. Too strong looks plastic.";
const STARS_HELP: &str = "Makes stars smaller so the nebula stands out; they do not disappear.";
const TARGET_HELP: &str = "How bright the empty sky is after stretching (0.04: a dark sky).";
const SATURATION_HELP: &str = "How vivid the colours are.";

/// Live preview tick box, the "Render preview" button and whether the picture is up to date.
fn render_row(t: &Theme, s: &App) -> El {
    let state = if s.work.developing {
        status(t, Tone::Accent, "Rendering…")
    } else if s.work.preview_stale {
        status(t, Tone::Warning, "Changes not rendered yet")
    } else {
        status(t, Tone::Success, "Up to date")
    };
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    checkbox::<App>(
                        t,
                        "dev-live",
                        "Live preview",
                        s.work.live_preview,
                        true,
                        |s, on| {
                            s.work.live_preview = on;
                            if on && s.work.preview_stale {
                                s.render_preview();
                            }
                        },
                    )
                    .grow(1.0),
                )
                .child(button::<App>(
                    t,
                    "dev-render",
                    "Render preview",
                    if s.work.preview_stale {
                        ButtonKind::Primary
                    } else {
                        ButtonKind::Secondary
                    },
                    true,
                    |s| s.render_preview(),
                )),
        )
        .child(state)
}

/// Simple mode: what the current (automatic) settings do, in plain words.
fn plan(d: &DevelopParams, colour: bool) -> Vec<String> {
    let (target, _, colour_curve, _, _) = stretch_of(d);
    let mut v = vec![match d.background {
        BackgroundModel::None => "Sky background left as it is.".to_string(),
        BackgroundModel::SubtractGradient(SurfaceDegree::Linear) => {
            "Light-pollution gradient removed.".into()
        }
        BackgroundModel::SubtractGradient(_) => "Curved light-pollution gradient removed.".into(),
        BackgroundModel::DivideVignetting(_) => "Darker corners (vignetting) corrected.".into(),
    }];
    if colour {
        if d.neutralize_background {
            v.push("Empty sky made neutral grey.".into());
        }
        v.push(if d.color_calibration {
            "Star colours calibrated on the stars themselves.".into()
        } else {
            "Colour balance set by hand.".into()
        });
    }
    v.push(format!(
        "{} stretch, sky level {target:.2}{}.",
        if colour_curve {
            "Colour-preserving"
        } else {
            "Classic"
        },
        if target <= 0.06 { " (dark sky)" } else { "" }
    ));
    if d.star_reduction > 0.0 {
        v.push(format!(
            "Stars reduced by {:.0} %.",
            d.star_reduction * 100.0
        ));
    }
    if d.deconvolution > 0 {
        v.push(format!(
            "Stars and detail sharpened ({} deconvolution iterations).",
            d.deconvolution
        ));
    }
    v
}

fn essentials(t: &Theme, s: &App, colour: bool) -> Vec<El> {
    let d = &s.work.develop;
    let (target, _, _, adaptive, _) = stretch_of(d);
    let mut v = vec![
        noise_stepper(t, d),
        help_text(t, NOISE_HELP),
        stars_stepper(t, d),
        help_text(t, STARS_HELP),
        target_stepper(t, target, adaptive),
        help_text(t, TARGET_HELP),
    ];
    if colour {
        v.push(saturation_stepper(t, d));
        v.push(help_text(t, SATURATION_HELP));
    }
    v.push(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                help_text(
                    t,
                    "Background, deconvolution, banding, curves and the rest in Expert.",
                )
                .grow(1.0),
            )
            .child(button::<App>(
                t,
                "dev-expert",
                "All settings",
                ButtonKind::Secondary,
                true,
                |s| s.work.expert = true,
            )),
    );
    v
}

fn background_controls(t: &Theme, d: &DevelopParams, colour: bool) -> Vec<El> {
    let mut v = vec![
        segmented::<App, BackgroundModel>(
            t,
            "dev-bg",
            &[
                (BackgroundModel::None, "None"),
                (
                    BackgroundModel::SubtractGradient(SurfaceDegree::Linear),
                    "Gradient",
                ),
                (
                    BackgroundModel::SubtractGradient(SurfaceDegree::Quadratic),
                    "Curved",
                ),
                (
                    BackgroundModel::DivideVignetting(SurfaceDegree::Quadratic),
                    "Vignetting",
                ),
            ],
            d.background,
            |s, v| {
                s.work.develop.background = v;
                s.develop_preview();
            },
        ),
        help_text(
            t,
            "Removes light pollution, Moon glow and horizon gradients: a smooth surface fitted \
             on empty sky. Gradient: a flat slope; Curved: the usual case; Vignetting: darker \
             corners when you have no flats.",
        ),
    ];
    if colour {
        v.push(segmented::<App, bool>(
            t,
            "dev-neutral",
            &[(false, "Keep sky colour"), (true, "Neutralise sky")],
            d.neutralize_background,
            |s, v| {
                s.work.develop.neutralize_background = v;
                s.develop_preview();
            },
        ));
        v.push(help_text(
            t,
            "Neutralise turns the empty sky neutral grey instead of orange or green.",
        ));
    }
    v
}

pub fn develop(t: &Theme, s: &App) -> El {
    let mut view = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Develop").font(font::TITLE).color(t.text));
    let Some((src, _)) = &s.work.source else {
        return view
            .child(note(
                t,
                "Run a stack first. Develop works on a copy of the linear result: the stacked FITS is never modified.",
            ))
            .w_full();
    };
    let d = &s.work.develop;
    let colour = s
        .preview
        .as_ref()
        .is_some_and(|p| p.linear.geometry.channels == 3);
    view = view
        .child(mode_switch::<App>(t, "dev-mode", s.work.expert, |s, v| {
            s.work.expert = v
        }))
        .child(render_row(t, s))
        .child(note(
            t,
            format!(
                "Developing {} · the linear stack stays untouched.",
                name(src)
            ),
        ));
    // Dual-band (ADR-013): its card and controls; Gaia colours describe broadband light and
    // are not offered then.
    let dual = s.dual_band_shown();
    for e in crate::dual_band::panel(t, s) {
        view = view.child(e);
    }
    if s.work.expert {
        view = view.child(section(
            t,
            "dev-bgs",
            "Background",
            background_controls(t, d, colour),
        ));
        if colour && !dual {
            view = view.child(crate::colour::section_of(t, s));
        }
        view = view
            .child(section(
                t,
                "dev-detail",
                "Detail and noise",
                detail_controls(t, s),
            ))
            .child(section(
                t,
                "dev-tone",
                "Tone and colour",
                tone_controls(t, s, colour),
            ))
            .child(crate::develop_tools::curves_section(t, s));
    } else {
        view = view
            .child(summary_card(
                t,
                "dev-plan",
                "Automatic settings",
                "Measured on your image",
                &plan(d, colour),
            ))
            .child(section(
                t,
                "dev-look",
                "Adjust the look",
                essentials(t, s, colour),
            ));
        if colour && !dual {
            view = view.child(crate::colour::section_of(t, s));
        }
    }
    view = view
        .child(crate::develop_tools::history_section(t, s))
        .child(
            row()
                .gap(8.0)
                .child(button::<App>(
                    t,
                    "dev-png",
                    "Export PNG 16-bit",
                    ButtonKind::Primary,
                    true,
                    |s| s.develop_export("png"),
                ))
                .child(button::<App>(
                    t,
                    "dev-tif",
                    "Export TIFF 16-bit",
                    ButtonKind::Secondary,
                    true,
                    |s| s.develop_export("tif"),
                ))
                .child(button::<App>(
                    t,
                    "dev-reset",
                    "Reset",
                    ButtonKind::Ghost,
                    true,
                    |s| {
                        s.reset_develop();
                        s.develop_preview();
                    },
                )),
        );
    if let Some((tone, msg)) = &s.work.status {
        view = view.child(banner(t, "dev-status", *tone, "Develop", msg));
    }
    // Captures: EPICPHOTON_DEMO_PANEL_BOTTOM shows the end of the panel (curves, history).
    static BOTTOM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let bottom = *BOTTOM.get_or_init(|| std::env::var_os("EPICPHOTON_DEMO_PANEL_BOTTOM").is_some());
    view.growth(GrowthSpec::default())
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: bottom,
        })
}

fn tone_controls(t: &Theme, s: &App, colour: bool) -> Vec<El> {
    let d = &s.work.develop;
    let (target, linked, colour_curve, adaptive, shadows) = stretch_of(d);
    let mut tone = vec![
        segmented::<App, bool>(
            t,
            "dev-curve",
            &[(true, "Colour-preserving"), (false, "Classic")],
            colour_curve,
            |s, v| {
                let target = match s.work.develop.stretch {
                    StretchMode::Asinh { target, .. } | StretchMode::Auto { target, .. } => target,
                    StretchMode::Manual { .. } => 0.12,
                };
                s.work.develop.stretch = if v {
                    StretchMode::Asinh {
                        target,
                        shadows_sigma: -2.8,
                        adaptive: true,
                    }
                } else {
                    StretchMode::Auto {
                        target,
                        shadows_sigma: -2.8,
                        linked: false,
                    }
                };
                s.develop_preview();
            },
        ),
        help_text(
            t,
            "How faint parts are made visible (the stretch). Colour-preserving keeps the real \
             colours of stars and nebula; Classic stretches each channel: more contrast, but \
             stars turn white.",
        ),
    ];
    if colour_curve {
        tone.push(segmented::<App, bool>(
            t,
            "dev-adaptive",
            &[(true, "Lift faint signal"), (false, "Fixed level")],
            adaptive,
            |s, v| {
                if let StretchMode::Asinh { adaptive, .. } = &mut s.work.develop.stretch {
                    *adaptive = v;
                }
                s.develop_preview();
            },
        ));
        tone.push(help_text(
            t,
            "Lift brightens the faint parts automatically; Fixed applies the level you set.",
        ));
    } else {
        tone.push(segmented::<App, bool>(
            t,
            "dev-linked",
            &[(false, "Per channel"), (true, "Linked")],
            linked,
            |s, v| {
                if let StretchMode::Auto { linked, .. } = &mut s.work.develop.stretch {
                    *linked = v;
                }
                s.develop_preview();
            },
        ));
        tone.push(help_text(
            t,
            "Per channel neutralises a colour cast; Linked keeps the original balance.",
        ));
    }
    tone.push(stepper::<App>(
        t,
        "dev-shadows",
        "Black point (sky σ)",
        f64::from(shadows),
        format!("{shadows:+.1} σ"),
        -5.0,
        0.0,
        0.2,
        |s, v| {
            if let StretchMode::Asinh { shadows_sigma, .. }
            | StretchMode::Auto { shadows_sigma, .. } = &mut s.work.develop.stretch
            {
                *shadows_sigma = v as f32;
            }
            s.develop_preview();
        },
    ));
    tone.push(help_text(
        t,
        "Where the sky turns black. Lower: a darker sky, but faint nebulosity can be lost.",
    ));
    tone.push(target_stepper(t, target, adaptive));
    tone.push(help_text(t, TARGET_HELP));
    if colour {
        tone.push(saturation_stepper(t, d));
        tone.push(help_text(t, SATURATION_HELP));
        tone.push(stepper::<App>(
            t,
            "dev-scnr",
            "Green noise (SCNR)",
            f64::from(d.scnr),
            format!("{:.0} %", d.scnr * 100.0),
            0.0,
            1.0,
            0.1,
            |s, v| {
                s.work.develop.scnr = v as f32;
                s.develop_preview();
            },
        ));
        tone.push(help_text(
            t,
            "Removes a green cast, rarely natural in deep-sky images.",
        ));
    }
    // With a dual-band filter the white balance is the OIII strength (Gases section).
    if colour && !s.dual_band_shown() {
        tone.push(stepper::<App>(
            t,
            "dev-wbr",
            "Red balance",
            f64::from(d.white_balance[0]),
            format!("{:.2}×", d.white_balance[0]),
            0.5,
            2.0,
            0.05,
            |s, v| {
                s.work.develop.white_balance[0] = v as f32;
                s.develop_preview();
            },
        ));
        tone.push(stepper::<App>(
            t,
            "dev-wbb",
            "Blue balance",
            f64::from(d.white_balance[2]),
            format!("{:.2}×", d.white_balance[2]),
            0.5,
            2.0,
            0.05,
            |s, v| {
                s.work.develop.white_balance[2] = v as f32;
                s.develop_preview();
            },
        ));
        tone.push(help_text(
            t,
            "Colour balance by hand, on top of the calibration (1.00: unchanged).",
        ));
    }
    tone
}

fn detail_controls(t: &Theme, s: &App) -> Vec<El> {
    let d = &s.work.develop;
    let colour = s
        .preview
        .as_ref()
        .is_some_and(|p| p.linear.geometry.channels == 3);
    let mut v = vec![
        noise_stepper(t, d),
        help_text(t, NOISE_HELP),
        stepper::<App>(
            t,
            "dev-sharp",
            "Detail and local contrast",
            f64::from(d.detail),
            format!("{:.1}", d.detail),
            0.0,
            2.0,
            0.2,
            |s, v| {
                s.work.develop.detail = v as f32;
                s.develop_preview();
            },
        ),
        help_text(
            t,
            "Brings out the structure of the nebula, leaving the stars alone.",
        ),
        stars_stepper(t, d),
        help_text(t, STARS_HELP),
        stepper::<App>(
            t,
            "dev-deconv",
            "Deconvolution (iterations, PSF from the stars)",
            f64::from(d.deconvolution),
            if d.deconvolution == 0 {
                "Off".into()
            } else {
                d.deconvolution.to_string()
            },
            0.0,
            100.0,
            5.0,
            |s, v| {
                s.work.develop.deconvolution = v.round() as u32;
                s.develop_preview();
            },
        ),
        help_text(
            t,
            "Tightens stars and sharpens detail, measuring the blur on the stars themselves. \
             More iterations: sharper, with a risk of artefacts.",
        ),
        segmented::<App, bool>(
            t,
            "dev-band",
            &[(true, "Remove banding"), (false, "Keep rows/columns")],
            d.remove_banding,
            |s, v| {
                s.work.develop.remove_banding = v;
                s.develop_preview();
            },
        ),
        help_text(
            t,
            "Erases the faint horizontal or vertical stripes some sensors leave.",
        ),
    ];
    if colour {
        v.push(segmented::<App, bool>(
            t,
            "dev-starcol",
            &[(true, "Star colour calibration"), (false, "Manual balance")],
            d.color_calibration,
            |s, v| {
                s.work.develop.color_calibration = v;
                s.develop_preview();
            },
        ));
        v.push(help_text(
            t,
            "Sets the colour balance so that average stars are white. Manual: red and blue \
             balance by hand (Tone and colour).",
        ));
        v.push(segmented::<App, bool>(
            t,
            "dev-align",
            &[(true, "Align colour planes"), (false, "Planes as stacked")],
            d.align_channels,
            |s, v| {
                s.work.develop.align_channels = v;
                s.develop_preview();
            },
        ));
        v.push(help_text(
            t,
            "Lines red, green and blue up with each other: no coloured fringes around stars.",
        ));
    }
    v
}
