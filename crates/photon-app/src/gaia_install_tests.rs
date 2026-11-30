use super::*;
use crate::gaia_pack::write_pack;
use photon_astrometry::CatalogStar;

fn source_pack(dir: &Path) -> PathBuf {
    let stars: Vec<CatalogStar> = (0..500)
        .map(|i| CatalogStar {
            ra: f64::from(i) * 0.7,
            dec: f64::from(i % 170) - 85.0,
            g: 6.0 + (i % 6) as f32,
            bp: 7.0,
            rp: 6.0,
        })
        .collect();
    let p = dir.join("published.epgaia");
    write_pack(&p, 12.0, &stars).unwrap();
    p
}

fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn a_published_pack_is_installed_with_its_checksum_checked() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let p = source_pack(src.path());
    let sha = sha256_file(&p).unwrap();
    let mut last = 0;
    let got = install_into(
        dst.path(),
        p.to_str().unwrap(),
        Some(&sha.to_ascii_uppercase()),
        &mut |done, total| {
            assert!(total.is_some_and(|t| done <= t));
            last = done;
            true
        },
    )
    .unwrap();
    assert_eq!(got.stars, 500);
    assert_eq!(got.g_max, 12.0);
    assert_eq!(got.sha256, sha);
    assert_eq!(last, std::fs::metadata(&p).unwrap().len());
    assert_eq!(entries(dst.path()), ["gaia-dr3-g12.epgaia"]);
    // The installed copy is byte for byte the published one.
    assert_eq!(
        std::fs::read(&got.path).unwrap(),
        std::fs::read(&p).unwrap()
    );
}

#[test]
fn a_wrong_checksum_or_a_damaged_file_installs_nothing() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let p = source_pack(src.path());
    let e = install_into(
        dst.path(),
        p.to_str().unwrap(),
        Some(&"0".repeat(64)),
        &mut |_, _| true,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("differs from the expected"), "{e}");
    assert!(entries(dst.path()).is_empty(), "{:?}", entries(dst.path()));

    let e = install_into(dst.path(), p.to_str().unwrap(), Some("abc"), &mut |_, _| {
        true
    })
    .unwrap_err()
    .to_string();
    assert!(e.contains("64 hexadecimal"), "{e}");

    // Truncated by one record: the pack's own validation refuses it.
    let bytes = std::fs::read(&p).unwrap();
    let cut = src.path().join("cut.epgaia");
    std::fs::write(&cut, &bytes[..bytes.len() - 14]).unwrap();
    let e = install_into(dst.path(), cut.to_str().unwrap(), None, &mut |_, _| true)
        .unwrap_err()
        .to_string();
    assert!(e.contains("not a valid Gaia pack"), "{e}");
    assert!(entries(dst.path()).is_empty(), "{:?}", entries(dst.path()));
}

#[test]
fn a_cancelled_install_leaves_nothing() {
    let src = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let p = source_pack(src.path());
    let e = install_into(dst.path(), p.to_str().unwrap(), None, &mut |_, _| false)
        .unwrap_err()
        .to_string();
    assert!(e.contains("cancelled"), "{e}");
    assert!(entries(dst.path()).is_empty(), "{:?}", entries(dst.path()));
}
