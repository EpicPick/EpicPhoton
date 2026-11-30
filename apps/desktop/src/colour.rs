//! Gaia star colours in Develop (ADR-011, design "A"): a checkbox in the Colour section,
//! the object's name when the stack's header gives no position, and a split comparing the
//! median-star rendering (kept when the box is ticked) with the Gaia one.
//!
//! Ticking keeps the current rendering (median star made white), looks the object up when
//! needed (CDS Sesame, on the engine thread) and renders with the Gaia calibration; when that
//! rendering arrives the split opens, median star left, Gaia right. Leaving the box ticked
//! keeps Gaia (export and history follow the settings); unticking goes back. A calibration
//! that fails (unknown object, field not solved, offline) unticks the box and says why.

use crate::state::App;
use photon_app::{Command, PreviewImage};
use photon_processing::develop::SkyHint;
use photon_ui::{Theme, Tone, checkbox, font, metric_row, section, status, text_field};
use rune::{El, text};

impl App {
    /// The Gaia checkbox.
    pub fn set_gaia(&mut self, on: bool) {
        self.work.object_status = None;
        if !on {
            self.work.gaia_wanted = false;
            self.work.develop.sky = None;
            self.develop_preview();
            return;
        }
        self.work.gaia_wanted = true;
        self.keep_median();
        match self.work.sky {
            Some(h) => self.render_gaia(h),
            None => self.resolve_object(),
        }
    }

    /// Keeps the shown rendering (median star) for the left side of the colour split.
    fn keep_median(&mut self) {
        if self.work.develop.sky.is_some() {
            return;
        }
        if let Some(p) = &self.preview
            && !p.layers.is_empty()
        {
            self.image_median.set(p.width, p.height, (*p.rgba).clone());
            self.median_ready = true;
        }
    }

    fn render_gaia(&mut self, hint: SkyHint) {
        self.work.develop.sky = Some(hint);
        self.work.colour_pending = true;
        self.develop_preview();
    }

    /// Looks up the object's name typed in the field (online; only the name is sent).
    pub fn resolve_object(&mut self) {
        let name = self.work.object.text.trim().to_string();
        // No name but the offline pack installed: the field is found blind (ADR-011).
        if name.is_empty() && matches!(self.pack.installed, Some(Some(_))) {
            self.work.object_status = Some((
                Tone::Accent,
                "No position: finding the field blind on the offline pack…".into(),
            ));
            self.render_gaia(SkyHint::blind());
            return;
        }
        if name.is_empty() {
            self.work.object_status = Some((
                Tone::Warning,
                "The stack's header gives no position: type the object's name (M42, NGC 7000…) \
                 and press Return, or install the offline pack (Settings) to find it blind."
                    .into(),
            ));
            return;
        }
        let Some(engine) = &self.engine else { return };
        if let Some(seq) = engine.send(Command::ResolveObject { name: name.clone() }) {
            self.work.object_seq = seq;
            self.work.gaia_wanted = true;
            self.work.object_status = Some((Tone::Accent, format!("Looking up {name}…")));
        }
    }
}

/// The object's position arrived (or the lookup failed).
pub fn on_resolved(s: &mut App, name: &str, result: &Result<(f64, f64, String), String>) {
    match result {
        Ok((ra, dec, _)) => {
            s.work.object_status = Some((
                Tone::Success,
                format!("{name}: RA {ra:.2}° · Dec {dec:+.2}°"),
            ));
            if s.work.gaia_wanted {
                s.render_gaia(SkyHint {
                    ra: *ra,
                    dec: *dec,
                    scale_arcsec: 0.0,
                    blind: false,
                });
            }
        }
        Err(e) => {
            s.work.gaia_wanted = false;
            s.median_ready = false;
            s.work.object_status = Some((Tone::Danger, format!("{name} not found: {e}")));
        }
    }
}

/// A develop preview arrived: keep its colour outcome; after a Gaia request, open the split
/// or untick the box with the reason.
pub fn on_developed(s: &mut App, p: &PreviewImage) {
    s.work.colour_note = p.colour_note.clone();
    s.work.photometric = p.photometric.clone();
    if !std::mem::take(&mut s.work.colour_pending) || s.work.develop.sky.is_none() {
        return;
    }
    if p.photometric.is_some() {
        if s.median_ready {
            s.compare = true;
            s.compare_colour = true;
        }
    } else {
        // The rendering fell back to the median star: same picture, box unticked.
        s.work.develop.sky = None;
        s.work.gaia_wanted = false;
        s.median_ready = false;
        s.work.object_status = Some((Tone::Warning, p.colour_note.clone()));
    }
}

/// The Colour section of the Develop panel (colour stacks only).
pub fn section_of(t: &Theme, s: &App) -> El {
    let d = &s.work.develop;
    let on = d.sky.is_some() || s.work.gaia_wanted;
    let mut v = vec![checkbox::<App>(
        t,
        "dev-gaia",
        "Gaia star colours (catalogue)",
        on,
        d.color_calibration && s.engine.is_some(),
        |s, v| s.set_gaia(v),
    )];
    if s.work.sky.is_some() {
        v.push(metric_row(
            t,
            "Position",
            "from the stack's header",
            Tone::Neutral,
        ));
    } else {
        let resolved = match &s.work.object_status {
            Some((Tone::Success, _)) => d
                .sky
                .map(|h| format!("RA {:.2}° · Dec {:+.2}°", h.ra, h.dec)),
            _ => None,
        };
        v.push(text_field::<App>(
            t,
            "dev-object",
            "Object",
            &s.work.object,
            "M42, NGC 7000…",
            resolved.as_deref(),
            |s| &mut s.work.object,
            |s, _| {
                if s.work.gaia_wanted || s.work.develop.sky.is_some() {
                    s.work.develop.sky = None;
                    s.keep_median();
                    s.resolve_object();
                }
            },
        ));
    }
    if s.work.colour_pending {
        v.push(status(t, Tone::Accent, "Rendering with Gaia colours…"));
    } else if let (Some(pc), true) = (&s.work.photometric, d.sky.is_some()) {
        v.push(status(
            t,
            Tone::Success,
            format!(
                "Solved: {:.2}″/px · {} stars matched",
                pc.scale_arcsec, pc.solved_pairs
            ),
        ));
        v.push(metric_row(
            t,
            "Colour from",
            format!("{} Gaia stars", pc.colour_stars),
            Tone::Neutral,
        ));
        v.push(metric_row(
            t,
            "Red / blue",
            format!("×{:.2} / ×{:.2}", pc.multipliers[0], pc.multipliers[2]),
            Tone::Neutral,
        ));
    }
    if let Some((tone, msg)) = &s.work.object_status
        && *tone != Tone::Success
    {
        v.push(status(t, *tone, msg.clone()));
    }
    v.push(
        text(if d.color_calibration {
            "Unticked: the median star is made white. Only the object's name and the field's \
             position are sent online. Gaia DR3: ESA/Gaia/DPAC (CC BY-SA 3.0 IGO)."
        } else {
            "Gaia colours need star colour calibration (Detail and noise)."
        })
        .font(font::LABEL)
        .color(t.text2)
        .w_full()
        .wrap(),
    );
    section(t, "dev-colour", "Colour", v)
}

/// Captures: with `EPICPHOTON_DEMO_OBJECT`, the develop scene ticks Gaia for that object (the
/// name is resolved and the field solved synchronously) and opens the colour split.
pub fn demo(s: &mut App, img: &std::sync::Arc<photon_core::ImageF32>, tint: [u8; 3]) {
    let Ok(name) = std::env::var("EPICPHOTON_DEMO_OBJECT") else {
        return;
    };
    s.work.object = rune::TextEdit::new(name.clone());
    s.keep_median();
    let Ok(((ra, dec), _)) = photon_app::sesame::resolve(&name) else {
        return;
    };
    s.work.object_status = Some((Tone::Success, format!("{name}: RA {ra:.2}°")));
    s.work.develop.sky = Some(SkyHint {
        ra,
        dec,
        scale_arcsec: 0.0,
        blind: false,
    });
    s.work.history.record(&s.work.develop);
    s.work.colour_pending = true;
    if let Ok(p) =
        photon_app::develop::preview(img, &s.work.develop, 2400, "Developed".into(), Some(tint))
    {
        s.work.histogram = p.histogram.clone();
        s.apply(vec![photon_app::Event::PreviewReady(p.clone())]);
        on_developed(s, &p);
    }
}

#[cfg(test)]
#[path = "colour_tests.rs"]
mod tests;
