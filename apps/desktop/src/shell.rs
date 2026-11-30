//! Window frame: top bar, pipeline rail, status bar.

use crate::state::{App, ImportState, Step, Tab};
use photon_app::JobState;
use photon_core::units::{binary, duration};
use photon_ui::{Theme, Tone, font, logo_mark, nav_tab, progress, status};
use rune::{El, col, el, row, text};

pub fn top_bar(t: &Theme, s: &App) -> El {
    let tab = |key: &str, label: &str, which: Tab| {
        nav_tab::<App>(t, key, label, s.tab == which, move |s: &mut App| {
            s.tab = which
        })
    };
    let ctx = match &s.folder {
        Some(f) => f
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| f.display().to_string()),
        None => "No folder".into(),
    };
    row()
        .w_full()
        .h(44.0)
        .px(14.0)
        .items_center()
        .gap(20.0)
        .fill(t.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(logo_mark(t, 22.0))
                .child(text("EpicPhoton").font(font::BODY_STRONG).color(t.text)),
        )
        .child(
            row()
                .gap(2.0)
                .items_center()
                .child(tab("tab-project", "Project", Tab::Project))
                .child(tab("tab-perf", "Performance", Tab::Performance))
                .child(tab("tab-settings", "Settings", Tab::Settings)),
        )
        .child(el().grow(1.0))
        .child(
            text(ctx)
                .font(font::LABEL)
                .color(t.text2)
                .truncate()
                .max_w(420.0),
        )
}

struct StepInfo {
    step: Step,
    name: &'static str,
    sub: String,
    tone: Tone,
    available: bool,
}

fn steps(s: &App) -> Vec<StepInfo> {
    let n = s.frames.len();
    let import = match &s.import {
        ImportState::Idle => ("Choose a folder of frames".to_string(), Tone::Neutral),
        ImportState::Scanning { done, total } => {
            (format!("Indexing {done}/{total}…"), Tone::Accent)
        }
        ImportState::Done { .. } if s.failed_rows() > 0 => (
            format!("{n} frames · {} unreadable", s.failed_rows()),
            Tone::Warning,
        ),
        ImportState::Done { .. } => (format!("{n} frames"), Tone::Success),
        ImportState::Failed(_) => ("Import failed".to_string(), Tone::Danger),
    };
    let stack = match (
        s.job
            .as_ref()
            .filter(|j| j.kind == crate::state::JobKind::Stack),
        &s.plan,
    ) {
        (Some(j), _) if j.state == JobState::Running => (
            format!(
                "Running · {:.0} %",
                j.progress
                    .as_ref()
                    .map(|p| 100.0 * p.done_units as f64 / p.total_units.max(1) as f64)
                    .unwrap_or(0.0)
            ),
            Tone::Accent,
        ),
        (Some(j), _) if j.state == JobState::Completed => ("Completed".to_string(), Tone::Success),
        (Some(j), _) if j.state == JobState::Failed => {
            ("Failed · see details".to_string(), Tone::Danger)
        }
        (_, Some(p)) if p.preflight.viable() => ("Ready · plan viable".to_string(), Tone::Accent),
        (_, Some(_)) => ("Plan not viable".to_string(), Tone::Danger),
        _ if n == 0 => ("Needs frames".to_string(), Tone::Neutral),
        _ => ("Estimating…".to_string(), Tone::Neutral),
    };
    vec![
        StepInfo {
            step: Step::Import,
            name: "Import",
            sub: import.0,
            tone: import.1,
            available: true,
        },
        StepInfo {
            step: Step::Analyze,
            name: "Analyze",
            sub: match crate::work::analysis_running(s) {
                Some(f) => format!("Measuring · {:.0} %", 100.0 * f),
                None if s.work.analysis.is_empty() => "Stars, FWHM, noise".into(),
                None => format!("{} frames measured", s.work.analysis.len()),
            },
            tone: if crate::work::analysis_running(s).is_some() {
                Tone::Accent
            } else if s.work.analysis.is_empty() {
                Tone::Neutral
            } else {
                Tone::Success
            },
            available: true,
        },
        StepInfo {
            step: Step::Calibrate,
            name: "Calibrate",
            sub: if s.calibration.is_empty() {
                format!("{} groups detected", s.calibration_groups.len())
            } else {
                "Masters selected".into()
            },
            tone: if s.calibration.is_empty() {
                Tone::Neutral
            } else {
                Tone::Accent
            },
            available: true,
        },
        StepInfo {
            step: Step::Align,
            name: "Align",
            sub: match (&s.work.reports, s.work.align) {
                (Some((r, _)), _) => format!(
                    "{} of {} registered",
                    r.iter().filter(|r| r.excluded.is_none()).count(),
                    r.len()
                ),
                (None, true) => "Star registration on".into(),
                (None, false) if s.has_cfa() => "Demosaic only".into(),
                (None, false) => "Off · stack as is".into(),
            },
            tone: match &s.work.reports {
                Some((r, _)) if r.iter().any(|r| r.excluded.is_some()) => Tone::Warning,
                Some(_) => Tone::Success,
                None if s.work.align => Tone::Accent,
                None => Tone::Neutral,
            },
            available: true,
        },
        StepInfo {
            step: Step::Stack,
            name: "Stack",
            sub: stack.0,
            tone: stack.1,
            available: true,
        },
        StepInfo {
            step: Step::Develop,
            name: "Develop",
            sub: if s.work.source.is_some() {
                "Stretch, gradient, colour".into()
            } else {
                "Needs a stack".into()
            },
            tone: if s.work.source.is_some() {
                Tone::Accent
            } else {
                Tone::Neutral
            },
            available: true,
        },
        StepInfo {
            step: Step::Export,
            name: "Export",
            sub: if s.artifacts.is_empty() {
                "No results yet".into()
            } else {
                format!("{} result(s)", s.artifacts.len())
            },
            tone: if s.artifacts.is_empty() {
                Tone::Neutral
            } else {
                Tone::Success
            },
            available: true,
        },
    ]
}

pub fn rail(t: &Theme, s: &App) -> El {
    let mut c = col()
        .key("rail")
        .w(240.0)
        .h_full()
        .padding(14.0)
        .gap(4.0)
        .fill(t.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border);
    c = c
        .child(
            text("PIPELINE")
                .font(font::SECTION)
                .color(t.text2)
                .role("heading"),
        )
        .child(el().h(6.0));
    for (i, info) in steps(s).into_iter().enumerate() {
        let active = s.step == info.step;
        let step = info.step;
        let tone_c = if info.available {
            t.tone(info.tone)
        } else {
            t.text2.alpha(0.5)
        };
        let mut item = row()
            .key(format!("step-{i}"))
            .role("tab")
            .label(info.name)
            .checked(active)
            .focusable(true)
            .w_full()
            .padding(10.0)
            .gap(12.0)
            .radius(6.0)
            .fill(if active { t.raised } else { t.panel.alpha(0.0) })
            .hover_fill(t.hover)
            .on_press(move |s: &mut App| {
                s.step = step;
                s.tab = Tab::Project;
                if step == Step::Develop {
                    s.develop_preview();
                }
            })
            .child(
                el().size(22.0, 22.0)
                    .radius(11.0)
                    .center()
                    .border(1.5, tone_c)
                    .child(text(format!("{}", i + 1)).font(font::LABEL).color(tone_c)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(info.name)
                            .font(if active {
                                font::BODY_STRONG
                            } else {
                                font::BODY
                            })
                            .color(if info.available { t.text } else { t.text2 }),
                    )
                    .child(text(info.sub).font(font::LABEL).color(t.text2).truncate()),
            );
        if !info.available {
            item = item.opacity(0.8);
        }
        c = c.child(item);
    }
    c.child(el().grow(1.0)).child(
        text("Every photon matters.")
            .font(font::LABEL)
            .color(t.text2.alpha(0.7)),
    )
}

pub fn status_bar(t: &Theme, s: &App) -> El {
    let sep = || el().w(1.0).h(14.0).fill(t.border);
    let mut r = row()
        .key("status")
        .w_full()
        .h(30.0)
        .px(12.0)
        .items_center()
        .gap(14.0)
        .fill(t.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    match s.res.as_ref() {
        Some(res) => {
            r = r.child(match &res.cuda {
                Ok(name) => status(t, Tone::Success, format!("CUDA · {name}")),
                Err(e) => status(
                    t,
                    Tone::Warning,
                    format!(
                        "CUDA unavailable · {}",
                        e.chars().take(60).collect::<String>()
                    ),
                ),
            });
            if let Some(g) = &res.snapshot.gpu {
                let job = res
                    .vram_job
                    .map(|l| format!(" · job {}", binary(l.in_use)))
                    .unwrap_or_default();
                r = r.child(sep()).child(
                    text(format!(
                        "VRAM {} / {}{job}",
                        binary(g.vram_used),
                        binary(g.vram_total)
                    ))
                    .font(font::DATA)
                    .color(t.text2),
                );
                let temp = g
                    .temperature_c
                    .map(|c| format!("{c} °C"))
                    .unwrap_or_else(|| "— °C".into());
                let pw = g
                    .power_w
                    .map(|w| format!("{w:.0} W"))
                    .unwrap_or_else(|| "— W".into());
                r = r.child(sep()).child(
                    text(format!("{temp} · {pw}"))
                        .font(font::DATA)
                        .color(t.text2),
                );
            }
            if let (Some(tot), Some(av)) =
                (res.snapshot.host.ram_total, res.snapshot.host.ram_available)
            {
                r = r.child(sep()).child(
                    text(format!("RAM {} / {}", binary(tot - av), binary(tot)))
                        .font(font::DATA)
                        .color(t.text2),
                );
            }
        }
        None => r = r.child(status(t, Tone::Neutral, "Reading hardware…")),
    }
    r = r.child(el().grow(1.0));
    if let Some(j) = &s.job {
        let tone = match j.state {
            JobState::Completed => Tone::Success,
            JobState::Failed => Tone::Danger,
            JobState::Cancelled | JobState::Cancelling => Tone::Warning,
            _ => Tone::Accent,
        };
        let frac = j
            .progress
            .as_ref()
            .map(|p| p.done_units as f32 / p.total_units.max(1) as f32)
            .unwrap_or(0.0);
        r = r.child(status(t, tone, format!("Stack · {}", j.state.label())));
        if !j.state.is_terminal() {
            let eta = j
                .progress
                .as_ref()
                .and_then(|p| p.eta_s)
                .map(duration)
                .unwrap_or_else(|| "—".into());
            r = r
                .child(
                    el().w(140.0)
                        .child(progress(t, "sb-prog", frac, Tone::Accent)),
                )
                .child(text(format!("ETA {eta}")).font(font::DATA).color(t.text2));
        }
    }
    r
}
