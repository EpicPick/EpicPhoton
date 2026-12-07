use photon_core::FrameInfo;
use photon_resources::{BudgetPolicy, LedgerSnapshot};
use photon_stacking::{
    BackendKind, ExportReport, MasterRef, Plan, Progress, RunStats, StackParams,
};
use photon_telemetry::Snapshot;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub u64);

/// Job lifecycle (ADR-001 §9). Pause/resume arrive with checkpoints (phase 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Estimating,
    Ready,
    Queued,
    Running,
    Cancelling,
    Cancelled,
    Completed,
    Failed,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            JobState::Estimating => "Estimating",
            JobState::Ready => "Ready",
            JobState::Queued => "Queued",
            JobState::Running => "Running",
            JobState::Cancelling => "Cancelling",
            JobState::Cancelled => "Cancelled",
            JobState::Completed => "Completed",
            JobState::Failed => "Failed",
        }
    }
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobState::Cancelled | JobState::Completed | JobState::Failed
        )
    }
}

/// A library row: indexed frame or file that failed validation (kept visible with its reason).
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // Imported frames dominate; avoid one allocation per row.
pub enum FrameRow {
    Frame(FrameInfo),
    Failed { path: PathBuf, reason: String },
}

/// A display rendering (sRGB RGBA8) of linear data, with how it was produced.
#[derive(Clone, Debug)]
pub struct PreviewImage {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    /// Integer downsampling factor from the native resolution (1 = native).
    pub downsample: u64,
    pub native: (u64, u64),
    /// The linear data the preview was rendered from, for pixel readouts (never modified).
    pub linear: Arc<photon_core::ImageF32>,
    /// Other renderings of the same area at the same size (Develop: before, star mask).
    pub layers: Vec<PreviewLayer>,
    /// Develop: brightness histogram of the rendering before the tone curves (bins over
    /// [0, 1], heights scaled to the tallest = 1); empty otherwise.
    pub histogram: Vec<f32>,
    /// Develop: how colour was calibrated (`DevelopReport::color_note`); empty otherwise.
    pub colour_note: String,
    /// Develop: the photometric calibration on Gaia stars, when it ran and succeeded.
    pub photometric: Option<photon_processing::develop::PhotometricColour>,
    /// Develop: the dual-band composition and its leak, when it ran (ADR-013).
    pub dual_band: Option<photon_processing::narrowband::DualBandReport>,
}

/// An alternative rendering of a preview, same size and placement.
#[derive(Clone, Debug)]
pub struct PreviewLayer {
    pub name: String,
    /// What it shows, for the viewport's caption (status never by colour alone).
    pub note: String,
    pub rgba: Arc<Vec<u8>>,
}

/// Telemetry plus the engine's own ledgers, coalesced for the UI.
#[derive(Clone, Debug)]
pub struct ResourceView {
    pub snapshot: Snapshot,
    pub vram_job: Option<LedgerSnapshot>,
    pub ram_job: Option<LedgerSnapshot>,
    pub cuda: Result<String, String>,
}

#[derive(Debug)]
pub enum Command {
    #[cfg(feature = "camera-raw")]
    ImportRaw {
        source: PathBuf,
        project: PathBuf,
        options: crate::raw::RawOptions,
        policy: BudgetPolicy,
    },
    /// Classifies a folder before importing it ([`crate::services::inspect_import`]).
    InspectImport {
        path: PathBuf,
    },
    /// Sets aside the frames converted from `source` into `project`
    /// ([`crate::raw::retire_group`]); answered by [`Event::RawGroupRetired`].
    RetireRawGroup {
        source: PathBuf,
        project: PathBuf,
    },
    /// Indexes `path` (the session root) and, when `slots` is not empty, the acquisition
    /// folders assigned to a frame type ([`crate::services::import_session`]).
    ImportFolder {
        path: PathBuf,
        recursive: bool,
        slots: Vec<(PathBuf, photon_core::FrameKind)>,
    },
    PreviewFrame {
        path: PathBuf,
    },
    Estimate {
        frames: Arc<Vec<FrameInfo>>,
        params: StackParams,
        policy: BudgetPolicy,
        output_dir: PathBuf,
        /// Calibrate, demosaic, register and normalise before stacking (ADR-008).
        prepare: Option<crate::prepare::PrepareOptions>,
    },
    StartStack {
        frames: Arc<Vec<FrameInfo>>,
        params: StackParams,
        policy: BudgetPolicy,
        output: PathBuf,
        overwrite: bool,
        prepare: Option<crate::prepare::PrepareOptions>,
    },
    /// Renders a develop preview of a linear image (display only; never writes).
    DevelopPreview {
        image: Arc<photon_core::ImageF32>,
        params: photon_processing::develop::DevelopParams,
        max_side: u32,
        /// Colour of the star-mask overlay (the theme's accent).
        mask_tint: [u8; 3],
    },
    /// Small renderings of the four pictures of a dual-band stack (HOO, Hα, OIII, as stacked)
    /// with these settings and Hα leak; answered by `Event::DualBandThumbs`.
    DualBandThumbs {
        image: Arc<photon_core::ImageF32>,
        params: photon_processing::develop::DevelopParams,
        leak: f32,
        side: u32,
    },
    /// Develops a linear image file into a 16-bit PNG or TIFF with a JSON sidecar.
    DevelopExport {
        source: PathBuf,
        params: photon_processing::develop::DevelopParams,
        output: PathBuf,
    },
    /// Sorts the sub-folders of a session folder by frame type from their names
    /// (`auto::role_of`); answered by `Event::SessionDetected`.
    DetectSession {
        path: PathBuf,
    },
    /// Reads which offline Gaia pack is installed (`Event::GaiaPackStatus`).
    QueryGaiaPack,
    /// Installs a prepared Gaia pack from a file or an http(s) URL, checked against `sha256`
    /// (`Event::GaiaPackProgress`, then `Event::GaiaPackInstalled` with the returned `seq`).
    InstallGaiaPack {
        source: String,
        sha256: Option<String>,
    },
    /// Stops a running pack install (nothing is left behind).
    CancelGaiaPack,
    /// Resolves an object name to its sky position with CDS Sesame (online, cached; only
    /// the name is sent). Answered by `Event::ObjectResolved` with the returned `seq`.
    ResolveObject {
        name: String,
    },
    /// Measures stars, FWHM, noise and background of every light (Analyse step).
    AnalyzeFrames {
        frames: Arc<Vec<FrameInfo>>,
        calibration: Option<photon_stacking::CalibrationSpec>,
        options: crate::prepare::PrepareOptions,
        policy: BudgetPolicy,
    },
    BuildMasters {
        session: Arc<crate::calibration::Session>,
        output_dir: PathBuf,
        backend: BackendKind,
        policy: BudgetPolicy,
    },
    Cancel(JobId),
}

#[derive(Debug)]
pub enum Event {
    RawProgress {
        id: JobId,
        done: usize,
        total: usize,
    },
    RawImported {
        id: JobId,
        count: usize,
    },
    RawGroupRetired {
        source: PathBuf,
        result: Result<bool, String>,
    },
    ImportInspected {
        path: PathBuf,
        result: Result<crate::services::ImportSource, String>,
    },
    ImportProgress {
        done: usize,
        total: usize,
    },
    ImportFinished {
        folder: PathBuf,
        rows: Vec<FrameRow>,
        masters: Vec<MasterRef>,
        elapsed_s: f64,
        /// Metadata corrected on the way (stale CFA, header role ≠ chosen role).
        notes: Vec<String>,
    },
    ImportFailed {
        folder: PathBuf,
        error: String,
    },
    PreviewReady(PreviewImage),
    PreviewFailed {
        path: PathBuf,
        error: String,
    },
    PlanReady {
        seq: u64,
        plan: Box<Plan>,
    },
    PlanFailed {
        seq: u64,
        error: String,
    },
    JobStateChanged {
        id: JobId,
        state: JobState,
    },
    StepProgress {
        id: JobId,
        progress: Progress,
    },
    JobCompleted {
        id: JobId,
        stats: RunStats,
        report: ExportReport,
    },
    MastersBuilt {
        id: JobId,
        masters: Vec<MasterRef>,
    },
    /// A develop preview; `seq` is the value `send` returned for its command.
    Developed {
        seq: u64,
        preview: PreviewImage,
    },
    DevelopFailed {
        seq: u64,
        error: String,
    },
    DualBandThumbs {
        seq: u64,
        result: Result<Vec<crate::dual_band::BandThumb>, String>,
    },
    DevelopExported {
        seq: u64,
        result: Result<Box<crate::develop::DevelopOutput>, String>,
    },
    /// Sub-folders of a session folder: each with the frame type its name says, `None` when
    /// it says nothing (they are ignored).
    SessionDetected {
        path: PathBuf,
        folders: Result<Vec<(PathBuf, Option<photon_core::FrameKind>)>, String>,
    },
    /// The installed offline Gaia pack, if any.
    GaiaPackStatus {
        installed: Option<PackInfo>,
    },
    /// Bytes of a pack install received so far, and the total when known.
    GaiaPackProgress {
        seq: u64,
        done: u64,
        total: Option<u64>,
    },
    GaiaPackInstalled {
        seq: u64,
        result: Result<PackInfo, String>,
    },
    /// RA and Dec (degrees) of a named object and the service that answered.
    ObjectResolved {
        seq: u64,
        name: String,
        result: Result<(f64, f64, String), String>,
    },
    /// Per-frame metrics of an `AnalyzeFrames` job, in frame order.
    FramesAnalyzed {
        id: JobId,
        metrics: Vec<(PathBuf, photon_registration::FrameMetrics)>,
    },
    /// What the preparation of a stack measured and decided for every light.
    Prepared {
        id: JobId,
        reports: Vec<crate::prepare::FrameReport>,
        reference: PathBuf,
        /// Area every included frame covers `(x, y, width, height)`: the automatic crop.
        common_rect: Option<[u64; 4]>,
    },
    JobFailed {
        id: JobId,
        error: String,
    },
    Resource(Box<ResourceView>),
}

/// An installed offline Gaia pack (ADR-011).
#[derive(Clone, Debug, PartialEq)]
pub struct PackInfo {
    pub g_max: f32,
    pub stars: u64,
    pub bytes: u64,
}
