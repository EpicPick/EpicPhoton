//! Photometric colour calibration (ADR-010): the image's stars identified in Gaia DR3 by plate
//! solving, their colours measured in the image and compared with the colours their Gaia
//! BP − RP predict (`photon_processing::starcolour`); the red and blue multipliers that make
//! the measured colours match, solar-type stars white, are the medians over the stars.

use photon_astrometry::{Hint, solve};
use photon_core::{ImageF32, PhotonError, Result};
use photon_processing::develop::{PhotometricColour, SkyHint};
use photon_processing::starcolour::expected_ratios;

/// Fewest stars for a colour fit.
const MIN_COLOUR_STARS: usize = 30;
/// Image stars given to the solver (brightest first).
const SOLVE_STARS: usize = 1500;
/// Margin added to the field's radius for an imprecise header pointing (degrees).
const POINTING_MARGIN_DEG: f64 = 0.3;

fn err(msg: impl Into<String>) -> PhotonError {
    PhotonError::InvalidParameter(msg.into())
}

/// Background-subtracted flux of each channel in a disc of radius `r` around (x, y), the
/// background being the median of the ring from `r + 3` to `r + 6` px; `None` near an edge,
/// with missing samples or with a sample near a channel's saturation.
fn aperture(img: &ImageF32, x: f64, y: f64, r: f64, clip: &[f32; 3]) -> Option<[f64; 3]> {
    let g = img.geometry;
    let (w, h) = (g.width as i64, g.height as i64);
    let ro = r + 6.0;
    let ri = ro.ceil() as i64;
    let (cx, cy) = (x.round() as i64, y.round() as i64);
    if cx < ri || cy < ri || cx + ri >= w || cy + ri >= h {
        return None;
    }
    let mut out = [0f64; 3];
    for (c, o) in out.iter_mut().enumerate() {
        let plane = img.plane(c as u32);
        let (mut sum, mut n, mut ring) = (0f64, 0f64, Vec::new());
        for yy in cy - ri..=cy + ri {
            for xx in cx - ri..=cx + ri {
                let d = ((xx as f64 - x).powi(2) + (yy as f64 - y).powi(2)).sqrt();
                let v = plane[(yy * w + xx) as usize];
                if d <= r {
                    if !v.is_finite() || v >= 0.95 * clip[c] {
                        return None;
                    }
                    sum += f64::from(v);
                    n += 1.0;
                } else if d >= r + 3.0 && d <= ro && v.is_finite() {
                    ring.push(v);
                }
            }
        }
        if ring.len() < 20 {
            return None;
        }
        let bg = photon_processing::stats::median_in_place(&mut ring);
        *o = sum - n * bg;
    }
    out.iter().all(|v| *v > 0.0).then_some(out)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

/// Image scales tried when the headers give none ("/px): from `SCALE_MIN` to `SCALE_MAX`, a
/// factor `SCALE_STEP` apart (the solver accepts ±30 % around each, so the ladder has no gap).
const SCALE_MIN: f64 = 0.3;
const SCALE_MAX: f64 = 60.0;
const SCALE_STEP: f64 = 1.5;
/// Fewest pairs for a solution found by searching (a stricter test than with a header scale:
/// many tries raise the odds of a chance match).
const SEARCH_MIN_PAIRS: usize = 25;

type Attempt<'a> = dyn Fn(
        f64,
        f64,
        f64,
    ) -> Result<(
        photon_astrometry::Solution,
        Vec<photon_astrometry::CatalogStar>,
        String,
    )> + 'a;

/// A field with a position but no scale (an object name, a header without focal length): every
/// scale of the ladder is tried at the position, then, if none solves, at eight positions half a
/// field away (the object need not be centred). The solution with the most pairs wins.
fn search_scale(
    attempt: &Attempt,
    ra: f64,
    dec: f64,
    half_diag: f64,
) -> Result<(
    photon_astrometry::Solution,
    Vec<photon_astrometry::CatalogStar>,
    String,
)> {
    let scales = ladder();
    let mut errors = Vec::new();
    for ring in 0..2 {
        let mut best: Option<(photon_astrometry::Solution, Vec<_>, String)> = None;
        for &scale in &scales {
            let offset = half_diag * scale / 3600.0;
            let centres: Vec<(f64, f64)> = if ring == 0 {
                vec![(ra, dec)]
            } else {
                (0..8)
                    .map(|k| {
                        let a = f64::from(k) * std::f64::consts::FRAC_PI_4;
                        photon_astrometry::wcs::deproject(
                            [ra, dec],
                            offset * a.cos(),
                            offset * a.sin(),
                        )
                    })
                    .map(|[r, d]| (r, d))
                    .collect()
            };
            for (r, d) in centres {
                match attempt(r, d, scale) {
                    Ok(found) if found.0.pairs.len() >= SEARCH_MIN_PAIRS => {
                        if best
                            .as_ref()
                            .is_none_or(|b| found.0.pairs.len() > b.0.pairs.len())
                        {
                            best = Some(found);
                        }
                    }
                    Ok(found) => errors.push(format!(
                        "{scale:.2}\"/px: only {} pairs",
                        found.0.pairs.len()
                    )),
                    Err(e) => errors.push(format!("{scale:.2}\"/px: {e}")),
                }
            }
        }
        if let Some(b) = best {
            return Ok(b);
        }
    }
    Err(err(format!(
        "no image scale from {SCALE_MIN} to {SCALE_MAX}\"/px solved the field ({} tries; last: {})",
        errors.len(),
        errors.last().map_or("none", String::as_str)
    )))
}

/// The scales [`search_scale`] tries ("/px).
fn ladder() -> Vec<f64> {
    let mut scales = Vec::new();
    let mut s = SCALE_MIN;
    while s <= SCALE_MAX {
        scales.push(s);
        s *= SCALE_STEP;
    }
    scales
}

/// Largest cone fetched once for a whole scale search (degrees). Beyond it (the second ring of
/// centres at the widest scales, fields of tens of degrees) a cone holds hundreds of thousands
/// of stars at G ≤ 12, so those tries query their own cone.
const COVER_MAX_DEG: f64 = 15.0;

/// Catalogue cones fetched **once** for a scale search, without an offline pack: each try of
/// [`search_scale`] (up to 14 scales × 9 centres) takes its stars from the covering cone of its
/// depth and ring, filtered to its own circle, which gives exactly the stars a query of its own
/// circle would; the public services take 15–90 s per query (ADR-011).
struct Covering {
    cones: Vec<crate::gaia::Cone>,
    fetched: std::cell::RefCell<Vec<Option<std::result::Result<StarsFrom, String>>>>,
}

type StarsFrom = (Vec<photon_astrometry::CatalogStar>, String);

impl Covering {
    fn none() -> Covering {
        Covering {
            cones: Vec::new(),
            fetched: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Per ring of centres (the object, then eight centres around it) and per depth, the cone
    /// around the object holding every try's circle.
    fn for_search(ra: f64, dec: f64, half_diag: f64) -> Covering {
        let mut cones: Vec<crate::gaia::Cone> = Vec::new();
        for ring in 0..2 {
            let mut by_depth: Vec<(f64, f64)> = Vec::new();
            for scale in ladder() {
                let c = crate::gaia::Cone::for_field(
                    ra,
                    dec,
                    half_diag * scale / 3600.0 + POINTING_MARGIN_DEG,
                );
                let offset = if ring == 0 {
                    0.0
                } else {
                    half_diag * scale / 3600.0
                };
                let need = c.radius_deg + offset;
                if need > COVER_MAX_DEG {
                    continue; // this try queries its own cone
                }
                match by_depth.iter_mut().find(|(g, _)| *g == c.g_max) {
                    Some(e) => e.1 = e.1.max(need),
                    None => by_depth.push((c.g_max, need)),
                }
            }
            cones.extend(by_depth.into_iter().map(|(g_max, r)| crate::gaia::Cone {
                ra,
                dec,
                radius_deg: r + 1e-4,
                g_max,
            }));
        }
        let n = cones.len();
        Covering {
            cones,
            fetched: std::cell::RefCell::new(vec![None; n]),
        }
    }

    /// The smallest covering cone holding `cone`, if any.
    fn cover_of(&self, cone: &crate::gaia::Cone) -> Option<usize> {
        let fits = |k: &crate::gaia::Cone| {
            k.g_max == cone.g_max
                && photon_astrometry::wcs::separation_deg(k.ra, k.dec, cone.ra, cone.dec)
                    + cone.radius_deg
                    <= k.radius_deg
        };
        (0..self.cones.len())
            .filter(|&i| fits(&self.cones[i]))
            .min_by(|&a, &b| {
                self.cones[a]
                    .radius_deg
                    .total_cmp(&self.cones[b].radius_deg)
            })
    }

    /// The stars of `cone`: from the smallest covering cone that holds it, else a query. A
    /// covering cone that could not be fetched (a busy service: on 2026-11-30 a 10° cone
    /// missed the time limit while the pack build loaded the same service, and every try it
    /// covered failed with it) is not asked again, and its tries query their own cones.
    fn stars_in(&self, cone: crate::gaia::Cone) -> Result<StarsFrom> {
        let Some(i) = self.cover_of(&cone) else {
            return crate::gaia::stars_in(cone);
        };
        let mut fetched = self.fetched.borrow_mut();
        let all = fetched[i]
            .get_or_insert_with(|| crate::gaia::stars_in(self.cones[i]).map_err(|e| e.to_string()));
        match all {
            Err(_) => {
                drop(fetched);
                crate::gaia::stars_in(cone)
            }
            Ok((stars, source)) => Ok((
                stars
                    .iter()
                    .filter(|s| {
                        photon_astrometry::wcs::separation_deg(cone.ra, cone.dec, s.ra, s.dec)
                            <= cone.radius_deg
                    })
                    .copied()
                    .collect(),
                format!("{source} (one cone for the scale search)"),
            )),
        }
    }
}

/// Hypotheses of the blind search verified with the hinted solver, most voted first.
const BLIND_TRIES: usize = 10;

/// The quad index of the installed pack, built once per process (ADR-011).
static BLIND_INDEX: std::sync::Mutex<
    Option<(
        std::path::PathBuf,
        std::sync::Arc<photon_astrometry::blind::QuadIndex>,
    )>,
> = std::sync::Mutex::new(None);

fn blind_index() -> Result<std::sync::Arc<photon_astrometry::blind::QuadIndex>> {
    let pack = crate::gaia_pack::installed(0.0).ok_or_else(|| {
        err("blind plate solving needs the offline Gaia pack (Settings, Star catalogue; or \n             `epicphoton gaia-pack --install`)")
    })?;
    let path = crate::gaia_pack::pack_path(pack.g_max);
    if let Ok(c) = BLIND_INDEX.lock()
        && let Some((p, index)) = c.as_ref()
        && *p == path
    {
        return Ok(index.clone());
    }
    let index = std::sync::Arc::new(photon_astrometry::blind::QuadIndex::build(
        pack.all_stars()?,
    ));
    if let Ok(mut c) = BLIND_INDEX.lock() {
        *c = Some((path, index.clone()));
    }
    Ok(index)
}

/// No position and no scale: pointing hypotheses from quads of the image's brightest stars
/// against the pack's index, each verified by the hinted solver (as strict as a scale search).
fn blind_solve(
    attempt: &Attempt,
    pts: &[(f64, f64, f64)],
    w: usize,
    h: usize,
) -> Result<(
    photon_astrometry::Solution,
    Vec<photon_astrometry::CatalogStar>,
    String,
)> {
    let index = blind_index()?;
    let candidates = index.candidates(pts, w, h, (SCALE_MIN, SCALE_MAX));
    let mut last = String::from("no quad of the image matched the catalogue");
    for c in candidates.iter().take(BLIND_TRIES) {
        match attempt(c.ra, c.dec, c.scale_arcsec) {
            Ok(found) if found.0.pairs.len() >= SEARCH_MIN_PAIRS => {
                let source = format!("{} (blind: {} quads agreed)", found.2, c.votes);
                return Ok((found.0, found.1, source));
            }
            Ok(found) => last = format!("best hypothesis had {} pairs", found.0.pairs.len()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(err(format!(
        "blind plate solving found no position ({} hypotheses tried; {last})",
        candidates.len().min(BLIND_TRIES)
    )))
}

/// Measures the multipliers on `img` (linear RGB, before any white balance) near `hint`; a
/// `hint.scale_arcsec` of 0 means unknown: the scale is searched ([`search_scale`]).
pub fn calibrate(img: &ImageF32, hint: SkyHint) -> Result<PhotometricColour> {
    use photon_registration::{DetectOptions, analyze};
    let g = img.geometry;
    if g.channels != 3 {
        return Err(err("photometric colour calibration needs an RGB image"));
    }
    let (w, h) = (g.width as usize, g.height as usize);
    let lum = photon_processing::asinh::luminance(img);
    let (stars, metrics) = analyze(&lum, w, h, &DetectOptions::default());
    if stars.len() < MIN_COLOUR_STARS {
        return Err(err(format!(
            "only {} stars detected for plate solving",
            stars.len()
        )));
    }
    let pts: Vec<(f64, f64, f64)> = stars
        .iter()
        .take(SOLVE_STARS)
        .map(|s| (s.x, s.y, s.flux))
        .collect();
    let half_diag = 0.5 * ((w * w + h * h) as f64).sqrt();
    let covering = if hint.scale_arcsec > 0.0 || hint.blind {
        Covering::none()
    } else {
        Covering::for_search(hint.ra, hint.dec, half_diag)
    };
    let attempt = |ra: f64, dec: f64, scale: f64| {
        let radius = half_diag * scale / 3600.0 + POINTING_MARGIN_DEG;
        let (catalog, source) = covering.stars_in(crate::gaia::Cone::for_field(ra, dec, radius))?;
        let sol = solve(
            &pts,
            w,
            h,
            &catalog,
            Hint {
                ra,
                dec,
                scale_arcsec: scale,
            },
        )
        .map_err(|e| err(format!("plate solving failed: {e}")))?;
        Ok::<_, PhotonError>((sol, catalog, source))
    };
    let (sol, catalog, source) = if hint.blind {
        blind_solve(&attempt, &pts, w, h)?
    } else if hint.scale_arcsec > 0.0 {
        attempt(hint.ra, hint.dec, hint.scale_arcsec)?
    } else {
        search_scale(&attempt, hint.ra, hint.dec, half_diag)?
    };
    let clip: [f32; 3] =
        std::array::from_fn(|c| photon_processing::asinh::saturation_plateau(img.plane(c as u32)));
    let r = (2.0 * metrics.median_fwhm).clamp(3.0, 12.0);
    // Per star: the multipliers that would make its measured colour the expected one.
    let (mut kr, mut kb) = (Vec::new(), Vec::new());
    for &(ii, ci) in &sol.pairs {
        let c = &catalog[ci];
        let Some((er, eb)) = expected_ratios(f64::from(c.bp - c.rp)) else {
            continue;
        };
        let (x, y, _) = pts[ii];
        let Some([mr, mg, mb]) = aperture(img, x, y, r, &clip) else {
            continue;
        };
        kr.push(er / (mr / mg));
        kb.push(eb / (mb / mg));
    }
    if kr.len() < MIN_COLOUR_STARS {
        return Err(err(format!(
            "only {} Gaia stars usable for colour (need {MIN_COLOUR_STARS})",
            kr.len()
        )));
    }
    let (k_r, k_b) = (median(kr.clone()), median(kb.clone()));
    let scatter = |v: &[f64], k: f64| {
        let d: Vec<f64> = v.iter().map(|x| (x / k).log10().abs()).collect();
        1.4826 * median(d)
    };
    let [ra, dec] = sol.wcs.pixel_to_world(sol.wcs.crpix[0], sol.wcs.crpix[1]);
    Ok(PhotometricColour {
        catalog_stars: catalog.len(),
        catalog_source: source,
        solved_pairs: sol.pairs.len(),
        rms_px: sol.rms_px,
        scale_arcsec: sol.scale_arcsec,
        hint_offset_deg: sol.hint_offset_deg,
        centre: [ra, dec],
        colour_stars: kr.len(),
        multipliers: [k_r, 1.0, k_b],
        scatter: [scatter(&kr, k_r), scatter(&kb, k_b)],
    })
}

#[cfg(test)]
mod covering_tests {
    use super::*;

    /// Every try centred on the object, and every other try within `COVER_MAX_DEG` of it, is
    /// served by a covering cone of its depth: a few queries instead of one per try.
    #[test]
    fn a_scale_search_needs_one_query_per_depth_and_ring() {
        for (ra, dec, half_diag) in [
            (83.8, -5.4, 2386.0),
            (10.7, 41.3, 3100.0),
            (0.2, 89.0, 1800.0),
        ] {
            let cov = Covering::for_search(ra, dec, half_diag);
            assert!(cov.cones.len() <= 6, "{:?}", cov.cones);
            let (mut served, mut own) = (0, 0);
            for scale in ladder() {
                let radius = half_diag * scale / 3600.0 + POINTING_MARGIN_DEG;
                let offset = half_diag * scale / 3600.0;
                let mut centres = vec![[ra, dec]];
                centres.extend((0..8).map(|k| {
                    let a = f64::from(k) * std::f64::consts::FRAC_PI_4;
                    photon_astrometry::wcs::deproject([ra, dec], offset * a.cos(), offset * a.sin())
                }));
                for (i, [r, d]) in centres.into_iter().enumerate() {
                    let c = crate::gaia::Cone::for_field(r, d, radius);
                    let need = c.radius_deg + if i == 0 { 0.0 } else { offset };
                    match cov.cover_of(&c) {
                        Some(k) => {
                            served += 1;
                            assert_eq!(cov.cones[k].g_max, c.g_max);
                        }
                        None => {
                            assert!(i > 0, "a try centred on the object queried its own cone");
                            own += 1;
                            assert!(need > COVER_MAX_DEG - 1e-3, "try at {need:.2}° not covered");
                        }
                    }
                }
            }
            // 14 scales x 9 centres; the own queries are second-ring tries over 15 deg.
            assert_eq!(served + own, 126);
            assert!(served >= 14, "{served} served, {own} own queries");
        }
    }
}
