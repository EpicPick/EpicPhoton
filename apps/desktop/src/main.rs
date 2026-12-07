//! EpicPhoton Studio — native desktop application on Rune.
//!
//! The UI thread only builds views and applies engine events. Import, preview decoding,
//! planning, CUDA work and telemetry run on engine threads; their events wake the window
//! through Rune's waker and are drained in `poll`.
//!
//! Headless review (debug builds, or release with Rune's `tooling` feature):
//! `epicphoton-studio --snap out.png --scene stack --size 1600x1000` with
//! `EPICPHOTON_DEMO_DIR` pointing at a FITS folder. Scenes run the real services synchronously.

mod align;
mod colour;
mod develop;
mod develop_tools;
mod dual_band;
mod history;
mod import_flow;
mod import_session;
mod import_view;
mod pack;
mod panels;
mod screens;
mod shell;
mod stack;
mod state;
mod steps;
mod viewport;
mod work;

use photon_ui::Theme;
use rune::{AppSpec, Cx, El, Key, KeyEvent, Tx, col, row};
use state::{App, Step, Tab};

pub fn theme(s: &App) -> Theme {
    if s.light {
        Theme::light()
    } else {
        Theme::dark()
    }
}

pub use import_flow::open_folder_dialog;

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let t = theme(s);
    let center = match s.tab {
        Tab::Project => row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(shell::rail(&t, s))
            .child(
                col()
                    .grow(1.0)
                    .h_full()
                    .min_w(0.0)
                    .child(if s.step == Step::Import {
                        import_view::checklist(&t, s)
                    } else {
                        viewport::viewport(&t, s)
                    }),
            )
            .child(panels::panel(&t, s)),
        Tab::Performance => row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(screens::performance(&t, s)),
        Tab::Settings => row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(screens::settings(&t, s)),
    };
    let mut root = col()
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(shell::top_bar(&t, s))
        .child(center);
    if let Some(n) = &s.notice {
        root = root.child(
            row()
                .w_full()
                .px(14.0)
                .py(6.0)
                .gap(10.0)
                .items_center()
                .fill(t.warning.alpha(0.12))
                .child(
                    rune::text(n.clone())
                        .font(photon_ui::font::LABEL)
                        .color(t.text)
                        .grow(1.0)
                        .truncate(),
                )
                .child(photon_ui::button::<App>(
                    &t,
                    "notice-x",
                    "Dismiss",
                    photon_ui::ButtonKind::Ghost,
                    true,
                    |s| s.notice = None,
                )),
        );
    }
    root.child(shell::status_bar(&t, s))
}

fn on_key(s: &mut App, k: &KeyEvent, tx: &mut Tx) -> bool {
    if k.is_command('i') || k.is_command('o') {
        open_folder_dialog(s, tx);
        return true;
    }
    // Develop history: Ctrl+Z undo, Ctrl+Y (or Ctrl+Shift+Z) redo.
    if s.step == Step::Develop && (k.is_command('z') || k.is_command('y')) {
        let back = k.is_command('z') && !k.mods.shift;
        s.develop_step_history(back);
        return true;
    }
    match &k.key {
        Key::Text(c) if c == "f" || c == "F" => {
            s.zoom = None;
            true
        }
        Key::Text(c) if c == "1" => {
            viewport::set_one_to_one(s);
            true
        }
        // Before / after comparison of a develop preview.
        Key::Text(c)
            if (c == "b" || c == "B")
                && s.preview.as_ref().is_some_and(|p| !p.layers.is_empty()) =>
        {
            s.compare = !s.compare;
            true
        }
        Key::Escape if s.job_running() => {
            s.cancel_job();
            true
        }
        _ => false,
    }
}

/// Headless scenes populated by the real services (no engine threads, deterministic).
fn demo(s: &mut App, step: Step) {
    // Captures: EPICPHOTON_DEMO_EXPERT=1 shows every setting (Expert mode).
    s.work.expert = std::env::var_os("EPICPHOTON_DEMO_EXPERT").is_some();
    let Some(dir) = std::env::var_os("EPICPHOTON_DEMO_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    let Ok(rows) = photon_app::services::import_folder(&dir, true, |_, _| {}) else {
        return;
    };
    let events = vec![photon_app::Event::ImportFinished {
        folder: dir.clone(),
        rows,
        masters: photon_app::calibration::find_masters(&photon_app::calibration::masters_dir(&dir)),
        elapsed_s: 0.04,
        notes: Vec::new(),
    }];
    s.folder = Some(dir.clone());
    s.step = step;
    s.apply(events);
    s.step = step;
    if let Some(path) = std::env::var_os("EPICPHOTON_DEMO_IMAGE").map(std::path::PathBuf::from) {
        if let Ok(p) = photon_app::services::preview_frame(&path) {
            s.apply(vec![photon_app::Event::PreviewReady(p)]);
        }
    } else if let Some(photon_app::FrameRow::Frame(f)) = s.selected.and_then(|i| s.rows.get(i))
        && let Ok(p) = photon_app::services::preview_frame(&f.path)
    {
        s.apply(vec![photon_app::Event::PreviewReady(p)]);
    }
    let device = photon_cuda_device();
    let snap = photon_app::services::probe(&dir);
    if let Ok(plan) = photon_app::services::plan_stack(
        &s.frames,
        &s.params(),
        s.policy(),
        snap.availability(),
        device.as_ref(),
        None,
    ) {
        s.plan = Some(Box::new(plan));
    }
}

/// Analyse scene: the real analysis of the demo lights, synchronously.
fn demo_analysis(s: &mut App) {
    let ram = photon_resources::Ledger::new("RAM", u64::MAX);
    if let Ok(list) = photon_app::prepare::analyze_frames(
        &s.frames,
        None,
        &s.work.prep,
        None,
        &ram,
        &photon_core::CancelToken::new(),
        &mut |_| {},
    ) {
        s.work.analysis = s
            .frames
            .iter()
            .zip(list)
            .map(|(f, (_, m))| (f.path.clone(), m))
            .collect();
    }
}

/// Align scene: the real preparation of the demo lights into a temporary folder.
fn demo_prepare(s: &mut App) {
    let dir = std::env::temp_dir().join(format!("epicphoton-scene-{}", std::process::id()));
    let ram = photon_resources::Ledger::new("RAM", u64::MAX);
    if let Ok(p) = photon_app::prepare::prepare(
        &s.frames,
        None,
        &s.work.prep,
        &dir,
        None,
        &ram,
        &photon_core::CancelToken::new(),
        &mut |_| {},
    ) {
        s.work.reports = Some((p.reports, p.reference));
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Develop scene: `EPICPHOTON_DEMO_STACK` (a linear FITS) developed with a gradient model.
fn demo_develop(s: &mut App) {
    let Some(path) = std::env::var_os("EPICPHOTON_DEMO_STACK").map(std::path::PathBuf::from) else {
        return;
    };
    let Ok(img) = photon_app::services::read_image(&path) else {
        return;
    };
    let img = std::sync::Arc::new(img);
    s.work.color_matrix = photon_app::auto::stack_color_matrix(&path);
    // The automatic settings the Studio applies after a stack (star check of the camera matrix).
    s.work.develop =
        photon_app::auto::auto_develop(img.geometry.channels, None, s.work.color_matrix);
    // A dual-band stack (its FILTER and INSTRUME say so) gets the dual-band settings (ADR-013).
    s.work.dual = crate::dual_band::DualState::for_stack(photon_app::auto::stack_dual_band(&path));
    if s.work.dual.enabled {
        photon_app::dual_band::apply(&mut s.work.develop);
    }
    s.work.history.reset("Automatic settings", &s.work.develop);
    // Captures: EPICPHOTON_DEMO_EDITS=1 replays two edits (an S curve, less noise reduction).
    if std::env::var_os("EPICPHOTON_DEMO_EDITS").is_some() {
        s.work.develop.curves.master = vec![[0.25, 0.2], [0.7, 0.8]];
        s.work.history.record(&s.work.develop);
        s.work.develop.noise_reduction = 0.6;
        s.work.history.record(&s.work.develop);
    }
    let tint = if s.light {
        photon_ui::Theme::light().accent_rgb
    } else {
        photon_ui::Theme::dark().accent_rgb
    };
    if let Ok(p) =
        photon_app::develop::preview(&img, &s.work.develop, 2400, "Developed".into(), Some(tint))
    {
        s.work.histogram = p.histogram.clone();
        let dual_report = p.dual_band.clone();
        s.apply(vec![photon_app::Event::PreviewReady(p)]);
        // Captures: EPICPHOTON_DEMO_LAYER (1 before, 2 star mask), EPICPHOTON_DEMO_COMPARE=1.
        s.compare = std::env::var_os("EPICPHOTON_DEMO_COMPARE").is_some();
        if let Some(i) = std::env::var("EPICPHOTON_DEMO_LAYER")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            s.show_layer(i);
        }
        crate::colour::demo(s, &img, tint);
        crate::dual_band::demo(s, &img, dual_report.as_ref());
        // Captures: EPICPHOTON_DEMO_RENDERING=1 shows the picture while a preview renders.
        s.work.developing = std::env::var_os("EPICPHOTON_DEMO_RENDERING").is_some();
    }
    s.work.source = Some((path, img));
}

fn photon_cuda_device() -> Option<photon_app::services::Device> {
    photon_app::services::open_device()
}

fn main() {
    rune::run(AppSpec::<App> {
        scenes: &[
            ("import", |s| demo(s, Step::Import)),
            ("import-light", |s| {
                demo(s, Step::Import);
                s.light = true;
            }),
            ("import-raw", |s| {
                demo(s, Step::Import);
                import_flow::demo(s);
            }),
            ("import-notes", |s| {
                demo(s, Step::Import);
                import_flow::demo_session(s);
            }),
            ("import-notes-light", |s| {
                demo(s, Step::Import);
                import_flow::demo_session(s);
                s.light = true;
            }),
            ("import-reset", |s| {
                demo(s, Step::Import);
                import_flow::demo(s);
                s.import_flow.confirm_reset = true;
            }),
            ("analyze", |s| {
                demo(s, Step::Analyze);
                demo_analysis(s);
            }),
            ("align", |s| {
                demo(s, Step::Align);
                demo_prepare(s);
            }),
            ("develop", |s| {
                demo(s, Step::Develop);
                demo_develop(s);
            }),
            ("develop-light", |s| {
                demo(s, Step::Develop);
                demo_develop(s);
                s.light = true;
            }),
            ("stack", |s| demo(s, Step::Stack)),
            ("calibrate", |s| demo(s, Step::Calibrate)),
            ("calibrate-light", |s| {
                demo(s, Step::Calibrate);
                s.light = true;
            }),
            ("stack-light", |s| {
                demo(s, Step::Stack);
                s.light = true;
            }),
            ("empty", |_| {}),
            ("settings", |s| {
                s.tab = Tab::Settings;
                demo_pack(s);
            }),
            ("import-detect", |s| {
                s.step = Step::Import;
                crate::import_session::demo(s);
            }),
            ("settings-light", |s| {
                s.tab = Tab::Settings;
                s.light = true;
                demo_pack(s);
            }),
        ],
        min_size: Some((1100.0, 680.0)),
        setup: Some(|s: &mut App, waker| {
            let scratch = std::env::temp_dir();
            s.engine = Some(photon_app::Engine::start(scratch, move || waker()));
            s.query_pack();
        }),
        poll: Some(|s: &mut App, _t, _tx: &mut Tx| {
            let events = match &s.engine {
                Some(e) => e.drain(),
                None => return false,
            };
            s.apply(events)
        }),
        on_key: Some(on_key),
        ..AppSpec::new("EpicPhoton", (1600.0, 1000.0), App::new, view)
    });
}

/// Settings scene: the installed Gaia pack, read synchronously (the engine does it in the app).
fn demo_pack(s: &mut App) {
    s.pack.installed = Some(photon_app::gaia_pack::installed(0.0).map(|p| {
        photon_app::PackInfo {
            g_max: p.g_max,
            stars: p.stars,
            bytes: std::fs::metadata(photon_app::gaia_pack::pack_path(p.g_max))
                .map(|m| m.len())
                .unwrap_or(0),
        }
    }));
}
