//! The offline Gaia pack in Settings (ADR-011). The Studio is built with the G ≤ 12 pack
//! inside (`photon_app::gaia_embedded`): nothing to install; the section says what is there.
//! The pack is read on the engine's threads; the UI only applies the event.

use crate::state::App;
use photon_app::{Command, Event, PackInfo};
use photon_ui::{Theme, Tone, font, metric_row, section, status};
use rune::{El, col, text};

#[derive(Default)]
pub struct PackState {
    /// The installed pack once the engine has answered (`None` inside: none).
    pub installed: Option<Option<PackInfo>>,
}

impl App {
    /// Asks the engine which pack is there (it writes the built-in one out on first need).
    pub fn query_pack(&mut self) {
        if let Some(e) = &self.engine {
            e.send(Command::QueryGaiaPack);
        }
    }
}

/// Applies the pack event; true when the event was it.
pub fn apply(s: &mut App, ev: &Event) -> bool {
    match ev {
        Event::GaiaPackStatus { installed } => s.pack.installed = Some(installed.clone()),
        Event::GaiaPackProgress { .. } | Event::GaiaPackInstalled { .. } => {}
        _ => return false,
    }
    true
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}

/// The "Star catalogue" section of Settings.
pub fn settings_section(t: &Theme, s: &App) -> El {
    let mut v = Vec::new();
    match &s.pack.installed {
        None => v.push(status(t, Tone::Neutral, "Looking for the star catalogue…")),
        Some(Some(info)) => v.push(
            col()
                .gap(2.0)
                .child(
                    text(format!("Offline pack G ≤ {} · built in", info.g_max))
                        .font(font::BODY)
                        .color(t.text),
                )
                .child(
                    text(format!(
                        "{} stars · {:.1} MB · Gaia colours and blind solving work offline",
                        group(info.stars),
                        info.bytes as f64 / 1e6
                    ))
                    .font(font::LABEL)
                    .color(t.text2),
                ),
        ),
        Some(None) => v.push(status(
            t,
            Tone::Warning,
            "No offline pack: Gaia colours fetch each new field online (15–90 s the first time).",
        )),
    }
    v.push(metric_row(
        t,
        "Data",
        "Gaia DR3: ESA/Gaia/DPAC (CC BY-SA 3.0 IGO)",
        Tone::Neutral,
    ));
    section(t, "st-catalogue", "Star catalogue (Gaia DR3)", v)
}
