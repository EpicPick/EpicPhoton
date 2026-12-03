//! The Stack step: combination settings and the resource plan, Simple or Expert (ADR-004).

use crate::state::{AlgoChoice, App};
use photon_app::JobState;
use photon_core::units::{binary, decimal, duration, opt_binary};
use photon_resources::{Confidence, Estimate};
use photon_stacking::BackendKind;
use photon_ui::{
    ButtonKind, Theme, Tone, banner, button, fit_row, font, gauge, help_text, metric_row,
    mode_switch, progress, section, segmented, setting_header, stepper, summary_card,
};
use rune::{El, ScrollSpec, col, row, text};

fn range(e: Estimate) -> String {
    if e.low == e.high {
        binary(e.low)
    } else {
        format!("{} – {}", binary(e.low), binary(e.high))
    }
}

/// Simple mode: what the stack will do with the current settings.
fn plan(s: &App) -> Vec<String> {
    vec![
        match s.algo {
            AlgoChoice::Sigma => format!(
                "Frames combined pixel by pixel, dropping satellites, cosmic rays and hot pixels \
                 (sigma clipping, κ {:.1} / {:.1}).",
                s.klow, s.khigh
            ),
            AlgoChoice::Mean => {
                "Frames averaged pixel by pixel (mean): least noise, satellite trails stay.".into()
            }
            AlgoChoice::Median => {
                "The middle value of every pixel (median): robust, slightly noisier.".into()
            }
        },
        match s.backend {
            BackendKind::Cuda => "Computed on the graphics card.".into(),
            BackendKind::Cpu => "Computed on the processor.".into(),
        },
    ]
}

/// "Will it fit?": graphics memory, RAM and disk against the budgets, and why bands are used.
fn fit(t: &Theme, p: &photon_stacking::Plan) -> Vec<El> {
    let pf = &p.preflight;
    let of = |used: u64, budget: Option<u64>| {
        (
            match budget {
                Some(b) => format!("{} of {}", binary(used), binary(b)),
                None => binary(used),
            },
            budget.map(|b| used <= b),
        )
    };
    let mut v = Vec::new();
    if p.backend == BackendKind::Cuda {
        let (txt, ok) = of(pf.vram_peak.high, pf.budgets.vram);
        v.push(fit_row(t, "Graphics memory", txt, ok));
    }
    let (txt, ok) = of(pf.ram_peak.high, pf.budgets.ram);
    v.push(fit_row(t, "Memory (RAM)", txt, ok));
    let disk = pf.disk_temp.high + pf.disk_output.high;
    v.push(fit_row(
        t,
        "Disk",
        if pf.disk_temp.high == 0 {
            format!("{} · result only", decimal(disk))
        } else {
            decimal(disk)
        },
        pf.budgets.disk.map(|b| disk <= b),
    ));
    let bands = p.bands.len();
    v.push(help_text(
        t,
        if bands as u32 > p.geometry.channels {
            format!(
                "Your {} frames ({} once decoded) do not fit in memory at once, so they are \
                 processed in {bands} bands. The result is identical; it only reads the disk a \
                 little more.",
                p.frames,
                decimal(pf.decoded_input_bytes)
            )
        } else {
            format!(
                "Your {} frames fit in memory at once: each colour plane is stacked in one pass.",
                p.frames
            )
        },
    ));
    v
}

fn guided(t: &Theme, label: &str, recommended: &str, control: El, help: &str) -> [El; 3] {
    [
        setting_header(t, label, Some(recommended)),
        control,
        help_text(t, help),
    ]
}

pub fn stack(t: &Theme, s: &App) -> El {
    let running = s.job_running();
    let mut settings = vec![mode_switch::<App>(
        t,
        "stack-mode",
        s.work.expert,
        |s, v| s.work.expert = v,
    )];
    if !s.work.expert {
        settings.push(summary_card(
            t,
            "stack-plan",
            "Recommended settings",
            "What will be done",
            &plan(s),
        ));
        settings.push(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    help_text(t, "Combination, rejection strictness and device in Expert.")
                        .grow(1.0),
                )
                .child(button::<App>(
                    t,
                    "stack-expert",
                    "All settings",
                    ButtonKind::Secondary,
                    true,
                    |s| s.work.expert = true,
                )),
        );
    } else {
        settings.extend(guided(
            t,
            "Combination",
            "Sigma clipping",
            segmented::<App, AlgoChoice>(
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
            ),
            "How the frames are combined pixel by pixel. Sigma clipping averages after dropping \
             outliers (satellites, cosmic rays, hot pixels): the best choice in general. Mean \
             keeps satellite trails; median is robust but noisier.",
        ));
    }
    if s.work.expert && s.algo == AlgoChoice::Sigma {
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
        settings.push(help_text(
            t,
            "κ is how strict the rejection is: a value further than κ × the noise is dropped. \
             Smaller rejects more defects but also some real signal; 3 suits almost every \
             session. Iterations: how many times the rejection is repeated.",
        ));
    }
    if s.work.expert {
        settings.extend(guided(
            t,
            "Compute on",
            "CUDA",
            segmented::<App, BackendKind>(
                t,
                "backend",
                &[(BackendKind::Cuda, "CUDA"), (BackendKind::Cpu, "CPU")],
                s.backend,
                |s, b| {
                    s.backend = b;
                    s.replan();
                },
            ),
            "The graphics card (fast) or the processor. Same algorithm and result (FP64 \
             statistics on both).",
        ));
    }

    let mut res: Vec<El> = Vec::new();
    let mut fits: Vec<El> = Vec::new();
    match (&s.plan, &s.plan_error) {
        (_, Some(e)) => fits.push(banner(
            t,
            "plan-err",
            Tone::Danger,
            "Cannot plan this stack",
            e,
        )),
        (None, None) if s.frames.is_empty() => fits.push(
            text("Import frames to see the resource plan.")
                .font(font::BODY)
                .color(t.text2),
        ),
        (None, None) => fits.push(text("Estimating…").font(font::BODY).color(t.text2)),
        (Some(p), None) => {
            let pf = &p.preflight;
            fits.extend(fit(t, p));
            let cuda = p.backend == BackendKind::Cuda;
            if cuda && s.work.expert {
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
            if s.work.expert {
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
            }
            for (i, w) in pf.warnings.iter().enumerate() {
                fits.push(banner(t, &format!("warn{i}"), Tone::Accent, "Note", w));
            }
            for (i, b) in pf.blockers.iter().enumerate() {
                fits.push(banner(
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
        .child(section(t, "s-fit", "Will it fit?", fits))
        .child(if res.is_empty() {
            col()
        } else {
            section(t, "s-res", "Details", res)
        })
        .child(actions)
}
