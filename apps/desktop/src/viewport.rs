//! The image viewport: fit or zoom with cursor-centred wheel zoom, drag to pan, and a
//! readout of the *linear* value under the cursor. Display stretch never touches the data.

use crate::state::App;
use photon_ui::{ButtonKind, Theme, Tone, button, empty_state, font, status};
use rune::{Drag, El, Phase, SurfaceFit, Tx, WheelEvent, col, el, row, text};

const PAD: f32 = 24.0;
/// Distance (points) from the comparison handle within which a press grabs it.
const HANDLE_GRAB: f32 = 14.0;

/// Height of the dual-band strip at the bottom of the viewport, 0 when it is not shown.
fn strip_height(s: &App) -> f32 {
    if s.dual_band_shown() && s.preview.as_ref().is_some_and(|p| !p.layers.is_empty()) {
        crate::dual_band::STRIP_H
    } else {
        0.0
    }
}

/// Points per preview pixel and the image's top-left inside the viewport.
fn placement(s: &App) -> Option<(f32, [f32; 2])> {
    let p = s.preview.as_ref()?;
    let [vw, vh] = s.vp_size;
    if vw <= 0.0 || vh <= 0.0 {
        return None;
    }
    match s.zoom {
        Some(z) => Some((z, s.pan)),
        None => {
            // The dual-band strip takes the bottom of the viewport: the picture fits above it.
            let strip = strip_height(s);
            let z = ((vw - 2.0 * PAD) / p.width as f32)
                .min((vh - 2.0 * PAD - strip) / p.height as f32)
                .max(0.01);
            Some((
                z,
                [
                    (vw - p.width as f32 * z) / 2.0,
                    (vh - strip - p.height as f32 * z) / 2.0,
                ],
            ))
        }
    }
}

fn wheel(s: &mut App, e: WheelEvent, tx: &mut Tx) -> bool {
    let Some((z, origin)) = placement(s) else {
        return false;
    };
    let factor = (-e.dy * 0.0025).exp().clamp(0.5, 2.0);
    let nz = (z * factor).clamp(0.02, 64.0);
    // Keep the point under the cursor fixed.
    s.pan = [
        e.x - (e.x - origin[0]) * nz / z,
        e.y - (e.y - origin[1]) * nz / z,
    ];
    s.zoom = Some(nz);
    s.hover = Some([e.x, e.y]);
    tx.instant();
    true
}

/// Viewport x (points) of the comparison handle.
fn split_x(s: &App) -> Option<f32> {
    let p = s.preview.as_ref()?;
    let (z, o) = placement(s)?;
    Some(o[0] + s.split * p.width as f32 * z)
}

fn drag(s: &mut App, d: &mut Drag, tx: &mut Tx) {
    s.vp_size = [d.w, d.h];
    // Comparison: a press near the handle moves it instead of panning.
    if s.compare {
        if let Phase::Down = d.phase {
            s.split_drag = split_x(s).is_some_and(|x| (d.x - x).abs() <= HANDLE_GRAB);
        }
        if s.split_drag {
            if let (Some(p), Some((z, o))) = (s.preview.as_ref(), placement(s)) {
                s.split = ((d.x - o[0]) / (p.width as f32 * z)).clamp(0.0, 1.0);
            }
            if let Phase::Up = d.phase {
                s.split_drag = false;
            }
            tx.instant();
            return;
        }
    }
    if let Phase::Down = d.phase
        && let Some((z, o)) = placement(s)
    {
        s.zoom = Some(z);
        s.pan_start = o;
    }
    s.pan = [s.pan_start[0] + d.dx, s.pan_start[1] + d.dy];
    s.hover = Some([d.x, d.y]);
    tx.instant();
}

pub fn set_one_to_one(s: &mut App) {
    if let Some(p) = &s.preview {
        // 1 native pixel per point: a downsampled preview pixel spans `downsample` points.
        let z = p.downsample as f32;
        let [vw, vh] = s.vp_size;
        s.pan = [
            (vw - p.width as f32 * z) / 2.0,
            (vh - p.height as f32 * z) / 2.0,
        ];
        s.zoom = Some(z);
    }
}

/// Native image coordinates (x, FITS y) and per-channel linear values under the cursor.
fn readout(s: &App) -> Option<String> {
    let p = s.preview.as_ref()?;
    let [hx, hy] = s.hover?;
    let (z, o) = placement(s)?;
    let (px, py) = ((hx - o[0]) / z, (hy - o[1]) / z);
    if px < 0.0 || py < 0.0 || px >= p.width as f32 || py >= p.height as f32 {
        return None;
    }
    let f = p.downsample as f32;
    let (nx, ny_screen) = ((px * f) as u64, (py * f) as u64);
    let (w, h) = p.native;
    if nx >= w || ny_screen >= h {
        return None;
    }
    // Screen rows are flipped: FITS row 0 is at the bottom.
    let fy = h - 1 - ny_screen;
    let img = &p.linear;
    let vals: Vec<String> = (0..img.geometry.channels.min(3))
        .map(|c| {
            let v = img.plane(c)[(fy * w + nx) as usize];
            if v.is_finite() {
                format!("{v:.1}")
            } else {
                "no data".into()
            }
        })
        .collect();
    Some(format!("x {nx}  y {fy}   {}", vals.join(" · ")))
}

fn chip(t: &Theme, key: &str, label: &str, on: bool, f: fn(&mut App)) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .checked(on)
        .focusable(true)
        .h(24.0)
        .px(9.0)
        .center()
        .radius(4.0)
        .fill(if on { t.raised } else { t.panel.alpha(0.0) })
        .hover_fill(t.hover)
        .on_press(move |s: &mut App| f(s))
        .child(
            text(label)
                .font(font::LABEL)
                .color(if on { t.text } else { t.text2 }),
        )
}

pub fn viewport(t: &Theme, s: &App) -> El {
    let base = el()
        .key("viewport")
        .on_layout(|s: &mut App, r: [f32; 4]| s.vp_size = [r[2], r[3]])
        .w_full()
        .h_full()
        .fill(t.viewport)
        .clip_rounded(0.0);
    let Some(p) = &s.preview else {
        let msg = if s.preview_loading {
            ("Loading preview…", "Decoding the frame off the UI thread.")
        } else {
            (
                "No image",
                "Import a folder of frames (FITS, XISF, TIFF or camera RAW) to start.",
            )
        };
        let action = (s.folder.is_none() && !s.preview_loading).then(|| {
            button::<App>(
                t,
                "vp-import",
                "Import folder…",
                ButtonKind::Primary,
                true,
                |_| {},
            )
            .on_press_tx(|s: &mut App, tx: &mut Tx| crate::open_folder_dialog(s, tx))
        });
        return base.child(empty_state(t, "vp-empty", msg.0, msg.1, action));
    };
    let develop = !p.layers.is_empty();
    let compare = s.compare && develop;
    let filter = |z: f32| {
        if z >= 2.0 {
            rune::ImageFilter::Nearest
        } else {
            rune::ImageFilter::Linear
        }
    };
    let pic = match placement(s) {
        // Comparison: "Before" left of the handle, the shown rendering right of it.
        Some((z, o)) if compare => {
            let (iw, ih) = (p.width as f32 * z, p.height as f32 * z);
            let hx = o[0] + s.split * iw;
            let tag = |label: String| {
                el().padding(6.0)
                    .px(10.0)
                    .radius(4.0)
                    .fill(t.panel.alpha(0.92))
                    .border(1.0, t.border)
                    .child(text(label).font(font::LABEL).color(t.text))
            };
            let colour = s.compare_colour && s.median_ready;
            let (left, right) = if colour {
                ("Median star".to_string(), "Gaia colours".to_string())
            } else if s.view_layer == 0 {
                ("Before".to_string(), "Developed".to_string())
            } else {
                (
                    "Before".to_string(),
                    p.layers[s.view_layer - 1].name.clone(),
                )
            };
            el().w_full()
                .h_full()
                .child(
                    el().absolute(o[0], o[1])
                        .size(iw, ih)
                        .pixels(&s.image)
                        .image_filter(filter(z)),
                )
                .child(
                    el().absolute(o[0], o[1])
                        .size((hx - o[0]).clamp(0.0, iw), ih)
                        .clip_rounded(0.0)
                        .child(
                            el().size(iw, ih)
                                .pixels(if colour {
                                    &s.image_median
                                } else {
                                    &s.image_before
                                })
                                .image_filter(filter(z)),
                        ),
                )
                .child(el().absolute(hx - 1.0, 0.0).w(2.0).h_full().fill(t.accent))
                .child(
                    el().key("vp-split")
                        .role("slider")
                        .label(format!(
                            "Comparison handle: {left} on the left, {right} on the right"
                        ))
                        .absolute(hx - 14.0, s.vp_size[1] / 2.0 - 14.0)
                        .size(28.0, 28.0)
                        .radius(14.0)
                        .fill(t.raised)
                        .border(1.5, t.accent)
                        .center()
                        .child(text("⇔").font(font::LABEL).color(t.text)),
                )
                .child(tag(left).absolute(24.0, 56.0))
                .child(tag(right).pin(None, Some(56.0), Some(24.0), None))
        }
        Some((z, o)) if s.zoom.is_some() => el()
            .absolute(o[0], o[1])
            .size(p.width as f32 * z, p.height as f32 * z)
            .pixels(&s.image)
            .image_filter(filter(z)),
        _ => el()
            .w_full()
            .h_full()
            .padding(PAD)
            .pb(PAD + strip_height(s))
            .child(el().w_full().h_full().pixels_fit(&s.image, SurfaceFit::Fit)),
    };
    let zoom_label = match (s.zoom, placement(s)) {
        (Some(_), Some((z, _))) => format!("{:.0} % · ", z / p.downsample as f32 * 100.0),
        _ => String::new(),
    };
    let caption = match s.view_layer {
        _ if compare && s.compare_colour && s.median_ready => {
            "Median star | Gaia · B ends".to_string()
        }
        _ if compare => "Drag the handle · B ends the comparison".to_string(),
        0 if p.title == "Developed" => "Developed rendering · linear data untouched".to_string(),
        0 => "Auto stretch · display only".to_string(),
        i => p.layers[i - 1].note.clone(),
    };
    let mut toolbar = row()
        .absolute(14.0, 14.0)
        .gap(6.0)
        .padding(4.0)
        .radius(6.0)
        .fill(t.panel.alpha(0.92))
        .border(1.0, t.border)
        .items_center()
        .child(chip(t, "vp-fit", "Fit", s.zoom.is_none(), |s| {
            s.zoom = None
        }))
        .child(chip(t, "vp-100", "100 %", false, set_one_to_one));
    if develop {
        // Develop: compare with the stack before processing (B), show the star mask.
        let mask = p.layers.iter().position(|l| l.name == "Star mask");
        toolbar = toolbar
            .child(el().w(1.0).h(20.0).fill(t.border))
            .child(chip(t, "vp-compare", "Compare", compare, |s| {
                s.compare = !s.compare
            }));
        // With a kept median-star rendering, the split compares either before | developed or
        // median star | Gaia.
        if s.median_ready {
            let colour = compare && s.compare_colour;
            toolbar = toolbar
                .child(chip(
                    t,
                    "vp-cmp-before",
                    "Before",
                    compare && !colour,
                    |s| {
                        s.compare = true;
                        s.compare_colour = false;
                    },
                ))
                .child(chip(t, "vp-cmp-colour", "Median | Gaia", colour, |s| {
                    s.compare = true;
                    s.compare_colour = true;
                }));
        }
        if let Some(m) = mask {
            let on = s.view_layer == m + 1;
            toolbar = toolbar.child(chip(
                t,
                "vp-mask",
                "Star mask",
                on,
                if m == 1 {
                    |s: &mut App| {
                        let i = if s.view_layer == 2 { 0 } else { 2 };
                        s.show_layer(i)
                    }
                } else {
                    |s: &mut App| {
                        let i = if s.view_layer == 1 { 0 } else { 1 };
                        s.show_layer(i)
                    }
                },
            ));
        }
    }
    let toolbar = toolbar.child(
        text(format!("{zoom_label}{caption}"))
            .font(font::LABEL)
            .color(t.text2)
            .px(6.0),
    );
    let down = if p.downsample > 1 {
        format!(
            "Preview 1:{} · native {}×{}",
            p.downsample, p.native.0, p.native.1
        )
    } else {
        format!("Native {}×{}", p.native.0, p.native.1)
    };
    let info = row()
        .pin(None, None, Some(14.0), Some(14.0 + strip_height(s)))
        .gap(14.0)
        .padding(6.0)
        .px(10.0)
        .radius(6.0)
        .fill(t.panel.alpha(0.92))
        .border(1.0, t.border)
        .child(
            text(readout(s).unwrap_or_else(|| p.title.clone()))
                .font(font::DATA)
                .color(t.text),
        )
        .child(text(down).font(font::DATA).color(t.text2));
    let view = base
        .cursor(rune::Cursor::Grab)
        .on_wheel(wheel)
        .on_drag(drag)
        .on_pointer_move_local(|s: &mut App, e: rune::PointerEvent, tx: &mut Tx| {
            s.vp_size = [e.w, e.h];
            s.hover = Some([e.x, e.y]);
            tx.instant();
        })
        .child(pic)
        .child(toolbar)
        .child(info)
        .child(col());
    let view = match crate::dual_band::strip(t, s) {
        Some(strip) => view.child(strip),
        None => view,
    };
    match rendering_badge(t, s) {
        Some(b) => view.child(b),
        None => view,
    }
}

/// While a develop preview renders: a badge in the middle of the picture (the panel is often
/// scrolled away from any note), status by text, not colour alone.
fn rendering_badge(t: &Theme, s: &App) -> Option<El> {
    if !s.work.developing {
        return None;
    }
    let label = if s.work.colour_pending {
        "Rendering with Gaia colours…"
    } else {
        "Rendering preview…"
    };
    Some(
        el().key("vp-rendering")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(
                row()
                    .padding(10.0)
                    .px(16.0)
                    .radius(8.0)
                    .fill(t.panel.alpha(0.94))
                    .border(1.0, t.border)
                    .child(status(t, Tone::Accent, label)),
            ),
    )
}
