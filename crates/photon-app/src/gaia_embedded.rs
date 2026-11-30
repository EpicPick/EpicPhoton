//! The Gaia pack built into the executables (feature `embedded-gaia`; ADR-011, amendment
//! 2026-11-30, product owner's decision): the G ≤ 12 pack of `assets/gaia/` (43.3 MB, CC BY-SA
//! 3.0 IGO, `assets/gaia/NOTICE.md`) is written once, on first need, to the folder installed
//! packs live in, after its SHA-256 is checked; from then on it is an installed pack like any
//! other. A valid pack already there is left alone.

/// SHA-256 of the built-in pack (`assets/gaia/NOTICE.md`).
pub const SHA256: &str = "0fee689fc13e934ce4b0af52c48aad8191355efaf37a26d3cf3e7a2dd3c794a8";

#[cfg(feature = "embedded-gaia")]
static BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/gaia/gaia-dr3-g12.epgaia"
));

/// Whether this build carries the pack.
pub const fn available() -> bool {
    cfg!(feature = "embedded-gaia")
}

/// Writes the built-in pack where installed packs live unless a valid one is there (once per
/// process; a failure is retried at the next call).
pub(crate) fn ensure() {
    #[cfg(feature = "embedded-gaia")]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static DONE: AtomicBool = AtomicBool::new(false);
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        let path = crate::gaia_pack::pack_path(12.0);
        if crate::gaia_pack::Pack::open(&path).is_ok() || write(&path).is_ok() {
            DONE.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(feature = "embedded-gaia")]
fn write(path: &std::path::Path) -> std::io::Result<()> {
    use sha2::{Digest, Sha256};
    let digest: String = Sha256::digest(BYTES)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != SHA256 {
        return Err(std::io::Error::other(
            "built-in Gaia pack: checksum mismatch",
        ));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("epgaia.part");
    std::fs::write(&tmp, BYTES)?;
    std::fs::rename(&tmp, path)
}
