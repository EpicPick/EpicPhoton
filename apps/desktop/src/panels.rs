//! Right-hand panel for each pipeline step.

use crate::state::{AlgoChoice, App, ImportState, Step};
use photon_app::{FrameRow, JobState};
use photon_core::units::{binary, decimal, duration, opt_binary};
use photon_resources::{Confidence, Estimate};
use photon_stacking::BackendKind;
use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, font, gauge, metric_row, progress, section, segmented,
    stepper,
};
use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};

const WIDTH: f32 = 380.0;

pub fn panel(t: &Theme, s: &App) -> El {
    let body = match s.step {
        Step::Import => import(t, s),
        Step::Stack => stack(t, s),
        Step::Export => export(t, s),
        Step::Analyze => crate::steps::analyze(t, s),
        Step::Calibrate => calibrate(t, s),
        Step::Align => crate::steps::align(t, s),
        Step::Develop => crate::steps::develop(t, s),
    };
    col()
        .key("panel")
        .w(WIDTH)
        .h_full()
        .fill(t.panel)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border)
        .child(body)
}

fn calibrate(t: &Theme, s: &App) -> El {
    let job = s
        .job
        .as_ref()
        .filter(|j| j.kind == crate::state::JobKind::Masters);
    let mut view = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Calibrate").font(font::TITLE).color(t.text))
        .child(
            text(format!(
                "{} lights · {} calibration groups",
                s.frames.len(),
                s.calibration_groups.len()
            ))
            .font(font::LABEL)
            .color(t.text2),
        )
        .child(button::<App>(
            t,
            "build-masters",
            "Build masters",
            ButtonKind::Primary,
            !s.job_running() && !s.calibration_groups.is_empty(),
            App::build_masters,
        ));
    if let Some(j) = job {
        view = view.child(metric_row(
            t,
            "Master build",
            j.state.label(),
            Tone::Neutral,
        ));
        if !j.state.is_terminal() {
            if let Some(p) = &j.progress {
                view = view.child(metric_row(
                    t,
                    "Current group",
                    format!("{} / {} work units", p.done_units, p.total_units),
                    Tone::Accent,
                ));
            }
            view = view.child(button::<App>(
                t,
                "cancel-masters",
                "Cancel build",
                ButtonKind::Secondary,
                j.state != JobState::Cancelling,
                App::cancel_job,
            ));
        }
        if let Some(error) = &j.error {
            view = view.child(banner(
                t,
                "master-error",
                Tone::Danger,
                "Cannot build masters",
                error,
            ));
        }
    }
    let mut selected = Vec::new();
    if s.calibration.is_empty() {
        selected.push(
            text("No masters selected. Stacking will use the uncalibrated lights.")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        );
    } else {
        for (label, master) in [
            ("Subtract", s.calibration.subtract()),
            ("Divide", s.calibration.flat.as_ref()),
        ] {
            if let Some(master) = master {
                selected.push(metric_row(t, label, master.info.file_name(), Tone::Accent));
            }
        }
        let (warnings, blockers) = &s.calibration_issues;
        for (i, b) in blockers.iter().enumerate() {
            selected.push(banner(
                t,
                &format!("cal-block-{i}"),
                Tone::Danger,
                &b.message,
                &b.resolution,
            ));
        }
        for (i, warning) in warnings.iter().enumerate() {
            selected.push(banner(
                t,
                &format!("cal-warn-{i}"),
                Tone::Warning,
                "Calibration note",
                warning,
            ));
        }
    }
    view = view.child(section(t, "cal-selected", "Masters for Stack", selected));
    let groups = col().w_full().growth(GrowthSpec::default()).virtual_rows(
        s.calibration_groups.len(),
        48.0,
        |_: &App, i| format!("cal-group-{i}").into(),
        |s: &App, i| {
            let t = crate::theme(s);
            let (kind, sample, count) = &s.calibration_groups[i];
            let mut details = vec![sample.geometry.to_string()];
            if let Some(exp) = sample.exposure_s {
                details.push(format!("{exp} s"));
            }
            if let Some(filter) = &sample.filter {
                details.push(filter.clone());
            }
            if let Some(gain) = sample.gain {
                details.push(format!("gain {gain}"));
            }
            if let Some(cfa) = &sample.bayer_pattern {
                details.push(cfa.clone());
            }
            col()
                .w_full()
                .h(48.0)
                .gap(2.0)
                .child(metric_row(
                    &t,
                    kind.label(),
                    format!("{count} frames"),
                    Tone::Neutral,
                ))
                .child(
                    text(details.join(" · "))
                        .font(font::LABEL)
                        .color(t.text2)
                        .truncate(),
                )
        },
    );
    view.child(section(t, "cal-groups", "Detected groups", vec![groups]))
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

fn import(t: &Theme, s: &App) -> El {
    let header = col()
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(text("Library").font(font::TITLE).color(t.text).grow(1.0)),
        );
    let decoded: u64 = s
        .frames
        .iter()
        .filter_map(|f| f.geometry.bytes(4).ok())
        .sum();
    let header = match &s.import {
        ImportState::Idle => header.child(
            text("Frames of the session appear here as each line of the checklist is imported. Formats: FITS, XISF, TIFF or camera RAW (CR2, CR3, NEF, ARW, RAF, RW2, ORF, PEF, DNG…).")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        ),
        ImportState::Scanning { done, total } => header
            .child(
                text(format!("Reading headers · {done} / {total}"))
                    .font(font::LABEL)
                    .color(t.text2),
            )
            .child(progress(
                t,
                "scan",
                if *total > 0 {
                    *done as f32 / *total as f32
                } else {
                    0.0
                },
                Tone::Accent,
            )),
        ImportState::Failed(e) => {
            header.child(banner(t, "imp-err", Tone::Danger, "Import failed", e))
        }
        ImportState::Done { elapsed_s } => header.child(
            row()
                .gap(16.0)
                .child(small(t, "Frames", &s.frames.len().to_string()))
                .child(small(t, "Unreadable", &s.failed_rows().to_string()))
                .child(small(t, "Decoded", &decimal(decoded)))
                .child(small(t, "Indexed in", &duration(*elapsed_s))),
        ),
    };
    let list = col()
        .key("frames")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.rows.len(),
            44.0,
            |s: &App, i| format!("r{i}-{}", s.rows.len()).into(),
            |s: &App, i| frame_row(s, i),
        );
    col().w_full().h_full().min_h(0.0).child(header).child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list),
    )
}

fn small(t: &Theme, label: &str, value: &str) -> El {
    col()
        .gap(2.0)
        .child(text(label).font(font::LABEL).color(t.text2))
        .child(text(value).font(font::DATA).color(t.text))
}

fn frame_row(s: &App, i: usize) -> El {
    let t = crate::theme(s);
    let sel = s.selected == Some(i);
    let (name, sub, warn) = match &s.rows[i] {
        FrameRow::Frame(f) => {
            let mut parts = vec![f.kind.label().to_string()];
            if let Some(e) = f.exposure_s {
                parts.push(format!("{e} s"));
            }
            if let Some(fl) = &f.filter {
                parts.push(fl.clone());
            }
            if let Some(c) = f.temperature_c {
                parts.push(format!("{c:.0} °C"));
            }
            parts.push(f.geometry.to_string());
            (f.file_name(), parts.join(" · "), false)
        }
        FrameRow::Failed { path, reason } => (
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            reason.clone(),
            true,
        ),
    };
    let mut r = row()
        .key(format!("frame-{i}"))
        .role("button")
        .label(name.clone())
        .w_full()
        .h(44.0)
        .px(16.0)
        .items_center()
        .gap(10.0)
        .fill(if sel { t.raised } else { t.panel.alpha(0.0) })
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border.alpha(0.5))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(name).font(font::BODY).color(t.text).truncate_middle())
                .child(
                    text(sub)
                        .font(font::LABEL)
                        .color(if warn { t.warning } else { t.text2 })
                        .truncate(),
                ),
        );
    if !warn {
        r = r
            .focusable(true)
            .hover_fill(t.hover)
            .on_press(move |s: &mut App| s.select_frame(i));
    }
    r
}

fn range(e: Estimate) -> String {
    if e.low == e.high {
        binary(e.low)
    } else {
        format!("{} – {}", binary(e.low), binary(e.high))
    }
}

fn stack(t: &Theme, s: &App) -> El {
    let running = s.job_running();
    let mut settings = vec![segmented::<App, AlgoChoice>(
        t,
        "algo",
        &[
            (AlgoChoice::Mean, "Mean"),
            (AlgoChoice::Sigma, "Sigma clipping"),
            (AlgoChoice::Median, "Median"),
        ],
        s.algo,
        |s, a| {
            s.algo = a;
            s.replan();
        },
    )];
    if s.algo == AlgoChoice::Sigma {
        settings.push(stepper::<App>(
            t,
            "klow",
            "κ low",
            s.klow,
            format!("{:.1} σ", s.klow),
            0.5,
            10.0,
            0.5,
            |s, v| {
                s.klow = v;
                s.replan();
            },
        ));
        settings.push(stepper::<App>(
            t,
            "khigh",
            "κ high",
            s.khigh,
            format!("{:.1} σ", s.khigh),
            0.5,
            10.0,
            0.5,
            |s, v| {
                s.khigh = v;
                s.replan();
            },
        ));
        settings.push(stepper::<App>(
            t,
            "iters",
            "Max iterations",
            s.iters,
            format!("{}", s.iters as u32),
            1.0,
            50.0,
            1.0,
            |s, v| {
                s.iters = v;
                s.replan();
            },
        ));
    }
    settings.push(segmented::<App, BackendKind>(
        t,
        "backend",
        &[(BackendKind::Cuda, "CUDA"), (BackendKind::Cpu, "CPU")],
        s.backend,
        |s, b| {
            s.backend = b;
            s.replan();
        },
    ));
    if s.backend == BackendKind::Cpu {
        settings.push(
            text("CPU backend selected explicitly: same algorithm, FP64 statistics.")
                .font(font::LABEL)
                .color(t.text2)
                .w_full()
                .wrap(),
        );
    }

    let mut res: Vec<El> = Vec::new();
    match (&s.plan, &s.plan_error) {
        (_, Some(e)) => res.push(banner(
            t,
            "plan-err",
            Tone::Danger,
            "Cannot plan this stack",
            e,
        )),
        (None, None) if s.frames.is_empty() => res.push(
            text("Import frames to see the resource plan.")
                .font(font::BODY)
                .color(t.text2),
        ),
        (None, None) => res.push(text("Estimating…").font(font::BODY).color(t.text2)),
        (Some(p), None) => {
            let pf = &p.preflight;
            let cuda = p.backend == BackendKind::Cuda;
            if cuda {
                res.push(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(text("Estimated job peak").font(font::LABEL).color(t.text2))
                        .child(
                            text(range(pf.vram_peak))
                                .font(font::DATA_LARGE)
                                .color(t.accent),
                        )
                        .child(
                            text(format!(
                                "Budget {} · available now {}",
                                opt_binary(pf.budgets.vram),
                                opt_binary(pf.availability.vram_free)
                            ))
                            .font(font::LABEL)
                            .color(t.text2),
                        ),
                );
                let used = pf
                    .availability
                    .vram_total
                    .zip(pf.availability.vram_free)
                    .map(|(a, b)| a - b);
                res.push(gauge(
                    t,
                    "g-vram",
                    used,
                    Some(pf.vram_peak.high),
                    pf.budgets.vram,
                    pf.availability.vram_total,
                ));
            }
            res.push(metric_row(t, "RAM peak", range(pf.ram_peak), Tone::Neutral));
            res.push(metric_row(
                t,
                "Temporary disk",
                decimal(pf.disk_temp.high),
                Tone::Neutral,
            ));
            res.push(metric_row(
                t,
                "Output",
                decimal(pf.disk_output.high),
                Tone::Neutral,
            ));
            res.push(metric_row(
                t,
                "Decoded input",
                decimal(pf.decoded_input_bytes),
                Tone::Neutral,
            ));
            res.push(
                text(format!("{} · {}", pf.strategy, pf.tile_description))
                    .font(font::LABEL)
                    .color(t.text2)
                    .w_full()
                    .wrap(),
            );
            for l in pf.vram_lines.iter().chain(&pf.ram_lines) {
                let c = match l.confidence {
                    Confidence::Exact => "exact",
                    Confidence::Measured => "measured",
                    Confidence::Assumed => "assumed",
                };
                res.push(
                    text(format!("{} · {} · {c}", l.label, range(l.value)))
                        .font(font::LABEL)
                        .color(t.text2.alpha(0.85))
                        .w_full()
                        .wrap(),
                );
            }
            for (i, w) in pf.warnings.iter().enumerate() {
                res.push(banner(
                    t,
                    &format!("warn{i}"),
                    Tone::Accent,
                    "Out-of-core, exact",
                    w,
                ));
            }
            for (i, b) in pf.blockers.iter().enumerate() {
                res.push(banner(
                    t,
                    &format!("block{i}"),
                    Tone::Danger,
                    &b.message,
                    &b.resolution,
                ));
            }
        }
    }

    let viable = s.plan.as_ref().is_some_and(|p| p.preflight.viable());
    let mut actions = col().w_full().padding(16.0).gap(10.0).child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                button::<App>(
                    t,
                    "run",
                    "Run stack",
                    ButtonKind::Primary,
                    viable && !running,
                    |s| s.start_stack(),
                )
                .grow(1.0),
            )
            .child(button::<App>(
                t,
                "cancel",
                "Cancel",
                ButtonKind::Secondary,
                running,
                |s| s.cancel_job(),
            )),
    );
    if let Some(j) = s
        .job
        .as_ref()
        .filter(|j| j.kind == crate::state::JobKind::Stack)
    {
        let frac = j
            .progress
            .as_ref()
            .map(|p| p.done_units as f32 / p.total_units.max(1) as f32)
            .unwrap_or(0.0);
        if !j.state.is_terminal() {
            let p = j.progress.clone().unwrap_or_default();
            actions = actions
                .child(progress(t, "job-prog", frac, Tone::Accent))
                .child(
                    text(format!(
                        "{} · {}/{} units · read {} · ETA {}",
                        j.state.label(),
                        p.done_units,
                        p.total_units,
                        decimal(p.bytes_read),
                        p.eta_s.map(duration).unwrap_or_else(|| "—".into())
                    ))
                    .font(font::DATA)
                    .color(t.text2)
                    .w_full()
                    .wrap(),
                );
        }
        if let Some(st) = &j.stats {
            let est = j
                .estimate
                .as_ref()
                .map(|p| range(p.preflight.vram_peak))
                .unwrap_or_else(|| "—".into());
            actions = actions.child(banner(
                t,
                "done",
                Tone::Success,
                &format!(
                    "Completed in {} · {} backend",
                    duration(st.elapsed_s),
                    st.backend
                ),
                &format!(
                    "Measured VRAM peak {} (estimated {est}) · host buffers {} · read {} at {}/s",
                    opt_binary(st.vram_peak),
                    binary(st.ram_staging_peak),
                    decimal(st.bytes_read),
                    decimal((st.bytes_read as f64 / st.elapsed_s.max(1e-9)) as u64)
                ),
            ));
        }
        if let Some(e) = &j.error {
            actions = actions.child(banner(t, "job-err", Tone::Danger, "Stack failed", e));
        }
        if j.state == JobState::Cancelled {
            actions = actions.child(banner(
                t,
                "job-cancel",
                Tone::Warning,
                "Cancelled",
                "Stopped at a safe point; all buffers were released and no output was written.",
            ));
        }
    }
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(section(t, "s-settings", "Stack settings", settings))
        .child(section(t, "s-res", "Resource plan", res))
        .child(actions)
}

fn export(t: &Theme, s: &App) -> El {
    let mut c = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(text("Results").font(font::TITLE).color(t.text));
    if s.artifacts.is_empty() {
        c = c.child(text("Run a stack to create results. Each one is a linear 32-bit float FITS, with coverage and rejection maps and a JSON provenance manifest beside it.").font(font::BODY).color(t.text2).w_full().wrap());
    }
    for (i, a) in s.artifacts.iter().enumerate() {
        let path = a.image.clone();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        c = c.child(
            col()
                .key(format!("art{i}"))
                .w_full()
                .gap(6.0)
                .padding(12.0)
                .radius(6.0)
                .fill(t.raised)
                .child(
                    text(name)
                        .font(font::BODY_STRONG)
                        .color(t.text)
                        .truncate_middle(),
                )
                .child(
                    text(format!(
                        "{} maps · manifest · {}",
                        a.maps.len(),
                        decimal(a.bytes_written)
                    ))
                    .font(font::LABEL)
                    .color(t.text2),
                )
                .child(
                    button::<App>(
                        t,
                        &format!("reveal{i}"),
                        "Show in folder",
                        ButtonKind::Ghost,
                        true,
                        |_| {},
                    )
                    .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                        if let Err(e) = tx.reveal_path(&path) {
                            s.notice = Some(format!("Cannot reveal: {e:?}"));
                        }
                    }),
                ),
        );
    }
    c.child(el().h(4.0)).child(text("TIFF 16/32-bit and PNG export of developed images arrive with the Develop step (phase 4).").font(font::LABEL).color(t.text2).w_full().wrap())
}
