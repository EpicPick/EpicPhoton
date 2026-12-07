use super::*;
use photon_app::PreviewLayer;
use photon_core::{ImageF32, ImageGeometry};
use photon_processing::develop::PhotometricColour;
use std::sync::Arc;

fn preview(photometric: Option<PhotometricColour>, note: &str) -> PreviewImage {
    let g = ImageGeometry::new(2, 2, 3).unwrap();
    PreviewImage {
        title: "Developed".into(),
        width: 2,
        height: 2,
        rgba: Arc::new(vec![9; 16]),
        downsample: 1,
        native: (2, 2),
        linear: Arc::new(ImageF32::new_nan(g).unwrap()),
        layers: vec![PreviewLayer {
            name: "Before".into(),
            note: String::new(),
            rgba: Arc::new(vec![1; 16]),
        }],
        histogram: Vec::new(),
        colour_note: note.into(),
        photometric,
        dual_band: None,
    }
}

/// A stack whose header gives the position, a median-star rendering on screen.
fn app() -> App {
    let mut s = App::blank();
    s.work.sky = Some(SkyHint {
        ra: 83.8,
        dec: -5.4,
        scale_arcsec: 2.7,
        blind: false,
    });
    s.apply(vec![photon_app::Event::PreviewReady(preview(
        None, "median",
    ))]);
    s
}

#[test]
fn ticking_keeps_the_median_rendering_and_opens_the_split_on_success() {
    let mut s = app();
    s.set_gaia(true);
    assert!(s.median_ready && s.work.colour_pending);
    assert!(s.work.develop.sky.is_some());
    on_developed(
        &mut s,
        &preview(Some(PhotometricColour::default()), "photometric"),
    );
    assert!(s.compare && s.compare_colour, "split not opened");
    assert!(!s.work.colour_pending);
    assert!(s.work.develop.sky.is_some(), "Gaia must stay chosen");
}

#[test]
fn a_failed_calibration_unticks_the_box_and_says_why() {
    let mut s = app();
    s.set_gaia(true);
    let why = "photometric calibration not used (plate solving failed)";
    on_developed(&mut s, &preview(None, why));
    assert!(s.work.develop.sky.is_none() && !s.work.gaia_wanted);
    assert!(!s.compare_colour && !s.median_ready);
    assert_eq!(s.work.object_status, Some((Tone::Warning, why.to_string())));
}

#[test]
fn another_edit_drops_the_kept_median_rendering() {
    let mut s = app();
    s.set_gaia(true);
    on_developed(
        &mut s,
        &preview(Some(PhotometricColour::default()), "photometric"),
    );
    s.work.develop.noise_reduction = 0.5;
    s.develop_preview();
    assert!(!s.median_ready && !s.compare_colour);
}

#[test]
fn without_a_header_position_the_object_name_is_asked_for() {
    let mut s = App::blank();
    s.apply(vec![photon_app::Event::PreviewReady(preview(
        None, "median",
    ))]);
    s.set_gaia(true);
    assert!(s.work.develop.sky.is_none());
    assert!(matches!(s.work.object_status, Some((Tone::Warning, _))));
}

#[test]
fn without_a_position_or_name_an_installed_pack_solves_blind() {
    let mut s = App::blank();
    s.pack.installed = Some(Some(photon_app::PackInfo {
        g_max: 12.0,
        stars: 3_087_821,
        bytes: 43_312_014,
    }));
    s.apply(vec![photon_app::Event::PreviewReady(preview(
        None, "median",
    ))]);
    s.set_gaia(true);
    assert!(s.work.develop.sky.is_some_and(|h| h.blind));
    assert!(s.work.colour_pending && s.median_ready);
}
