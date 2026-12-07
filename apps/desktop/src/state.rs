//! Application state and the reducer for engine events. Views read this; handlers mutate it.

use photon_app::calibration::{Session, masters_dir, pick_calibration};
use photon_app::{Command, Engine, Event, FrameRow, JobId, JobState, ResourceView};
use photon_core::{FrameInfo, FrameKind, ImageF32};
use photon_resources::{Blocker, BudgetPolicy};
use photon_stacking::{
    Algorithm, BackendKind, CalibrationSpec, ExportReport, MasterKind, MasterRef, Plan, Progress,
    RunStats, StackParams,
};
use rune::Pixels;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

pub const HISTORY: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Project,
    Performance,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Import,
    Analyze,
    Calibrate,
    Align,
    Stack,
    Develop,
    Export,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlgoChoice {
    Mean,
    Sigma,
    Median,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ImportState {
    Idle,
    Scanning { done: usize, total: usize },
    Done { elapsed_s: f64 },
    Failed(String),
}

pub struct PreviewMeta {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub downsample: u64,
    pub native: (u64, u64),
    pub linear: Arc<ImageF32>,
    /// The main rendering, and the other layers of the same area (Develop: before, star mask).
    pub rgba: Arc<Vec<u8>>,
    pub layers: Vec<photon_app::PreviewLayer>,
}

pub struct JobView {
    pub id: JobId,
    pub state: JobState,
    pub progress: Option<Progress>,
    pub stats: Option<RunStats>,
    pub error: Option<String>,
    /// The plan shown when the job was launched, to compare estimate and measurement.
    pub estimate: Option<Box<Plan>>,
    pub kind: JobKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Stack,
    Masters,
    Analysis,
}

impl JobView {
    pub fn new(id: JobId, kind: JobKind, estimate: Option<Box<Plan>>) -> JobView {
        JobView {
            id,
            state: JobState::Queued,
            progress: None,
            stats: None,
            error: None,
            estimate,
            kind,
        }
    }
}

pub struct App {
    pub engine: Option<Engine>,
    pub light: bool,
    pub tab: Tab,
    pub step: Step,
    pub folder: Option<PathBuf>,
    pub rows: Vec<FrameRow>,
    pub frames: Arc<Vec<FrameInfo>>,
    pub session: Arc<Session>,
    pub calibration_groups: Vec<(MasterKind, FrameInfo, usize)>,
    pub calibration: CalibrationSpec,
    pub calibration_issues: (Vec<String>, Vec<Blocker>),
    pub import: ImportState,
    pub import_flow: crate::import_flow::ImportFlow,
    /// The offline Gaia pack (Settings, status bar).
    pub pack: crate::pack::PackState,
    pub work: crate::work::Work,
    pub selected: Option<usize>,
    pub image: Pixels,
    pub preview: Option<PreviewMeta>,
    pub preview_loading: bool,
    /// `None` = fit to the viewport; otherwise points per preview pixel.
    pub zoom: Option<f32>,
    pub pan: [f32; 2],
    pub pan_start: [f32; 2],
    pub vp_size: [f32; 2],
    pub hover: Option<[f32; 2]>,
    pub algo: AlgoChoice,
    pub klow: f64,
    pub khigh: f64,
    pub iters: f64,
    pub backend: BackendKind,
    pub gpu_pct: f64,
    pub ram_pct: f64,
    pub plan_seq: u64,
    pub plan: Option<Box<Plan>>,
    pub plan_error: Option<String>,
    pub job: Option<JobView>,
    pub artifacts: Vec<ExportReport>,
    pub res: Option<ResourceView>,
    pub hist_vram: VecDeque<f32>,
    pub hist_util: VecDeque<f32>,
    pub hist_job: VecDeque<f32>,
    pub notice: Option<String>,
    /// Shown rendering: 0 the main one, i the layer i − 1 (kept across re-renders).
    pub view_layer: usize,
    /// Develop comparison: the "Before" layer left of the split, the shown rendering right.
    pub compare: bool,
    /// Split position as a fraction of the image width, and whether its handle is dragged.
    pub split: f32,
    pub split_drag: bool,
    /// The "Before" rendering shown left of the split.
    pub image_before: Pixels,
    /// Colour comparison (ADR-011): the rendering with the median star made white, kept when
    /// Gaia colours are asked for, shown left of the split instead of "Before".
    pub image_median: Pixels,
    /// `image_median` matches the current settings but the colour calibration.
    pub median_ready: bool,
    /// The split compares median star | Gaia instead of before | developed.
    pub compare_colour: bool,
}

impl App {
    /// Shows the main rendering (0) or a layer (i ≥ 1) of the current preview.
    pub fn show_layer(&mut self, i: usize) {
        let Some(p) = &self.preview else {
            return;
        };
        let i = if i > p.layers.len() { 0 } else { i };
        let rgba = if i == 0 {
            &p.rgba
        } else {
            &p.layers[i - 1].rgba
        };
        self.image.set(p.width, p.height, (**rgba).clone());
        if let Some(b) = p.layers.iter().find(|l| l.name == "Before") {
            self.image_before.set(p.width, p.height, (*b.rgba).clone());
        } else {
            self.compare = false;
        }
        self.view_layer = i;
    }

    /// The application at start-up: a blank project plus the remembered settings.
    pub fn new() -> App {
        let mut app = App::blank();
        app.import_flow.output_base = crate::import_flow::load_output_base();
        app
    }

    /// A blank project with default settings (no file is read).
    pub(crate) fn blank() -> App {
        App {
            engine: None,
            light: false,
            tab: Tab::Project,
            step: Step::Import,
            folder: None,
            rows: Vec::new(),
            frames: Arc::new(Vec::new()),
            session: Arc::new(Session::default()),
            calibration_groups: Vec::new(),
            calibration: CalibrationSpec::default(),
            calibration_issues: Default::default(),
            import: ImportState::Idle,
            import_flow: Default::default(),
            pack: Default::default(),
            work: Default::default(),
            selected: None,
            image: Pixels::new(),
            preview: None,
            preview_loading: false,
            zoom: None,
            pan: [0.0, 0.0],
            pan_start: [0.0, 0.0],
            vp_size: [0.0, 0.0],
            hover: None,
            algo: AlgoChoice::Sigma,
            klow: 3.0,
            khigh: 3.0,
            iters: 10.0,
            backend: BackendKind::Cuda,
            gpu_pct: 80.0,
            ram_pct: 60.0,
            plan_seq: 0,
            plan: None,
            plan_error: None,
            job: None,
            artifacts: Vec::new(),
            res: None,
            hist_vram: VecDeque::with_capacity(HISTORY),
            hist_util: VecDeque::with_capacity(HISTORY),
            hist_job: VecDeque::with_capacity(HISTORY),
            notice: None,
            view_layer: 0,
            compare: false,
            split: 0.5,
            split_drag: false,
            image_before: Pixels::new(),
            image_median: Pixels::new(),
            median_ready: false,
            compare_colour: false,
        }
    }

    /// Starts over with an empty project: frames, checklist, masters, plan, stack and Develop
    /// state are dropped; the engine, theme, stack and budget settings and telemetry are kept.
    /// Nothing is deleted on disk. Refused while a job or an import runs.
    pub fn new_session(&mut self) {
        if crate::import_flow::busy(self) {
            return;
        }
        let old = std::mem::replace(self, App::blank());
        self.import_flow.output_base = old.import_flow.output_base.clone();
        self.engine = old.engine;
        self.light = old.light;
        self.algo = old.algo;
        self.klow = old.klow;
        self.khigh = old.khigh;
        self.iters = old.iters;
        self.backend = old.backend;
        self.gpu_pct = old.gpu_pct;
        self.ram_pct = old.ram_pct;
        self.res = old.res;
        self.hist_vram = old.hist_vram;
        self.hist_util = old.hist_util;
        self.hist_job = old.hist_job;
        // The viewport keeps drawing into the same pixel buffer.
        self.image = old.image;
    }

    pub fn params(&self) -> StackParams {
        let mut params = StackParams::new(
            match self.algo {
                AlgoChoice::Mean => Algorithm::Mean,
                AlgoChoice::Sigma => Algorithm::SigmaClip {
                    klow: self.klow as f32,
                    khigh: self.khigh as f32,
                    max_iter: self.iters as u32,
                },
                AlgoChoice::Median => Algorithm::Median,
            },
            self.backend,
        );
        params.calibration = Some(self.calibration.clone());
        params
    }

    pub fn policy(&self) -> BudgetPolicy {
        BudgetPolicy {
            gpu_fraction: self.gpu_pct / 100.0,
            ram_fraction: self.ram_pct / 100.0,
            ..Default::default()
        }
    }

    pub fn output_dir(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|f| f.join("EpicPhoton"))
    }

    pub fn job_running(&self) -> bool {
        if self.import_flow.active.is_some() {
            return true;
        }
        self.job.as_ref().is_some_and(|j| !j.state.is_terminal())
    }

    pub fn failed_rows(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| matches!(r, FrameRow::Failed { .. }))
            .count()
    }

    /// Indexes the session: `root` (the output folder, recursively) plus the acquisition
    /// folders of the checklist read in place with their frame type.
    pub fn import_session(&mut self, root: PathBuf, slots: Vec<(PathBuf, photon_core::FrameKind)>) {
        if self.job_running() || matches!(self.import, ImportState::Scanning { .. }) {
            return;
        }
        if let Some(e) = &self.engine {
            e.send(Command::ImportFolder {
                path: root.clone(),
                recursive: true,
                slots,
            });
            e.watch_disk(root.clone());
        }
        self.folder = Some(root);
        self.import_flow.notes.clear();
        self.rows.clear();
        self.frames = Arc::new(Vec::new());
        self.session = Arc::new(Session::default());
        self.calibration_groups.clear();
        self.calibration = CalibrationSpec::default();
        self.calibration_issues = Default::default();
        self.job = None;
        self.selected = None;
        self.plan = None;
        self.plan_error = None;
        self.plan_seq = 0;
        self.import = ImportState::Scanning { done: 0, total: 0 };
        self.step = Step::Import;
        self.tab = Tab::Project;
    }

    pub fn select_frame(&mut self, i: usize) {
        self.selected = Some(i);
        if let (Some(e), Some(FrameRow::Frame(f))) = (&self.engine, self.rows.get(i)) {
            self.preview_loading = true;
            e.send(Command::PreviewFrame {
                path: f.path.clone(),
            });
        }
    }

    /// Re-estimates whenever inputs change (ADR-001 §7.2). Stale answers are ignored by seq.
    pub fn replan(&mut self) {
        self.plan = None;
        self.plan_error = None;
        let (Some(e), Some(out)) = (&self.engine, self.output_dir()) else {
            return;
        };
        if self.frames.is_empty() {
            self.plan = None;
            return;
        }
        let seq = e.send(Command::Estimate {
            frames: self.frames.clone(),
            params: self.params(),
            policy: self.policy(),
            output_dir: out,
            prepare: self.prepare_options(),
        });
        self.plan_seq = seq.unwrap_or(0);
    }

    pub fn start_stack(&mut self) {
        if self.job_running() || !self.plan.as_ref().is_some_and(|p| p.preflight.viable()) {
            return;
        }
        let (Some(e), Some(dir)) = (&self.engine, self.output_dir()) else {
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let alg = match self.algo {
            AlgoChoice::Mean => "mean",
            AlgoChoice::Sigma => "sigma",
            AlgoChoice::Median => "median",
        };
        let output = dir.join(format!("stack_{alg}_{}f_{stamp}.fits", self.frames.len()));
        let id = e.send(Command::StartStack {
            frames: self.frames.clone(),
            params: self.params(),
            policy: self.policy(),
            output,
            overwrite: false,
            prepare: self.prepare_options(),
        });
        if let Some(id) = id {
            self.work.reports = None;
            self.job = Some(JobView::new(JobId(id), JobKind::Stack, self.plan.clone()));
        }
    }

    pub fn build_masters(&mut self) {
        if self.job_running() || self.calibration_groups.is_empty() {
            return;
        }
        let (Some(engine), Some(folder)) = (&self.engine, &self.folder) else {
            return;
        };
        let id = engine.send(Command::BuildMasters {
            session: self.session.clone(),
            output_dir: masters_dir(folder),
            backend: self.backend,
            policy: self.policy(),
        });
        if let Some(id) = id {
            self.job = Some(JobView::new(JobId(id), JobKind::Masters, None));
        }
    }

    fn select_masters(&mut self, masters: &[MasterRef]) {
        self.calibration = pick_calibration(&self.frames, masters);
        self.calibration_issues = self.calibration.check(&self.frames);
    }

    pub fn cancel_job(&mut self) {
        if let (Some(engine), Some(active)) = (&self.engine, &self.import_flow.active) {
            engine.send(Command::Cancel(active.id));
            return;
        }
        if let (Some(e), Some(j)) = (&self.engine, &self.job) {
            e.send(Command::Cancel(j.id));
        }
    }

    /// Applies engine events; returns true when anything visible changed.
    pub fn apply(&mut self, events: Vec<Event>) -> bool {
        let changed = !events.is_empty();
        for ev in events {
            if crate::import_flow::apply(self, &ev)
                || crate::import_session::apply(self, &ev)
                || crate::work::apply(self, &ev)
                || crate::pack::apply(self, &ev)
            {
                continue;
            }
            match ev {
                Event::RawProgress { .. }
                | Event::RawGroupRetired { .. }
                | Event::RawImported { .. }
                | Event::ImportInspected { .. }
                | Event::FramesAnalyzed { .. }
                | Event::Prepared { .. }
                | Event::Developed { .. }
                | Event::DevelopFailed { .. }
                | Event::DevelopExported { .. }
                | Event::DualBandThumbs { .. }
                | Event::ObjectResolved { .. }
                | Event::GaiaPackStatus { .. }
                | Event::GaiaPackProgress { .. }
                | Event::GaiaPackInstalled { .. }
                | Event::SessionDetected { .. } => {}
                Event::ImportProgress { done, total } => {
                    self.import = ImportState::Scanning { done, total }
                }
                Event::ImportFinished {
                    folder,
                    rows,
                    masters,
                    elapsed_s,
                    notes: _,
                } => {
                    if Some(&folder) != self.folder.as_ref() {
                        continue;
                    }
                    let session = Session::from_rows(&rows);
                    self.frames = Arc::new(session.lights.clone());
                    self.calibration_groups = session.calibration_groups();
                    self.session = Arc::new(session);
                    self.rows = rows;
                    self.select_masters(&masters);
                    self.import = ImportState::Done { elapsed_s };
                    if let Some(i) = self
                        .rows
                        .iter()
                        .position(|r| matches!(r, FrameRow::Frame(f) if matches!(f.kind, FrameKind::Light | FrameKind::Unknown)))
                        .or_else(|| self.rows.iter().position(|r| matches!(r, FrameRow::Frame(_))))
                    {
                        self.select_frame(i);
                    }
                    self.replan();
                    // The next line found by "Choose the session folder…", now that indexing is done.
                    crate::import_session::advance(self);
                }
                Event::ImportFailed { error, .. } => {
                    self.import = ImportState::Failed(error);
                    crate::import_session::advance(self);
                }
                Event::PreviewReady(p) => {
                    if self.view_layer > p.layers.len() {
                        self.view_layer = 0;
                    }
                    // A develop re-render keeps the zoom and the shown layer; a new image fits.
                    let same_area = self.preview.as_ref().is_some_and(|q| {
                        q.native == p.native && q.title == p.title && !p.layers.is_empty()
                    });
                    self.preview = Some(PreviewMeta {
                        title: p.title,
                        width: p.width,
                        height: p.height,
                        downsample: p.downsample,
                        native: p.native,
                        linear: p.linear,
                        rgba: p.rgba,
                        layers: p.layers,
                    });
                    self.show_layer(self.view_layer);
                    self.preview_loading = false;
                    if !same_area {
                        self.zoom = None;
                    }
                }
                Event::PreviewFailed { path, error } => {
                    self.preview_loading = false;
                    self.notice = Some(format!("Cannot preview {}: {error}", path.display()));
                }
                Event::PlanReady { seq, plan } => {
                    if seq == self.plan_seq {
                        self.plan = Some(plan);
                        self.plan_error = None;
                    }
                }
                Event::PlanFailed { seq, error } => {
                    if seq == self.plan_seq {
                        self.plan = None;
                        self.plan_error = Some(error);
                    }
                }
                Event::JobStateChanged { id, state } => {
                    if let Some(j) = self.job.as_mut().filter(|j| j.id == id) {
                        j.state = state;
                    }
                    if state.is_terminal() {
                        self.replan();
                    }
                }
                Event::StepProgress { id, progress } => {
                    if let Some(j) = self.job.as_mut().filter(|j| j.id == id) {
                        j.progress = Some(progress);
                    }
                }
                Event::JobCompleted { id, stats, report } => {
                    if let Some(j) = self.job.as_mut().filter(|j| j.id == id) {
                        j.stats = Some(stats);
                    }
                    // The engine sends the stack preview just before: develop that stack.
                    if let Some(p) = &self.preview {
                        self.work.source = Some((report.image.clone(), p.linear.clone()));
                        self.work.color_matrix = report.color_matrix;
                        self.work.sky = report.pointing.and_then(photon_app::auto::sky_hint);
                        self.work.dual = crate::dual_band::DualState::for_stack(
                            photon_processing::narrowband::detect(
                                report.filter.as_deref(),
                                report.camera.as_deref(),
                            ),
                        );
                        self.work.status = None;
                        self.reset_develop();
                    }
                    self.artifacts.insert(0, report);
                }
                Event::MastersBuilt { id, masters } => {
                    if self.job.as_ref().is_some_and(|j| j.id == id) {
                        self.select_masters(&masters);
                    }
                }
                Event::JobFailed { id, error } => {
                    if let Some(j) = self.job.as_mut().filter(|j| j.id == id) {
                        j.error = Some(error);
                    }
                }
                Event::Resource(view) => {
                    if let Some(g) = &view.snapshot.gpu {
                        push(&mut self.hist_vram, g.vram_used as f32);
                        push(&mut self.hist_util, g.util_gpu_pct.unwrap_or(0) as f32);
                    }
                    push(
                        &mut self.hist_job,
                        view.vram_job.map(|l| l.in_use as f32).unwrap_or(0.0),
                    );
                    self.res = Some(*view);
                }
            }
        }
        changed
    }
}

fn push(q: &mut VecDeque<f32>, v: f32) {
    if q.len() == HISTORY {
        q.pop_front();
    }
    q.push_back(v);
}
