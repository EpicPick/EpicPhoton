//! Develop: from a linear stack to a displayable image (ADR-008). Non-destructive: the source
//! is read, never written; every step works on a copy and is recorded in the parameters.
//!
//! Order:
//! 1. crop;
//! 2. background model (opt-in): subtract a gradient or divide by a vignetting surface;
//! 3. background neutralisation (opt-in): per-channel offsets equalising the sky background;
//! 4. white balance: per-channel multipliers;
//! 5. SCNR (opt-in): average-neutral green reduction `G' = G − a·max(0, G − (R + B) / 2)`;
//! 6. stretch: black point, midtones transfer function, white point (auto or manual);
//! 7. saturation in the stretched space, around each pixel's mean.
//!
//! Steps 1–5 are linear and produce [`ImageF32`]; 6–7 render 16-bit samples. Missing samples
//! stay NaN through 1–5 and are rendered transparent (alpha 0), never black.

use crate::background::{Surface, SurfaceDegree, fit_surface};
use crate::stats::robust_stats;
use photon_core::{ImageF32, ImageGeometry, PhotonError, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crop {
    pub x: u64,
    pub y: u64,
    pub width: u64,
    pub height: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackgroundModel {
    #[default]
    None,
    /// Additive gradient (light pollution): `x − surface + mean(surface)`.
    SubtractGradient(SurfaceDegree),
    /// Multiplicative vignetting without flats: `x × mean(surface) / surface`.
    DivideVignetting(SurfaceDegree),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum StretchMode {
    /// Per channel (or linked): black point `median + shadows·σ`, white point the maximum,
    /// midtones placing the median at `target`.
    Auto {
        target: f32,
        shadows_sigma: f32,
        linked: bool,
    },
    /// Black and white points in data units, midtones balance in (0, 1).
    Manual {
        black: f32,
        midtones: f32,
        white: f32,
    },
    /// Colour-preserving arcsinh on the luminance ([`crate::asinh`]): background at `target`,
    /// highlights compressed instead of clipped, hues kept. With `adaptive`, `target` is the
    /// minimum and a faint extended signal raises it ([`crate::asinh::adaptive_target`]); the
    /// develop service resolves it before rendering and reports the level used.
    Asinh {
        target: f32,
        shadows_sigma: f32,
        #[serde(default)]
        adaptive: bool,
    },
}

impl Default for StretchMode {
    fn default() -> Self {
        StretchMode::Asinh {
            target: 0.12,
            shadows_sigma: -2.8,
            adaptive: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DevelopParams {
    pub crop: Option<Crop>,
    pub background: BackgroundModel,
    pub neutralize_background: bool,
    pub white_balance: [f32; 3],
    /// SCNR strength in [0, 1]; 0 disables it.
    pub scnr: f32,
    pub stretch: StretchMode,
    /// 1 leaves colours unchanged; > 1 increases saturation.
    pub saturation: f32,
    /// Calibrate the white balance on the stars (the average star is white); the measured
    /// multipliers are applied before `white_balance`, which then fine-tunes them.
    #[serde(default)]
    pub color_calibration: bool,
    /// Register the red and blue planes on the green one by their stars (lateral chromatic
    /// aberration, atmospheric dispersion) before any other step.
    #[serde(default)]
    pub align_channels: bool,
    /// Masked noise reduction strength in [0, 1] ([`crate::denoise`]); 0 disables it.
    #[serde(default)]
    pub noise_reduction: f32,
    /// After the noise reduction, remove the colour noise the arcsinh stretch would make visible
    /// at the sky ([`crate::noise::clean_visible_chroma`]), then the luminance grain at 4–32 px
    /// ([`crate::lumnoise::clean_visible_luminance`]); needs an arcsinh stretch.
    #[serde(default)]
    pub adaptive_noise: bool,
    /// Tone curves on the rendered values ([`crate::curves`]); empty is the identity.
    #[serde(default)]
    pub curves: crate::curves::Curves,
    /// Where the image points (from the stack header): enables the photometric colour
    /// calibration on Gaia stars (ADR-010) when `color_calibration` is on.
    #[serde(default)]
    pub sky: Option<SkyHint>,
    /// Remove row/column offsets measured on the sky (sensor banding).
    #[serde(default)]
    pub remove_banding: bool,
    /// Multiscale sharpening and local contrast of structures in [0, 2]
    /// ([`crate::denoise::enhance_detail`]); 0 disables it.
    #[serde(default)]
    pub detail: f32,
    /// Richardson–Lucy iterations ([`crate::deconvolve`]); 0 disables deconvolution.
    #[serde(default)]
    pub deconvolution: u32,
    /// PSFs used by the deconvolution (one, or one per channel); empty lets the develop service
    /// measure them on the image's stars (Moffat fit per channel; see the report's `deconvolution`).
    #[serde(default)]
    pub psf: Vec<crate::psf::Psf>,
    /// Camera RGB → linear sRGB with daylight white ([`crate::colour`]), applied after banding
    /// removal; from the stack's `CCM11`…`CCM33` keywords. `None` leaves the colours as stacked.
    #[serde(default)]
    pub color_matrix: Option<[f64; 9]>,
    /// Star reduction strength in [0, 1] ([`crate::starmask`]); 0 disables it.
    #[serde(default)]
    pub star_reduction: f32,
    /// Dual-band (Hα + OIII) image of a colour camera ([`crate::narrowband`], ADR-013): the
    /// bands extracted and composed (HOO, or one band in mono) before every other step; the
    /// camera colour matrix (daylight, broadband) is not applied then.
    #[serde(default)]
    pub dual_band: crate::narrowband::DualBand,
    /// Share of Hα removed from OIII ([`crate::narrowband::extract`]), in [0, 1].
    #[serde(default)]
    pub dual_band_leak: f32,
    /// Measure that share on the image's nebula instead ([`crate::narrowband::estimate_leak`]).
    #[serde(default)]
    pub dual_band_measure_leak: bool,
}

/// How a colour plane was moved onto the green one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChannelShift {
    pub channel: u32,
    pub dx: f64,
    pub dy: f64,
    pub scale: f64,
    pub rotation_deg: f64,
    pub matches: usize,
    pub rms: f64,
}

impl Default for DevelopParams {
    fn default() -> Self {
        DevelopParams {
            crop: None,
            background: BackgroundModel::None,
            neutralize_background: false,
            white_balance: [1.0; 3],
            scnr: 0.0,
            stretch: StretchMode::default(),
            saturation: 1.0,
            color_calibration: false,
            align_channels: false,
            noise_reduction: 0.0,
            adaptive_noise: false,
            curves: crate::curves::Curves::default(),
            sky: None,
            remove_banding: false,
            detail: 0.0,
            deconvolution: 0,
            psf: Vec::new(),
            color_matrix: None,
            star_reduction: 0.0,
            dual_band: crate::narrowband::DualBand::Off,
            dual_band_leak: 0.0,
            dual_band_measure_leak: false,
        }
    }
}

/// What the linear steps measured and applied.
#[derive(Clone, Debug, Default, Serialize)]
pub struct DevelopReport {
    pub surfaces: Vec<Surface>,
    /// Background (median) per channel before and after neutralisation.
    pub background_before: Vec<f64>,
    pub background_after: Vec<f64>,
    /// Per channel: `(black, midtones, white)` in data units / balance; for an arcsinh
    /// stretch `(black, β, white)`, the same for every channel.
    pub stretch: Vec<(f32, f32, f32)>,
    /// Multipliers measured on the stars, and how many stars they rest on.
    pub star_white_balance: Option<[f64; 3]>,
    pub calibration_stars: usize,
    pub channel_alignment: Vec<ChannelShift>,
    pub deconvolution: Option<crate::deconvolve::DeconvolutionReport>,
    /// The photometric colour calibration, when it ran (ADR-010).
    pub photometric: Option<PhotometricColour>,
    /// The colour clean-up of `adaptive_noise`, with its measurements.
    pub chroma_cleanup: Option<crate::noise::ChromaCleanup>,
    /// Luminance grain at the sky per wavelet layer, before and after its clean-up (same switch).
    #[serde(default)]
    pub luma_cleanup: Option<crate::lumnoise::LumaCleanup>,
    /// Which colour reference was used and why (camera matrix kept or rejected, stars).
    pub color_note: Option<String>,
    /// Background level of an adaptive arcsinh stretch, as resolved for this image.
    pub stretch_target: Option<f32>,
    /// Stars detected and reduced (0 when star reduction is off).
    pub stars_reduced: usize,
    /// The dual-band composition and the levels of its bands, when it ran (ADR-013).
    pub dual_band: Option<crate::narrowband::DualBandReport>,
}

/// Midtones transfer function: 0 → 0, `m` → 0.5, 1 → 1.
pub fn mtf(m: f32, x: f32) -> f32 {
    if x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else if (m - 0.5).abs() < f32::EPSILON {
        x
    } else {
        ((m - 1.0) * x) / ((2.0 * m - 1.0) * x - m)
    }
}

/// Midtones balance mapping `x` (in [0, 1]) to `target`.
fn midtones_for(x: f32, target: f32) -> f32 {
    let x = x.clamp(1e-6, 1.0 - 1e-6);
    (x * (target - 1.0) / (2.0 * x * target - x - target)).clamp(1e-4, 0.9999)
}

fn validate(img: &ImageF32, p: &DevelopParams) -> Result<()> {
    let bad = |what: &str| Err(PhotonError::InvalidParameter(what.into()));
    if p.white_balance.iter().any(|w| !w.is_finite() || *w <= 0.0) {
        return bad("white balance multipliers must be finite and > 0");
    }
    if !(0.0..=1.0).contains(&p.scnr) {
        return bad("SCNR strength must be in [0, 1]");
    }
    if !(p.saturation.is_finite() && p.saturation >= 0.0) {
        return bad("saturation must be finite and ≥ 0");
    }
    if let StretchMode::Asinh { target, .. } = p.stretch
        && !(target > 0.0 && target < 1.0)
    {
        return bad("asinh background target must be in (0, 1)");
    }
    if let StretchMode::Manual {
        black,
        midtones,
        white,
    } = p.stretch
        && !(black.is_finite()
            && white.is_finite()
            && white > black
            && midtones > 0.0
            && midtones < 1.0)
    {
        return bad("manual stretch needs black < white and midtones in (0, 1)");
    }
    if let Some(c) = p.crop {
        let g = img.geometry;
        if c.width == 0 || c.height == 0 || c.x + c.width > g.width || c.y + c.height > g.height {
            return bad("crop rectangle lies outside the image");
        }
    }
    Ok(())
}

fn crop(img: &ImageF32, c: Crop) -> Result<ImageF32> {
    let g = img.geometry;
    let mut out = ImageF32::new_nan(ImageGeometry::new(c.width, c.height, g.channels)?)?;
    for ch in 0..g.channels {
        let src = img.plane(ch);
        let dst = out.plane_mut(ch);
        for y in 0..c.height as usize {
            let s = (c.y as usize + y) * g.width as usize + c.x as usize;
            dst[y * c.width as usize..(y + 1) * c.width as usize]
                .copy_from_slice(&src[s..s + c.width as usize]);
        }
    }
    Ok(out)
}

/// Runs the linear steps (1–5) on a copy of `img`.
pub fn develop_linear(img: &ImageF32, p: &DevelopParams) -> Result<(ImageF32, DevelopReport)> {
    let (out, report) = develop_linear_pre(img, p)?;
    develop_linear_post(out, report, p)
}

/// The steps of [`develop_linear`] up to and including the deconvolution.
pub fn develop_linear_pre(img: &ImageF32, p: &DevelopParams) -> Result<(ImageF32, DevelopReport)> {
    validate(img, p)?;
    let mut report = DevelopReport::default();
    let mut out = match p.crop {
        Some(c) => crop(img, c)?,
        None => img.clone(),
    };
    let g = out.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    if p.remove_banding {
        crate::denoise::remove_banding(&mut out)?;
    }
    if let Some(m) = p.color_matrix
        && g.channels == 3
        && p.dual_band == crate::narrowband::DualBand::Off
    {
        crate::colour::apply_matrix(&mut out, &m)?;
    }
    if let BackgroundModel::SubtractGradient(d) | BackgroundModel::DivideVignetting(d) =
        p.background
    {
        let divide = matches!(p.background, BackgroundModel::DivideVignetting(_));
        for c in 0..g.channels {
            let s = fit_surface(out.plane(c), w, h, 24, d)?;
            let mean = s.mean();
            if divide && (mean.is_nan() || mean <= 0.0) {
                return Err(PhotonError::InvalidParameter(
                    "the vignetting surface is not positive; subtract a gradient instead".into(),
                ));
            }
            out.plane_mut(c)
                .par_chunks_mut(w)
                .enumerate()
                .for_each(|(y, row)| {
                    for (x, v) in row.iter_mut().enumerate() {
                        if !v.is_finite() {
                            continue;
                        }
                        let m = s.at(x as f64, y as f64);
                        *v = if divide {
                            if m > 0.0 {
                                (f64::from(*v) * mean / m) as f32
                            } else {
                                f32::NAN
                            }
                        } else {
                            (f64::from(*v) - m + mean) as f32
                        };
                    }
                });
            report.surfaces.push(s);
        }
    }
    // Dual-band: the bands are extracted from the RGB planes cleared of banding and gradients
    // (the leak is measured on the nebula above a flat sky), then composed (ADR-013).
    if p.dual_band != crate::narrowband::DualBand::Off {
        let (composed, r) = crate::narrowband::develop_step(
            &out,
            p.dual_band,
            p.dual_band_leak,
            p.dual_band_measure_leak,
        )?;
        out = composed;
        report.dual_band = Some(r);
    }
    let g = out.geometry;
    if p.neutralize_background && g.channels > 1 {
        // The sky's level, not a surface's mean over the frame: a red nebula over much of it
        // (Orion) raised the red mean, and equalising means left the dark sky cyan.
        let bg: Vec<f64> = sky_levels(&out).into_iter().map(f64::from).collect();
        let target = bg.iter().sum::<f64>() / bg.len() as f64;
        for (c, b) in bg.iter().enumerate() {
            let off = (target - b) as f32;
            out.plane_mut(c as u32)
                .par_iter_mut()
                .for_each(|v| *v += off);
        }
        report.background_before = bg;
        report.background_after = vec![target; g.channels as usize];
    }
    // White balance scales the signal above each channel's sky background, so a neutral sky
    // stays neutral: `bg + (x − bg)·k`.
    if p.white_balance.iter().any(|k| *k != 1.0) {
        let bg = sky_levels(&out);
        for c in 0..g.channels.min(3) {
            let (k, b) = (p.white_balance[c as usize], bg[c as usize]);
            if k != 1.0 {
                out.plane_mut(c)
                    .par_iter_mut()
                    .for_each(|v| *v = b + (*v - b) * k);
            }
        }
    }
    if p.scnr > 0.0 && g.channels == 3 {
        let n = w * h;
        let (r, rest) = out.data.split_at_mut(n);
        let (gr, b) = rest.split_at_mut(n);
        gr.par_iter_mut()
            .zip(r.par_iter().zip(b.par_iter()))
            .for_each(|(gv, (rv, bv))| {
                let neutral = (rv + bv) * 0.5;
                if *gv > neutral {
                    *gv -= p.scnr * (*gv - neutral);
                }
            });
    }
    if p.deconvolution > 0 {
        if p.psf.is_empty() {
            return Err(PhotonError::InvalidParameter(
                "deconvolution needs the PSF (measured on the stars by the develop service)".into(),
            ));
        }
        report.deconvolution = Some(crate::deconvolve::deconvolve(
            &mut out,
            &p.psf,
            p.deconvolution,
        )?);
    }
    Ok((out, report))
}

/// Sky level of each channel: its median over the darker half of the smoothed luminance (one
/// pixel in 7), the same pixels for every channel. Not the plane's median: where a nebula fills
/// much of the frame (Orion) the median lies above the sky, and a white balance pivoting there
/// with `k < 1` raised the dark sky and faint nebulae of that channel (photometric ×0.445 R:
/// the sky turned red by ~3/255 and the Running Man's blue reflection nebula lavender).
fn sky_levels(img: &ImageF32) -> Vec<f32> {
    let g = img.geometry;
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = crate::asinh::luminance(img);
    let smooth = crate::denoise::gaussian(&lum, w, h, 4.0);
    let mid = crate::stats::robust_stats(&smooth).median as f32;
    let sky: Vec<usize> = (0..w * h)
        .step_by(7)
        .filter(|&i| smooth[i].is_finite() && smooth[i] < mid)
        .collect();
    (0..g.channels)
        .map(|c| {
            let plane = img.plane(c);
            let v: Vec<f32> = sky
                .iter()
                .map(|&i| plane[i])
                .filter(|x| x.is_finite())
                .collect();
            if v.is_empty() {
                crate::stats::robust_stats(plane).median as f32
            } else {
                crate::stats::robust_stats(&v).median as f32
            }
        })
        .collect()
}

/// The steps of [`develop_linear`] after the deconvolution: noise reduction and the colour
/// clean-up. Split so a caller can keep the (costly) earlier result while only these change.
pub fn develop_linear_post(
    mut out: ImageF32,
    mut report: DevelopReport,
    p: &DevelopParams,
) -> Result<(ImageF32, DevelopReport)> {
    crate::denoise::reduce_noise(&mut out, p.noise_reduction)?;
    if let (
        true,
        StretchMode::Asinh {
            target,
            shadows_sigma,
            adaptive,
        },
    ) = (p.adaptive_noise, p.stretch)
    {
        // The stretch the render will use, measured on this (denoised) image (one basis for
        // the adaptive level and the parameters).
        let basis = crate::asinh::asinh_basis(&out, shadows_sigma)?;
        let t = if adaptive {
            crate::asinh::adaptive_target_with(&out, target, &basis)
        } else {
            target
        };
        let params = basis.params(t)?;
        report.chroma_cleanup = crate::noise::clean_visible_chroma(&mut out, &params);
        // Then the luminance grain at 4–32 px (measured the same way, faint nebulae kept).
        report.luma_cleanup = Some(crate::lumnoise::clean_visible_luminance(&mut out, &params));
    }
    Ok((out, report))
}

/// Per-channel `(black, midtones, white)` for `img` (MTF stretches; see [`render`]).
pub fn stretch_params(img: &ImageF32, mode: StretchMode) -> Vec<(f32, f32, f32)> {
    let c = img.geometry.channels as usize;
    match mode {
        StretchMode::Asinh { .. } => vec![(0.0, 0.5, 1.0); c],
        StretchMode::Manual {
            black,
            midtones,
            white,
        } => vec![(black, midtones, white); c],
        StretchMode::Auto {
            target,
            shadows_sigma,
            linked,
        } => {
            let one = |data: &[f32]| {
                let s = robust_stats(data);
                let max = data
                    .iter()
                    .copied()
                    .filter(|v| v.is_finite())
                    .fold(f32::NEG_INFINITY, f32::max);
                if !s.median.is_finite() || !max.is_finite() {
                    return (0.0, 0.5, 1.0);
                }
                let black = (s.median + f64::from(shadows_sigma) * s.sigma) as f32;
                let white = if max > black { max } else { black + 1.0 };
                let x = ((s.median as f32) - black) / (white - black);
                (black, midtones_for(x, target), white)
            };
            if linked && c > 1 {
                vec![one(&img.data); c]
            } else {
                (0..c as u32).map(|ch| one(img.plane(ch))).collect()
            }
        }
    }
}

/// A rendered image: interleaved 16-bit samples, `channels` colour channels plus an alpha
/// channel when some samples were missing.
#[derive(Clone)]
pub struct Rendered {
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub alpha: bool,
    pub samples: Vec<u16>,
}

/// Per-channel stretch parameters `(black, midtones or β, white)`.
pub type StretchList = Vec<(f32, f32, f32)>;

/// Stretches and renders with any [`StretchMode`]; returns the parameters used. `detail`
/// ([`crate::denoise::enhance_detail`]) is applied after the stretch parameters are measured,
/// so sharpening adds relief without changing the overall brightness. `stars` is the star mask
/// (in [0, 1]) the detail step keeps clear of; `None` lets it find compact peaks itself.
pub fn render(
    img: &ImageF32,
    mode: StretchMode,
    saturation: f32,
    detail: f32,
    stars: Option<&[f32]>,
) -> Result<(Rendered, StretchList)> {
    render_measured(img, mode, saturation, detail, stars, None)
}

/// [`render`] with the arcsinh basis of `img` already measured (for the same black point), so
/// it is not measured again.
pub fn render_measured(
    img: &ImageF32,
    mode: StretchMode,
    saturation: f32,
    detail: f32,
    stars: Option<&[f32]>,
    basis: Option<&crate::asinh::AsinhBasis>,
) -> Result<(Rendered, StretchList)> {
    let enhanced;
    let src = if detail > 0.0 {
        let mut e = img.clone();
        crate::denoise::enhance_detail(&mut e, detail, stars)?;
        enhanced = e;
        &enhanced
    } else {
        img
    };
    match mode {
        StretchMode::Asinh {
            target,
            shadows_sigma,
            ..
        } => {
            let a = match basis {
                Some(b) => b.params(target)?,
                None => crate::asinh::asinh_params(img, target, shadows_sigma)?,
            };
            let img = src;
            let protect =
                crate::asinh::protection_map(img, &a.clip, crate::asinh::PROTECTION_RADIUS);
            let r = render_with(img, |i, v| {
                crate::asinh::stretch_pixel_protected(&a, v, saturation, protect[i])
            })?;
            Ok((
                r,
                vec![(a.black, a.beta, a.white); img.geometry.channels as usize],
            ))
        }
        _ => {
            let s = stretch_params(img, mode);
            let r = render16(src, &s, saturation)?;
            Ok((r, s))
        }
    }
}

/// Renders with a per-pixel function mapping linear channel values to [0, 1] in place.
fn render_with(img: &ImageF32, f: impl Fn(usize, &mut [f32]) + Sync) -> Result<Rendered> {
    let g = img.geometry;
    let c = g.channels as usize;
    if !(c == 1 || c == 3) {
        return Err(PhotonError::InvalidParameter(format!(
            "rendering needs 1 or 3 channels, got {c}"
        )));
    }
    let n = g.plane_pixels_usize()?;
    let alpha = img.data.iter().any(|v| !v.is_finite());
    let stride = c + usize::from(alpha);
    let mut samples = vec![
        0u16;
        n.checked_mul(stride).ok_or(PhotonError::Overflow {
            what: "rendered samples",
        })?
    ];
    let (w, h) = (g.width as usize, g.height as usize);
    samples
        .par_chunks_mut(stride)
        .enumerate()
        .for_each(|(o, px)| {
            let i = (h - 1 - o / w) * w + o % w;
            let mut v = [0.0f32; 3];
            let mut missing = false;
            for (ch, slot) in v.iter_mut().enumerate().take(c) {
                *slot = img.data[ch * n + i];
                missing |= !slot.is_finite();
            }
            if !missing {
                f(i, &mut v[..c]);
            }
            for ch in 0..c {
                px[ch] = if missing {
                    0
                } else {
                    (v[ch].clamp(0.0, 1.0) * 65535.0).round() as u16
                };
            }
            if alpha {
                px[c] = if missing { 0 } else { u16::MAX };
            }
        });
    Ok(Rendered {
        width: g.width as u32,
        height: g.height as u32,
        channels: g.channels,
        alpha,
        samples,
    })
}

/// Stretches and renders a developed linear image (steps 6–7), top row first: FITS row 1
/// (the first data row) is the bottom row of the rendering, as astronomical viewers show it.
pub fn render16(img: &ImageF32, stretch: &[(f32, f32, f32)], saturation: f32) -> Result<Rendered> {
    let g = img.geometry;
    let c = g.channels as usize;
    if stretch.len() != c || !(c == 1 || c == 3) {
        return Err(PhotonError::InvalidParameter(format!(
            "rendering needs 1 or 3 channels with one stretch each, got {c}"
        )));
    }
    let n = g.plane_pixels_usize()?;
    let alpha = img.data.iter().any(|v| !v.is_finite());
    let stride = c + usize::from(alpha);
    let mut samples = vec![
        0u16;
        n.checked_mul(stride).ok_or(PhotonError::Overflow {
            what: "rendered samples",
        })?
    ];
    let (w, h) = (g.width as usize, g.height as usize);
    // Output rows run top to bottom; FITS row 1 is the bottom of the image (as the viewport
    // shows it), so the last data row is written first.
    samples
        .par_chunks_mut(stride)
        .enumerate()
        .for_each(|(o, px)| {
            let i = (h - 1 - o / w) * w + o % w;
            let mut v = [0.0f32; 3];
            let mut missing = false;
            for (ch, (black, mid, white)) in stretch.iter().enumerate() {
                let x = img.data[ch * n + i];
                if !x.is_finite() {
                    missing = true;
                    continue;
                }
                v[ch] = mtf(*mid, ((x - black) / (white - black)).clamp(0.0, 1.0));
            }
            if c == 3 && saturation != 1.0 {
                let mean = (v[0] + v[1] + v[2]) / 3.0;
                for x in &mut v {
                    *x = (mean + (*x - mean) * saturation).clamp(0.0, 1.0);
                }
            }
            for ch in 0..c {
                px[ch] = if missing {
                    0
                } else {
                    (v[ch] * 65535.0).round() as u16
                };
            }
            if alpha {
                px[c] = if missing { 0 } else { u16::MAX };
            }
        });
    Ok(Rendered {
        width: g.width as u32,
        height: g.height as u32,
        channels: g.channels,
        alpha,
        samples,
    })
}

#[cfg(test)]
#[path = "develop_tests.rs"]
mod tests;

/// Header pointing of an image, the plate solver's starting point (ADR-010). A `scale_arcsec`
/// of 0 means unknown: the solver searches it (ADR-011). With `blind`, the position is unknown
/// too: the field is found by quad hashing on the offline Gaia pack (ADR-011).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkyHint {
    pub ra: f64,
    pub dec: f64,
    pub scale_arcsec: f64,
    #[serde(default)]
    pub blind: bool,
}

impl SkyHint {
    /// No position, no scale: blind solving.
    pub fn blind() -> SkyHint {
        SkyHint {
            ra: 0.0,
            dec: 0.0,
            scale_arcsec: 0.0,
            blind: true,
        }
    }
}

/// What the photometric colour calibration measured (ADR-010).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PhotometricColour {
    /// Gaia stars in the queried cone, and where they came from.
    pub catalog_stars: usize,
    pub catalog_source: String,
    /// Plate solution: matched stars, residual, scale, distance from the header pointing.
    pub solved_pairs: usize,
    pub rms_px: f64,
    pub scale_arcsec: f64,
    pub hint_offset_deg: f64,
    /// Solved centre of the image (RA, Dec, degrees).
    pub centre: [f64; 2],
    /// Stars used for the colour fit (unsaturated, isolated, 0.39 ≤ BP − RP ≤ 1.50).
    pub colour_stars: usize,
    /// Multipliers applied (G = 1): solar-type stars render white.
    pub multipliers: [f64; 3],
    /// Robust scatter (1.4826 MAD) of the stars' log₁₀ R/G and B/G after calibration.
    pub scatter: [f64; 2],
}
