//! Dual-band sessions in Develop (ADR-013, design "B"): when the stack's filter is dual-band
//! (Hα + OIII), a card says so, the strip under the image shows the four pictures (HOO, Hα,
//! OIII, as stacked) to pick from, the OIII strength is adjusted in the panel, and one button
//! exports HOO, Hα and OIII. In Expert, the Hα leak (measured or by hand) and, for a stack
//! whose filter is not recognised, a box to treat it as dual-band.
//!
//! The thumbnails are small renderings made on the engine (`Command::DualBandThumbs`) with the
//! leak the full preview measured; they are asked again when a setting they depend on changes.

use crate::state::App;
use photon_app::{Command, Event, PreviewImage};
use photon_processing::narrowband::DualBand;
use photon_ui::{
    ButtonKind, Theme, Tone, button, checkbox, font, help_text, metric_row, section, segmented,
    setting_header, stepper, summary_card,
};
use rune::{El, Pixels, SurfaceFit, col, el, row, text};
use std::path::PathBuf;

/// Longest side of a thumbnail rendering (pixels).
const THUMB_SIDE: u32 = 360;
/// Thumbnail box in the strip (points).
const THUMB_W: f32 = 132.0;
const THUMB_H: f32 = 84.0;
/// Height the strip takes at the bottom of the viewport, margins included (points): the
/// thumbnails, their two-line labels and the sentence explaining the picture shown.
pub const STRIP_H: f32 = THUMB_H + 112.0;

#[derive(Default)]
pub struct DualState {
    /// Why the stack is dual-band (filter and camera recognised); `None` when not recognised.
    pub reason: Option<String>,
    /// The dual-band controls and strip are shown (recognised, or ticked in Expert).
    pub enabled: bool,
    /// Hα leak of the last rendering that composed the bands.
    pub leak: Option<f32>,
    /// Blocks the leak was measured on, when measured.
    pub leak_blocks: Option<usize>,
    pub thumbs: Vec<(DualBand, Pixels)>,
    /// Settings the thumbnails were asked with (the picture chosen left out).
    thumbs_key: String,
    thumbs_seq: u64,
    /// Exports of "Export HOO, Hα and OIII" still running, and the files written.
    exports: Vec<u64>,
    written: Vec<PathBuf>,
}

impl DualState {
    /// For a new stack: recognised when `reason` is given.
    pub fn for_stack(reason: Option<String>) -> DualState {
        DualState {
            enabled: reason.is_some(),
            reason,
            ..Default::default()
        }
    }
}

fn label(mode: DualBand) -> &'static str {
    match mode {
        DualBand::Hoo => "HOO",
        DualBand::Ha => "Hα",
        DualBand::Oiii => "OIII",
        DualBand::Off => "As stacked",
    }
}

/// The plain-words second line under a thumbnail (beginners: what the picture is).
fn subtitle(mode: DualBand) -> &'static str {
    match mode {
        DualBand::Hoo => "Both gases in colour",
        DualBand::Ha => "Hydrogen only",
        DualBand::Oiii => "Oxygen only",
        DualBand::Off => "Camera colours",
    }
}

/// What the picture shown is, in one sentence (under the strip).
pub(crate) fn explain(mode: DualBand) -> &'static str {
    match mode {
        DualBand::Hoo => {
            "HOO: hydrogen (Hα) in red, oxygen (OIII) in teal. The letters say which gas goes \
             in red, green and blue: H, then O, then O."
        }
        DualBand::Ha => {
            "Hα: where hydrogen glows, in grey. Hydrogen is most of a nebula; this is its sharpest \
             picture."
        }
        DualBand::Oiii => {
            "OIII: where oxygen glows, in grey. Oxygen shines near the hottest young stars; it is \
             fainter than hydrogen."
        }
        DualBand::Off => {
            "As stacked: the camera's colours, gases not separated. Hydrogen's red covers almost \
             everything."
        }
    }
}

impl App {
    /// True when the dual-band controls apply to the stack being developed (colour stacks).
    pub fn dual_band_shown(&self) -> bool {
        self.work.dual.enabled
            && self
                .work
                .source
                .as_ref()
                .is_some_and(|(_, img)| img.geometry.channels == 3)
    }

    /// Shows one of the four pictures.
    pub fn set_dual_band(&mut self, mode: DualBand) {
        if self.work.develop.dual_band == mode {
            return;
        }
        self.work.develop.dual_band = mode;
        if mode != DualBand::Off {
            self.work.develop.sky = None;
        }
        self.develop_preview();
    }

    /// The Expert box for stacks whose filter is not recognised.
    pub fn set_dual_enabled(&mut self, on: bool) {
        self.work.dual.enabled = on;
        if on {
            photon_app::dual_band::apply(&mut self.work.develop);
        } else {
            self.work.develop.dual_band = DualBand::Off;
            self.work.develop.white_balance = [1.0; 3];
            self.work.develop.sky = self.work.sky;
        }
        self.develop_preview();
    }

    /// OIII strength: the white balance of green and blue on top of the star calibration.
    pub fn set_oiii_strength(&mut self, k: f32) {
        self.work.develop.white_balance = [1.0, k, k];
        self.develop_preview();
    }

    /// Exports HOO, Hα and OIII next to the stack (16-bit PNG, with their sidecars).
    pub fn export_bands(&mut self) {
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
        let mut seqs = Vec::new();
        for mode in [DualBand::Hoo, DualBand::Ha, DualBand::Oiii] {
            let mut params = self.work.develop.clone();
            params.dual_band = mode;
            let output = path.with_file_name(format!("{stem}_{}_{stamp}.png", mode.id()));
            if let Some(seq) = engine.send(Command::DevelopExport {
                source: path.clone(),
                params,
                output,
            }) {
                seqs.push(seq);
            }
        }
        self.work.dual.exports = seqs;
        self.work.dual.written.clear();
        self.work.status = Some((
            Tone::Accent,
            "Writing HOO, Hα and OIII as 16-bit PNG…".into(),
        ));
    }

    /// Asks for the thumbnails when a setting they depend on changed.
    fn request_thumbs(&mut self) {
        let Some(leak) = self.work.dual.leak else {
            return;
        };
        let mut key_params = self.work.develop.clone();
        key_params.dual_band = DualBand::Hoo;
        let key = format!(
            "{leak}{}",
            serde_json::to_string(&key_params).unwrap_or_default()
        );
        if key == self.work.dual.thumbs_key {
            return;
        }
        let (Some(engine), Some((_, img))) = (&self.engine, &self.work.source) else {
            return;
        };
        if let Some(seq) = engine.send(Command::DualBandThumbs {
            image: img.clone(),
            params: self.work.develop.clone(),
            leak,
            side: THUMB_SIDE,
        }) {
            self.work.dual.thumbs_seq = seq;
            self.work.dual.thumbs_key = key;
        }
    }
}

/// After a develop preview: keeps the measured leak and refreshes the thumbnails.
pub fn on_developed(s: &mut App, p: &PreviewImage) {
    if !s.dual_band_shown() {
        return;
    }
    if let Some(d) = &p.dual_band {
        s.work.dual.leak = Some(d.leak);
        s.work.dual.leak_blocks = d.leak_estimate.as_ref().map(|e| e.blocks);
    }
    s.request_thumbs();
}

/// Thumbnails and band exports; true when the event was consumed here.
pub fn apply(s: &mut App, ev: &Event) -> bool {
    match ev {
        Event::DualBandThumbs { seq, result } if *seq == s.work.dual.thumbs_seq => {
            match result {
                Ok(thumbs) => {
                    s.work.dual.thumbs = thumbs
                        .iter()
                        .map(|t| {
                            let px = Pixels::new();
                            px.set(t.width, t.height, (*t.rgba).clone());
                            (t.mode, px)
                        })
                        .collect();
                }
                Err(e) => s.work.status = Some((Tone::Warning, format!("Band previews: {e}"))),
            }
            true
        }
        Event::DualBandThumbs { .. } => true,
        Event::DevelopExported { seq, result } if s.work.dual.exports.contains(seq) => {
            s.work.dual.exports.retain(|q| q != seq);
            match result {
                Ok(o) => {
                    s.work.dual.written.push(o.image.clone());
                    if s.work.dual.exports.is_empty() {
                        let names: Vec<String> = s
                            .work
                            .dual
                            .written
                            .iter()
                            .filter_map(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .collect();
                        s.work.status = Some((
                            Tone::Success,
                            format!("Wrote {} with their sidecars.", names.join(", ")),
                        ));
                    }
                }
                Err(e) => {
                    s.work.dual.exports.clear();
                    s.work.status = Some((Tone::Danger, e.clone()));
                }
            }
            true
        }
        _ => false,
    }
}

/// The panel's dual-band part: the card and the OIII strength (and the leak in Expert); for a
/// colour stack whose filter is not recognised, Expert offers the box.
pub fn panel(t: &Theme, s: &App) -> Vec<El> {
    let colour = s
        .work
        .source
        .as_ref()
        .is_some_and(|(_, img)| img.geometry.channels == 3);
    if !colour {
        return Vec::new();
    }
    if !s.work.dual.enabled {
        if !s.work.expert {
            return Vec::new();
        }
        return vec![section(
            t,
            "dev-dual",
            "Filter",
            vec![
                checkbox::<App>(
                    t,
                    "dev-dual-on",
                    "Dual-band filter (Hα + OIII)",
                    false,
                    true,
                    |s, on| s.set_dual_enabled(on),
                ),
                help_text(
                    t,
                    "Tick it for a filter that lets through hydrogen and oxygen light only, when \
                     its name in the files is not one EpicPhoton knows. On a broadband image this \
                     only separates red from green and blue.",
                ),
            ],
        )];
    }
    let d = &s.work.develop;
    let found = match &s.work.dual.reason {
        Some(r) => {
            let mut r = r.clone();
            if let Some(c) = r.get_mut(..1) {
                c.make_ascii_uppercase();
            }
            format!("{r}.")
        }
        None => "Treated as dual-band by hand (Expert).".into(),
    };
    let mut items = vec![
        found,
        "Such a filter keeps only two lights: Hα, the red glow of hydrogen, and OIII, the teal \
         glow of oxygen. EpicPhoton separates them."
            .into(),
        format!(
            "Pick the picture under the image: HOO shows both gases in colour (now: {}).",
            label(d.dual_band)
        ),
        match (s.work.dual.leak, d.dual_band_measure_leak) {
            (Some(l), true) => format!(
                "The camera's green and blue pixels also catch a little hydrogen light: that share \
                 ({l:.3}, measured on the nebula) is taken out of the oxygen picture."
            ),
            (Some(l), false) => format!(
                "A share of hydrogen light ({l:.3}, set by hand) is taken out of the oxygen picture."
            ),
            (None, _) => "The hydrogen light the oxygen picture also catches is measured when the \
                          picture renders."
                .into(),
        },
    ];
    if d.color_calibration {
        items.push("Both gases balanced on the stars, so neither is favoured.".into());
    }
    let mut out = vec![summary_card(
        t,
        "dev-dual-card",
        "Dual-band filter",
        "Hydrogen and oxygen light",
        &items,
    )];
    let k = d.white_balance[1];
    let mut controls = vec![
        stepper::<App>(
            t,
            "dev-oiii",
            "OIII strength",
            f64::from(k),
            format!("× {k:.1}"),
            0.5,
            3.0,
            0.1,
            |s, v| s.set_oiii_strength(v as f32),
        ),
        help_text(
            t,
            "Recommended × 1.0 (the gases balanced on the stars). Higher shows more teal nebula, \
             and turns the stars cyan.",
        ),
    ];
    if s.work.expert {
        controls.push(setting_header(t, "Hα leak into OIII", Some("Measured")));
        controls.push(segmented::<App, bool>(
            t,
            "dev-leak",
            &[(true, "Measured"), (false, "By hand")],
            d.dual_band_measure_leak,
            |s, measured| {
                s.work.develop.dual_band_measure_leak = measured;
                if !measured {
                    s.work.develop.dual_band_leak = s.work.dual.leak.unwrap_or(0.0);
                }
                s.develop_preview();
            },
        ));
        if d.dual_band_measure_leak {
            if let Some(l) = s.work.dual.leak {
                controls.push(metric_row(
                    t,
                    "Measured on the nebula",
                    format!("{l:.3}"),
                    Tone::Neutral,
                ));
            }
            if let Some(n) = s.work.dual.leak_blocks {
                controls.push(metric_row(
                    t,
                    "Bright Hα blocks used",
                    n.to_string(),
                    Tone::Neutral,
                ));
            }
        } else {
            controls.push(stepper::<App>(
                t,
                "dev-leak-value",
                "Leak",
                f64::from(d.dual_band_leak),
                format!("{:.2}", d.dual_band_leak),
                0.0,
                1.0,
                0.01,
                |s, v| {
                    s.work.develop.dual_band_leak = v as f32;
                    s.develop_preview();
                },
            ));
        }
        controls.push(help_text(
            t,
            "The green and blue pixels also see a little Hα. This share is removed from OIII, \
             measured where the nebula shines in Hα only.",
        ));
        if s.work.dual.reason.is_none() {
            controls.push(checkbox::<App>(
                t,
                "dev-dual-on",
                "Dual-band filter (Hα + OIII)",
                true,
                true,
                |s, on| s.set_dual_enabled(on),
            ));
        }
    }
    controls.push(help_text(
        t,
        "Export: HOO, plus Hα and OIII as 16-bit grey images for other software.",
    ));
    controls.push(button::<App>(
        t,
        "dev-dual-export",
        "Export HOO, Hα and OIII",
        ButtonKind::Primary,
        s.work.dual.exports.is_empty(),
        |s| s.export_bands(),
    ));
    out.push(section(t, "dev-gases", "Gases", controls));
    out
}

/// The strip under the image: the four pictures, the one shown highlighted. `None` when the
/// stack is not dual-band or no develop preview is shown.
pub fn strip(t: &Theme, s: &App) -> Option<El> {
    if !s.dual_band_shown() || !s.preview.as_ref().is_some_and(|p| !p.layers.is_empty()) {
        return None;
    }
    let chosen = s.work.develop.dual_band;
    let mut r = row().key("vp-bands").role("radiogroup").gap(10.0);
    for mode in photon_app::dual_band::MODES {
        let on = mode == chosen;
        let picture = match s.work.dual.thumbs.iter().find(|(m, _)| *m == mode) {
            Some((_, px)) => el()
                .size(THUMB_W, THUMB_H)
                .radius(3.0)
                .fill(t.viewport)
                .pixels_fit(px, SurfaceFit::Fit),
            None => el()
                .size(THUMB_W, THUMB_H)
                .radius(3.0)
                .fill(t.viewport)
                .center()
                .child(text("Rendering…").font(font::LABEL).color(t.text2)),
        };
        r = r.child(
            col()
                .key(format!("vp-band-{}", mode.id()))
                .role("radio")
                .label(format!("{} · {}", label(mode), subtitle(mode)))
                .checked(on)
                .focusable(true)
                .gap(6.0)
                .padding(6.0)
                .radius(6.0)
                .fill(if on { t.raised } else { t.panel })
                .hover_fill(t.hover)
                .border(
                    if on { 2.0 } else { 1.0 },
                    if on { t.accent } else { t.border },
                )
                .on_press(move |s: &mut App| s.set_dual_band(mode))
                .child(picture)
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(
                            text(if on { "●" } else { "○" })
                                .font(font::LABEL)
                                .color(t.accent),
                        )
                        .child(text(label(mode)).font(font::LABEL).color(t.text)),
                )
                .child(text(subtitle(mode)).font(font::LABEL).color(t.text2)),
        );
    }
    // Beginners: what the picture shown is, in plain words, under the four choices.
    let panel = col()
        .gap(8.0)
        .padding(10.0)
        .radius(8.0)
        .fill(t.panel.alpha(0.94))
        .border(1.0, t.border)
        .child(r)
        .child(
            text(explain(chosen))
                .font(font::LABEL)
                .color(t.text2)
                .w(4.0 * (THUMB_W + 12.0) + 30.0)
                .wrap(),
        );
    Some(
        el().pin(Some(0.0), None, Some(0.0), Some(14.0))
            .center()
            .child(panel),
    )
}

/// Develop scene: the thumbnails rendered synchronously (the scene has no engine).
pub fn demo(
    s: &mut App,
    img: &photon_core::ImageF32,
    report: Option<&photon_processing::narrowband::DualBandReport>,
) {
    if !s.work.dual.enabled || img.geometry.channels != 3 {
        return;
    }
    let Some(d) = report else { return };
    s.work.dual.leak = Some(d.leak);
    s.work.dual.leak_blocks = d.leak_estimate.as_ref().map(|e| e.blocks);
    if let Ok(thumbs) = photon_app::dual_band::thumbnails(img, &s.work.develop, d.leak, THUMB_SIDE)
    {
        s.work.dual.thumbs = thumbs
            .iter()
            .map(|t| {
                let px = Pixels::new();
                px.set(t.width, t.height, (*t.rgba).clone());
                (t.mode, px)
            })
            .collect();
    }
}

#[cfg(test)]
#[path = "dual_band_tests.rs"]
mod tests;
