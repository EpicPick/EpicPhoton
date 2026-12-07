use super::header::parse_card;
use super::*;
use photon_core::{Band, FrameId, FrameKind, ImageGeometry, PhotonError};
use std::io::Write;

fn card(s: &str) -> Vec<u8> {
    let mut c = s.as_bytes().to_vec();
    c.resize(CARD, b' ');
    c
}

/// Hand-built FITS bytes, independent of our writer.
fn fits_bytes(cards: &[&str], data: &[u8]) -> Vec<u8> {
    let mut b: Vec<u8> = cards.iter().flat_map(|c| card(c)).collect();
    b.extend(card("END"));
    while !b.len().is_multiple_of(BLOCK) {
        b.push(b' ');
    }
    b.extend_from_slice(data);
    while !b.len().is_multiple_of(BLOCK) {
        b.push(0);
    }
    b
}

fn write_tmp(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let p = dir.path().join(name);
    std::fs::File::create(&p).unwrap().write_all(bytes).unwrap();
    p
}

#[test]
fn parses_card_values() {
    let c = parse_card(&card("EXPTIME =                300.5 / exposure"));
    assert_eq!(
        (c.keyword.as_str(), c.value.clone(), c.comment.as_str()),
        ("EXPTIME", Value::Float(300.5), "exposure")
    );
    assert_eq!(
        parse_card(&card("OBJECT  = 'M 31 O''Brien' / name")).value,
        Value::Str("M 31 O'Brien".into())
    );
    assert_eq!(
        parse_card(&card("SIMPLE  =                    T")).value,
        Value::Logical(true)
    );
    assert_eq!(
        parse_card(&card("BZERO   =                32768")).value,
        Value::Int(32768)
    );
    assert_eq!(
        parse_card(&card("X       =               1.5D+2")).value,
        Value::Float(150.0)
    );
    assert_eq!(
        parse_card(&card("HISTORY = not a value")).value,
        Value::None
    );
}

#[test]
fn reads_unsigned_16_bit_with_bzero_and_blank() {
    let dir = tempfile::tempdir().unwrap();
    // 3×2 image, stored as i16 with BZERO 32768 (unsigned convention). BLANK = -32768 → NaN.
    let raw: [i16; 6] = [-32768, -32767, 0, 32767, 100, -32768];
    let data: Vec<u8> = raw.iter().flat_map(|v| v.to_be_bytes()).collect();
    let bytes = fits_bytes(
        &[
            "SIMPLE  =                    T",
            "BITPIX  =                   16",
            "NAXIS   =                    2",
            "NAXIS1  =                    3",
            "NAXIS2  =                    2",
            "BZERO   =                32768",
            "BLANK   =               -32768",
            "IMAGETYP= 'Light Frame'",
            "EXPTIME =                 120.",
        ],
        &data,
    );
    let p = write_tmp(&dir, "a.fits", &bytes);
    let mut r = FitsReader::open(&p).unwrap();
    assert_eq!(r.header.geometry, ImageGeometry::new(3, 2, 1).unwrap());
    let info = r.header.frame_info(FrameId(7));
    assert_eq!(info.kind, FrameKind::Light);
    assert_eq!(info.exposure_s, Some(120.0));
    let mut out = vec![0.0; 6];
    r.read_plane(0, &mut out).unwrap();
    assert!(
        out[0].is_nan() && out[5].is_nan(),
        "BLANK is missing, not black"
    );
    assert_eq!(&out[1..5], &[1.0, 32768.0, 65535.0, 32868.0]);
    // A sub-band (row 1, columns 1..3).
    let mut sub = vec![0.0; 2];
    r.read_band(
        &Band {
            channel: 0,
            y0: 1,
            rows: 1,
            x0: 1,
            cols: 2,
        },
        &mut sub,
    )
    .unwrap();
    assert_eq!(sub[0], 32868.0);
    assert!(sub[1].is_nan());
}

#[test]
fn rejects_truncated_and_hostile_headers() {
    let dir = tempfile::tempdir().unwrap();
    let ok = [
        "SIMPLE  =                    T",
        "BITPIX  =                  -32",
        "NAXIS   =                    2",
        "NAXIS1  =                 1000",
        "NAXIS2  =                 1000",
    ];
    // Data missing: header claims 4 MB.
    let p = write_tmp(&dir, "trunc.fits", &fits_bytes(&ok, &[0u8; 100]));
    assert!(matches!(
        FitsReader::open(&p),
        Err(PhotonError::Format { .. })
    ));
    // Absurd dimensions overflow checked arithmetic instead of allocating.
    let huge = [
        "SIMPLE  =                    T",
        "BITPIX  =                  -64",
        "NAXIS   =                    3",
        "NAXIS1  =  9000000000000000000",
        "NAXIS2  =  9000000000000000000",
        "NAXIS3  =                    3",
    ];
    let p = write_tmp(&dir, "huge.fits", &fits_bytes(&huge, &[]));
    assert!(FitsReader::open(&p).is_err());
    // Not FITS at all.
    let p = write_tmp(&dir, "junk.fits", &[b'x'; 5000]);
    assert!(FitsReader::open(&p).is_err());
    // No END before EOF.
    let p = write_tmp(
        &dir,
        "noend.fits",
        &ok.iter().flat_map(|c| card(c)).collect::<Vec<_>>(),
    );
    assert!(FitsReader::open(&p).is_err());
    // Empty primary without any extensions.
    let p = write_tmp(
        &dir,
        "ext.fits",
        &fits_bytes(
            &[
                "SIMPLE  =                    T",
                "BITPIX  =                    8",
                "NAXIS   =                    0",
            ],
            &[],
        ),
    );
    assert!(matches!(
        FitsReader::open(&p),
        Err(PhotonError::Unsupported { .. })
    ));
}

#[test]
fn reads_image_extension_and_rejects_bad_hdu_lengths() {
    let dir = tempfile::tempdir().unwrap();
    let primary = fits_bytes(
        &[
            "SIMPLE  =                    T",
            "BITPIX  =                    8",
            "NAXIS   =                    0",
            "OBJECT  = 'M 42'",
        ],
        &[],
    );
    let table = [
        "XTENSION= 'BINTABLE'",
        "BITPIX  =                    8",
        "NAXIS   =                    2",
        "NAXIS1  =                    4",
        "NAXIS2  =                    1",
        "PCOUNT  =                    4",
        "GCOUNT  =                    1",
    ];
    let image = [
        "XTENSION= 'IMAGE   '",
        "BITPIX  =                   16",
        "NAXIS   =                    2",
        "NAXIS1  =                    2",
        "NAXIS2  =                    2",
        "PCOUNT  =                    0",
        "GCOUNT  =                    1",
        "INHERIT =                    T",
        "BZERO   =                32768",
    ];
    let mut bytes = primary.clone();
    bytes.extend(fits_bytes(&table, &[0; 8]));
    bytes.extend(fits_bytes(&image, &[128, 0, 0, 2, 127, 255, 0, 0]));
    let p = write_tmp(&dir, "multi.fits", &bytes);
    let mut r = FitsReader::open(&p).unwrap();
    assert_eq!(r.header.data_offset, 4 * 2880);
    assert_eq!(r.header.get("OBJECT").and_then(Value::as_str), Some("M 42"));
    let mut values = [0.0; 4];
    r.read_plane(0, &mut values).unwrap();
    assert_eq!(values, [0.0, 32770.0, 65535.0, 32768.0]);

    let mut broken_table = table;
    broken_table[3] = "NAXIS1  =  9223372036854775807";
    broken_table[4] = "NAXIS2  =                    3";
    let mut bytes = primary;
    bytes.extend(fits_bytes(&broken_table, &[]));
    let p = write_tmp(&dir, "bad-extension.fits", &bytes);
    assert!(matches!(
        FitsReader::open(&p),
        Err(PhotonError::Overflow { .. })
    ));
}

#[test]
fn f32_round_trip_preserves_nan_negative_and_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let g = ImageGeometry::new(7, 5, 3).unwrap();
    let data: Vec<f32> = (0..g.samples_usize().unwrap())
        .map(|i| {
            if i == 11 {
                f32::NAN
            } else {
                i as f32 * 0.25 - 10.0
            }
        })
        .collect();
    let p = dir.path().join("out.fits");
    let opts = FitsWriteOptions::default()
        .card("NCOMBINE", 42, "frames combined")
        .card_str("STACKALG", "sigma-clip", "algorithm");
    let opts = FitsWriteOptions {
        history: vec!["x".repeat(150)],
        ..opts
    };
    write_fits_f32(&p, g, &data, &opts).unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().len() % BLOCK as u64, 0);
    let mut r = FitsReader::open(&p).unwrap();
    assert_eq!(r.header.geometry, g);
    assert_eq!(r.header.get("NCOMBINE"), Some(&Value::Int(42)));
    assert_eq!(
        r.header.get("STACKALG"),
        Some(&Value::Str("sigma-clip".into()))
    );
    let mut back = vec![0.0; data.len()];
    let plane = (7 * 5) as usize;
    for c in 0..3 {
        r.read_plane(c, &mut back[c as usize * plane..(c as usize + 1) * plane])
            .unwrap();
    }
    for (a, b) in data.iter().zip(&back) {
        assert!(a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()));
    }
    // Refuses to overwrite unless asked.
    assert!(write_fits_f32(&p, g, &data, &FitsWriteOptions::default()).is_err());
}

#[test]
fn u32_maps_round_trip_above_2_pow_24() {
    let dir = tempfile::tempdir().unwrap();
    let g = ImageGeometry::new(2, 2, 1).unwrap();
    let data = [0u32, 1, 16_777_217, u32::MAX];
    let p = dir.path().join("map.fits");
    write_fits_u32(&p, g, &data, &FitsWriteOptions::default()).unwrap();
    let h = FitsHeader::read(&p).unwrap();
    assert_eq!(h.bzero, 2_147_483_648.0);
    // Read back in f64 precision through the raw path.
    let bytes = std::fs::read(&p).unwrap();
    let raw = &bytes[h.data_offset as usize..h.data_offset as usize + 16];
    let back: Vec<u64> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| (i32::from_be_bytes(*b) as i64 + 2_147_483_648) as u64)
        .collect();
    assert_eq!(back, vec![0, 1, 16_777_217, u64::from(u32::MAX)]);
}

#[test]
fn top_down_files_are_presented_bottom_up_with_their_cfa_phase() {
    // 3×4 BITPIX 8 image stored top-down: stored row s holds value 10·s + x.
    let data: Vec<u8> = (0..4u8)
        .flat_map(|s| (0..3u8).map(move |x| 10 * s + x))
        .collect();
    let cards = [
        "SIMPLE  =                    T",
        "BITPIX  =                    8",
        "NAXIS   =                    2",
        "NAXIS1  =                    3",
        "NAXIS2  =                    4",
        "ROWORDER= 'TOP-DOWN'",
        "BAYERPAT= 'RGGB'",
    ];
    let dir = tempfile::tempdir().unwrap();
    let p = write_tmp(&dir, "td.fits", &fits_bytes(&cards, &data));
    let mut r = FitsReader::open(&p).unwrap();
    assert!(r.header.top_down());
    let mut plane = vec![0f32; 12];
    r.read_plane(0, &mut plane).unwrap();
    // Logical row 0 (bottom) is the last stored row.
    let rows: Vec<Vec<f32>> = plane.chunks(3).map(<[f32]>::to_vec).collect();
    assert_eq!(rows[0], vec![30.0, 31.0, 32.0]);
    assert_eq!(rows[3], vec![0.0, 1.0, 2.0]);
    // A partial band: logical rows 1–2, columns 1–2.
    let band = Band {
        channel: 0,
        y0: 1,
        rows: 2,
        x0: 1,
        cols: 2,
    };
    let mut out = vec![0f32; 4];
    r.read_band(&band, &mut out).unwrap();
    assert_eq!(out, vec![21.0, 22.0, 11.0, 12.0]);
    // Even height: the pattern's rows swap (RGGB stored top-down is GBRG bottom-up).
    assert_eq!(
        r.header.frame_info(FrameId(0)).bayer_pattern.as_deref(),
        Some("GBRG")
    );
    assert_eq!(header::flip_pattern("RGGB", 5), "RGGB");
    assert_eq!(header::flip_pattern("odd", 4), "odd");
}

/// Seestar writes its model as CREATOR and no INSTRUME: that names the camera (ADR-013); other
/// capture programs in CREATOR do not, and INSTRUME wins when present.
#[test]
fn seestar_creator_names_the_camera() {
    let dir = tempfile::tempdir().unwrap();
    let data = vec![0u8; 4];
    let info = |name: &str, extra: &[&str]| {
        let mut cards = vec![
            "SIMPLE  =                    T",
            "BITPIX  =                   16",
            "NAXIS   =                    2",
            "NAXIS1  =                    2",
            "NAXIS2  =                    1",
        ];
        cards.extend_from_slice(extra);
        let p = write_tmp(&dir, name, &fits_bytes(&cards, &data));
        FitsHeader::read(&p).unwrap().frame_info(FrameId(0))
    };
    let s = info(
        "s.fits",
        &["CREATOR = 'ZWO Seestar S30 Pro'", "FILTER  = 'LP      '"],
    );
    assert_eq!(s.camera.as_deref(), Some("ZWO Seestar S30 Pro"));
    assert_eq!(s.filter.as_deref(), Some("LP"));
    let n = info("n.fits", &["CREATOR = 'N.I.N.A.'"]);
    assert_eq!(n.camera, None);
    let i = info(
        "i.fits",
        &["CREATOR = 'ZWO Seestar S50'", "INSTRUME= 'IMX462'"],
    );
    assert_eq!(i.camera.as_deref(), Some("IMX462"));
}
