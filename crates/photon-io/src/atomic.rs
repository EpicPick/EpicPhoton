//! Atomic file replacement: write `name.tmp-<pid>` beside the target, flush, sync, rename.

use photon_core::{PhotonError, Result};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Writes through `f` into a temporary sibling of `dest`, then renames it over `dest`.
/// If `overwrite` is false and `dest` exists, fails before writing anything.
pub fn write_atomic(
    dest: &Path,
    overwrite: bool,
    f: impl FnOnce(&mut BufWriter<File>) -> std::io::Result<()>,
) -> Result<()> {
    if !overwrite && dest.exists() {
        return Err(PhotonError::InvalidParameter(format!(
            "{} already exists (overwrite not allowed)",
            dest.display()
        )));
    }
    let tmp = temp_sibling(dest);
    let result = (|| {
        let file = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        f(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
        drop(w);
        std::fs::rename(&tmp, dest)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(PhotonError::io(dest, e));
    }
    Ok(())
}

fn temp_sibling(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output".into());
    dest.with_file_name(format!(".{name}.tmp-{}", std::process::id()))
}
