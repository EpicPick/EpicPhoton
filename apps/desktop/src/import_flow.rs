//! Guided import (design A, "checklist"): the five frame types of a session in order, each with
//! its own folder. Camera RAW folders are converted into the output folder with the type of
//! their line (a RAW file does not record it); FITS, XISF and TIFF folders are indexed in place,
//! their header type winning over the line's (reported). The output folder is the session
//! root: converted frames, masters and results go there, never next to the originals.

use crate::state::{App, ImportState, Step};
use photon_app::raw::{RawOptions, Role};
use photon_app::services::ImportSource;
use photon_app::{Command, Event, JobId, JobState};
use photon_core::FrameKind;
use rune::{FileDialogOptions, Tx};
use std::path::{Path, PathBuf};

/// One line of the checklist.
pub struct Kind {
    pub kind: FrameKind,
    role: Role,
    pub name: &'static str,
    pub what: &'static str,
    pub why: &'static str,
    pub required: bool,
}

pub const KINDS: [Kind; 5] = [
    Kind {
        kind: FrameKind::Light,
        role: Role::Light,
        name: "Lights",
        what: "Sky frames of the target.",
        why: "The frames that make the picture. Choose the folder that holds only them.",
        required: true,
    },
    Kind {
        kind: FrameKind::Dark,
        role: Role::Dark,
        name: "Darks",
        what: "Lens cap on, same exposure, ISO/gain and temperature as the lights.",
        why: "Darks remove the sensor's thermal signal and hot pixels.",
        required: false,
    },
    Kind {
        kind: FrameKind::Flat,
        role: Role::Flat,
        name: "Flats",
        what: "Evenly lit frames, same optics and focus as the lights.",
        why: "Flats correct vignetting and dust shadows.",
        required: false,
    },
    Kind {
        kind: FrameKind::Bias,
        role: Role::Bias,
        name: "Bias",
        what: "Lens cap on, shortest exposure.",
        why: "Bias frames remove the sensor offset from the flats (and lights without darks).",
        required: false,
    },
    Kind {
        kind: FrameKind::DarkFlat,
        role: Role::DarkFlat,
        name: "Dark flats",
        what: "Lens cap on, same exposure as the flats.",
        why: "Dark flats replace bias frames for flats with long exposures.",
        required: false,
    },
];

#[derive(Clone, PartialEq)]
pub enum SlotState {
    Empty,
    Skipped,
    Checking,
    Converting,
    Ready {
        files: usize,
        format: String,
    },
    /// Its converted frames are being set aside before another folder is chosen.
    Replacing,
    Failed(String),
}

#[derive(Clone)]
pub struct Slot {
    pub source: Option<PathBuf>,
    /// Camera RAW, converted into the output folder.
    pub raw: bool,
    pub state: SlotState,
}

/// A RAW conversion running for one line.
pub struct ActiveImport {
    pub id: JobId,
    slot: usize,
    state: JobState,
    pub done: usize,
    pub total: usize,
    error: Option<String>,
}

pub struct ImportFlow {
    pub slots: Vec<Slot>,
    /// Session root: converted frames, masters and results.
    pub output: Option<PathBuf>,
    /// Parent of the last output folder chosen (remembered in the settings file).
    pub output_base: Option<PathBuf>,
    /// Line whose folder is being classified.
    pub inspecting: Option<usize>,
    pub active: Option<ActiveImport>,
    /// Corrections reported by the last indexing (stale CFA, header type ≠ line).
    pub notes: Vec<String>,
    /// "New session" was pressed: waiting for the confirmation.
    pub confirm_reset: bool,
    /// Lines found by "Choose the session folder…" still to inspect, in order.
    pub queue: Vec<(usize, PathBuf)>,
    /// What that detection found and ignored.
    pub detected: Vec<String>,
}

impl Default for ImportFlow {
    fn default() -> Self {
        Self {
            slots: vec![
                Slot {
                    source: None,
                    raw: false,
                    state: SlotState::Empty,
                };
                KINDS.len()
            ],
            output: None,
            output_base: None,
            inspecting: None,
            active: None,
            notes: Vec::new(),
            confirm_reset: false,
            queue: Vec::new(),
            detected: Vec::new(),
        }
    }
}

impl ImportFlow {
    /// The first line still waiting for a folder (or a "none").
    pub fn current(&self) -> Option<usize> {
        self.slots
            .iter()
            .position(|s| matches!(s.state, SlotState::Empty | SlotState::Failed(_)))
    }

    pub fn lights_ready(&self) -> bool {
        matches!(self.slots[0].state, SlotState::Ready { .. })
    }
}

/// True while a folder is being classified, scanned or converted.
pub fn busy(s: &App) -> bool {
    s.job_running()
        || s.import_flow.inspecting.is_some()
        || matches!(s.import, ImportState::Scanning { .. })
}

/// Ctrl+O / Ctrl+I and the empty viewport: choose the folder of the current line.
pub fn open_folder_dialog(s: &mut App, tx: &mut Tx) {
    s.step = Step::Import;
    if let Some(i) = s.import_flow.current() {
        pick(s, tx, i);
    }
}

pub(crate) fn pick(s: &mut App, tx: &mut Tx, i: usize) {
    if busy(s) {
        return;
    }
    let k = &KINDS[i];
    tx.open_folder(
        FileDialogOptions {
            title: format!(
                "Choose the folder of {} (only {})",
                k.name.to_lowercase(),
                k.name.to_lowercase()
            ),
            ..Default::default()
        },
        move |s: &mut App, result, _| match result {
            Ok(Some(path)) => inspect(s, i, path),
            Ok(None) => {}
            Err(e) => s.notice = Some(format!("File dialog unavailable: {e}")),
        },
    );
}

pub(crate) fn inspect(s: &mut App, i: usize, path: PathBuf) {
    if busy(s) {
        return;
    }
    let Some(engine) = &s.engine else { return };
    engine.send(Command::InspectImport { path: path.clone() });
    if s.import_flow.output.is_none() {
        s.import_flow.output = Some(default_output(s.import_flow.output_base.as_deref(), &path));
    }
    let slot = &mut s.import_flow.slots[i];
    slot.source = Some(path);
    slot.state = SlotState::Checking;
    s.import_flow.inspecting = Some(i);
}

/// Where the Studio remembers its settings (`%APPDATA%\EpicPhoton\studio.json`).
fn settings_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("EpicPhoton").join("studio.json"))
}

/// The parent of the last output folder chosen, remembered between sessions (start-up only).
pub fn load_output_base() -> Option<PathBuf> {
    let text = std::fs::read_to_string(settings_path()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("output_base")?.as_str().map(PathBuf::from)
}

/// Remembers `base` off the UI thread (a failure only loses the memory).
fn save_output_base(base: PathBuf) {
    let Some(path) = settings_path() else { return };
    std::thread::spawn(move || {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let v = serde_json::json!({ "output_base": base });
        if let Ok(text) = serde_json::to_string_pretty(&v) {
            let _ = std::fs::write(&path, text);
        }
    });
}

/// `<base>\<session>`, the base being the remembered one or `<Pictures>\EpicPhoton`: the
/// session is the folder holding the chosen one when that one is named after a frame type
/// (`…\M42\lights` → `M42`), else the folder itself.
fn default_output(remembered: Option<&Path>, source: &Path) -> PathBuf {
    let typed = source
        .file_name()
        .map(|n| photon_app::auto::role_of(Path::new(n)).is_some())
        .unwrap_or(false);
    let session = if typed {
        source.parent().unwrap_or(source)
    } else {
        source
    };
    let name = session
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "session".into());
    let fallback = || {
        std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Pictures"))
            .unwrap_or_else(std::env::temp_dir)
            .join("EpicPhoton")
    };
    let out = remembered
        .map_or_else(fallback, Path::to_path_buf)
        .join(&name);
    // Never over or inside the originals: a remembered base next to them (`testingPHOTON`
    // for `testingPHOTONOrionOrionights`) made the session root the folder holding them,
    // and indexing that root took old results in it (`orionFinal`) for lights.
    if overlaps(&out, source) {
        fallback().join(name)
    } else {
        out
    }
}

/// True when `output` holds `source` or lies inside it (case ignored: Windows paths).
pub(crate) fn overlaps(output: &Path, source: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .to_lowercase()
            .trim_end_matches(['\\', '/'])
            .to_string()
    };
    let (o, s) = (norm(output), norm(source));
    let under = |a: &str, b: &str| {
        a == b || a.starts_with(&format!("{b}\\")) || a.starts_with(&format!("{b}/"))
    };
    under(&s, &o) || under(&o, &s)
}

pub(crate) fn choose_output(_: &mut App, tx: &mut Tx) {
    tx.open_folder(
        FileDialogOptions {
            title: "Choose where converted frames, masters and results go".into(),
            ..Default::default()
        },
        |s: &mut App, result, _| {
            if let Ok(Some(path)) = result {
                // Results never go over or inside the originals (they would be indexed with them).
                if let Some(src) = s
                    .import_flow
                    .slots
                    .iter()
                    .filter_map(|sl| sl.source.as_deref())
                    .find(|src| overlaps(&path, src))
                {
                    s.notice = Some(format!(
                        "{} holds or is inside the frames of {}: choose a folder apart from the originals.",
                        path.display(),
                        src.display()
                    ));
                    return;
                }
                if let Some(base) = path.parent() {
                    s.import_flow.output_base = Some(base.to_path_buf());
                    save_output_base(base.to_path_buf());
                }
                s.import_flow.output = Some(path);
                reindex(s);
            }
        },
    );
}

/// Starts replacing a converted RAW line: its frames are set aside by the engine.
pub(crate) fn replace(s: &mut App, i: usize) {
    let (Some(engine), Some(project), Some(source)) = (
        &s.engine,
        s.import_flow.output.clone(),
        s.import_flow.slots[i].source.clone(),
    ) else {
        return;
    };
    engine.send(Command::RetireRawGroup { source, project });
    s.import_flow.slots[i].state = SlotState::Replacing;
}

/// The output folder may change only before any RAW line was converted into it.
pub(crate) fn output_movable(s: &App) -> bool {
    !s.import_flow
        .slots
        .iter()
        .any(|sl| sl.raw && matches!(sl.state, SlotState::Ready { .. } | SlotState::Converting))
}

fn convert(s: &mut App, i: usize) {
    let (Some(engine), Some(output), Some(source)) = (
        &s.engine,
        s.import_flow.output.clone(),
        s.import_flow.slots[i].source.clone(),
    ) else {
        return;
    };
    let id = engine.send(Command::ImportRaw {
        source,
        project: output,
        options: RawOptions {
            kind: KINDS[i].role,
            filter: None,
            iso: None,
            exposure_s: None,
        },
        policy: s.policy(),
    });
    if let Some(id) = id {
        s.import_flow.slots[i].state = SlotState::Converting;
        s.import_flow.active = Some(ActiveImport {
            id: JobId(id),
            slot: i,
            state: JobState::Queued,
            done: 0,
            total: 0,
            error: None,
        });
    }
}

/// Re-indexes the session: the output folder plus the FITS lines in place.
fn reindex(s: &mut App) {
    let Some(root) = s.import_flow.output.clone() else {
        return;
    };
    let slots: Vec<(PathBuf, FrameKind)> = s
        .import_flow
        .slots
        .iter()
        .zip(&KINDS)
        .filter(|(sl, _)| !sl.raw && matches!(sl.state, SlotState::Ready { .. }))
        .filter_map(|(sl, k)| sl.source.clone().map(|p| (p, k.kind)))
        .collect();
    s.import_session(root, slots);
}

pub fn apply(s: &mut App, event: &Event) -> bool {
    if let Event::ImportInspected { path, result } = event {
        let Some(i) = s.import_flow.inspecting else {
            return true;
        };
        if s.import_flow.slots[i].source.as_ref() != Some(path) {
            return true;
        }
        s.import_flow.inspecting = None;
        match result {
            Ok(ImportSource::Linear { format, count }) => {
                let slot = &mut s.import_flow.slots[i];
                slot.raw = false;
                slot.state = SlotState::Ready {
                    files: *count,
                    format: format.clone(),
                };
                reindex(s);
            }
            Ok(ImportSource::Raw { format, count }) => {
                let slot = &mut s.import_flow.slots[i];
                slot.raw = true;
                slot.state = SlotState::Ready {
                    files: *count,
                    format: format.clone(),
                };
                convert(s, i);
            }
            Err(e) => s.import_flow.slots[i].state = SlotState::Failed(e.clone()),
        }
        crate::import_session::advance(s);
        return true;
    }
    if let Event::ImportFinished { folder, notes, .. } = event
        && s.folder.as_ref() == Some(folder)
    {
        s.import_flow.notes = notes.clone();
        return false; // the session state is applied by the caller
    }
    if let Event::RawGroupRetired { source, result } = event {
        if let Some(i) =
            s.import_flow.slots.iter().position(|sl| {
                sl.state == SlotState::Replacing && sl.source.as_ref() == Some(source)
            })
        {
            match result {
                Ok(_) => {
                    s.import_flow.slots[i] = Slot {
                        source: None,
                        raw: false,
                        state: SlotState::Empty,
                    };
                    reindex(s);
                }
                Err(e) => {
                    s.import_flow.slots[i].state =
                        SlotState::Failed(format!("could not set the converted frames aside: {e}"))
                }
            }
        }
        return true;
    }
    let Some(active) = s.import_flow.active.as_mut() else {
        return false;
    };
    match event {
        Event::RawProgress { id, done, total } if *id == active.id => {
            active.done = *done;
            active.total = *total;
        }
        Event::RawImported { id, count } if *id == active.id => {
            active.done = *count;
        }
        Event::JobFailed { id, error } if *id == active.id => {
            active.error = Some(error.clone());
        }
        Event::JobStateChanged { id, state } if *id == active.id => {
            active.state = *state;
            if state.is_terminal() {
                let active = s.import_flow.active.take().expect("active job matched");
                let slot = &mut s.import_flow.slots[active.slot];
                let error = active
                    .error
                    .unwrap_or_else(|| "RAW conversion failed.".into());
                match state {
                    JobState::Completed => {
                        slot.state = SlotState::Ready {
                            files: active.done,
                            format: format_of(slot),
                        };
                        reindex(s);
                    }
                    // The same folder converted earlier into this output: its frames are there.
                    _ if error.contains("already been imported") => {
                        slot.state = SlotState::Ready {
                            files: active.done,
                            format: format_of(slot),
                        };
                        reindex(s);
                    }
                    JobState::Cancelled => slot.state = SlotState::Empty,
                    _ => slot.state = SlotState::Failed(error),
                }
            }
        }
        _ => return false,
    }
    true
}

fn format_of(slot: &Slot) -> String {
    match &slot.state {
        SlotState::Ready { format, .. } => format.clone(),
        _ => "RAW".into(),
    }
}

/// Headless review: a session half imported (lights and darks done, flats current).
pub fn demo(s: &mut App) {
    let f = &mut s.import_flow;
    f.output = Some(PathBuf::from(
        "C:\\Users\\you\\Pictures\\EpicPhoton\\OrionNebula",
    ));
    f.slots[0] = Slot {
        source: Some("E:\\Astro\\OrionNebula\\lights".into()),
        raw: true,
        state: SlotState::Ready {
            files: 134,
            format: "CR2".into(),
        },
    };
    f.slots[1] = Slot {
        source: Some("E:\\Astro\\OrionNebula\\darks".into()),
        raw: true,
        state: SlotState::Ready {
            files: 16,
            format: "CR2".into(),
        },
    };
    f.slots[4].state = SlotState::Skipped;
}

/// Headless scene: the session folder in `EPICPHOTON_DEMO_SESSION` (sub-folders `lights`,
/// `darks`, `flats`, `biases`) indexed by the real service, with its notes on the lines.
pub fn demo_session(s: &mut App) {
    let Some(root) = std::env::var_os("EPICPHOTON_DEMO_SESSION").map(PathBuf::from) else {
        return;
    };
    let names = ["lights", "darks", "flats", "biases", "darkflats"];
    let slots: Vec<(PathBuf, FrameKind)> = KINDS
        .iter()
        .zip(names)
        .map(|(k, n)| (root.join(n), k.kind))
        .filter(|(p, _)| p.is_dir())
        .collect();
    let out = root.join(".epicphoton-demo-none");
    let Ok((_, notes)) = photon_app::services::import_session(&out, &slots, |_, _| {}) else {
        return;
    };
    let f = &mut s.import_flow;
    f.output = Some(PathBuf::from(r"C:\Users\you\Pictures\EpicPhoton\M31"));
    for (i, k) in KINDS.iter().enumerate() {
        match slots.iter().find(|(_, kind)| *kind == k.kind) {
            Some((p, _)) => {
                let files = std::fs::read_dir(p).map(|d| d.count()).unwrap_or(0);
                f.slots[i] = Slot {
                    source: Some(p.clone()),
                    raw: false,
                    state: SlotState::Ready {
                        files,
                        format: "FITS".into(),
                    },
                };
            }
            None => f.slots[i].state = SlotState::Skipped,
        }
    }
    f.notes = notes;
}

#[cfg(test)]
mod output_tests {
    use super::*;

    /// A remembered base beside the originals must not make their folder the session root.
    #[test]
    fn the_output_never_holds_or_lies_inside_the_originals() {
        let src = Path::new(r"E:\data\testingPHOTON\OrionNebula\OrionNebula\lights");
        let out = default_output(Some(Path::new(r"E:\data\testingPHOTON")), src);
        assert!(!overlaps(&out, src), "{}", out.display());
        assert!(out.ends_with("OrionNebula"));
        // A base elsewhere is kept.
        let out = default_output(Some(Path::new(r"F:\results")), src);
        assert_eq!(out, Path::new(r"F:\results\OrionNebula"));
        assert!(overlaps(Path::new(r"e:\DATA\testingphoton"), src));
        assert!(overlaps(&src.join("out"), src));
        assert!(!overlaps(Path::new(r"E:\data\testingPHOTON2"), src));
    }
}
