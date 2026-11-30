//! Installing a prepared Gaia pack (ADR-011): a `.epgaia` file built once by
//! `epicphoton gaia-pack` and published, so a user gets the offline catalogue in the time of a
//! ~50 MB download instead of the ~45 minutes the public TAP services need to answer the
//! whole-sky queries (measured 2026-11-30: 86 s per 117 000-star slice, 85.5 s of it before
//! the first byte).
//!
//! The source is a local file or an `http(s)` URL. The bytes are streamed into a temporary
//! file next to the installed packs while their SHA-256 is computed; the install is refused
//! (and the temporary file removed) when an expected checksum is given and differs, or when
//! the file is not a valid pack ([`Pack::open`]: magic, version, zone layout, lengths). Only
//! then is it renamed to its place, `gaia-dr3-g<limit>.epgaia`.

use crate::gaia_pack::{Pack, pack_dir};
use photon_core::{PhotonError, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// An installed pack.
#[derive(Debug, Clone)]
pub struct InstalledPack {
    pub path: PathBuf,
    pub g_max: f32,
    pub stars: u64,
    pub bytes: u64,
    /// Lower-case hex.
    pub sha256: String,
}

/// Progress of an install: bytes so far, total when known; returning `false` cancels it
/// (nothing is left behind).
pub type InstallProgress<'a> = &'a mut dyn FnMut(u64, Option<u64>) -> bool;

fn err(msg: impl Into<String>) -> PhotonError {
    PhotonError::InvalidParameter(msg.into())
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of a file, lower-case hex (to publish next to a pack).
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).map_err(|e| PhotonError::io(path, e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| PhotonError::io(path, e))?;
        if n == 0 {
            return Ok(hex(&h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

/// Installs the pack at `source` (a file path or an `http(s)` URL) into the packs folder.
pub fn install(
    source: &str,
    expected_sha256: Option<&str>,
    progress: InstallProgress,
) -> Result<InstalledPack> {
    install_into(&pack_dir(), source, expected_sha256, progress)
}

pub(crate) fn install_into(
    dir: &Path,
    source: &str,
    expected_sha256: Option<&str>,
    progress: InstallProgress,
) -> Result<InstalledPack> {
    let expected = expected_sha256
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(e) = &expected
        && (e.len() != 64 || !e.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(err(format!(
            "expected SHA-256 `{e}` is not 64 hexadecimal digits"
        )));
    }
    std::fs::create_dir_all(dir).map_err(|e| PhotonError::io(dir, e))?;
    // Not `.epgaia`: `installed()` never sees a half-written file.
    let tmp = dir.join("incoming.epgaia.part");
    let result = fetch(source, &tmp, progress).and_then(|(bytes, sha)| {
        if let Some(e) = &expected
            && *e != sha
        {
            return Err(err(format!(
                "{source}: SHA-256 {sha} differs from the expected {e}; the file is damaged or \
                 not the published pack (nothing installed)"
            )));
        }
        let pack = Pack::open(&tmp)?;
        let path = dir.join(format!("gaia-dr3-g{:.0}.epgaia", pack.g_max));
        std::fs::rename(&tmp, &path).map_err(|e| PhotonError::io(&path, e))?;
        Ok(InstalledPack {
            path,
            g_max: pack.g_max,
            stars: pack.stars,
            bytes,
            sha256: sha,
        })
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Copies `source` into `tmp`, hashing on the way; returns the byte count and the SHA-256.
fn fetch(source: &str, tmp: &Path, progress: InstallProgress) -> Result<(u64, String)> {
    let is_url = source.starts_with("https://") || source.starts_with("http://");
    let (mut reader, total): (Box<dyn Read>, Option<u64>) = if is_url {
        let resp = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(60))
            .build()
            .get(source)
            .set("User-Agent", "EpicPhoton")
            .call()
            .map_err(|e| err(format!("{source}: download failed ({e})")))?;
        let total = resp
            .header("Content-Length")
            .and_then(|v| v.parse::<u64>().ok());
        (Box::new(resp.into_reader()), total)
    } else {
        let p = Path::new(source);
        let f = std::fs::File::open(p).map_err(|e| PhotonError::io(p, e))?;
        let total = f.metadata().ok().map(|m| m.len());
        (Box::new(f), total)
    };
    let mut out = std::fs::File::create(tmp).map_err(|e| PhotonError::io(tmp, e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| err(format!("{source}: read failed after {done} bytes ({e})")))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| PhotonError::io(tmp, e))?;
        done += n as u64;
        if !progress(done, total) {
            return Err(err(format!("{source}: install cancelled")));
        }
    }
    out.sync_all().map_err(|e| PhotonError::io(tmp, e))?;
    if let Some(t) = total
        && t != done
    {
        return Err(err(format!(
            "{source}: {done} bytes received, {t} announced (connection cut)"
        )));
    }
    Ok((done, hex(&h.finalize())))
}

#[cfg(test)]
#[path = "gaia_install_tests.rs"]
mod tests;
