use super::*;
use photon_core::{FrameId, ImageGeometry, SampleFormat};

fn frame(path: &str, exposure: f64, filter: &str, gain: f64) -> FrameInfo {
    FrameInfo {
        id: FrameId(0),
        path: path.into(),
        geometry: ImageGeometry::new(24, 16, 1).unwrap(),
        sample: SampleFormat::I16,
        kind: FrameKind::Light,
        exposure_s: Some(exposure),
        gain: Some(gain),
        iso: None,
        camera: None,
        temperature_c: None,
        filter: Some(filter.into()),
        object: None,
        date_obs: None,
        bayer_pattern: None,
        file_bytes: 0,
        bzero: 0.0,
        bscale: 1.0,
        blank: None,
        band_read_factor: 1,
        black_level: None,
        white_level: None,
        color_matrix: None,
        pointing: None,
    }
}

fn master(kind: MasterKind, path: &str, exposure: f64, filter: &str, gain: f64) -> MasterRef {
    MasterRef {
        kind,
        path: path.into(),
        info: frame(path, exposure, filter, gain),
        frames: None,
    }
}

#[test]
fn auto_selects_compatible_masters_and_reports_mismatches() {
    let lights = [frame("light.fits", 120.0, "L", 100.0)];
    let masters = [
        master(MasterKind::Dark, "wrong-gain.fits", 120.0, "L", 200.0),
        master(MasterKind::Dark, "wrong-exposure.fits", 60.0, "L", 100.0),
        master(MasterKind::Flat, "red.fits", 2.0, "R", 100.0),
        master(MasterKind::Flat, "green.fits", 2.0, "G", 100.0),
        master(MasterKind::Dark, "matched-dark.fits", 120.0, "L", 100.0),
        master(MasterKind::Flat, "matched-flat.fits", 2.0, "l", 100.0),
        master(MasterKind::Bias, "bias.fits", 0.0, "L", 100.0),
    ];
    let matched = pick_calibration(&lights, &masters);
    assert_eq!(
        matched.subtract().unwrap().info.file_name(),
        "matched-dark.fits"
    );
    assert_eq!(
        matched.flat.as_ref().unwrap().info.file_name(),
        "matched-flat.fits"
    );
    assert!(matched.bias.is_some());
    assert!(matched.check(&lights).1.is_empty());

    let mixed = [
        lights[0].clone(),
        frame("red-light.fits", 120.0, "R", 100.0),
    ];
    assert_eq!(matched.check(&mixed).1.len(), 1);
    let mismatched = pick_calibration(&lights, &masters[..4]);
    assert_eq!(mismatched.check(&lights).1.len(), 2);
}
