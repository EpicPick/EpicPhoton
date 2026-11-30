//! Panels of the Analyse, Align and Develop steps.

use crate::state::{App, JobKind};
use photon_app::prepare::Weighting;
use photon_app::{FrameRow, JobState};
use photon_core::units::duration;
use photon_processing::DemosaicMethod;
use photon_processing::background::SurfaceDegree;
use photon_processing::develop::{BackgroundModel, StretchMode};
use photon_registration::{Interpolation, TransformKind};
use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, font, metric_row, progress, section, segmented,
    stepper,
};
use rune::{El, GrowthSpec, ScrollSpec, col, row, text};
use std::path::Path;

fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn scroll(view: El) -> El {
    view.h_full().min_h(0.0).scroll(ScrollSpec {
        stick_bottom: false,
    })
}

fn note(t: &Theme, s: impl Into<String>) -> El {
    text(s.into())
        .font(font::LABEL)
        .color(t.text2)
        .w_full()
        .wrap()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn job_progress(t: &Theme, s: &App, kind: JobKind, key: &str) -> Option<El> {
    let j = s
        .job
        .as_ref()
        .filter(|j| j.kind == kind && !j.state.is_terminal())?;
    let p = j.progress.as_ref();
    let frac = p.map_or(0.0, |p| p.done_units as f32 / p.total_units.max(1) as f32);
    let label = match p {
        Some(p) => format!(
            "{} · {}/{}{}",
            p.stage.as_deref().unwrap_or(j.state.label()),
            p.done_units,
            p.total_units,
            p.eta_s
                .map(|e| format!(" · ETA {}", duration(e)))
                .unwrap_or_default()
        ),
        None => j.state.label().into(),
    };
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(text(label).font(font::LABEL).color(t.text2))
            .child(progress(t, key, frac, Tone::Accent))
            .child(button::<App>(
                t,
                &format!("{key}-cancel"),
                "Cancel",
                ButtonKind::Secondary,
                j.state != JobState::Cancelling,
                App::cancel_job,
            )),
    )
}

pub fn analyze(t: &Theme, s: &App) -> El {
    let mut view = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Analyze").font(font::TITLE).color(t.text))
        .child(note(
            t,
            "Stars, FWHM, eccentricity, background and noise of every light, measured after calibration (and demosaicing for colour sensors).",
        ));
    match job_progress(t, s, JobKind::Analysis, "analysis") {
        Some(p) => view = view.child(p),
        None => {
            view = view.child(row().child(button::<App>(
                t,
                "analyze",
                &format!("Analyse {} lights", s.frames.len()),
                ButtonKind::Primary,
                !s.job_running() && !s.frames.is_empty(),
                App::analyze_frames,
            )))
        }
    }
    if let Some(j) = s
        .job
        .as_ref()
        .filter(|j| j.kind == JobKind::Analysis && j.state == JobState::Failed)
    {
        view = view.child(banner(
            t,
            "an-err",
            Tone::Danger,
            "Analysis failed",
            j.error.as_deref().unwrap_or(""),
        ));
    }
    let a = &s.work.analysis;
    if a.is_empty() {
        return scroll(view);
    }
    let fwhm = median(a.iter().map(|(_, m)| m.median_fwhm).collect());
    let stars = median(a.iter().map(|(_, m)| m.stars as f64).collect());
    view = view.child(section(
        t,
        "an-summary",
        "Session",
        vec![
            metric_row(t, "Median FWHM", format!("{fwhm:.2} px"), Tone::Neutral),
            metric_row(
                t,
                "Median stars per frame",
                format!("{stars:.0}"),
                Tone::Neutral,
            ),
            metric_row(t, "Frames measured", a.len().to_string(), Tone::Neutral),
        ],
    ));
    let mut rows = vec![
        row()
            .w_full()
            .gap(6.0)
            .child(text("Frame").font(font::LABEL).color(t.text2).grow(1.0))
            .child(
                text("Stars · FWHM · ecc. · noise")
                    .font(font::LABEL)
                    .color(t.text2),
            ),
    ];
    for (path, m) in a {
        let reference = s.work.prep.reference.as_deref() == Some(path.as_path());
        // Text marks, not colour alone: "!" flags frames much softer or emptier than the session.
        let weak = m.median_fwhm > 1.3 * fwhm || (m.stars as f64) < 0.5 * stars;
        let mark = if reference {
            "★ "
        } else if weak {
            "! "
        } else {
            ""
        };
        rows.push(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    text(format!("{mark}{}", name(path)))
                        .font(font::LABEL)
                        .color(if weak { t.warning } else { t.text })
                        .grow(1.0)
                        .truncate(),
                )
                .child(
                    text(format!(
                        "{} · {:.2} · {:.2} · {:.1}",
                        m.stars, m.median_fwhm, m.median_eccentricity, m.noise
                    ))
                    .font(font::DATA)
                    .color(t.text2),
                ),
        );
    }
    view = view.child(section(
        t,
        "an-frames",
        "Frames  (★ reference · ! soft or few stars)",
        rows,
    ));
    let selected = s.selected.and_then(|i| match s.rows.get(i) {
        Some(FrameRow::Frame(f)) => Some(f.path.clone()),
        _ => None,
    });
    view = view.child(
        row()
            .gap(8.0)
            .child(button::<App>(
                t,
                "ref-sel",
                "Use selected frame as reference",
                ButtonKind::Secondary,
                selected.is_some() && !s.job_running(),
                move |s| {
                    let sel = s.selected.and_then(|i| match s.rows.get(i) {
                        Some(FrameRow::Frame(f)) => Some(f.path.clone()),
                        _ => None,
                    });
                    s.set_reference(sel);
                },
            ))
            .child(button::<App>(
                t,
                "ref-auto",
                "Automatic",
                ButtonKind::Ghost,
                s.work.prep.reference.is_some(),
                |s| s.set_reference(None),
            )),
    );
    scroll(view)
}

pub fn align(t: &Theme, s: &App) -> El {
    let p = &s.work.prep;
    let mut settings = vec![segmented::<App, bool>(
        t,
        "align-on",
        &[(true, "Register"), (false, "Stack as is")],
        s.work.align,
        |s, v| {
            s.work.align = v;
            s.replan();
        },
    )];
    if s.work.align {
        settings.push(segmented::<App, TransformKind>(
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
        ));
        settings.push(segmented::<App, Interpolation>(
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
        ));
        settings.push(note(
            t,
            match &p.reference {
                Some(r) => format!("Reference: {} (chosen in Analyze).", name(r)),
                None => "Reference: automatic, the frame with the most stars per FWHM².".into(),
            },
        ));
    }
    if s.has_cfa() {
        settings.push(segmented::<App, DemosaicMethod>(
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
        ));
        settings.push(note(t, p.demosaic.label()));
    }
    settings.push(segmented::<App, bool>(
        t,
        "normalize",
        &[(true, "Normalise"), (false, "No normalisation")],
        p.normalize,
        |s, v| {
            s.work.prep.normalize = v;
            s.replan();
        },
    ));
    settings.push(segmented::<App, Weighting>(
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
    ));
    let mut view = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Align").font(font::TITLE).color(t.text))
        .child(note(
            t,
            "Lights are calibrated, demosaiced, registered on a reference by star matching, reprojected with a coverage mask and normalised before stacking. Frames that cannot be registered are excluded and listed, never stacked misaligned.",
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
    let (target, linked, colour_curve, adaptive, shadows) = match d.stretch {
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
    };
    let colour = s
        .preview
        .as_ref()
        .is_some_and(|p| p.linear.geometry.channels == 3);
    let mut background = vec![segmented::<App, BackgroundModel>(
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
    )];
    background.push(note(
        t,
        "A smooth surface fitted on empty sky is subtracted (gradient) or divided out (vignetting without flats).",
    ));
    if colour {
        background.push(segmented::<App, bool>(
            t,
            "dev-neutral",
            &[(false, "Keep sky colour"), (true, "Neutralise sky")],
            d.neutralize_background,
            |s, v| {
                s.work.develop.neutralize_background = v;
                s.develop_preview();
            },
        ));
    }
    let mut tone = vec![segmented::<App, bool>(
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
    )];
    if !colour_curve {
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
    }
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
    tone.push(stepper::<App>(
        t,
        "dev-target",
        if adaptive {
            "Minimum background level"
        } else {
            "Background level"
        },
        f64::from(target),
        format!("{:.2}", target),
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
    ));
    if colour {
        tone.push(stepper::<App>(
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
        ));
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
    }
    view = view
        .child(note(
            t,
            format!(
                "Developing {} · changes preview at once; the linear stack stays untouched.",
                name(src)
            ),
        ))
        .child(section(t, "dev-bgs", "Background", background));
    if colour {
        view = view.child(crate::colour::section_of(t, s));
    }
    view = view
        .child(section(
            t,
            "dev-detail",
            "Detail and noise",
            detail_controls(t, s),
        ))
        .child(section(t, "dev-tone", "Tone and colour", tone))
        .child(crate::develop_tools::curves_section(t, s))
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

fn detail_controls(t: &Theme, s: &App) -> Vec<El> {
    let d = &s.work.develop;
    let colour = s
        .preview
        .as_ref()
        .is_some_and(|p| p.linear.geometry.channels == 3);
    let mut v = vec![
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
        ),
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
        ),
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
    }
    v
}
