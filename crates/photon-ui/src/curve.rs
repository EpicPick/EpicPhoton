//! Tone-curve editor: a square with the image histogram behind a grid, the identity diagonal,
//! the curve and its control points. Gestures are reported in curve coordinates ([0, 1]², y
//! up); the caller edits its points (`photon_processing::curves::{grab, drag_to,
//! remove_near}`) and redraws. The curve itself is passed as samples so this crate needs no
//! interpolation code.

use crate::theme::Theme;
use rune::{Drag, El, LineCap, Phase, Shape, Tx, canvas_with};

/// A gesture on the editor, in curve coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurveGesture {
    /// Press: grab the point under the pointer, or add one there.
    Press([f32; 2]),
    /// The pressed point follows the pointer.
    Move([f32; 2]),
    /// The gesture ended.
    Release,
    /// Double click: remove the point under the pointer.
    Remove([f32; 2]),
}

/// Radius (points) within which a press grabs an existing point.
pub const GRAB_RADIUS: f32 = 10.0;

/// The editor, `size` points square. `points`: control points; `curve`: output values sampled
/// at evenly spaced inputs from 0 to 1; `histogram`: bin heights in [0, 1].
pub fn curve_editor<S: 'static>(
    t: &Theme,
    key: &str,
    size: f32,
    points: &[[f32; 2]],
    curve: &[f32],
    histogram: &[f32],
    on_gesture: fn(&mut S, CurveGesture, &mut Tx),
) -> El {
    let (grid, diag, accent, raised, hist) = (
        t.border,
        t.text2.alpha(0.5),
        t.accent,
        t.raised,
        t.text2.alpha(0.18),
    );
    let (pts, curve, bars) = (points.to_vec(), curve.to_vec(), histogram.to_vec());
    canvas_with(move |[w, h], _| {
        let mut s = Shape::new().rect([0.0, 0.0, w, h], raised);
        if !bars.is_empty() {
            let bw = w / bars.len() as f32;
            for (i, b) in bars.iter().enumerate() {
                let bh = b.clamp(0.0, 1.0) * h * 0.9;
                s = s.rect([i as f32 * bw, h - bh, (bw - 1.0).max(0.5), bh], hist);
            }
        }
        for k in 1..4 {
            let f = k as f32 / 4.0;
            s = s
                .line([f * w, 0.0], [f * w, h], 1.0, LineCap::Butt, grid)
                .line([0.0, f * h], [w, f * h], 1.0, LineCap::Butt, grid);
        }
        s = s.line([0.0, h], [w, 0.0], 1.0, LineCap::Butt, diag);
        if curve.len() >= 2 {
            let n = (curve.len() - 1) as f32;
            let line: Vec<[f32; 2]> = curve
                .iter()
                .enumerate()
                .map(|(i, y)| [i as f32 / n * w, h - y.clamp(0.0, 1.0) * h])
                .collect();
            s = s.stroke(line, 2.0, accent);
        }
        for p in [[0.0, 0.0]]
            .iter()
            .chain(pts.iter())
            .chain([[1.0, 1.0]].iter())
        {
            let (cx, cy) = (p[0] * w, h - p[1] * h);
            s = s.rounded_rect([cx - 5.0, cy - 5.0, 10.0, 10.0], 5.0, accent);
        }
        s
    })
    .key(key)
    .w(size)
    .h(size)
    .role("img")
    .label("Tone curve editor: click to add a point, drag to move it, double-click to remove it")
    .cursor(rune::Cursor::Crosshair)
    .on_drag(move |s: &mut S, d: &mut Drag, tx: &mut Tx| {
        let at = [
            (d.x / d.w.max(1.0)).clamp(0.0, 1.0),
            (1.0 - d.y / d.h.max(1.0)).clamp(0.0, 1.0),
        ];
        let g = match d.phase {
            Phase::Down if d.clicks >= 2 => CurveGesture::Remove(at),
            Phase::Down => CurveGesture::Press(at),
            Phase::Move => CurveGesture::Move(at),
            Phase::Up => CurveGesture::Release,
        };
        on_gesture(s, g, tx);
    })
}
