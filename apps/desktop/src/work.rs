//! State and engine events of the Analyse, Align and Develop steps.

use crate::state::{App, JobKind, JobView};
use photon_app::prepare::{FrameReport, PrepareOptions};
use photon_app::{Command, Event, JobId, PreviewImage};
use photon_core::ImageF32;
use photon_processing::develop::DevelopParams;
use photon_registration::FrameMetrics;
use photon_ui::Tone;
use std::path::PathBuf;
use std::sync::Arc;

/// Longest side of develop previews (the viewport shows a downsampled rendering).
const PREVIEW_SIDE: u32 = 2400;

pub struct Work {
    /// Align settings; `align` turns registration on.
    pub prep: PrepareOptions,
    pub align: bool,
    pub analysis: Vec<(PathBuf, FrameMetrics)>,
    /// Per-frame outcome of the last prepared stack and its reference.
    pub reports: Option<(Vec<FrameReport>, PathBuf)>,
    pub develop: DevelopParams,
    /// The linear stack being developed.
    pub source: Option<(PathBuf, Arc<ImageF32>)>,
    develop_seq: u64,
    export_seq: u64,
    pub developing: bool,
    pub status: Option<(Tone, String)>,
    /// Area every frame of the last prepared stack covers: the automatic crop.
    pub crop: Option<[u64; 4]>,
    /// Camera colour matrix of the stack being developed (from its export report).
    pub color_matrix: Option<[f64; 9]>,
    /// Header pointing of the stack being developed (photometric colour calibration).
    pub sky: Option<photon_processing::develop::SkyHint>,
    /// Develop edits, with undo and redo.
    pub history: crate::history::History,
    /// Curve being edited: 0 RGB (master), 1 red, 2 green, 3 blue.
    pub curve_channel: usize,
    /// Index of the curve point being dragged.
    pub curve_drag: Option<usize>,
    /// Brightness histogram of the last develop preview (before the curves).
    pub histogram: Vec<f32>,
    /// Gaia colours (ADR-011): the object's name when the header gives no position, the
    /// pending name lookup, its outcome, and whether a Gaia rendering is awaited.
    pub object: rune::TextEdit,
    pub object_seq: u64,
    pub object_status: Option<(Tone, String)>,
    pub gaia_wanted: bool,
    pub colour_pending: bool,
    /// How the last preview calibrated colour, and the Gaia measurement when it succeeded.
    pub colour_note: String,
    pub photometric: Option<photon_processing::develop::PhotometricColour>,
    /// Every setting shown with its explanation (Expert), or what will be done and the
    /// essentials only (Simple, the default).
    pub expert: bool,
    /// Develop renders after every edit (default); otherwise on "Render preview" only.
    pub live_preview: bool,
    /// Edits made since the shown rendering (live preview off).
    pub preview_stale: bool,
    /// Dual-band filter (ADR-013): whether the stack is one, its pictures and leak.
    pub dual: crate::dual_band::DualState,
}

impl Default for Work {
    fn default() -> Self {
        Work {
            prep: PrepareOptions::default(),
            align: true,
            analysis: Vec::new(),
            reports: None,
            develop: DevelopParams::default(),
            source: None,
            develop_seq: 0,
            export_seq: 0,
            developing: false,
            status: None,
            crop: None,
            color_matrix: None,
            sky: None,
            history: Default::default(),
            curve_channel: 0,
            curve_drag: None,
            histogram: Vec::new(),
            object: rune::TextEdit::new(""),
            object_seq: 0,
            object_status: None,
            gaia_wanted: false,
            colour_pending: false,
            colour_note: String::new(),
            photometric: None,
            expert: false,
            live_preview: true,
            preview_stale: false,
            dual: Default::default(),
        }
    }
}

impl App {
    /// True when any light is a CFA mosaic (preparation then demosaics it).
    pub fn has_cfa(&self) -> bool {
        self.frames.iter().any(|f| f.bayer_pattern.is_some())
    }

    /// The preparation sent with estimates and stacks, `None` to stack the sources as they are.
    pub fn prepare_options(&self) -> Option<PrepareOptions> {
        let mut o = self.work.prep.clone();
        o.register = self.work.align;
        o.needed(&self.frames).then_some(o)
    }

    pub fn analyze_frames(&mut self) {
        if self.job_running() || self.frames.is_empty() {
            return;
        }
        let Some(engine) = &self.engine else { return };
        let calibration = (!self.calibration.is_empty()).then(|| self.calibration.clone());
        let id = engine.send(Command::AnalyzeFrames {
            frames: self.frames.clone(),
            calibration,
            options: self.work.prep.clone(),
            policy: self.policy(),
        });
        if let Some(id) = id {
            self.work.analysis.clear();
            self.job = Some(JobView::new(JobId(id), JobKind::Analysis, None));
        }
    }

    /// The automatic develop settings of `epicphoton auto` for the current stack.
    pub fn reset_develop(&mut self) {
        let channels = self
            .work
            .source
            .as_ref()
            .map_or(1, |(_, img)| img.geometry.channels);
        self.work.develop =
            photon_app::auto::auto_develop(channels, self.work.crop, self.work.color_matrix);
        // Photometric colour calibration when the stack's header says where it points.
        self.work.develop.sky = self.work.sky;
        if self.work.dual.enabled && channels == 3 {
            photon_app::dual_band::apply(&mut self.work.develop);
        }
        self.work
            .history
            .reset("Automatic settings", &self.work.develop);
    }

    pub fn set_reference(&mut self, path: Option<PathBuf>) {
        self.work.prep.reference = path;
        self.replan();
    }

    /// After a Develop edit: renders at once with live preview, otherwise records the edit and
    /// marks the shown rendering as out of date.
    pub fn develop_preview(&mut self) {
        if self.work.live_preview {
            self.render_preview();
        } else {
            self.work.history.record(&self.work.develop);
            self.work.preview_stale = true;
        }
    }

    /// Renders the develop preview of the current stack into the viewport (the engine keeps
    /// only the newest request).
    pub fn render_preview(&mut self) {
        self.work.preview_stale = false;
        self.work.history.record(&self.work.develop);
        // Any other edit makes the kept median-star rendering stale: the split goes back to
        // before | developed.
        if !self.work.colour_pending {
            self.median_ready = false;
            self.compare_colour = false;
        }
        let (Some(engine), Some((_, img))) = (&self.engine, &self.work.source) else {
            return;
        };
        if let Some(seq) = engine.send(Command::DevelopPreview {
            image: img.clone(),
            params: self.work.develop.clone(),
            max_side: PREVIEW_SIDE,
            mask_tint: if self.light {
                photon_ui::Theme::light().accent_rgb
            } else {
                photon_ui::Theme::dark().accent_rgb
            },
        }) {
            self.work.develop_seq = seq;
            self.work.developing = true;
        }
    }

    pub fn develop_export(&mut self, ext: &str) {
        let (Some(engine), Some((path, _))) = (&self.engine, &self.work.source) else {
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "stack".into());
        let output = path.with_file_name(format!("{stem}_developed_{stamp}.{ext}"));
        if let Some(seq) = engine.send(Command::DevelopExport {
            source: path.clone(),
            params: self.work.develop.clone(),
            output,
        }) {
            self.work.export_seq = seq;
            self.work.status = Some((
                Tone::Accent,
                format!("Writing 16-bit {}…", ext.to_uppercase()),
            ));
        }
    }
}

/// Applies the events of these steps; returns true when the event was consumed here.
pub fn apply(s: &mut App, ev: &Event) -> bool {
    if crate::dual_band::apply(s, ev) {
        return true;
    }
    match ev {
        Event::FramesAnalyzed { id, metrics } => {
            if s.job.as_ref().is_some_and(|j| j.id == *id) {
                s.work.analysis = metrics.clone();
            }
        }
        Event::Prepared {
            reports,
            reference,
            common_rect,
            ..
        } => {
            s.work.reports = Some((reports.clone(), reference.clone()));
            s.work.crop = *common_rect;
        }
        Event::Developed { seq, preview } => {
            if *seq == s.work.develop_seq {
                s.work.developing = false;
                s.work.histogram = preview.histogram.clone();
                show(s, preview.clone());
                crate::colour::on_developed(s, preview);
                crate::dual_band::on_developed(s, preview);
            }
        }
        Event::DevelopFailed { seq, error } => {
            if *seq == s.work.develop_seq {
                s.work.developing = false;
                s.work.status = Some((Tone::Danger, error.clone()));
            }
        }
        Event::DevelopExported { seq, result } => {
            if *seq == s.work.export_seq {
                s.work.status = Some(match result {
                    Ok(o) => (
                        Tone::Success,
                        format!("Wrote {} and its parameters sidecar.", o.image.display()),
                    ),
                    Err(e) => (Tone::Danger, e.clone()),
                });
            }
        }
        Event::ObjectResolved { seq, name, result } => {
            if *seq == s.work.object_seq {
                crate::colour::on_resolved(s, name, result);
            }
        }
        _ => return false,
    }
    true
}

fn show(s: &mut App, p: PreviewImage) {
    s.apply(vec![Event::PreviewReady(p)]);
}

/// Running state of the analysis job, for the rail.
pub fn analysis_running(s: &App) -> Option<f64> {
    s.job
        .as_ref()
        .filter(|j| j.kind == JobKind::Analysis && !j.state.is_terminal())
        .map(|j| {
            j.progress
                .as_ref()
                .map(|p| p.done_units as f64 / p.total_units.max(1) as f64)
                .unwrap_or(0.0)
        })
}

impl App {
    /// Undo (`back`) or redo one develop edit and render it.
    pub fn develop_step_history(&mut self, back: bool) {
        let p = if back {
            self.work.history.undo()
        } else {
            self.work.history.redo()
        };
        if let Some(p) = p {
            self.work.develop = p;
            self.develop_preview();
        }
    }

    /// Goes back (or forward) to history entry `i` and renders it.
    pub fn develop_go(&mut self, i: usize) {
        if let Some(p) = self.work.history.go(i) {
            self.work.develop = p;
            self.develop_preview();
        }
    }

    /// The points of the curve being edited.
    pub fn curve_points(&mut self) -> &mut Vec<[f32; 2]> {
        let c = &mut self.work.develop.curves;
        match self.work.curve_channel {
            1 => &mut c.red,
            2 => &mut c.green,
            3 => &mut c.blue,
            _ => &mut c.master,
        }
    }
}

/// A gesture on the curve editor: points move live (the curve redraws at once); the picture
/// is rendered again, and the edit recorded, when the gesture ends.
pub fn curve_gesture(s: &mut App, g: photon_ui::CurveGesture, tx: &mut rune::Tx) {
    use photon_processing::curves::{drag_to, grab, remove_near};
    use photon_ui::CurveGesture;
    // Grab tolerance in curve units for the editor's size.
    let tol = photon_ui::GRAB_RADIUS / CURVE_EDITOR_SIZE;
    match g {
        CurveGesture::Press(at) => s.work.curve_drag = grab(s.curve_points(), at, tol),
        CurveGesture::Move(at) => {
            if let Some(i) = s.work.curve_drag {
                drag_to(s.curve_points(), i, at);
            }
        }
        CurveGesture::Release => {
            if s.work.curve_drag.take().is_some() {
                s.develop_preview();
            }
        }
        CurveGesture::Remove(at) => {
            s.work.curve_drag = None;
            if remove_near(s.curve_points(), at, tol) {
                s.develop_preview();
            }
        }
    }
    tx.instant();
}

/// Side of the curve editor in the Develop panel (points).
pub const CURVE_EDITOR_SIZE: f32 = 318.0;
