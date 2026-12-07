use super::*;
use photon_core::{ImageF32, ImageGeometry};
use std::sync::Arc;

/// A colour stack being developed, recognised as dual-band when `reason` is given (no engine:
/// commands are not sent).
fn app(reason: Option<&str>) -> App {
    let mut s = App::blank();
    let img = ImageF32::new_nan(ImageGeometry::new(4, 4, 3).unwrap()).unwrap();
    s.work.source = Some(("stack.fits".into(), Arc::new(img)));
    s.work.sky = Some(photon_processing::develop::SkyHint {
        ra: 38.7,
        dec: 61.6,
        scale_arcsec: 3.7,
        blind: false,
    });
    s.work.dual = DualState::for_stack(reason.map(str::to_string));
    s.reset_develop();
    s
}

#[test]
fn a_recognised_stack_gets_hoo_with_the_measured_leak_and_no_gaia() {
    let s = app(Some("filter 'LP' of a ZWO Seestar S30 Pro"));
    assert!(s.dual_band_shown());
    let d = &s.work.develop;
    assert_eq!(d.dual_band, DualBand::Hoo);
    assert!(d.dual_band_measure_leak && d.sky.is_none());
    // Not recognised: colours as stacked, Gaia kept, controls hidden.
    let s = app(None);
    assert!(!s.dual_band_shown());
    assert_eq!(s.work.develop.dual_band, DualBand::Off);
    assert!(s.work.develop.sky.is_some());
}

#[test]
fn the_expert_box_turns_it_on_and_off_and_brings_gaia_back() {
    let mut s = app(None);
    s.set_dual_enabled(true);
    assert!(s.dual_band_shown() && s.work.develop.dual_band == DualBand::Hoo);
    assert!(s.work.develop.sky.is_none());
    s.set_oiii_strength(1.5);
    assert_eq!(s.work.develop.white_balance, [1.0, 1.5, 1.5]);
    s.set_dual_enabled(false);
    assert_eq!(s.work.develop.dual_band, DualBand::Off);
    assert_eq!(s.work.develop.white_balance, [1.0; 3]);
    assert!(s.work.develop.sky.is_some(), "Gaia hint restored");
}

#[test]
fn picking_a_picture_changes_the_mode_only() {
    let mut s = app(Some("dual-band"));
    let before = s.work.develop.clone();
    s.set_dual_band(DualBand::Oiii);
    assert_eq!(s.work.develop.dual_band, DualBand::Oiii);
    assert_eq!(s.work.develop.noise_reduction, before.noise_reduction);
}

#[test]
fn thumbnails_and_band_exports_are_collected() {
    let mut s = app(Some("dual-band"));
    s.work.dual.thumbs_seq = 7;
    let thumb = photon_app::dual_band::BandThumb {
        mode: DualBand::Ha,
        width: 2,
        height: 1,
        rgba: Arc::new(vec![0; 8]),
    };
    let ev = Event::DualBandThumbs {
        seq: 7,
        result: Ok(vec![thumb]),
    };
    assert!(apply(&mut s, &ev));
    assert_eq!(s.work.dual.thumbs.len(), 1);
    // A late answer to an older request is dropped.
    let old = Event::DualBandThumbs {
        seq: 3,
        result: Ok(Vec::new()),
    };
    assert!(apply(&mut s, &old));
    assert_eq!(s.work.dual.thumbs.len(), 1);
    // Three exports: the status waits for the last one.
    s.work.dual.exports = vec![10, 11, 12];
    let done = |seq: u64, name: &str| Event::DevelopExported {
        seq,
        result: Ok(Box::new(photon_app::develop::DevelopOutput {
            image: name.into(),
            sidecar: format!("{name}.develop.json").into(),
            report: Default::default(),
        })),
    };
    assert!(apply(&mut s, &done(10, "a_hoo.png")));
    assert!(apply(&mut s, &done(11, "a_ha.png")));
    assert!(s.work.status.is_none());
    assert!(apply(&mut s, &done(12, "a_oiii.png")));
    let (tone, msg) = s.work.status.clone().unwrap();
    assert_eq!(tone, Tone::Success);
    assert!(
        msg.contains("a_hoo.png") && msg.contains("a_oiii.png"),
        "{msg}"
    );
    // Other exports are not taken.
    assert!(!apply(&mut s, &done(99, "x.png")));
}
