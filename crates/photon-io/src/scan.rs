//! Folder import: discovers supported images and reads their headers in parallel.
//! No count limit; memory per entry is the metadata only. Symlinks are not followed (no loops,
//! no escaping the chosen folder).

use crate::fits::FitsHeader;
use crate::source::{ImageReader, SourceFormat};
use photon_core::{FrameId, FrameInfo, PhotonError, Result};
use rayon::prelude::*;
use std::path::{Path, PathBuf};

pub use crate::source::FITS_EXTENSIONS;

#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // Successful rows dominate; keep their metadata inline.
pub enum ScanOutcome {
    Indexed(FrameInfo),
    Failed { path: PathBuf, reason: String },
}

#[derive(Clone, Debug)]
pub struct ScanEntry {
    pub path: PathBuf,
    pub outcome: ScanOutcome,
}

fn collect(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) -> Result<()> {
    let rd = std::fs::read_dir(dir).map_err(|e| PhotonError::io(dir, e))?;
    for entry in rd {
        let entry = entry.map_err(|e| PhotonError::io(dir, e))?;
        let ft = entry
            .file_type()
            .map_err(|e| PhotonError::io(entry.path(), e))?;
        let p = entry.path();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if recursive
                && !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".epicphoton-raw-")
            {
                collect(&p, true, out)?;
            }
        } else if ft.is_file() && SourceFormat::of_path(&p).is_some() {
            out.push(p);
        }
    }
    Ok(())
}

/// Which image formats a folder holds, counted by file name only (nothing is decoded).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatCensus {
    /// Linear formats (`FITS`, `XISF`, `TIFF`) and camera RAW extensions (`CR2`, `NEF`…).
    pub counts: std::collections::BTreeMap<String, usize>,
    /// RAW files below the chosen folder rather than directly in it.
    pub nested_raw: usize,
}

/// Name of the folder where EpicPhoton writes its own outputs inside a session.
pub const OUTPUT_DIR: &str = "EpicPhoton";

/// Counts the images under `dir` by format, recursively, skipping symlinks and EpicPhoton's
/// own output folder (masters, stacks and converted RAW are not user input).
pub fn format_census(dir: &Path) -> Result<FormatCensus> {
    fn walk(dir: &Path, root: bool, census: &mut FormatCensus) -> Result<()> {
        let rd = std::fs::read_dir(dir).map_err(|e| PhotonError::io(dir, e))?;
        for entry in rd {
            let entry = entry.map_err(|e| PhotonError::io(dir, e))?;
            let ft = entry
                .file_type()
                .map_err(|e| PhotonError::io(entry.path(), e))?;
            let p = entry.path();
            if ft.is_dir() && !ft.is_symlink() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !(root && name == OUTPUT_DIR) && !name.starts_with(".epicphoton-raw-") {
                    walk(&p, false, census)?;
                }
            } else if ft.is_file() {
                let label = if let Some(format) = SourceFormat::of_path(&p) {
                    format.label().to_owned()
                } else if let Some(ext) = crate::source::raw_extension(&p) {
                    if !root {
                        census.nested_raw += 1;
                    }
                    ext.to_ascii_uppercase()
                } else {
                    continue;
                };
                *census.counts.entry(label).or_default() += 1;
            }
        }
        Ok(())
    }
    let mut census = FormatCensus::default();
    walk(dir, true, &mut census)?;
    Ok(census)
}

/// Scans `dir` and indexes supported linear images, reporting progress as `(done, total)` from worker
/// threads. Files that fail validation stay listed with their reason (consultable, excluded).
pub fn scan_folder(
    dir: &Path,
    recursive: bool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<Vec<ScanEntry>> {
    scan_folder_filtered(dir, recursive, progress, |_| true)
}

/// As [`scan_folder`], but only includes FITS images whose headers pass `include`.
pub fn scan_folder_filtered(
    dir: &Path,
    recursive: bool,
    progress: impl Fn(usize, usize) + Sync,
    include: impl Fn(&FitsHeader) -> bool + Sync,
) -> Result<Vec<ScanEntry>> {
    let mut paths = Vec::new();
    collect(dir, recursive, &mut paths)?;
    paths.sort();
    let total = paths.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    progress(0, total);
    let entries = paths
        .into_par_iter()
        .enumerate()
        .filter_map(|(i, path)| {
            let id = FrameId(i as u64);
            let indexed = if SourceFormat::of_path(&path) == Some(SourceFormat::Fits) {
                FitsHeader::read(&path)
                    .map(|header| include(&header).then(|| header.frame_info(id)))
            } else {
                ImageReader::open(&path).map(|image| Some(image.frame_info(id)))
            };
            let outcome = match indexed {
                Ok(info) => info.map(ScanOutcome::Indexed),
                Err(e) => Some(ScanOutcome::Failed {
                    path: path.clone(),
                    reason: e.to_string(),
                }),
            };
            let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_multiple_of(64) || n == total {
                progress(n, total);
            }
            outcome.map(|outcome| ScanEntry { path, outcome })
        })
        .collect();
    Ok(entries)
}
