use photon_design_system::{DARK, LIGHT, Palette, rgb, type_scale};
use rune::{Color, Family, TextStyle};

fn decode(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `#RRGGBB` (sRGB) to Rune's linear colour.
pub fn color(hex: &str) -> Color {
    let [r, g, b] = rgb(hex).unwrap_or([255, 0, 255]);
    Color {
        r: decode(r),
        g: decode(g),
        b: decode(b),
        a: 1.0,
    }
}

/// Semantic tone of a status, value or banner. Always paired with text, never colour alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Spectral,
    Success,
    Warning,
    Danger,
}

/// Resolved Rune colours for one theme.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub canvas: Color,
    pub panel: Color,
    pub raised: Color,
    pub border: Color,
    pub text: Color,
    pub text2: Color,
    pub accent: Color,
    pub spectral: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub viewport: Color,
    pub on_accent: Color,
    /// The accent as sRGB bytes, for overlays drawn into images by the engine.
    pub accent_rgb: [u8; 3],
    pub hover: Color,
    pub press: Color,
}

impl Theme {
    pub fn from_palette(p: &Palette, dark: bool) -> Theme {
        let text = color(p.text_primary);
        Theme {
            dark,
            canvas: color(p.canvas),
            panel: color(p.panel),
            raised: color(p.panel_raised),
            border: color(p.border),
            text,
            text2: color(p.text_secondary),
            accent: color(p.accent),
            spectral: color(p.spectral),
            success: color(p.success),
            warning: color(p.warning),
            danger: color(p.danger),
            viewport: color(p.viewport),
            on_accent: color(p.on_accent),
            accent_rgb: rgb(p.accent).unwrap_or([255, 0, 255]),
            hover: text.alpha(0.06),
            press: text.alpha(0.11),
        }
    }
    pub fn dark() -> Theme {
        Theme::from_palette(&DARK, true)
    }
    pub fn light() -> Theme {
        Theme::from_palette(&LIGHT, false)
    }
    pub fn tone(&self, t: Tone) -> Color {
        match t {
            Tone::Neutral => self.text2,
            Tone::Accent => self.accent,
            Tone::Spectral => self.spectral,
            Tone::Success => self.success,
            Tone::Warning => self.warning,
            Tone::Danger => self.danger,
        }
    }
}

/// Text styles from the type scale.
pub mod font {
    use super::*;
    const fn st((size, weight): (f32, f32)) -> TextStyle {
        TextStyle::new(size, weight)
    }
    pub const BODY: TextStyle = st(type_scale::BODY);
    pub const BODY_STRONG: TextStyle = st(type_scale::BODY_STRONG);
    pub const LABEL: TextStyle = st(type_scale::LABEL);
    pub const SECTION: TextStyle = st(type_scale::SECTION).tracking(0.6);
    pub const TITLE: TextStyle = st(type_scale::TITLE);
    pub const DISPLAY: TextStyle = st(type_scale::DISPLAY);
    /// Metrics and data: system monospace (Cascadia Mono / SF Mono) with tabular figures.
    pub const DATA: TextStyle = st(type_scale::DATA)
        .family(Family::SystemMono)
        .features(type_scale::TABULAR);
    pub const DATA_LARGE: TextStyle = st(type_scale::DATA_LARGE)
        .family(Family::SystemMono)
        .features(type_scale::TABULAR);
}
