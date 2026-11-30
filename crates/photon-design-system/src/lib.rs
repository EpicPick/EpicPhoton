//! Obsidian & Photon — EpicPhoton's design tokens (ADR-001 §11).
//!
//! Framework-independent: colours are sRGB hex strings and sizes are points (dp), so the
//! same tokens drive the Rune UI (`photon-ui`), exported captures and documentation. The tests
//! check the WCAG contrast of every text/background pair the UI uses.
//!
//! Direction: a contemporary scientific photo workshop. Dense but legible, large central
//! image, discreet chrome, 1 dp lines, functional accent. No decorative gradients, neon, glass
//! or card mosaics; shadows only on menus and overlays.

#![forbid(unsafe_code)]

/// One theme's colour roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub canvas: &'static str,
    pub panel: &'static str,
    pub panel_raised: &'static str,
    pub border: &'static str,
    pub text_primary: &'static str,
    pub text_secondary: &'static str,
    pub accent: &'static str,
    pub spectral: &'static str,
    pub success: &'static str,
    pub warning: &'static str,
    pub danger: &'static str,
    pub viewport: &'static str,
    /// Text drawn on an `accent` fill (primary buttons).
    pub on_accent: &'static str,
}

pub const DARK: Palette = Palette {
    canvas: "#101318",
    panel: "#1C222B",
    panel_raised: "#252D38",
    border: "#303A48",
    text_primary: "#E0E6EF",
    text_secondary: "#A6B2C1",
    accent: "#A1DCE4",
    spectral: "#9689DC",
    success: "#82CA9D",
    warning: "#E8B879",
    danger: "#EF9393",
    viewport: "#090B10",
    on_accent: "#0B1F24",
};

pub const LIGHT: Palette = Palette {
    canvas: "#F2F4F7",
    panel: "#FFFFFF",
    panel_raised: "#E9EDF2",
    border: "#CDD4DE",
    text_primary: "#18212C",
    text_secondary: "#4B596A",
    accent: "#086B78",
    spectral: "#6249B0",
    success: "#176D43",
    warning: "#88510C",
    danger: "#A12631",
    viewport: "#14171D",
    on_accent: "#FFFFFF",
};

/// Spacing scale (dp).
pub mod space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;
}

/// Corner radii (dp).
pub mod radius {
    pub const SM: f32 = 4.0;
    pub const MD: f32 = 6.0;
    pub const LG: f32 = 8.0;
}

/// Type scale: (size dp, weight). UI face Inter; data face monospace with tabular figures.
pub mod type_scale {
    pub const BODY: (f32, f32) = (13.0, 400.0);
    pub const BODY_STRONG: (f32, f32) = (13.0, 550.0);
    pub const LABEL: (f32, f32) = (11.5, 500.0);
    pub const SECTION: (f32, f32) = (11.0, 650.0);
    pub const TITLE: (f32, f32) = (16.0, 600.0);
    pub const DISPLAY: (f32, f32) = (22.0, 600.0);
    pub const DATA: (f32, f32) = (12.0, 500.0);
    pub const DATA_LARGE: (f32, f32) = (18.0, 550.0);
    /// OpenType features for numbers in tables and metrics.
    pub const TABULAR: &str = "'tnum' 1";
}

/// Layout metrics (dp), ADR-001 §10.
pub mod layout {
    pub const NAV_HEIGHT: f32 = 44.0;
    pub const STATUS_HEIGHT: f32 = 30.0;
    pub const LEFT_PANEL: f32 = 288.0;
    pub const INSPECTOR: f32 = 344.0;
    pub const CONTROL_HEIGHT: f32 = 30.0;
    pub const ROW_HEIGHT: f32 = 44.0;
    pub const BORDER: f32 = 1.0;
}

/// Motion durations (seconds): 100–180 ms, discrete; reduced motion handled by Rune.
pub mod motion {
    pub const FAST: f32 = 0.10;
    pub const BASE: f32 = 0.14;
    pub const SLOW: f32 = 0.18;
}

/// Parses `#RRGGBB` into 8-bit sRGB.
pub fn rgb(hex: &str) -> Option<[u8; 3]> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([p(0)?, p(2)?, p(4)?])
}

/// WCAG 2.x relative luminance.
pub fn luminance(hex: &str) -> f64 {
    let [r, g, b] = rgb(hex).unwrap_or([0, 0, 0]);
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// WCAG contrast ratio between two colours (1–21).
pub fn contrast(a: &str, b: &str) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every (foreground, background) pair the UI draws text with.
    fn text_pairs(p: &Palette) -> Vec<(&'static str, &'static str, &'static str)> {
        let mut v = Vec::new();
        for (bg_name, bg) in [
            ("canvas", p.canvas),
            ("panel", p.panel),
            ("panel_raised", p.panel_raised),
        ] {
            v.push(("text_primary", p.text_primary, bg_name));
            v.push(("text_secondary", p.text_secondary, bg_name));
            for (name, c) in [
                ("accent", p.accent),
                ("success", p.success),
                ("warning", p.warning),
                ("danger", p.danger),
            ] {
                v.push((name, c, bg_name));
            }
            let _ = bg;
        }
        v
    }

    fn bg<'a>(p: &'a Palette, name: &str) -> &'a str {
        match name {
            "canvas" => p.canvas,
            "panel" => p.panel,
            _ => p.panel_raised,
        }
    }

    #[test]
    fn text_meets_wcag_aa_in_both_themes() {
        for (theme, p) in [("dark", DARK), ("light", LIGHT)] {
            for (fg_name, fg, bg_name) in text_pairs(&p) {
                let c = contrast(fg, bg(&p, bg_name));
                assert!(
                    c >= 4.5,
                    "{theme}: {fg_name} on {bg_name} is {c:.2}:1 (< 4.5)"
                );
            }
            let c = contrast(p.on_accent, p.accent);
            assert!(c >= 4.5, "{theme}: on_accent on accent is {c:.2}:1");
        }
    }

    #[test]
    fn borders_are_visible_against_panels() {
        // Non-text UI components: WCAG 1.4.11 asks 3:1 for essential boundaries; panel
        // separators are decorative, so require a perceptible 1.3:1 minimum.
        for p in [DARK, LIGHT] {
            assert!(contrast(p.border, p.panel) >= 1.3);
            assert!(contrast(p.border, p.canvas) >= 1.3);
        }
    }

    #[test]
    fn contrast_reference_values() {
        assert!((contrast("#000000", "#FFFFFF") - 21.0).abs() < 1e-9);
        assert!((contrast("#777777", "#777777") - 1.0).abs() < 1e-9);
    }
}
