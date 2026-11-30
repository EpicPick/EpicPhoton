//! "Choose the session folder…": fills every line of the import checklist at once from the
//! names of the session's sub-folders (`photon_app::auto::role_of`, the rules of
//! `epicphoton auto`). The engine lists the folder; each line found is then inspected (and its
//! RAW converted) one after the other, exactly as if it had been chosen by hand. Types without a
//! folder are set to "none"; folders whose name says no type (`orionFinal`, results) are
//! ignored and listed.

use crate::import_flow::{KINDS, SlotState, busy, inspect};
use crate::state::App;
use photon_app::{Command, Event};
use rune::{FileDialogOptions, Tx};
use std::path::PathBuf;

pub(crate) fn pick_session(s: &mut App, tx: &mut Tx) {
    if busy(s) {
        return;
    }
    tx.open_folder(
        FileDialogOptions {
            title: "Choose the session folder (with lights, darks, flats… inside)".into(),
            ..Default::default()
        },
        |s: &mut App, result, _| match result {
            Ok(Some(path)) => detect(s, path),
            Ok(None) => {}
            Err(e) => s.notice = Some(format!("File dialog unavailable: {e}")),
        },
    );
}

fn detect(s: &mut App, path: PathBuf) {
    let Some(engine) = &s.engine else { return };
    engine.send(Command::DetectSession { path });
    s.import_flow.detected = vec!["Looking at the session folder…".into()];
}

fn name(p: &std::path::Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// Applies the detection; true when the event was it.
pub fn apply(s: &mut App, ev: &Event) -> bool {
    let Event::SessionDetected { path, folders } = ev else {
        return false;
    };
    let list = match folders {
        Ok(l) => l,
        Err(e) => {
            s.import_flow.detected = vec![format!("Could not read {}: {e}", path.display())];
            return true;
        }
    };
    let mut notes = Vec::new();
    let mut found = Vec::new();
    for (i, k) in KINDS.iter().enumerate() {
        let matching: Vec<&PathBuf> = list
            .iter()
            .filter(|(_, r)| *r == Some(k.kind))
            .map(|(p, _)| p)
            .collect();
        let slot = &mut s.import_flow.slots[i];
        // A line already imported is kept.
        if matches!(
            slot.state,
            SlotState::Ready { .. } | SlotState::Converting | SlotState::Checking
        ) {
            continue;
        }
        match matching.first() {
            Some(p) => {
                found.push(format!("{} ({})", k.name.to_lowercase(), name(p)));
                if matching.len() > 1 {
                    notes.push(format!(
                        "Several folders for {}: {} used; choose another on its line if needed.",
                        k.name.to_lowercase(),
                        name(p)
                    ));
                }
                s.import_flow.queue.push((i, (*p).clone()));
            }
            None if !k.required => slot.state = SlotState::Skipped,
            None => notes.push(
                "No lights folder (a sub-folder named lights, light, object or science): choose it \
                 on its line."
                    .into(),
            ),
        }
    }
    let ignored: Vec<String> = list
        .iter()
        .filter(|(_, r)| r.is_none())
        .map(|(p, _)| name(p))
        .collect();
    let mut summary = vec![if found.is_empty() {
        format!("Nothing recognised in {}.", name(path))
    } else {
        format!("Found in {}: {}.", name(path), found.join(", "))
    }];
    if !ignored.is_empty() {
        summary.push(format!(
            "Ignored (the name says no frame type): {}.",
            ignored.join(", ")
        ));
    }
    summary.extend(notes);
    s.import_flow.detected = summary;
    advance(s);
    true
}

/// Starts the next detected line when nothing else is being inspected, converted or indexed.
pub(crate) fn advance(s: &mut App) {
    if busy(s)
        || s.engine.is_none()
        || s.import_flow.active.is_some()
        || s.import_flow.queue.is_empty()
    {
        return;
    }
    let (i, path) = s.import_flow.queue.remove(0);
    inspect(s, i, path);
}

/// Captures: the checklist right after "Choose the session folder…" on `EPICPHOTON_DEMO_SESSION`
/// (read synchronously; nothing is inspected or converted).
pub fn demo(s: &mut App) {
    let Some(path) = std::env::var_os("EPICPHOTON_DEMO_SESSION").map(PathBuf::from) else {
        return;
    };
    let folders = photon_app::auto::session_folders(&path).map_err(|e| e.to_string());
    let engine = s.engine.take();
    apply(s, &Event::SessionDetected { path, folders });
    // Show the lines found as being checked, without starting anything.
    for (i, p) in std::mem::take(&mut s.import_flow.queue) {
        s.import_flow.slots[i].source = Some(p);
        s.import_flow.slots[i].state = SlotState::Checking;
    }
    s.engine = engine;
}

#[cfg(test)]
mod tests {
    use super::*;
    use photon_core::FrameKind;

    #[test]
    fn a_session_folder_fills_the_lines_and_lists_what_it_ignores() {
        let mut s = App::blank();
        let root = PathBuf::from("S");
        let folders = Ok(vec![
            (root.join("biases"), Some(FrameKind::Bias)),
            (root.join("darks"), Some(FrameKind::Dark)),
            (root.join("flats"), Some(FrameKind::Flat)),
            (root.join("lights"), Some(FrameKind::Light)),
            (root.join("orionFinal"), None),
        ]);
        apply(
            &mut s,
            &Event::SessionDetected {
                path: root.clone(),
                folders,
            },
        );
        // Without an engine nothing is inspected: every line found waits in order.
        let queued: Vec<usize> = s.import_flow.queue.iter().map(|(i, _)| *i).collect();
        assert_eq!(queued, [0, 1, 2, 3], "lights, darks, flats, bias in order");
        assert!(
            s.import_flow.slots[4].state == SlotState::Skipped,
            "no dark flats"
        );
        let text = s.import_flow.detected.join(" ");
        assert!(
            text.contains("orionFinal") && text.contains("lights (lights)"),
            "{text}"
        );
    }
}
