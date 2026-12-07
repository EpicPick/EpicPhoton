//! Develop service (ADR-008): linear stack → developed 16-bit PNG/TIFF and a display preview.
//! The linear FITS is only read; parameters and measurements go to a JSON sidecar.

use crate::events::{PreviewImage, PreviewLayer};
use photon_core::{ImageF32, PhotonError, Result};
use photon_io::export::{Pixels16, write_png16, write_tiff16};
use photon_processing::develop::{
    ChannelShift, DevelopParams, DevelopReport, Rendered, StretchMode, develop_linear_post,
    develop_linear_pre,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize)]
pub struct DevelopOutput {
    pub image: PathBuf,
    pub sidecar: PathBuf,
    pub report: DevelopReport,
}

/// White-balance multipliers that make the average star white (G = 1), from aperture
/// photometry of unsaturated stars detected on the luminance. `None` with fewer than 20 stars.
pub fn star_white_balance(img: &ImageF32) -> Option<([f64; 3], usize)> {
    use photon_registration::{DetectOptions, analyze};
    let g = img.geometry;
    if g.channels != 3 {
        return None;
    }
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = photon_processing::asinh::luminance(img);
    let (stars, _) = analyze(
        &lum,
        w,
        h,
        &DetectOptions {
            k_sigma: 10.0,
            ..Default::default()
        },
    );
    let bg: Vec<f64> = (0..3)
        .map(|c| photon_processing::robust_stats(img.plane(c)).median)
        .collect();
    let max: Vec<f32> = (0..3)
        .map(|c| {
            img.plane(c)
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(f32::MIN, f32::max)
        })
        .collect();
    let (mut rg, mut bgr) = (Vec::new(), Vec::new());
    for s in stars.iter().take(1500) {
        let r = (2.0 * s.fwhm).clamp(3.0, 12.0);
        let ri = r.ceil() as i64;
        let (cx, cy) = (s.x.round() as i64, s.y.round() as i64);
        if cx < ri || cy < ri || cx + ri >= w as i64 || cy + ri >= h as i64 {
            continue;
        }
        let mut sum = [0f64; 3];
        let mut clipped = false;
        for y in cy - ri..=cy + ri {
            for x in cx - ri..=cx + ri {
                if ((x as f64 - s.x).powi(2) + (y as f64 - s.y).powi(2)).sqrt() > r {
                    continue;
                }
                for c in 0..3 {
                    let v = img.plane(c as u32)[y as usize * w + x as usize];
                    // Saturated cores have lost their colour: skip those stars.
                    clipped |= !v.is_finite() || v >= 0.95 * max[c];
                    sum[c] += f64::from(v) - bg[c];
                }
            }
        }
        if !clipped && sum.iter().all(|&v| v > 0.0) {
            rg.push((sum[0] / sum[1]) as f32);
            bgr.push((sum[2] / sum[1]) as f32);
        }
    }
    if rg.len() < 20 {
        return None;
    }
    let n = rg.len();
    let r = photon_processing::stats::median_in_place(&mut rg);
    let b = photon_processing::stats::median_in_place(&mut bgr);
    (r > 0.0 && b > 0.0).then_some(([1.0 / r, 1.0, 1.0 / b], n))
}

/// Runs the develop chain on `img` and renders it.
pub fn render(img: &ImageF32, p: &DevelopParams) -> Result<(Rendered, DevelopReport)> {
    if !(img.geometry.channels == 1 || img.geometry.channels == 3) {
        return Err(PhotonError::InvalidParameter(format!(
            "develop needs a mono or RGB image, got {} channels",
            img.geometry.channels
        )));
    }
    let (lin, mut report, stars) = linear(img, p)?;
    let (mode, basis) = resolve_stretch_measured(&lin, p.stretch)?;
    if let (StretchMode::Asinh { adaptive: true, .. }, StretchMode::Asinh { target, .. }) =
        (p.stretch, mode)
    {
        report.stretch_target = Some(target);
    }
    let (mut r, s) = photon_processing::develop::render_measured(
        &lin,
        mode,
        p.saturation,
        p.detail,
        stars.as_ref().map(|s| s.0.as_slice()),
        basis.as_ref(),
    )?;
    photon_processing::curves::apply(&mut r.samples, r.channels as usize, r.alpha, &p.curves)?;
    report.stretch = s;
    Ok((r, report))
}

/// An adaptive arcsinh stretch with its background level measured on `lin` (the developed
/// linear image); other modes unchanged.
pub fn resolve_stretch(lin: &ImageF32, mode: StretchMode) -> Result<StretchMode> {
    Ok(match mode {
        StretchMode::Asinh {
            target,
            shadows_sigma,
            adaptive: true,
        } => StretchMode::Asinh {
            target: photon_processing::asinh::adaptive_target(lin, target, shadows_sigma)?,
            shadows_sigma,
            adaptive: false,
        },
        m => m,
    })
}

/// [`resolve_stretch`] and, for an arcsinh stretch, the basis it measured on `lin`, for the
/// render to reuse ([`photon_processing::develop::render_measured`]).
pub fn resolve_stretch_measured(
    lin: &ImageF32,
    mode: StretchMode,
) -> Result<(StretchMode, Option<photon_processing::asinh::AsinhBasis>)> {
    use photon_processing::asinh::{adaptive_target_with, asinh_basis};
    Ok(match mode {
        StretchMode::Asinh {
            target,
            shadows_sigma,
            adaptive,
        } => {
            let basis = asinh_basis(lin, shadows_sigma)?;
            let target = if adaptive {
                adaptive_target_with(lin, target, &basis)
            } else {
                target
            };
            (
                StretchMode::Asinh {
                    target,
                    shadows_sigma,
                    adaptive: false,
                },
                Some(basis),
            )
        }
        m => (m, None),
    })
}

/// Registers the red and blue planes on the green one by their stars (similarity, scale
/// within 1 %): corrects lateral chromatic aberration and atmospheric dispersion.
pub fn align_channels(img: &ImageF32) -> Result<(ImageF32, Vec<ChannelShift>)> {
    use photon_registration::{
        DetectOptions, Interpolation, MatchOptions, TransformKind, analyze, register, warp,
    };
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let o = DetectOptions {
        k_sigma: 8.0,
        ..Default::default()
    };
    let (green, _) = analyze(img.plane(1), w, h, &o);
    let mut out = img.clone();
    let mut shifts = Vec::new();
    for (c, name) in [(0u32, "red"), (2, "blue")] {
        let (stars, _) = analyze(img.plane(c), w, h, &o);
        let reg = register(
            &green,
            &stars,
            &MatchOptions {
                kind: TransformKind::Similarity,
                max_scale_change: 0.01,
                ..Default::default()
            },
        )
        .map_err(|e| {
            PhotonError::InvalidParameter(format!("cannot align the {name} plane on green: {e}"))
        })?;
        let single = ImageF32 {
            geometry: photon_core::ImageGeometry::new(g.width, g.height, 1)?,
            data: img.plane(c).to_vec(),
        };
        let moved = warp(
            &single,
            &reg.transform,
            g.width,
            g.height,
            Interpolation::Lanczos3,
        )?;
        out.plane_mut(c).copy_from_slice(&moved.data);
        let (scale, rotation_deg) = reg.transform.scale_rotation();
        shifts.push(ChannelShift {
            channel: c,
            dx: reg.transform.tx,
            dy: reg.transform.ty,
            scale,
            rotation_deg,
            matches: reg.matches,
            rms: reg.rms,
        });
    }
    Ok((out, shifts))
}

/// A star mask in [0, 1] (one value per pixel) and the number of stars drawn in it.
pub type StarMask = (Vec<f32>, usize);

/// The linear develop steps ([`linear_base`]), then, for star reduction or detail, the star
/// mask: stars detected on the developed luminance (saturated ones included), each a disc out
/// to its measured radius ([`photon_processing::starmask`]). Star reduction erodes inside it;
/// the mask is returned for the detail step, which leaves the stars' surroundings alone.
pub fn linear(
    img: &ImageF32,
    p: &DevelopParams,
) -> Result<(ImageF32, DevelopReport, Option<StarMask>)> {
    let (out, report, stars) = linear_shared(img, p)?;
    Ok((
        Arc::unwrap_or_clone(out),
        report,
        stars.map(Arc::unwrap_or_clone),
    ))
}

/// [`linear`] with shared results: the steps before star reduction come from the post cache
/// ([`crate::develop_cache`]) when only later settings changed.
fn linear_shared(
    img: &ImageF32,
    p: &DevelopParams,
) -> Result<(Arc<ImageF32>, DevelopReport, Option<Arc<StarMask>>)> {
    let need_mask = p.star_reduction > 0.0 || p.detail > 0.0;
    let post = crate::develop_cache::post(img, p, need_mask, || {
        linear_base(img, p).map(|(out, report)| (out, report, None))
    })?;
    crate::preview_worker::checkpoint()?;
    let (mut out, mut report) = (post.out, post.report);
    let stars = if need_mask { post.mask } else { None };
    if let Some(s) = &stars
        && p.star_reduction > 0.0
    {
        let mut reduced = (*out).clone();
        photon_processing::starmask::reduce_stars(&mut reduced, &s.0, p.star_reduction, 2)?;
        out = Arc::new(reduced);
        report.stars_reduced = s.1;
    }
    Ok((out, report, stars))
}

/// The star mask of a developed linear image and its number of stars: stars detected on the
/// luminance (saturated ones included), each a disc out to its measured radius.
pub fn star_mask_of(img: &ImageF32) -> (Vec<f32>, usize) {
    use photon_processing::starmask::{StarDisc, star_mask_measured};
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = photon_processing::asinh::luminance(img);
    let sky = photon_processing::robust_stats(&lum);
    let (stars, _) =
        photon_registration::analyze(&lum, w, h, &photon_registration::DetectOptions::default());
    let discs: Vec<StarDisc> = stars
        .iter()
        .map(|s| StarDisc {
            x: s.x,
            y: s.y,
            peak: (f64::from(s.peak) - sky.median).max(0.0),
            flux: s.flux,
            fwhm: s.fwhm,
        })
        .collect();
    (
        star_mask_measured(&lum, w, h, &discs, sky.sigma),
        discs.len(),
    )
}

/// The linear develop steps without star reduction: optional colour-plane alignment, then the processing chain,
/// with the star colour calibration (measured after the background steps, combined with the
/// user's white balance) when requested.
fn linear_base(img: &ImageF32, p: &DevelopParams) -> Result<(ImageF32, DevelopReport)> {
    // The costly steps (alignment, PSF, colour calibration, deconvolution) do not depend on
    // the settings changed most often in the Studio (noise reduction, detail, star reduction,
    // stretch, saturation): their result is kept for the next preview of the same image.
    let key = pre_key(img, p);
    let cached = PRE_CACHE.lock().ok().and_then(|c| {
        c.as_ref()
            .filter(|c| c.key == key)
            .map(|c| (c.out.clone(), c.report.clone()))
    });
    let (out, report) = match cached {
        Some(hit) => hit,
        None => {
            crate::preview_worker::checkpoint()?;
            let fresh = linear_pre(img, p)?;
            if let Ok(mut c) = PRE_CACHE.lock() {
                *c = Some(PreCache {
                    key,
                    out: fresh.0.clone(),
                    report: fresh.1.clone(),
                });
            }
            fresh
        }
    };
    crate::preview_worker::checkpoint()?;
    develop_linear_post(out, report, p)
}

/// One entry: the linear image after the deconvolution and its report, for the source image
/// and earlier settings hashed in `key`. Bounded to one image of the source's size.
struct PreCache {
    key: u64,
    out: ImageF32,
    report: DevelopReport,
}

static PRE_CACHE: std::sync::Mutex<Option<PreCache>> = std::sync::Mutex::new(None);

/// Empties the first level and the "Before" layer (tests).
#[cfg(test)]
pub(crate) fn clear_pre_cache() {
    if let Ok(mut c) = PRE_CACHE.lock() {
        *c = None;
    }
    if let Ok(mut c) = BEFORE_CACHE.lock() {
        *c = None;
    }
}

/// The "Before" preview layer (display size, a few MB) for one source and settings key.
static BEFORE_CACHE: std::sync::Mutex<Option<(u64, Arc<Vec<u8>>)>> = std::sync::Mutex::new(None);

/// Hash of the source image (geometry and every 997th sample) and of the settings that the
/// steps up to the deconvolution read (the later ones are neutralised).
pub(crate) fn pre_key(img: &ImageF32, p: &DevelopParams) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let g = img.geometry;
    (g.width, g.height, g.channels).hash(&mut h);
    for v in img.data.iter().step_by(997) {
        v.to_bits().hash(&mut h);
    }
    let earlier = DevelopParams {
        noise_reduction: 0.0,
        adaptive_noise: false,
        star_reduction: 0.0,
        detail: 0.0,
        saturation: 1.0,
        stretch: DevelopParams::default().stretch,
        // Display only (applied to the rendering): left out, or every curve point recomputed
        // the deconvolution (27.7 s a curve edit on Orion before 2026-11-30).
        curves: Default::default(),
        ..p.clone()
    };
    serde_json::to_string(&earlier)
        .unwrap_or_default()
        .hash(&mut h);
    h.finish()
}

/// The steps up to the deconvolution, with the PSF measured when the deconvolution needs it.
fn linear_pre(img: &ImageF32, p: &DevelopParams) -> Result<(ImageF32, DevelopReport)> {
    if p.deconvolution > 0 && p.psf.is_empty() {
        // The PSFs are measured on the stack itself (Moffat fit per channel on its isolated
        // stars), after the dual-band composition when there is one (ADR-013).
        let composed = photon_processing::narrowband::compose(img, p.dual_band, p.dual_band_leak)?;
        let fits = crate::psf::measure_psfs(&composed)?;
        let q = DevelopParams {
            psf: fits.iter().map(|f| f.psf).collect(),
            ..p.clone()
        };
        let (out, mut report) = linear_colour(img, &q)?;
        if let Some(d) = report.deconvolution.as_mut() {
            for (ch, fit) in d.channels.iter_mut().zip(fits) {
                ch.fit = Some(fit);
            }
        }
        return Ok((out, report));
    }
    linear_colour(img, p)
}

fn linear_colour(img: &ImageF32, p: &DevelopParams) -> Result<(ImageF32, DevelopReport)> {
    use photon_processing::narrowband::DualBand;
    // A dual-band image is composed into HOO (colour) or one band (mono) by the linear steps;
    // the colour planes are aligned before, so green and blue are combined in register.
    let colour_in = img.geometry.channels == 3;
    let colour = colour_in && p.dual_band.channels().unwrap_or(3) == 3;
    // Gaia colours and camera matrices describe broadband light: neither applies to the two
    // lines of a dual-band filter, whose balance is set on the stars (equal continuum response).
    let dual;
    let p = if p.dual_band == DualBand::Off {
        p
    } else {
        dual = DevelopParams {
            sky: None,
            color_matrix: None,
            ..p.clone()
        };
        &dual
    };
    let aligned;
    let (src, shifts) = if p.align_channels && colour_in {
        aligned = align_channels(img)?;
        (&aligned.0, aligned.1.clone())
    } else {
        (img, Vec::new())
    };
    if !(p.color_calibration && colour) {
        let (out, mut report) = develop_linear_pre(src, p)?;
        report.channel_alignment = shifts;
        return Ok((out, report));
    }
    // The colour probe measures star colours: no deconvolution nor noise reduction (faster,
    // unaltered photometry).
    let probe_of = |p: &DevelopParams| -> Result<Option<([f64; 3], usize)>> {
        let probe = DevelopParams {
            white_balance: [1.0; 3],
            scnr: 0.0,
            deconvolution: 0,
            noise_reduction: 0.0,
            adaptive_noise: false,
            ..p.clone()
        };
        Ok(star_white_balance(&develop_linear_pre(src, &probe)?.0))
    };
    let mut note = None;
    let within = |k: &[f64; 3]| {
        k.iter()
            .all(|v| (1.0 / MATRIX_TOLERANCE..=MATRIX_TOLERANCE).contains(v))
    };
    // Photometric calibration on Gaia stars when the image's sky position is known (ADR-010):
    // it replaces the median-star rule; on failure that applies, with the reason. The camera
    // matrix is checked on the stars first and dropped when they reject it, as without Gaia:
    // on a modified camera (Orion, Canon 40D) Gaia fitted over the wrong daylight matrix
    // turned the blue reflection nebula lavender and star scatter was higher (0.037 / 0.027 dex
    // against 0.023 / 0.030 without the matrix).
    let mut gaia_p = p.clone();
    let mut matrix_note = String::new();
    if p.sky.is_some()
        && p.color_matrix.is_some()
        && let Some((k, _)) = probe_of(p)?
        && !within(&k)
    {
        matrix_note = format!(
            "camera colour matrix not used (the median star would need ×{:.2} R, ×{:.2} B: modified camera, filter or strong extinction); ",
            k[0], k[2]
        );
        gaia_p.color_matrix = None;
    }
    if let Some(sky) = p.sky {
        let probe = DevelopParams {
            white_balance: [1.0; 3],
            scnr: 0.0,
            deconvolution: 0,
            noise_reduction: 0.0,
            adaptive_noise: false,
            ..gaia_p.clone()
        };
        let measured = develop_linear_pre(src, &probe)
            .and_then(|(probe_img, _)| crate::photometric::calibrate(&probe_img, sky));
        match measured {
            Ok(pc) => {
                let mut q = gaia_p.clone();
                for (wb, k) in q.white_balance.iter_mut().zip(pc.multipliers) {
                    *wb *= k as f32;
                }
                let (out, mut report) = develop_linear_pre(src, &q)?;
                report.color_note = Some(format!(
                    "{matrix_note}photometric: {} Gaia stars (×{:.3} R, ×{:.3} B; scatter {:.3} / {:.3} dex), solved at {:.2}\"/px, {}",
                    pc.colour_stars,
                    pc.multipliers[0],
                    pc.multipliers[2],
                    pc.scatter[0],
                    pc.scatter[1],
                    pc.scale_arcsec,
                    if sky.blind {
                        "found blind (no position given)".to_string()
                    } else {
                        format!("{:.2}° from the given position", pc.hint_offset_deg)
                    }
                ));
                report.star_white_balance = Some(pc.multipliers);
                report.calibration_stars = pc.colour_stars;
                report.photometric = Some(pc);
                report.channel_alignment = shifts;
                return Ok((out, report));
            }
            Err(e) => {
                note = Some(format!("photometric calibration not used ({e})"));
            }
        }
    }
    let mut p = p.clone();
    if p.color_matrix.is_some() {
        match probe_of(&p)? {
            // The stars confirm the camera's daylight rendering: keep it as it is.
            Some((k, stars)) if within(&k) => {
                let (out, mut report) = develop_linear_pre(src, &p)?;
                report.calibration_stars = stars;
                report.color_note = Some(format!(
                    "{}camera colour matrix, daylight white (the median star needs ×{:.2} R, ×{:.2} B: consistent)",
                    note.take().map(|n| format!("{n}; ")).unwrap_or_default(),
                    k[0],
                    k[2]
                ));
                report.channel_alignment = shifts;
                return Ok((out, report));
            }
            Some((k, _)) => {
                note = Some(format!(
                    "{}camera colour matrix not used: the median star would need ×{:.2} R, ×{:.2} B (modified camera, filter or strong extinction); colours calibrated on the stars",
                    note.take().map(|n| format!("{n}; ")).unwrap_or_default(),
                    k[0],
                    k[2]
                ));
                p.color_matrix = None;
            }
            None => {
                let (out, mut report) = develop_linear_pre(src, &p)?;
                report.color_note = Some(format!(
                    "{}camera colour matrix, daylight white (too few stars to check it)",
                    note.take().map(|n| format!("{n}; ")).unwrap_or_default()
                ));
                report.channel_alignment = shifts;
                return Ok((out, report));
            }
        }
    }
    let p = &p;
    let Some((k, stars)) = probe_of(p)? else {
        return Err(PhotonError::InvalidParameter(
            "colour calibration needs at least 20 unsaturated stars; turn it off and balance by hand".into(),
        ));
    };
    let mut q = p.clone();
    for (wb, kc) in q.white_balance.iter_mut().zip(k) {
        *wb *= kc as f32;
    }
    let (out, mut report) = develop_linear_pre(src, &q)?;
    report.star_white_balance = Some(k);
    report.calibration_stars = stars;
    report.channel_alignment = shifts;
    report.color_note =
        Some(note.unwrap_or_else(|| "colours calibrated on the stars (median star white)".into()));
    Ok((out, report))
}

/// How far (factor per channel) the median star may be from white under the camera's daylight
/// matrix for that matrix to be trusted. A stock camera stays within it (field stars are a bit
/// warmer than the Sun); a modified (IR-cut removed) camera or a filter does not.
const MATRIX_TOLERANCE: f64 = 1.6;
/// Develops the linear image at `input` into `output` (`.png`, `.tif` or `.tiff`, 16-bit).
pub fn develop_file(
    input: &Path,
    p: &DevelopParams,
    output: &Path,
    overwrite: bool,
) -> Result<DevelopOutput> {
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "tif" | "tiff") {
        return Err(PhotonError::InvalidParameter(format!(
            "{}: choose a .png or .tif output",
            output.display()
        )));
    }
    let img = crate::services::read_image(input)?;
    let (r, report) = render(&img, p)?;
    let px = Pixels16 {
        width: r.width,
        height: r.height,
        channels: r.channels,
        alpha: r.alpha,
        samples: &r.samples,
    };
    if ext == "png" {
        write_png16(output, &px, overwrite)?;
    } else {
        write_tiff16(output, &px, overwrite)?;
    }
    let sidecar = output.with_extension(format!("{ext}.develop.json"));
    let json = serde_json::to_vec_pretty(&serde_json::json!({
        "format": "epicphoton.develop/1",
        "source": input,
        "output": output,
        "params": p,
        "report": report,
    }))
    .map_err(|e| PhotonError::InvalidParameter(e.to_string()))?;
    photon_io::atomic::write_atomic(&sidecar, overwrite, |w| std::io::Write::write_all(w, &json))?;
    Ok(DevelopOutput {
        image: output.to_owned(),
        sidecar,
        report,
    })
}

/// Bins of the brightness histogram shown behind the curve editor.
const HISTOGRAM_BINS: usize = 64;

/// Brightness (mean of the colour channels) histogram of a rendering, every 3rd pixel of every
/// 3rd row, transparent (missing) pixels skipped; heights as a share of the tallest bin.
fn histogram_of(r: &Rendered) -> Vec<f32> {
    let stride = r.channels as usize + usize::from(r.alpha);
    let mut bins = vec![0u64; HISTOGRAM_BINS];
    for y in (0..r.height as usize).step_by(3) {
        for x in (0..r.width as usize).step_by(3) {
            let px = &r.samples[(y * r.width as usize + x) * stride..][..stride];
            if r.alpha && px[r.channels as usize] == 0 {
                continue;
            }
            let c = r.channels as usize;
            let mean = px[..c].iter().map(|v| u64::from(*v)).sum::<u64>() / c as u64;
            bins[(mean as usize * HISTOGRAM_BINS / 65536).min(HISTOGRAM_BINS - 1)] += 1;
        }
    }
    let top = bins.iter().copied().max().unwrap_or(0).max(1) as f32;
    bins.iter().map(|b| *b as f32 / top).collect()
}

/// Every `step`-th pixel of a 16-bit rendering, as sRGB RGBA8.
pub(crate) fn downsample_rgba(r: &Rendered, step: u32) -> (u32, u32, Vec<u8>) {
    let (w, h) = (r.width.div_ceil(step), r.height.div_ceil(step));
    let stride = r.channels as usize + usize::from(r.alpha);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * step) as usize * r.width as usize + (x * step) as usize) * stride;
            let px = &r.samples[i..i + stride];
            let to8 = |v: u16| (v >> 8) as u8;
            let (cr, cg, cb) = if r.channels == 3 {
                (to8(px[0]), to8(px[1]), to8(px[2]))
            } else {
                (to8(px[0]), to8(px[0]), to8(px[0]))
            };
            let a = if r.alpha {
                to8(px[r.channels as usize])
            } else {
                255
            };
            rgba.extend_from_slice(&[cr, cg, cb, a]);
        }
    }
    (w, h, rgba)
}

/// Share of the overlay colour on a star at the mask's full weight.
const MASK_OPACITY: f32 = 0.6;

/// A display preview of the developed image: 8-bit RGBA, downsampled to at most `max_side`,
/// with two more layers of the same area and size when `mask_tint` is given: **Before** (the
/// stack with the same crop and stretch, no processing) and **Star mask** (the developed
/// rendering with the measured stars' mask in `mask_tint`).
pub fn preview(
    img: &Arc<ImageF32>,
    p: &DevelopParams,
    max_side: u32,
    title: String,
    mask_tint: Option<[u8; 3]>,
) -> Result<PreviewImage> {
    // Everything before the curves comes from the render cache when only the curves changed.
    let cached = crate::develop_cache::render(crate::develop_cache::render_key(img, p), || {
        let (lin, report, stars) = linear_shared(img, p)?;
        crate::preview_worker::checkpoint()?;
        let (mode, basis) = resolve_stretch_measured(&lin, p.stretch)?;
        crate::preview_worker::checkpoint()?;
        let (r, _) = photon_processing::develop::render_measured(
            &lin,
            mode,
            p.saturation,
            p.detail,
            stars.as_ref().map(|s| s.0.as_slice()),
            basis.as_ref(),
        )?;
        Ok(crate::develop_cache::Render {
            histogram: Arc::new(histogram_of(&r)),
            lin,
            report,
            stars,
            rendered: Arc::new(r),
        })
    })?;
    let (lin, report, stars) = (cached.lin, cached.report, cached.stars);
    let histogram = (*cached.histogram).clone();
    let mut r = (*cached.rendered).clone();
    photon_processing::curves::apply(&mut r.samples, r.channels as usize, r.alpha, &p.curves)?;
    let step = r.width.max(r.height).div_ceil(max_side.max(1)).max(1);
    let (w, h, rgba) = downsample_rgba(&r, step);
    let mut layers = Vec::new();
    if let Some(tint) = mask_tint {
        // Before: the same area and stretch, nothing else.
        let bare = DevelopParams {
            crop: p.crop,
            stretch: p.stretch,
            saturation: p.saturation,
            ..DevelopParams::default()
        };
        // It depends on the source and these settings only: kept for the next preview. The
        // first-level key leaves out the stretch and saturation, which this layer uses: a
        // change of either once showed a stale "Before" (found by the cache tests).
        let key = crate::develop_cache::before_key(pre_key(img, &bare), &bare, step);
        let cached = BEFORE_CACHE
            .lock()
            .ok()
            .and_then(|c| c.as_ref().filter(|c| c.0 == key).map(|c| c.1.clone()));
        let before = match cached {
            Some(b) => b,
            None => {
                let (blin, _) = photon_processing::develop::develop_linear(img, &bare)?;
                let bmode = resolve_stretch(&blin, p.stretch)?;
                let (br, _) =
                    photon_processing::develop::render(&blin, bmode, p.saturation, 0.0, None)?;
                let b = Arc::new(downsample_rgba(&br, step).2);
                if let Ok(mut c) = BEFORE_CACHE.lock() {
                    *c = Some((key, b.clone()));
                }
                b
            }
        };
        layers.push(PreviewLayer {
            name: "Before".into(),
            note: "Before · same crop and stretch, no processing".into(),
            rgba: before,
        });
        // Star mask over the developed rendering (screen rows are flipped: FITS row 0 is at
        // the bottom).
        let measured;
        let (mask, count) = match &stars {
            Some(s) => (&s.0, s.1),
            None => {
                measured = star_mask_of(&lin);
                (&measured.0, measured.1)
            }
        };
        let (lw, lh) = (lin.geometry.width as usize, lin.geometry.height as usize);
        let mut over = rgba.clone();
        for y in 0..h as usize {
            for x in 0..w as usize {
                let (sx, sy) = (x * step as usize, lh - 1 - (y * step as usize).min(lh - 1));
                let m = mask[sy * lw + sx.min(lw - 1)] * MASK_OPACITY;
                let o = (y * w as usize + x) * 4;
                for c in 0..3 {
                    let v = f32::from(over[o + c]);
                    over[o + c] = (v + m * (f32::from(tint[c]) - v)).round() as u8;
                }
            }
        }
        layers.push(PreviewLayer {
            name: "Star mask".into(),
            note: format!(
                "Star mask · {count} stars tinted: kept out of Detail, eroded by star reduction"
            ),
            rgba: Arc::new(over),
        });
    }
    Ok(PreviewImage {
        title,
        width: w,
        height: h,
        rgba: Arc::new(rgba),
        downsample: u64::from(step),
        native: (u64::from(r.width), u64::from(r.height)),
        linear: lin,
        layers,
        histogram,
        colour_note: report.color_note.clone().unwrap_or_default(),
        photometric: report.photometric,
        dual_band: report.dual_band.clone(),
    })
}

#[cfg(test)]
#[path = "develop_tests.rs"]
mod tests;
