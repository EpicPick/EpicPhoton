use super::*;
use photon_core::{FrameId, FrameKind, SampleFormat};
use photon_io::FitsReader;

fn dng_fixture() -> Vec<u8> {
    // A minimal uncompressed Bayer DNG. Keep asymmetric rows to detect a wrong flip
    // or a CFA phase mismatch. TIFF entry values fit inline except the pixel array.
    let entries: [(u16, u16, u32, u32); 15] = [
        (256, 4, 1, 4),                                  // ImageWidth
        (257, 4, 1, 4),                                  // ImageLength
        (258, 3, 1, 16),                                 // BitsPerSample
        (259, 3, 1, 1),                                  // Compression
        (262, 3, 1, 32803),                              // PhotometricInterpretation: CFA
        (271, 2, 4, u32::from_le_bytes(*b"RAW\0")),      // Make
        (272, 2, 4, u32::from_le_bytes(*b"Lab\0")),      // Model
        (273, 4, 1, 194),                                // StripOffsets
        (277, 3, 1, 1),                                  // SamplesPerPixel
        (278, 4, 1, 4),                                  // RowsPerStrip
        (279, 4, 1, 32),                                 // StripByteCounts
        (33421, 3, 2, 0x0002_0002),                      // CFARepeatPatternDim
        (33422, 1, 4, u32::from_le_bytes([0, 1, 1, 2])), // CFAPattern: RGGB
        (50706, 1, 4, u32::from_le_bytes([1, 4, 0, 0])), // DNGVersion
        (50707, 1, 4, u32::from_le_bytes([1, 1, 0, 0])), // DNGBackwardVersion
    ];
    let mut file = b"II\x2a\0\x08\0\0\0".to_vec();
    file.extend((entries.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in entries {
        file.extend(tag.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend(count.to_le_bytes());
        file.extend(value.to_le_bytes());
    }
    file.extend(0u32.to_le_bytes());
    assert_eq!(file.len(), 194);
    file.extend((34_000..34_016u16).flat_map(u16::to_le_bytes));
    file
}

#[test]
fn dng_conversion_preserves_sensor_samples_and_cfa_phase() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("frames.dng");
    let fits = tmp.path().join("frames.dng.fits");
    let original = dng_fixture();
    std::fs::write(&input, &original)?;
    let args = RawOptions {
        kind: Role::Flat,
        filter: Some("L".into()),
        iso: Some(800),
        exposure_s: Some(2.0),
    };
    let ram = Ledger::new("fixture", 10 * 1024 * 1024);
    let limited = Ledger::new("fixture with insufficient RAM", 1024);
    assert!(
        convert(
            &input,
            &fits,
            &args,
            &CancelToken::new(),
            limited.clone(),
            None
        )
        .is_err()
    );
    assert!(!fits.exists());
    assert_eq!(limited.snapshot().in_use, 0);
    convert(&input, &fits, &args, &CancelToken::new(), ram.clone(), None)?;
    assert_eq!(std::fs::read(&input)?, original);
    assert_eq!(ram.snapshot().in_use, 0);
    let mut result = FitsReader::open(&fits)?;
    let meta = result.header.frame_info(FrameId(0));
    assert_eq!(meta.bayer_pattern.as_deref(), Some("GBRG"));
    assert_eq!(meta.iso, Some(800));
    assert_eq!(meta.camera.as_deref(), Some("RAW Lab"));
    assert_eq!(meta.exposure_s, Some(2.0));
    assert_eq!(meta.kind, FrameKind::Flat);
    assert_eq!(meta.sample, SampleFormat::I16);
    let mut samples = [0.0; 16];
    result.read_plane(0, &mut samples)?;
    assert_eq!(
        samples,
        [
            34012., 34013., 34014., 34015., 34008., 34009., 34010., 34011., 34004., 34005., 34006.,
            34007., 34000., 34001., 34002., 34003.
        ]
    );

    std::fs::write(&input, &original[..original.len() - 10])?;
    let invalid = tmp.path().join("invalid.fits");
    let args = &args;
    let result = std::panic::catch_unwind(|| {
        convert(&input, &invalid, args, &CancelToken::new(), ram, None)
    });
    assert!(!matches!(result, Ok(Ok(_))) && !invalid.exists());
    Ok(())
}

#[test]
fn studio_import_publishes_and_indexes_a_complete_group() -> Result<()> {
    use crate::{Command, Engine, Event, FrameRow, JobState};
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("camera");
    let project = tmp.path().join("session");
    std::fs::create_dir_all(&source)?;
    std::fs::write(source.join("good.DNG"), dng_fixture())?;
    let engine = Engine::start(tmp.path().to_owned(), || {});
    let start = || {
        engine
            .send(Command::ImportRaw {
                source: source.clone(),
                project: project.clone(),
                options: RawOptions {
                    kind: Role::DarkFlat,
                    filter: None,
                    iso: Some(800),
                    exposure_s: Some(2.0),
                },
                policy: BudgetPolicy::default(),
            })
            .expect("RAW job ID")
    };
    let wait = |id| {
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            let events = engine.drain();
            if let Some(state) = events.iter().find_map(|event| match event {
                Event::JobStateChanged { id: job, state } if job.0 == id && state.is_terminal() => {
                    Some(*state)
                }
                _ => None,
            }) {
                return state;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("RAW job did not finish");
    };
    // Sorted after good.DNG so a FITS has already been staged when this fails.
    let broken = source.join("z-broken.DNG");
    std::fs::write(&broken, b"broken camera file")?;
    assert_eq!(wait(start()), JobState::Failed);
    assert!(crate::services::import_folder(&project, true, |_, _| {})?.is_empty());
    std::fs::remove_file(broken)?;
    assert_eq!(wait(start()), JobState::Completed);
    assert_eq!(
        wait(start()),
        JobState::Failed,
        "a source must not be imported twice"
    );
    let rows = crate::services::import_folder(&project, true, |_, _| {})?;
    assert!(matches!(rows.as_slice(), [FrameRow::Frame(f)]
        if f.kind == FrameKind::DarkFlat && f.iso == Some(800) && f.exposure_s == Some(2.0)));
    assert_eq!(std::fs::read(source.join("good.DNG"))?, dng_fixture());
    Ok(())
}

#[test]
fn active_area_crop_keeps_the_cfa_phase() {
    // RGGB from the sensor origin. An area starting at an odd column and row, 4 rows high:
    // storage row 0 is area row 3 = sensor row 4 (R G R G…) read from column 1 → "GR", then
    // sensor row 3 (G B G B…) from column 1 → "BG".
    let p = super::shifted_pattern(b"RGGB", 2, 2, 1, 1, 4);
    assert_eq!(&p, b"GRBG");
    assert_eq!(
        super::shifted_pattern(b"RGGB", 2, 2, 0, 0, 4),
        b"GBRG".to_vec(),
        "even height flips rows"
    );
    assert_eq!(
        super::shifted_pattern(b"RGGB", 2, 2, 0, 0, 3),
        b"RGGB".to_vec()
    );
}

#[test]
fn a_retired_group_leaves_the_index_but_stays_on_disk() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("lights");
    std::fs::create_dir_all(&source)?;
    let project = tmp.path().join("out");
    let name = hex::encode(Sha256::digest(
        source.canonicalize()?.as_os_str().as_encoded_bytes(),
    ));
    let group = project.join("EpicPhoton").join("raw-imports").join(&name);
    std::fs::create_dir_all(&group)?;
    let g = photon_core::ImageGeometry::new(4, 4, 1)?;
    photon_io::write_fits_f32(&group.join("a.fits"), g, &[1.0; 16], &Default::default())?;
    let count = |p: &std::path::Path| -> Result<usize> {
        Ok(crate::services::import_folder(p, true, |_, _| {})?.len())
    };
    assert_eq!(count(&project)?, 1);
    assert!(super::retire_group(&source, &project)?);
    assert!(!group.exists());
    assert_eq!(count(&project)?, 0, "a retired group is not indexed");
    let kept = std::fs::read_dir(project.join("EpicPhoton").join("raw-imports"))?
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".epicphoton-raw-retired-")
        });
    assert!(kept, "nothing is deleted");
    assert!(
        !super::retire_group(&source, &project)?,
        "nothing left to retire"
    );
    Ok(())
}
