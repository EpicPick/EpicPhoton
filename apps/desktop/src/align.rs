//! The Align step: settings of the preparation, Simple or Expert (ADR-004, ADR-008).

use crate::state::App;
use crate::steps::{name, note, scroll};
use photon_app::prepare::Weighting;
use photon_processing::DemosaicMethod;
use photon_registration::{Interpolation, TransformKind};
use photon_ui::{
    ButtonKind, Theme, button, font, help_text, mode_switch, section, segmented, setting_header,
    summary_card,
};
use rune::{El, col, row, text};

/// One setting in Expert mode: its name with the recommended choice, the control, its sentence.
fn guided(t: &Theme, label: &str, recommended: &str, control: El, help: &str) -> [El; 3] {
    [
        setting_header(t, label, Some(recommended)),
        control,
        help_text(t, help),
    ]
}

/// Simple mode: what the preparation will do with the current settings.
fn plan(s: &App) -> Vec<String> {
    let p = &s.work.prep;
    let mut v = Vec::new();
    if s.work.align {
        v.push(match p.transform {
            TransformKind::Similarity => {
                "Frames lined up on their stars (shift, rotation, slight zoom).".to_string()
            }
            TransformKind::Affine => "Frames lined up on their stars, shear corrected too.".into(),
        });
    } else {
        v.push("Frames stacked as they are, without alignment.".into());
    }
    if s.has_cfa() {
        v.push(match p.demosaic {
            DemosaicMethod::Bilinear => "Colour rebuilt at full resolution.".into(),
            DemosaicMethod::SuperPixel => {
                "Colour rebuilt from 2×2 blocks (half resolution, nothing invented).".into()
            }
        });
    }
    if p.normalize {
        v.push("Brightness and sky level matched between frames.".into());
    }
    if p.weighting == Weighting::Noise {
        v.push("Cleaner frames count more.".into());
    }
    if s.work.align {
        v.push("Frames that cannot be lined up are left out and listed.".into());
    }
    v
}

fn expert_settings(t: &Theme, s: &App) -> Vec<El> {
    let p = &s.work.prep;
    let mut v = Vec::new();
    v.extend(guided(
        t,
        "Registration",
        "Register",
        segmented::<App, bool>(
            t,
            "align-on",
            &[(true, "Register"), (false, "Stack as is")],
            s.work.align,
            |s, v| {
                s.work.align = v;
                s.replan();
            },
        ),
        "Lines the frames up on their stars. Needed as soon as the mount drifted or dithered; \
         \"as is\" only for frames already aligned.",
    ));
    if s.work.align {
        v.extend(guided(
            t,
            "Transform",
            "Similarity",
            segmented::<App, TransformKind>(
                t,
                "align-kind",
                &[
                    (TransformKind::Similarity, "Similarity"),
                    (TransformKind::Affine, "Affine"),
                ],
                p.transform,
                |s, v| {
                    s.work.prep.transform = v;
                    s.replan();
                },
            ),
            "Similarity: shift, rotation and a slight zoom, the normal case. Affine also corrects \
             shear: for distorting optics or frames from two instruments.",
        ));
        v.extend(guided(
            t,
            "Interpolation",
            "Lanczos-3",
            segmented::<App, Interpolation>(
                t,
                "align-interp",
                &[
                    (Interpolation::Lanczos3, "Lanczos-3"),
                    (Interpolation::Bilinear, "Bilinear"),
                ],
                p.interpolation,
                |s, v| {
                    s.work.prep.interpolation = v;
                    s.replan();
                },
            ),
            "How pixels are recomputed when a frame moves. Lanczos keeps stars small; bilinear is \
             softer (slightly larger stars, slightly smoother noise).",
        ));
        v.push(setting_header(t, "Reference", None));
        v.push(help_text(
            t,
            match &p.reference {
                Some(r) => format!(
                    "{} (chosen in Analyze): every frame is lined up on it.",
                    name(r)
                ),
                None => "Automatic: the sharpest frame (most stars per FWHM²); every frame is \
                         lined up on it."
                    .into(),
            },
        ));
    }
    if s.has_cfa() {
        v.extend(guided(
            t,
            "Colour reconstruction",
            "Bilinear",
            segmented::<App, DemosaicMethod>(
                t,
                "demosaic",
                &[
                    (DemosaicMethod::Bilinear, "Bilinear"),
                    (DemosaicMethod::SuperPixel, "Super-pixel"),
                ],
                p.demosaic,
                |s, v| {
                    s.work.prep.demosaic = v;
                    s.replan();
                },
            ),
            "Colour cameras only. Bilinear keeps the full resolution; super-pixel halves it but \
             invents no value.",
        ));
    }
    v.extend(guided(
        t,
        "Normalisation",
        "Normalise",
        segmented::<App, bool>(
            t,
            "normalize",
            &[(true, "Normalise"), (false, "No normalisation")],
            p.normalize,
            |s, v| {
                s.work.prep.normalize = v;
                s.replan();
            },
        ),
        "Brings every frame to the same brightness and sky level (haze, Moon, changing \
         transparency). Leave it on.",
    ));
    v.extend(guided(
        t,
        "Weights",
        "Noise weights",
        segmented::<App, Weighting>(
            t,
            "weights",
            &[
                (Weighting::Noise, "Noise weights"),
                (Weighting::Equal, "Equal weights"),
            ],
            p.weighting,
            |s, v| {
                s.work.prep.weighting = v;
                s.replan();
            },
        ),
        "Cleaner frames count more in the result. Equal: every frame counts the same.",
    ));
    v
}

pub fn align(t: &Theme, s: &App) -> El {
    let settings = if s.work.expert {
        expert_settings(t, s)
    } else {
        vec![
            summary_card(
                t,
                "align-plan",
                "Recommended settings",
                "What will be done",
                &plan(s),
            ),
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(help_text(t, "Every setting, each explained, in Expert.").grow(1.0))
                .child(button::<App>(
                    t,
                    "align-expert",
                    "All settings",
                    ButtonKind::Secondary,
                    true,
                    |s| s.work.expert = true,
                )),
        ]
    };
    let mut view = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Align").font(font::TITLE).color(t.text))
        .child(mode_switch::<App>(
            t,
            "align-mode",
            s.work.expert,
            |s, v| s.work.expert = v,
        ))
        .child(section(t, "align-set", "Settings", settings));
    if s.prepare_options().is_none() {
        view = view.child(note(
            t,
            "Nothing to prepare: the stack combines the sources directly.",
        ));
    }
    if let Some((reports, reference)) = &s.work.reports {
        let ok = reports.iter().filter(|r| r.excluded.is_none()).count();
        let mut rows = vec![note(
            t,
            format!(
                "{ok} of {} lights stacked · reference {}",
                reports.len(),
                name(reference)
            ),
        )];
        for r in reports {
            let line = match (&r.excluded, &r.registration) {
                (Some(e), _) => format!("✗ {} — {e}", name(&r.path)),
                (None, Some(reg)) => {
                    let (_, rot) = reg.transform.scale_rotation();
                    format!(
                        "{} {} — {} stars · rms {:.2} px · Δ {:+.1}, {:+.1} px · {:+.2}° · w {:.2}",
                        if r.reference { "★" } else { "✓" },
                        name(&r.path),
                        reg.matches,
                        reg.rms,
                        reg.transform.tx,
                        reg.transform.ty,
                        rot,
                        r.weight
                    )
                }
                (None, None) => format!("✓ {} — w {:.2}", name(&r.path), r.weight),
            };
            rows.push(
                text(line)
                    .font(font::LABEL)
                    .color(if r.excluded.is_some() {
                        t.danger
                    } else {
                        t.text
                    })
                    .w_full()
                    .wrap(),
            );
        }
        view = view.child(section(t, "align-report", "Last stack", rows));
    }
    scroll(view)
}
