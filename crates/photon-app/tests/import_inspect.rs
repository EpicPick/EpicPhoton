//! One import handles one format: the folder classification that drives the Import button.

use photon_app::services::{ImportSource, inspect_import};
use std::fs;

fn touch(path: &std::path::Path) {
    let parent = path.parent().unwrap_or(path);
    assert!(fs::create_dir_all(parent).is_ok() && fs::write(path, b"x").is_ok());
}

#[test]
fn single_formats_are_classified() {
    let tmp = tempfile::tempdir().unwrap();
    let fits = tmp.path().join("fits");
    touch(&fits.join("a.fit"));
    touch(&fits.join("b.FITS"));
    touch(&fits.join("night2/c.fts"));
    touch(&fits.join("notes.txt"));
    // EpicPhoton's own outputs (masters, converted RAW) are not user input.
    touch(&fits.join("EpicPhoton/raw-imports/x/d.CR2.fits"));
    touch(&fits.join("EpicPhoton/masters/bias.xisf"));
    assert_eq!(
        inspect_import(&fits).unwrap(),
        ImportSource::Linear {
            format: "FITS".into(),
            count: 3
        }
    );

    let raw = tmp.path().join("darks");
    touch(&raw.join("IMG_0001.CR2"));
    touch(&raw.join("IMG_0002.cr2"));
    assert_eq!(
        inspect_import(&raw).unwrap(),
        ImportSource::Raw {
            format: "CR2".into(),
            count: 2
        }
    );
}

#[test]
fn mixed_nested_and_empty_folders_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let mixed = tmp.path().join("mixed");
    touch(&mixed.join("a.fits"));
    touch(&mixed.join("b.xisf"));
    let error = inspect_import(&mixed).unwrap_err().to_string();
    assert!(
        error.contains("1 FITS, 1 XISF") && error.contains("one format at a time"),
        "{error}"
    );

    let cameras = tmp.path().join("cameras");
    touch(&cameras.join("a.CR2"));
    touch(&cameras.join("b.NEF"));
    assert!(inspect_import(&cameras).is_err());

    let nested = tmp.path().join("session");
    touch(&nested.join("lights/a.NEF"));
    touch(&nested.join("darks/b.NEF"));
    let error = inspect_import(&nested).unwrap_err().to_string();
    assert!(error.contains("subfolders"), "{error}");

    let empty = tmp.path().join("empty");
    touch(&empty.join("readme.txt"));
    assert!(inspect_import(&empty).is_err());
}

#[test]
fn session_slots_assign_types_and_report_header_disagreements() {
    use photon_core::{FrameKind, ImageGeometry};
    use photon_io::{FitsWriteOptions, write_fits_f32};
    let tmp = tempfile::tempdir().unwrap();
    let g = ImageGeometry::new(8, 8, 1).unwrap();
    let data = vec![100.0f32; 64];
    let write = |dir: &str, name: &str, imagetyp: Option<&str>| {
        let d = tmp.path().join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let mut o = FitsWriteOptions::default();
        if let Some(t) = imagetyp {
            o = o.card_str("IMAGETYP", t, "test");
        }
        write_fits_f32(&d.join(name), g, &data, &o).unwrap();
    };
    write("lights", "l1.fits", None);
    write("lights", "l2.fits", None);
    write("biases", "b1.fits", Some("DARKFLAT"));
    let root = tmp.path().join("out"); // does not exist yet: nothing converted
    let slots = vec![
        (tmp.path().join("lights"), FrameKind::Light),
        (tmp.path().join("biases"), FrameKind::Bias),
    ];
    let (rows, notes) = photon_app::services::import_session(&root, &slots, |_, _| {}).unwrap();
    let kinds: Vec<FrameKind> = rows
        .iter()
        .filter_map(|r| match r {
            photon_app::FrameRow::Frame(f) => Some(f.kind),
            _ => None,
        })
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == FrameKind::Light).count(), 2);
    assert_eq!(
        kinds.iter().filter(|k| **k == FrameKind::DarkFlat).count(),
        1
    );
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("chosen as Bias") && notes[0].contains("Dark flat"),
        "{notes:?}"
    );
}
