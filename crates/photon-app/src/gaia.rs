//! Gaia DR3 stars around a sky position (ADR-010), fetched on demand from public TAP
//! services and cached on disk. Only the field's coordinates leave the machine, never an
//! image. Services, in order: GAVO Heidelberg (`gaia.dr3lite`), then AIP Potsdam
//! (`gaiadr3.gaia_source`). The ESA archive's former TAP address answered with a web page
//! when this was written (2026-11-29), and VizieR did not answer from the test machine.

use photon_astrometry::CatalogStar;
use photon_core::{PhotonError, Result};
use std::path::PathBuf;
use std::time::Duration;

/// One cone: centre and radius (degrees), faintest G magnitude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cone {
    pub ra: f64,
    pub dec: f64,
    pub radius_deg: f64,
    pub g_max: f64,
}

impl Cone {
    /// A cone over a field of `radius_deg`, with a depth that keeps a few thousand stars:
    /// G ≤ 12 for wide fields, 14 below 1.5°, 15 below 0.5°.
    pub fn for_field(ra: f64, dec: f64, radius_deg: f64) -> Cone {
        let g_max = if radius_deg > 1.5 {
            12.0
        } else if radius_deg > 0.5 {
            14.0
        } else {
            15.0
        };
        Cone {
            ra,
            dec,
            radius_deg: radius_deg.min(10.0),
            g_max,
        }
    }
}

/// Where queried cones are kept (`%APPDATA%\EpicPhoton\gaia`, else the temp folder).
pub(crate) fn cache_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("EpicPhoton")
        .join("gaia")
}

/// Row limit of a cone query; an answer that reaches it is refused (it may be cut).
const CONE_MAXREC: usize = 300_000;

const SERVICES: [(&str, &str, &str); 2] = [
    (
        "https://dc.zah.uni-heidelberg.de/tap/sync",
        "gaia.dr3lite",
        "GAVO Heidelberg",
    ),
    (
        "https://gaia.aip.de/tap/sync",
        "gaiadr3.gaia_source",
        "AIP Potsdam",
    ),
];

/// Stars in `cone`, from the cache or a TAP service; with the source used.
pub fn stars_in(cone: Cone) -> Result<(Vec<CatalogStar>, String)> {
    // The offline pack, when one is installed that reaches the cone's depth (ADR-011).
    if let Some(pack) = crate::gaia_pack::installed(cone.g_max) {
        return Ok((
            pack.stars_in(&cone)?,
            format!("offline pack G ≤ {}", pack.g_max),
        ));
    }
    let name = format!(
        "{:.3}_{:+.3}_{:.3}_{:.1}.csv",
        cone.ra, cone.dec, cone.radius_deg, cone.g_max
    );
    let path = cache_dir().join(&name);
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(stars) = parse_csv(&text)
    {
        return Ok((stars, format!("cache {}", path.display())));
    }
    let mut errors = Vec::new();
    for (url, table, who) in SERVICES {
        let query = format!(
            "SELECT ra, dec, phot_g_mean_mag, phot_bp_mean_mag, phot_rp_mean_mag FROM {table} \
             WHERE 1=CONTAINS(POINT('ICRS', ra, dec), CIRCLE('ICRS', {:.6}, {:.6}, {:.4})) \
             AND phot_g_mean_mag < {:.1}",
            cone.ra, cone.dec, cone.radius_deg, cone.g_max
        );
        // Same transport as the pack build: 600 s limit, server errors retried.
        match tap(url, &query, CONE_MAXREC as u64) {
            Ok(text) => match parse_csv(&text) {
                // At the row limit the answer may be cut: never use a partial cone.
                Ok(stars) if stars.len() >= CONE_MAXREC => errors.push(format!(
                    "{who}: {} stars reach the row limit (cone of {:.2}° at G < {:.1}); \
                     a smaller field or an offline pack is needed",
                    stars.len(),
                    cone.radius_deg,
                    cone.g_max
                )),
                Ok(stars) => {
                    // Atomic: a temporary sibling, then renamed.
                    let _ = std::fs::create_dir_all(cache_dir());
                    let tmp = path.with_extension("tmp");
                    if std::fs::write(&tmp, &text).is_ok() {
                        let _ = std::fs::rename(&tmp, &path);
                    }
                    return Ok((stars, who.to_string()));
                }
                Err(e) => errors.push(format!("{who}: {e}")),
            },
            Err(e) => errors.push(format!("{who}: {e}")),
        }
    }
    Err(PhotonError::InvalidParameter(format!(
        "Gaia catalogue unavailable ({}); check the internet connection",
        errors.join("; ")
    )))
}

/// Waits before the second and third try of a query that met a server error (5xx) or a cut
/// connection: GAVO answered 500 once in a 30-query download and 200 to the same query a
/// minute later (2026-11-30). Client errors (4xx, e.g. a statement timeout) are not retried.
const RETRY_WAITS: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(30)];

/// The whole text of an answer. Not `Response::into_string`, which refuses answers above
/// 10 MB (a 188 000-star slice is about 12 MB); the size is bounded by `MAXREC` rows.
fn body(r: ureq::Response) -> std::io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    r.into_reader().read_to_string(&mut text)?;
    Ok(text)
}

/// One synchronous ADQL query on one service, answered as CSV.
fn tap(url: &str, query: &str, maxrec: u64) -> std::result::Result<String, String> {
    let max = maxrec.to_string();
    let mut waits = RETRY_WAITS.iter();
    loop {
        let answer = ureq::post(url)
            .timeout(Duration::from_secs(600))
            .set("User-Agent", "EpicPhoton")
            .send_form(&[
                ("REQUEST", "doQuery"),
                ("LANG", "ADQL"),
                ("FORMAT", "csv"),
                ("RESPONSEFORMAT", "csv"),
                ("MAXREC", &max),
                ("QUERY", query),
            ]);
        let transient = match &answer {
            Err(ureq::Error::Status(code, _)) => *code >= 500,
            Err(ureq::Error::Transport(_)) => true,
            Ok(_) => false,
        };
        match (answer, transient, waits.next()) {
            (Err(_), true, Some(wait)) => std::thread::sleep(*wait),
            (answer, ..) => {
                return body(answer.map_err(|e| e.to_string())?).map_err(|e| e.to_string());
            }
        }
    }
}

fn count_on(url: &str, table: &str, filter: &str) -> std::result::Result<usize, String> {
    let t = tap(
        url,
        &format!("SELECT COUNT(*) AS n FROM {table} WHERE {filter}"),
        10,
    )?;
    t.lines()
        .nth(1)
        .and_then(|l| l.trim().trim_matches('"').parse::<usize>().ok())
        .ok_or_else(|| {
            format!(
                "unreadable count: {}",
                t.chars().take(160).collect::<String>()
            )
        })
}

/// Number of stars matching an ADQL `filter`, from the first service that answers.
pub(crate) fn count(filter: &str) -> Result<usize> {
    let mut errors = Vec::new();
    for (url, table, who) in SERVICES {
        match count_on(url, table, filter) {
            Ok(n) => return Ok(n),
            Err(e) => errors.push(format!("{who}: {e}")),
        }
    }
    Err(PhotonError::InvalidParameter(format!(
        "Gaia catalogue unavailable ({}); check the internet connection",
        errors.join("; ")
    )))
}

/// The stars matching an ADQL `filter` (on `ra`, `dec`, `phot_g_mean_mag`) as CSV, from the
/// first service that answers **completely**: the rows are counted first on that service and
/// an answer with another number of rows (a row limit, a cut connection) is refused.
pub(crate) fn query_complete(filter: &str) -> Result<(String, usize)> {
    let mut errors = Vec::new();
    for (url, table, who) in SERVICES {
        let count = match count_on(url, table, filter) {
            Ok(c) => c,
            Err(e) => {
                errors.push(format!("{who}: {e}"));
                continue;
            }
        };
        let query = format!(
            "SELECT ra, dec, phot_g_mean_mag, phot_bp_mean_mag, phot_rp_mean_mag FROM {table} \
             WHERE {filter}"
        );
        match tap(url, &query, count as u64 + 1).map(|t| (parse_csv(&t).map(|s| s.len()), t)) {
            Ok((Ok(n), text)) if n == count => return Ok((text, count)),
            Ok((Ok(n), _)) => errors.push(format!("{who}: {n} rows received, {count} expected")),
            Ok((Err(e), _)) | Err(e) => errors.push(format!("{who}: {e}")),
        }
    }
    Err(PhotonError::InvalidParameter(format!(
        "Gaia catalogue unavailable ({}); check the internet connection",
        errors.join("; ")
    )))
}

/// CSV with a header naming the five columns; empty magnitudes become NaN.
pub(crate) fn parse_csv(text: &str) -> std::result::Result<Vec<CatalogStar>, String> {
    let mut lines = text.lines();
    let head: Vec<String> = lines
        .next()
        .ok_or("empty answer")?
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_ascii_lowercase())
        .collect();
    let col = |n: &str| {
        head.iter()
            .position(|h| h == n)
            .ok_or_else(|| format!("no column {n} in the answer"))
    };
    let (ra, dec, g, bp, rp) = (
        col("ra")?,
        col("dec")?,
        col("phot_g_mean_mag")?,
        col("phot_bp_mean_mag")?,
        col("phot_rp_mean_mag")?,
    );
    let mut out = Vec::new();
    for l in lines {
        let f: Vec<&str> = l.split(',').collect();
        let num = |i: usize| f.get(i).and_then(|v| v.trim().parse::<f64>().ok());
        if let (Some(r), Some(d), Some(gm)) = (num(ra), num(dec), num(g)) {
            out.push(CatalogStar {
                ra: r,
                dec: d,
                g: gm as f32,
                bp: num(bp).map_or(f32::NAN, |v| v as f32),
                rp: num(rp).map_or(f32::NAN, |v| v as f32),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tap_csv_with_missing_magnitudes() {
        let text = "ra,dec,phot_g_mean_mag,phot_bp_mean_mag,phot_rp_mean_mag\n\
                    38.16,61.73,7.33,7.50,7.01\n\
                    38.17,61.45,7.78,,\n";
        let s = parse_csv(text).unwrap();
        assert_eq!(s.len(), 2);
        assert!((s[0].bp - 7.50).abs() < 1e-6 && s[1].bp.is_nan());
        assert!(parse_csv("ra,dec\n1,2\n").is_err());
        let c = Cone::for_field(10.0, 41.0, 2.0);
        assert_eq!(c.g_max, 12.0);
        assert_eq!(Cone::for_field(10.0, 41.0, 0.3).g_max, 15.0);
    }
}
