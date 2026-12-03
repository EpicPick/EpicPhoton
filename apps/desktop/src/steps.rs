//! Panels of the Analyse, Align and Develop steps.

use crate::state::{App, JobKind};
use photon_app::{FrameRow, JobState};
use photon_core::units::duration;
use photon_ui::{ButtonKind, Theme, Tone, banner, button, font, metric_row, progress, section};
use rune::{El, ScrollSpec, col, row, text};
use std::path::Path;

pub(crate) fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(crate) fn scroll(view: El) -> El {
    view.h_full().min_h(0.0).scroll(ScrollSpec {
        stick_bottom: false,
    })
}

pub(crate) fn note(t: &Theme, s: impl Into<String>) -> El {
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
