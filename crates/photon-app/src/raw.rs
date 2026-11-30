use anyhow::{Context, Result, anyhow, bail};
use photon_core::{CancelToken, ImageGeometry};
use photon_io::fits::{FitsWriteOptions, write_fits_f32, write_fits_u16};
use photon_resources::{BudgetPolicy, Ledger};
use rawler::decoders::{FormatHint, RawDecodeParams, WellKnownIFD};
use rawler::rawimage::{RawImage, RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rawler::tags::TiffCommonTag;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Light,
    Bias,
    Dark,
    DarkFlat,
    Flat,
}

impl Role {
    pub fn fits_name(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Bias => "Bias",
            Self::Dark => "Dark",
            Self::DarkFlat => "DarkFlat",
            Self::Flat => "Flat",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RawOptions {
    pub kind: Role,
    pub filter: Option<String>,
    pub iso: Option<u32>,
    pub exposure_s: Option<f64>,
}

#[derive(serde::Serialize)]
pub struct Converted {
    pub source: PathBuf,
    pub fits: PathBuf,
    pub geometry: String,
}

fn supported(path: &Path) -> bool {
    photon_io::source::raw_extension(path).is_some()
}

pub fn import(
    input: &Path,
    output: &Path,
    a: &RawOptions,
    policy: BudgetPolicy,
    cancel: &CancelToken,
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<Converted>> {
    if a.iso == Some(0) || a.exposure_s.is_some_and(|t| !t.is_finite() || t < 0.0) {
        bail!("ISO must be positive and exposure must be finite and non-negative");
    }
    let mut inputs = Vec::new();
    if input.is_dir() {
        for entry in std::fs::read_dir(input)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && supported(&entry.path()) {
                inputs.push(entry.path());
            }
        }
    } else if supported(input) {
        inputs.push(input.to_owned());
    }
    inputs.sort();
    if inputs.is_empty() {
        bail!("no supported camera RAW candidates in {}", input.display());
    }
    let mut formats = inputs
        .iter()
        .filter_map(|path| photon_io::source::raw_extension(path))
        .collect::<Vec<_>>();
    formats.sort_unstable();
    formats.dedup();
    if formats.len() > 1 {
        bail!(
            "{} mixes several RAW formats ({}); import one format at a time from separate folders",
            input.display(),
            formats.join(", ").to_ascii_uppercase()
        );
    }
    std::fs::create_dir_all(output)?;
    let mut destinations = Vec::new();
    for input in inputs {
        let filename = input.file_name().context("RAW source has no filename")?;
        let mut destination = filename.to_os_string();
        destination.push(".fits");
        let output = output.join(destination);
        if output.exists() {
            bail!(
                "{} already exists; choose a new output folder or remove the existing generated FITS",
                output.display()
            );
        }
        destinations.push((input, output));
    }
    let mut converted = Vec::new();
    let total = destinations.len();
    progress(0, total);
    for (input, output) in destinations {
        cancel.check()?;
        let availability =
            crate::services::probe(output.parent().context("missing FITS output directory")?)
                .availability();
        let budgets = policy.budgets(&availability, 0, 0);
        let cap = budgets
            .ram
            .context("cannot determine available RAM for RAW decoding")?;
        let ram = Ledger::new("RAW import RAM", cap);
        let report =
            std::panic::catch_unwind(|| convert(&input, &output, a, cancel, ram, budgets.disk))
                .map_err(|_| anyhow!("RAW decoder could not read {}", input.display()))?
                .with_context(|| format!("importing {}", input.display()))?;
        converted.push(Converted {
            source: input,
            fits: output,
            geometry: report,
        });
        progress(converted.len(), total);
    }
    Ok(converted)
}

/// Publishes a complete group under the Studio project folder.
/// Sets aside the frames converted from `source` into `project` (a line of the guided import
/// being replaced): the group folder is renamed to `.epicphoton-raw-retired-…`, which the
/// scanner does not traverse. Nothing is deleted. `Ok(false)` when nothing was converted.
pub fn retire_group(source: &Path, project: &Path) -> Result<bool> {
    let groups = project.join("EpicPhoton").join("raw-imports");
    let source = source.canonicalize()?;
    let name = hex::encode(Sha256::digest(source.as_os_str().as_encoded_bytes()));
    let group = groups.join(&name);
    if !group.is_dir() {
        return Ok(false);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::fs::rename(
        &group,
        groups.join(format!(".epicphoton-raw-retired-{name}-{stamp}")),
    )?;
    Ok(true)
}

pub(crate) fn import_group(
    source: &Path,
    project: &Path,
    options: &RawOptions,
    policy: BudgetPolicy,
    cancel: &CancelToken,
    progress: impl FnMut(usize, usize),
) -> Result<usize> {
    let groups = project.join("EpicPhoton").join("raw-imports");
    std::fs::create_dir_all(&groups)?;
    let source = source.canonicalize()?;
    let digest = Sha256::digest(source.as_os_str().as_encoded_bytes());
    let destination = groups.join(hex::encode(digest));
    if destination.exists() {
        bail!(
            "This source folder has already been imported into the project. Put any new RAWs in a separate folder to avoid stacking the same frames twice."
        );
    }
    // Stage in a private directory on the destination volume. Give its FITS a hidden
    // parent that the Studio scanner does not traverse until the group is published.
    let staging = tempfile::Builder::new()
        .prefix(".epicphoton-raw-")
        .tempdir_in(&groups)?;
    let result = import(&source, staging.path(), options, policy, cancel, progress)?;
    cancel.check()?;
    std::fs::rename(staging.path(), &destination)?;
    Ok(result.len())
}

fn convert(
    input: &Path,
    output: &Path,
    a: &RawOptions,
    cancel: &CancelToken,
    ram: Arc<Ledger>,
    disk: Option<u64>,
) -> Result<String> {
    let file = File::open(input)?;
    let file_bytes = file.metadata()?.len();
    // Rawler can create a padded copy of the encoded payload for some camera models.
    let source_budget = file_bytes
        .checked_mul(2)
        .and_then(|n| n.checked_add(32))
        .context("RAW source size overflow")?;
    let _source = ram.reserve(source_budget)?;
    let mut encoded = Vec::new();
    encoded.try_reserve_exact(usize::try_from(file_bytes)?)?;
    file.take(file_bytes).read_to_end(&mut encoded)?;
    if encoded.len() as u64 != file_bytes {
        bail!("RAW file changed while reading it");
    }
    let source = RawSource::new_from_shared_vec(Arc::new(encoded)).with_path(input);
    let decoder = rawler::get_decoder(&source)?;
    let params = RawDecodeParams::default();
    if decoder.raw_image_count()? != 1 {
        bail!("multi-image RAW requires an explicit frame selector");
    }
    // Rawler's DNG path decodes pixels even in dummy mode. Query its IFD directly.
    let (width, height, components) = if decoder.format_hint() == FormatHint::DNG {
        let ifd = decoder
            .ifd(WellKnownIFD::Raw)?
            .context("DNG has no raw IFD")?;
        let tag = |name| {
            ifd.get_entry(name)
                .map(|entry| entry.force_u32(0) as usize)
                .context("DNG is missing raw width, height or samples per pixel")
        };
        (
            tag(TiffCommonTag::ImageWidth)?,
            tag(TiffCommonTag::ImageLength)?,
            tag(TiffCommonTag::SamplesPerPixel)?,
        )
    } else {
        let layout = decoder.raw_image(&source, &params, true)?;
        (layout.width, layout.height, layout.cpp)
    };
    let geometry = ImageGeometry::new(width.try_into()?, height.try_into()?, 1)?;
    if components != 1 {
        bail!("expected one sensor sample per pixel; reduced/color RAW modes are unsupported");
    }
    // A full-frame decoder is required. Allow for its work buffers as well as the output.
    let decoded_budget = geometry
        .bytes(16)?
        .checked_add(2 * 1024 * 1024)
        .context("RAW decoder estimate overflow")?;
    let _decode = ram.reserve(decoded_budget)?;
    let output_bytes = geometry
        .bytes(4)?
        .checked_add(3 * 2880)
        .context("FITS size overflow")?;
    if disk.is_some_and(|budget| budget < output_bytes) {
        bail!("destination has insufficient disk budget for the converted sensor frame");
    }
    let exif = decoder
        .raw_metadata(&source, &params)
        .ok()
        .map(|metadata| metadata.exif);
    cancel.check()?;
    let mut image = decoder.raw_image(&source, &params, false)?;
    if (image.width, image.height, image.cpp) != (width, height, components) {
        bail!("decoded RAW geometry disagrees with its metadata");
    }
    // Keep the active photosites only: masked (optical black) borders are not image data.
    let (x0, y0, cw, ch) = match image.active_area {
        Some(a)
            if a.d.w > 0
                && a.d.h > 0
                && a.p.x + a.d.w <= image.width
                && a.p.y + a.d.h <= image.height =>
        {
            (a.p.x, a.p.y, a.d.w, a.d.h)
        }
        _ => (0, 0, image.width, image.height),
    };
    let geometry = ImageGeometry::new(cw as u64, ch as u64, 1)?;
    let cfa = cfa_pattern(&image, x0, y0, ch)?;
    let mut opts = FitsWriteOptions::default()
        .card_str(
            "IMAGETYP",
            a.kind.fits_name(),
            "frame role supplied at import",
        )
        .card_str(
            "INSTRUME",
            &format!("{} {}", image.clean_make.trim(), image.clean_model.trim()),
            "camera",
        )
        .card_str("BUNIT", "ADU", "decoded sensor samples");
    if let Some(pattern) = cfa.as_deref() {
        opts = opts.card_str("BAYERPAT", pattern, "CFA in FITS storage order");
    }
    // Sensor offset and clipping level as the camera records them (not subtracted here).
    let black: Vec<f64> = image
        .blacklevel
        .levels
        .iter()
        .filter(|r| r.d != 0)
        .map(|r| f64::from(r.n) / f64::from(r.d))
        .collect();
    if !black.is_empty() {
        let mean = black.iter().sum::<f64>() / black.len() as f64;
        opts = opts.card("BLKLEVEL", mean, "[ADU] camera black level (mean of sites)");
    }
    if let Some(white) = image.whitelevel.0.iter().copied().max() {
        opts = opts.card("WHITELVL", white, "[ADU] camera white (saturation) level");
    }
    // Camera RGB → linear sRGB with daylight white, from the camera's D65 colour matrix.
    if let Some(m) = daylight_matrix(&image) {
        for (k, v) in photon_core::COLOR_MATRIX_KEYS.iter().zip(m) {
            opts = opts.card(k, format!("{v:.8E}"), "camera RGB to sRGB, daylight white");
        }
    }
    if let Some(filter) = &a.filter {
        opts = opts.card_str("FILTER", filter, "filter supplied at import");
    }
    let exposure = a.exposure_s.or_else(|| {
        let time = exif.as_ref()?.exposure_time.filter(|time| time.d != 0)?;
        Some(f64::from(time.n) / f64::from(time.d))
    });
    if let Some(exposure) = exposure {
        opts = opts.card("EXPTIME", exposure, "exposure in seconds");
    }
    let iso = a.iso.or_else(|| {
        let exif = exif.as_ref()?;
        exif.iso_speed
            .or(exif.iso_speed_ratings.map(u32::from))
            .filter(|&iso| iso > 0)
    });
    if let Some(iso) = iso {
        opts = opts.card("ISOSPEED", iso, "camera ISO");
    }
    opts.history
        .push(format!("Camera RAW source: {}", input.display()));
    opts.history
        .push("Decoded without crop, white balance, black subtraction or demosaicing.".into());
    cancel.check()?;
    if (cw, ch) != (image.width, image.height) {
        opts.history.push(format!(
            "Active area {cw}x{ch} at ({x0}, {y0}) of the {}x{} sensor readout; masked borders dropped.",
            image.width, image.height
        ));
    }
    let full_w = image.width;
    match &mut image.data {
        RawImageData::Integer(data) => {
            let mut data = crop_rect(data, full_w, x0, y0, cw, ch);
            flip_rows(&mut data, cw, ch)?;
            write_fits_u16(output, geometry, &data, &opts)?;
        }
        RawImageData::Float(data) => {
            let mut data = crop_rect(data, full_w, x0, y0, cw, ch);
            flip_rows(&mut data, cw, ch)?;
            write_fits_f32(output, geometry, &data, &opts)?;
        }
    }
    Ok(geometry.to_string())
}

fn crop_rect<T: Copy>(
    data: &[T],
    width: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
) -> Vec<T> {
    let mut out = Vec::with_capacity(w * h);
    for y in y0..y0 + h {
        out.extend_from_slice(&data[y * width + x0..y * width + x0 + w]);
    }
    out
}

/// The CFA of the area at (`x0`, `y0`) of height `h`, in FITS storage order (rows reversed).
fn shifted_pattern(name: &[u8], cw: usize, chh: usize, x0: usize, y0: usize, h: usize) -> Vec<u8> {
    let first_row = (y0 + h - 1) % chh;
    (0..chh)
        .flat_map(|i| {
            let y = (first_row + chh - i) % chh;
            (0..cw).map(move |j| name[y * cw + (x0 + j) % cw])
        })
        .collect()
}

fn cfa_pattern(image: &RawImage, x0: usize, y0: usize, h: usize) -> Result<Option<String>> {
    if image.fuji_rotation_width.is_some() {
        bail!("rotated Fujifilm sensor layouts cannot be exported as a rectangular CFA");
    }
    let pattern = match &image.photometric {
        RawPhotometricInterpretation::Cfa(config)
            if matches!((config.cfa.width, config.cfa.height), (2, 2) | (6, 6)) =>
        {
            let cfa = &config.cfa;
            let pattern = cfa.name.as_bytes();
            if pattern.len() != cfa.width * cfa.height
                || !pattern
                    .iter()
                    .all(|&color| matches!(color, b'R' | b'G' | b'B'))
            {
                bail!("RAW mosaic is not an RGB Bayer or X-Trans pattern");
            }
            let rows = shifted_pattern(pattern, cfa.width, cfa.height, x0, y0, h);
            Some(String::from_utf8(rows)?)
        }
        RawPhotometricInterpretation::BlackIsZero => None,
        _ => bail!("expected a mono sensor or a 2×2 Bayer / 6×6 X-Trans mosaic"),
    };
    Ok(pattern)
}

fn flip_rows<T>(samples: &mut [T], width: usize, height: usize) -> Result<()> {
    if width.checked_mul(height) != Some(samples.len()) {
        bail!("RAW decoder returned an unexpected sample count");
    }
    for y in 0..height / 2 {
        let opposite = height - 1 - y;
        let (top, bottom) = samples.split_at_mut(opposite * width);
        top[y * width..(y + 1) * width].swap_with_slice(&mut bottom[..width]);
    }
    Ok(())
}

/// The camera's `XYZ → camera` matrix for D65 (else any illuminant Rawler knows), turned into
/// a daylight-balanced camera → sRGB matrix. `None` without a three-colour matrix.
fn daylight_matrix(image: &RawImage) -> Option<[f64; 9]> {
    use rawler::imgop::xyz::Illuminant;
    let flat = image
        .color_matrix
        .get(&Illuminant::D65)
        .or_else(|| image.color_matrix.values().next())?;
    if flat.len() < 9 || flat.len() % 3 != 0 {
        return None;
    }
    let mut xyz_to_cam = [[0.0; 3]; 3];
    for (i, row) in xyz_to_cam.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = f64::from(flat[i * 3 + j]);
        }
    }
    photon_processing::colour::camera_to_srgb(xyz_to_cam)
}

#[cfg(test)]
#[path = "raw/tests.rs"]
mod tests;
