//! `develop`: a linear stack to a 16-bit PNG or TIFF (non-destructive, parameters recorded).

use anyhow::{Result, bail};
use clap::{Args, ValueEnum};
use photon_processing::background::SurfaceDegree;
use photon_processing::develop::{BackgroundModel, Crop, DevelopParams, StretchMode};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Copy, ValueEnum)]
pub enum StretchArg {
    /// Colour-preserving arcsinh on the luminance; highlights compressed.
    Asinh,
    /// Midtones transfer function (per channel unless --linked).
    Mtf,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum DualBandArg {
    /// Colours as stacked.
    Off,
    /// HOO when the stack's FILTER and camera say dual-band (e.g. Seestar 'LP'), else off.
    Auto,
    /// Hα in red, OIII in green and blue.
    Hoo,
    /// Hα alone (mono).
    Ha,
    /// OIII alone (mono).
    Oiii,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum BackgroundArg {
    None,
    Gradient,
    GradientQuadratic,
    Vignetting,
}

#[derive(Args)]
pub struct DevelopArgs {
    /// Linear image (FITS, XISF or TIFF), typically a stack.
    pub input: PathBuf,
    /// Output `.png` or `.tif` (16-bit); a `.develop.json` sidecar records the parameters.
    #[arg(short, long)]
    pub output: PathBuf,
    /// Background model: subtract a linear or quadratic gradient, or divide out vignetting.
    #[arg(long, value_enum, default_value = "none")]
    pub background: BackgroundArg,
    /// Equalise the sky background of the colour channels.
    #[arg(long)]
    pub neutralize: bool,
    /// White-balance multipliers `R,G,B`.
    #[arg(long, value_delimiter = ',', default_values_t = [1.0, 1.0, 1.0])]
    pub wb: Vec<f32>,
    /// Green noise reduction strength (0 – 1).
    #[arg(long, default_value_t = 0.0)]
    pub scnr: f32,
    /// Manual stretch `black,midtones,white` (data units, balance, data units); default auto.
    #[arg(long, value_delimiter = ',')]
    pub manual: Option<Vec<f32>>,
    /// Automatic stretch curve.
    #[arg(long, value_enum, default_value = "asinh")]
    pub stretch: StretchArg,
    /// Automatic stretch: background level (0 – 1).
    #[arg(long, default_value_t = 0.12)]
    pub target: f32,
    /// Calibrate the white balance on the stars (the average star is white).
    #[arg(long)]
    pub star_color: bool,
    /// Register the red and blue planes on green (chromatic aberration, dispersion).
    #[arg(long)]
    pub align_channels: bool,
    /// Masked noise reduction strength (0 – 1): colour noise everywhere faint, luminance
    /// noise on the sky only.
    #[arg(long, default_value_t = 0.0)]
    pub denoise: f32,
    /// After --denoise, remove the colour noise the arcsinh stretch would make visible at the sky
    /// (measured per wavelet scale, 1–32 px).
    #[arg(long)]
    pub adaptive_denoise: bool,
    /// Remove row/column banding measured on the sky.
    #[arg(long)]
    pub debanding: bool,
    /// Multiscale sharpening and local contrast of structures (0 – 2).
    #[arg(long, default_value_t = 0.0)]
    pub detail: f32,
    /// Richardson–Lucy deconvolution iterations (0 = off), PSF measured on the stars.
    #[arg(long, default_value_t = 0)]
    pub deconvolution: u32,
    /// PSF FWHM in px for the deconvolution instead of the measured one (Moffat fit).
    #[arg(long)]
    pub psf_fwhm: Option<f32>,
    /// Moffat β of the given --psf-fwhm (omitted: a Gaussian PSF).
    #[arg(long, requires = "psf_fwhm")]
    pub psf_beta: Option<f32>,
    /// Ignore the camera colour matrix of the stack (CCM11…CCM33, from RAW sources); by default
    /// it converts camera RGB to sRGB with daylight white.
    #[arg(long)]
    pub no_camera_colour: bool,
    /// Photometric colour calibration on Gaia DR3 stars (ADR-010; with --star-color): the field
    /// is plate-solved from the input's header pointing (RA, DEC, FOCALLEN, XPIXSZ) and the
    /// stars' catalogue colours are fetched online (coordinates only; cached).
    #[arg(long)]
    pub photometric_colour: bool,
    /// Header pointing to use instead of the input's: `ra,dec,scale` (degrees, arcsec/px; a
    /// scale of 0 is searched).
    #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
    pub sky: Option<Vec<f64>>,
    /// Object name when the input has no header position (with --photometric-colour): resolved
    /// online by CDS Sesame (only the name is sent); the image scale is searched.
    #[arg(long)]
    pub object: Option<String>,

    /// With --photometric-colour and no position (no header pointing, no --object): find the
    /// field blind, by star quads against the offline Gaia pack (`gaia-pack --install`).
    #[arg(long)]
    pub blind: bool,
    /// Arcsinh: raise the background above --target when a faint extended signal needs it.
    #[arg(long)]
    pub adaptive: bool,
    /// Star reduction strength (0 – 1): stars eroded inside a mask drawn from the measured stars.
    #[arg(long, default_value_t = 0.0)]
    pub star_reduction: f32,
    /// Black point in sky σ relative to the background median (negative keeps the noise floor).
    #[arg(long, default_value_t = -2.8, allow_hyphen_values = true)]
    pub shadows: f32,
    /// Auto stretch: same parameters for every channel (keeps the linear colour balance).
    #[arg(long)]
    pub linked: bool,
    #[arg(long, default_value_t = 1.0)]
    pub saturation: f32,
    /// Crop `x,y,width,height` in pixels.
    #[arg(long, value_delimiter = ',')]
    pub crop: Option<Vec<u64>>,
    /// Dual-band (Hα + OIII) filter on a colour camera (ADR-013): extract the two lines and
    /// compose them. Use with --star-color to balance them on the stars.
    #[arg(long, value_enum, default_value = "off")]
    pub dual_band: DualBandArg,
    /// Share of Hα the green and blue sites pass, removed from OIII: a value in 0 – 1, or `auto`
    /// to measure it on the nebula (its most Hα-dominated bright areas).
    #[arg(long, default_value = "0")]
    pub ha_leak: String,
    #[arg(long)]
    pub overwrite: bool,
}

pub fn develop_cmd(a: &DevelopArgs, json: bool) -> Result<ExitCode> {
    if a.manual.as_ref().is_some_and(|v| v.len() != 3) {
        bail!("--manual takes three values: black,midtones,white");
    }
    if a.crop.as_ref().is_some_and(|v| v.len() != 4) {
        bail!("--crop takes four values: x,y,width,height");
    }
    if a.sky.as_ref().is_some_and(|v| v.len() != 3) {
        bail!("--sky takes three values: ra,dec,scale (degrees, degrees, arcsec/px)");
    }
    let stretch = match &a.manual {
        Some(v) => StretchMode::Manual {
            black: v[0],
            midtones: v[1],
            white: v[2],
        },
        None => match a.stretch {
            StretchArg::Asinh => StretchMode::Asinh {
                target: a.target,
                shadows_sigma: a.shadows,
                adaptive: a.adaptive,
            },
            StretchArg::Mtf => StretchMode::Auto {
                target: a.target,
                shadows_sigma: -2.8,
                linked: a.linked,
            },
        },
    };
    if a.wb.len() != 3 {
        bail!("--wb takes three multipliers R,G,B");
    }
    let p = DevelopParams {
        crop: a.crop.as_ref().map(|c| Crop {
            x: c[0],
            y: c[1],
            width: c[2],
            height: c[3],
        }),
        background: match a.background {
            BackgroundArg::None => BackgroundModel::None,
            BackgroundArg::Gradient => BackgroundModel::SubtractGradient(SurfaceDegree::Linear),
            BackgroundArg::GradientQuadratic => {
                BackgroundModel::SubtractGradient(SurfaceDegree::Quadratic)
            }
            BackgroundArg::Vignetting => {
                BackgroundModel::DivideVignetting(SurfaceDegree::Quadratic)
            }
        },
        neutralize_background: a.neutralize,
        white_balance: [a.wb[0], a.wb[1], a.wb[2]],
        scnr: a.scnr,
        stretch,
        saturation: a.saturation,
        color_calibration: a.star_color,
        align_channels: a.align_channels,
        noise_reduction: a.denoise,
        adaptive_noise: a.adaptive_denoise,
        curves: Default::default(),
        sky: match &a.sky {
            Some(v) if v.len() == 3 => Some(photon_processing::develop::SkyHint {
                ra: v[0],
                dec: v[1],
                scale_arcsec: v[2],
                blind: false,
            }),
            _ if a.photometric_colour => match photon_app::auto::stack_sky_hint(&a.input) {
                Some(h) => Some(h),
                None => match &a.object {
                    Some(name) => {
                        let ((ra, dec), source) = photon_app::sesame::resolve(name)?;
                        eprintln!(
                            "{name}: RA {ra:.4}°, Dec {dec:+.4}° ({source}); image scale searched"
                        );
                        Some(photon_processing::develop::SkyHint {
                            ra,
                            dec,
                            scale_arcsec: 0.0,
                            blind: false,
                        })
                    }
                    None if a.blind => Some(photon_processing::develop::SkyHint::blind()),
                    None => None,
                },
            },
            _ => None,
        },
        remove_banding: a.debanding,
        detail: a.detail,
        deconvolution: a.deconvolution,
        psf: a
            .psf_fwhm
            .into_iter()
            .map(|fwhm| match a.psf_beta {
                Some(beta) => photon_processing::psf::Psf::Moffat { fwhm, beta },
                None => photon_processing::psf::Psf::Gaussian { fwhm },
            })
            .collect(),
        color_matrix: if a.no_camera_colour {
            None
        } else {
            photon_app::auto::stack_color_matrix(&a.input)
        },
        star_reduction: a.star_reduction,
        dual_band: {
            use photon_processing::narrowband::DualBand;
            match a.dual_band {
                DualBandArg::Off => DualBand::Off,
                DualBandArg::Auto => match photon_app::auto::stack_dual_band(&a.input) {
                    Some(why) => {
                        eprintln!("dual-band: {why}; composed as HOO");
                        DualBand::Hoo
                    }
                    None => DualBand::Off,
                },
                forced => {
                    if photon_app::auto::stack_dual_band(&a.input).is_none() {
                        eprintln!(
                            "note: the input's FILTER and camera do not say dual-band; red is separated from green and blue, which is not a separation of Hα and OIII on a broadband image"
                        );
                    }
                    match forced {
                        DualBandArg::Hoo => DualBand::Hoo,
                        DualBandArg::Ha => DualBand::Ha,
                        _ => DualBand::Oiii,
                    }
                }
            }
        },
        dual_band_leak: if a.ha_leak == "auto" {
            0.0
        } else {
            a.ha_leak
                .parse()
                .map_err(|_| anyhow::anyhow!("--ha-leak takes a number in 0 – 1 or `auto`"))?
        },
        dual_band_measure_leak: a.ha_leak == "auto",
    };
    let out = photon_app::develop::develop_file(&a.input, &p, &a.output, a.overwrite)?;
    if json {
        crate::print_json(&out)?;
    } else {
        if let Some(d) = &out.report.dual_band {
            if let Some(e) = out
                .report
                .dual_band
                .as_ref()
                .and_then(|d| d.leak_estimate.as_ref())
            {
                println!(
                    "  Hα leak measured: {:.3} on {} nebula blocks (Hα ≥ {:.1} above the sky; median OIII/Hα {:.3})",
                    e.leak, e.blocks, e.min_signal, e.median_ratio
                );
            }
            println!(
                "  dual-band {}: Hα sky {:.1} ± {:.2}, OIII sky {:.1} ± {:.2} (leak {:.2})",
                d.mode.label(),
                d.ha.median,
                d.ha.sigma,
                d.oiii.median,
                d.oiii.sigma,
                d.leak
            );
        }
        for (c, (b, m, w)) in out.report.stretch.iter().enumerate() {
            println!("  channel {c}: black {b:.2}, midtones {m:.4}, white {w:.2}");
        }
        for s in &out.report.channel_alignment {
            println!(
                "  channel {} aligned on green: Δ ({:+.2}, {:+.2}) px, scale {:.5}, rot {:+.3}°, {} stars, rms {:.2} px",
                s.channel, s.dx, s.dy, s.scale, s.rotation_deg, s.matches, s.rms
            );
        }
        if let Some(k) = out.report.star_white_balance {
            println!(
                "  star colour calibration: R ×{:.3}, G ×1, B ×{:.3} from {} stars",
                k[0], k[2], out.report.calibration_stars
            );
        }
        for s in &out.report.surfaces {
            println!(
                "  background model: {} of {} cells, residual σ {:.3}",
                s.cells_used, s.cells_total, s.residual_sigma
            );
        }
        println!(
            "Wrote {}\n      {}",
            out.image.display(),
            out.sidecar.display()
        );
    }
    Ok(ExitCode::SUCCESS)
}
