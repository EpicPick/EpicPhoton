//! Expected colours of stars from their Gaia BP − RP (ADR-010), for photometric colour
//! calibration.
//!
//! - Effective temperature from the observed colour, Mucciarelli & Bellazzini (2020, RNAAS 4,
//!   52), dwarfs: `θ = 0.4929 + 0.5092 C − 0.0353 C²`, `T = 5040 / θ`, valid for
//!   0.39 ≤ C ≤ 1.50 (F to K stars); outside, no estimate. Reddening is part of both the
//!   Gaia colour and the image's, so the comparison needs no extinction correction: the
//!   temperature is only a way to turn a colour index into a spectrum.
//! - The star's light as a black body at that temperature, through the CIE 1931 2° colour
//!   matching functions (multi-lobe Gaussian fit of Wyman, Sloan & Shirley 2013, JCGT 2, 1),
//!   to XYZ, then linear sRGB (IEC 61966-2-1 matrix).
//! - The white reference is the Sun (BP − RP = 0.82, G2V): a solar-type star renders white.

/// Valid colour range of the temperature relation.
pub const BP_RP_RANGE: (f64, f64) = (0.39, 1.50);
/// BP − RP of the Sun (Casagrande & VandenBerg 2018).
pub const SUN_BP_RP: f64 = 0.82;

/// Effective temperature (K) of a dwarf of observed colour `bp_rp`; `None` outside
/// [`BP_RP_RANGE`].
pub fn teff_from_bp_rp(bp_rp: f64) -> Option<f64> {
    if !(BP_RP_RANGE.0..=BP_RP_RANGE.1).contains(&bp_rp) {
        return None;
    }
    let theta = 0.4929 + 0.5092 * bp_rp - 0.0353 * bp_rp * bp_rp;
    Some(5040.0 / theta)
}

fn lobe(l: f64, mu: f64, s1: f64, s2: f64) -> f64 {
    let t = (l - mu) / if l < mu { s1 } else { s2 };
    (-0.5 * t * t).exp()
}

/// CIE 1931 2° colour matching functions at `l` nm (Wyman et al. 2013 multi-lobe fit).
fn cmf(l: f64) -> [f64; 3] {
    let x = 1.056 * lobe(l, 599.8, 37.9, 31.0) + 0.362 * lobe(l, 442.0, 16.0, 26.7)
        - 0.065 * lobe(l, 501.1, 20.4, 26.2);
    let y = 0.821 * lobe(l, 568.8, 46.9, 40.5) + 0.286 * lobe(l, 530.9, 16.3, 31.1);
    let z = 1.217 * lobe(l, 437.0, 11.8, 36.0) + 0.681 * lobe(l, 459.0, 26.0, 13.8);
    [x, y, z]
}

/// Linear sRGB of a black body at `t` K (arbitrary scale), integrated 380–780 nm in 1 nm
/// steps.
pub fn blackbody_srgb(t: f64) -> [f64; 3] {
    const C2: f64 = 1.438_776_9e7; // nm·K
    let mut xyz = [0f64; 3];
    for i in 380..=780 {
        let l = f64::from(i);
        let b = l.powi(-5) / ((C2 / (l * t)).exp() - 1.0);
        let c = cmf(l);
        for k in 0..3 {
            xyz[k] += b * c[k];
        }
    }
    let [x, y, z] = xyz;
    [
        3.2406 * x - 1.5372 * y - 0.4986 * z,
        -0.9689 * x + 1.8758 * y + 0.0415 * z,
        0.0557 * x - 0.2040 * y + 1.0570 * z,
    ]
}

/// Expected `(R/G, B/G)` of a star of colour `bp_rp`, relative to the Sun's (so a solar-type
/// star gives (1, 1)); `None` outside [`BP_RP_RANGE`].
pub fn expected_ratios(bp_rp: f64) -> Option<(f64, f64)> {
    let sun = blackbody_srgb(teff_from_bp_rp(SUN_BP_RP)?);
    let s = blackbody_srgb(teff_from_bp_rp(bp_rp)?);
    Some((
        s[0] / s[1] / (sun[0] / sun[1]),
        s[2] / s[1] / (sun[2] / sun[1]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperatures_and_colours_are_physical() {
        // The Sun's colour gives about its temperature (5772 K) within the relation's scatter.
        let t = teff_from_bp_rp(SUN_BP_RP).unwrap();
        assert!((t - 5772.0).abs() < 150.0, "{t}");
        assert!(teff_from_bp_rp(0.2).is_none() && teff_from_bp_rp(2.0).is_none());
        // Hotter is bluer, cooler is redder, the Sun is white.
        let (r_sun, b_sun) = expected_ratios(SUN_BP_RP).unwrap();
        assert!((r_sun - 1.0).abs() < 1e-12 && (b_sun - 1.0).abs() < 1e-12);
        let (r_f, b_f) = expected_ratios(0.45).unwrap();
        let (r_k, b_k) = expected_ratios(1.45).unwrap();
        assert!(r_f < 1.0 && b_f > 1.0, "F star {r_f} {b_f}");
        assert!(r_k > 1.0 && b_k < 1.0, "K star {r_k} {b_k}");
        // A 6504 K black body is close to sRGB white (D65 is not a black body: within 10 %).
        let d = blackbody_srgb(6504.0);
        assert!(
            (d[0] / d[1] - 1.0).abs() < 0.1 && (d[2] / d[1] - 1.0).abs() < 0.1,
            "{d:?}"
        );
    }
}
