//! Performance and Settings screens.

use crate::state::App;
use photon_core::units::{binary, decimal, opt_binary};
use photon_ui::{Theme, Tone, font, gauge, metric_row, section, segmented, sparkline, stepper};
use rune::{El, ScrollSpec, col, row, text};

fn card(t: &Theme, key: &str, title: &str, children: Vec<El>) -> El {
    let mut c = col()
        .key(key)
        .grow(1.0)
        .min_w(260.0)
        .padding(16.0)
        .gap(10.0)
        .radius(8.0)
        .fill(t.panel)
        .border(1.0, t.border)
        .child(
            text(title.to_uppercase())
                .font(font::SECTION)
                .color(t.text2)
                .role("heading"),
        );
    for ch in children {
        c = c.child(ch);
    }
    c
}

pub fn performance(t: &Theme, s: &App) -> El {
    let Some(res) = &s.res else {
        return col()
            .w_full()
            .h_full()
            .center()
            .child(text("Reading hardware…").font(font::BODY).color(t.text2));
    };
    let snap = &res.snapshot;
    let mut gpu: Vec<El> = Vec::new();
    match (&snap.gpu, &snap.gpu_unavailable) {
        (Some(g), _) => {
            gpu.push(text(g.name.clone()).font(font::BODY_STRONG).color(t.text));
            gpu.push(metric_row(
                t,
                "Driver",
                g.driver_version.clone().unwrap_or_else(|| "—".into()),
                Tone::Neutral,
            ));
            gpu.push(metric_row(
                t,
                "Utilisation",
                g.util_gpu_pct
                    .map(|u| format!("{u} %"))
                    .unwrap_or_else(|| "—".into()),
                Tone::Neutral,
            ));
            gpu.push(sparkline(
                t,
                "sp-util",
                &s.hist_util.iter().copied().collect::<Vec<_>>(),
                100.0,
                Tone::Accent,
            ));
            gpu.push(metric_row(
                t,
                "Temperature",
                g.temperature_c
                    .map(|c| format!("{c} °C"))
                    .unwrap_or_else(|| "—".into()),
                Tone::Neutral,
            ));
            gpu.push(metric_row(
                t,
                "Power",
                g.power_w
                    .map(|w| format!("{w:.0} W"))
                    .unwrap_or_else(|| "—".into()),
                Tone::Neutral,
            ));
            gpu.push(metric_row(
                t,
                "CUDA backend",
                match &res.cuda {
                    Ok(n) => n.clone(),
                    Err(e) => e.clone(),
                },
                if res.cuda.is_ok() {
                    Tone::Success
                } else {
                    Tone::Warning
                },
            ));
        }
        (None, Some(e)) => gpu.push(
            text(e.clone())
                .font(font::BODY)
                .color(t.warning)
                .w_full()
                .wrap(),
        ),
        _ => {}
    }
    let mut vram: Vec<El> = Vec::new();
    if let Some(g) = &snap.gpu {
        let job = res.vram_job;
        vram.push(
            text(format!(
                "{} used of {}",
                binary(g.vram_used),
                binary(g.vram_total)
            ))
            .font(font::DATA_LARGE)
            .color(t.text),
        );
        vram.push(gauge(
            t,
            "pg-vram",
            Some(g.vram_used),
            job.map(|l| l.in_use),
            job.map(|l| l.budget).filter(|b| *b > 0),
            Some(g.vram_total),
        ));
        vram.push(sparkline(
            t,
            "sp-vram",
            &s.hist_vram.iter().copied().collect::<Vec<_>>(),
            g.vram_total as f32,
            Tone::Neutral,
        ));
        vram.push(metric_row(
            t,
            "All processes (NVML)",
            binary(g.vram_used),
            Tone::Neutral,
        ));
        vram.push(metric_row(
            t,
            "This process (NVML)",
            opt_binary(g.process_vram),
            Tone::Neutral,
        ));
        if let Some(l) = job {
            vram.push(metric_row(
                t,
                "Job buffers now (ledger)",
                binary(l.in_use),
                Tone::Accent,
            ));
            vram.push(metric_row(
                t,
                "Job peak (ledger)",
                binary(l.peak),
                Tone::Accent,
            ));
            vram.push(metric_row(
                t,
                "Job budget",
                if l.budget > 0 {
                    binary(l.budget)
                } else {
                    "—".into()
                },
                Tone::Neutral,
            ));
        }
        vram.push(text("Global VRAM counts every application. The ledger counts only the bytes EpicPhoton allocated for the job. Per-process VRAM is not reported under Windows WDDM.").font(font::LABEL).color(t.text2).w_full().wrap());
    }
    let h = &snap.host;
    let mut host: Vec<El> = vec![
        metric_row(
            t,
            "RAM in use (system)",
            match (h.ram_total, h.ram_available) {
                (Some(a), Some(b)) => binary(a - b),
                _ => "—".into(),
            },
            Tone::Neutral,
        ),
        metric_row(t, "RAM total", opt_binary(h.ram_total), Tone::Neutral),
        metric_row(
            t,
            "EpicPhoton resident",
            opt_binary(h.process_rss),
            Tone::Neutral,
        ),
    ];
    if let Some(l) = res.ram_job {
        host.push(metric_row(
            t,
            "Job host buffers peak",
            binary(l.peak),
            Tone::Accent,
        ));
    }
    host.push(gauge(
        t,
        "pg-ram",
        h.ram_total.zip(h.ram_available).map(|(a, b)| a - b),
        res.ram_job.map(|l| l.in_use),
        None,
        h.ram_total,
    ));
    let disk = vec![
        metric_row(
            t,
            "Volume",
            h.disk_path.display().to_string(),
            Tone::Neutral,
        ),
        metric_row(
            t,
            "Free",
            h.disk_free.map(decimal).unwrap_or_else(|| "—".into()),
            Tone::Neutral,
        ),
        gauge(
            t,
            "pg-disk",
            h.disk_total.zip(h.disk_free).map(|(a, b)| a - b),
            None,
            None,
            h.disk_total,
        ),
    ];
    col()
        .key("perf")
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(16.0)
        .fill(t.canvas)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(text("Performance").font(font::DISPLAY).color(t.text))
        .child(
            text("Sampled at 4 Hz on a separate thread; the GPU is never waited on for a chart.")
                .font(font::LABEL)
                .color(t.text2),
        )
        .child(
            row()
                .w_full()
                .gap(16.0)
                .items_start()
                .child(card(t, "c-gpu", "GPU", gpu))
                .child(card(t, "c-vram", "GPU memory", vram)),
        )
        .child(
            row()
                .w_full()
                .gap(16.0)
                .items_start()
                .child(card(t, "c-ram", "System memory", host))
                .child(card(t, "c-disk", "Output volume", disk)),
        )
}

pub fn settings(t: &Theme, s: &App) -> El {
    let budgets = vec![
        stepper::<App>(t, "gpu-pct", "GPU budget cap", s.gpu_pct, format!("{:.0} %", s.gpu_pct), 10.0, 95.0, 5.0, |s, v| {
            s.gpu_pct = v;
            s.replan();
        }),
        stepper::<App>(t, "ram-pct", "RAM budget cap", s.ram_pct, format!("{:.0} %", s.ram_pct), 10.0, 90.0, 5.0, |s, v| {
            s.ram_pct = v;
            s.replan();
        }),
        text("Effective budget = min(cap, free memory − reserve for the UI, the OS and other applications). A smaller budget makes smaller bands, never a lower-quality result.").font(font::LABEL).color(t.text2).w_full().wrap(),
    ];
    let appearance = vec![segmented::<App, bool>(
        t,
        "theme",
        &[(false, "Dark"), (true, "Light")],
        s.light,
        |s, l| s.light = l,
    )];
    let about = vec![
        metric_row(t, "Version", photon_core::ENGINE_VERSION, Tone::Neutral),
        metric_row(t, "Kernels", format!("PTX via {}", photon_app::services::PTX_SOURCE), Tone::Neutral),
        text("Local processing, no telemetry. The network is used only for Gaia star colours, on request: the object's name and the field's position. Originals are opened read-only.").font(font::LABEL).color(t.text2).w_full().wrap(),
    ];
    col()
        .key("settings")
        .w_full()
        .h_full()
        .items_center()
        .fill(t.canvas)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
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
                        .child(section(t, "st-budget", "Resource budgets", budgets))
                        .child(section(t, "st-look", "Appearance", appearance))
                        .child(crate::pack::settings_section(t, s))
                        .child(section(t, "st-about", "About", about)),
                ),
        )
}
