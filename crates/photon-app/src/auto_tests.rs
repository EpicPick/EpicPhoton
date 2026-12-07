use super::*;

/// A session folder's sub-folders sorted by type; a typed folder chosen instead of its
/// session reads its parent; unrelated folders are kept with no type.
#[test]
fn session_folders_are_sorted_by_their_names() {
    let d = tempfile::tempdir().unwrap();
    for n in ["lights", "darks", "flats", "biases", "orionFinal", ".cache"] {
        std::fs::create_dir(d.path().join(n)).unwrap();
    }
    std::fs::write(d.path().join("notes.txt"), "x").unwrap();
    let got: Vec<(String, Option<FrameKind>)> = session_folders(d.path())
        .unwrap()
        .into_iter()
        .map(|(p, r)| (p.file_name().unwrap().to_string_lossy().into_owned(), r))
        .collect();
    assert_eq!(
        got,
        [
            ("biases".to_string(), Some(FrameKind::Bias)),
            ("darks".into(), Some(FrameKind::Dark)),
            ("flats".into(), Some(FrameKind::Flat)),
            ("lights".into(), Some(FrameKind::Light)),
            ("orionFinal".into(), None),
        ]
    );
    assert_eq!(session_folders(&d.path().join("lights")).unwrap().len(), 5);
    // Chosen one level above the session, beside a folder of results.
    let up = tempfile::tempdir().unwrap();
    for n in ["Orion/lights", "Orion/darks", "orionFinal"] {
        std::fs::create_dir_all(up.path().join(n)).unwrap();
    }
    let roles: Vec<Option<FrameKind>> = session_folders(up.path())
        .unwrap()
        .into_iter()
        .map(|(_, r)| r)
        .collect();
    assert_eq!(roles, [Some(FrameKind::Dark), Some(FrameKind::Light)]);
}

#[test]
fn folder_names_give_roles() {
    for (n, k) in [
        ("lights", FrameKind::Light),
        ("Light_M42", FrameKind::Light),
        ("darks", FrameKind::Dark),
        ("biases", FrameKind::Bias),
        ("Offsets", FrameKind::Bias),
        ("flats", FrameKind::Flat),
        ("dark_flats", FrameKind::DarkFlat),
        ("flat-darks", FrameKind::DarkFlat),
    ] {
        assert_eq!(role_of(Path::new(n)), Some(k), "{n}");
    }
    assert_eq!(role_of(Path::new("processed")), None);
}
