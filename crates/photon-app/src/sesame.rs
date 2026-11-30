//! Object name → sky position with the CDS Sesame name resolver (ADR-011), for images whose
//! headers carry no pointing (camera RAW). Only the name leaves the machine, never an image or
//! a path; answers are cached in `%APPDATA%\EpicPhoton\sesame.json`. Services: CDS Strasbourg,
//! then its Harvard mirror. Sesame searches SIMBAD, NED and VizieR in that order.

use photon_core::{PhotonError, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

const SERVICES: [(&str, &str); 2] = [
    (
        "https://cds.unistra.fr/cgi-bin/nph-sesame/-o/SNV?",
        "CDS Strasbourg",
    ),
    (
        "https://vizier.cfa.harvard.edu/viz-bin/nph-sesame/-o/SNV?",
        "CDS mirror (Harvard)",
    ),
];

fn cache_path() -> PathBuf {
    crate::gaia::cache_dir()
        .parent()
        .map(|p| p.join("sesame.json"))
        .unwrap_or_else(|| PathBuf::from("sesame.json"))
}

/// The cache key of a name: case and inner spacing ignored ("m 42" = "M42").
fn key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

/// The first `%J ra dec` line of a Sesame plain-text answer (J2000, degrees).
fn parse(text: &str) -> Option<(f64, f64)> {
    text.lines().find_map(|l| {
        let mut f = l.strip_prefix("%J ")?.split_whitespace();
        let ra = f.next()?.parse::<f64>().ok()?;
        let dec = f.next()?.parse::<f64>().ok()?;
        ((0.0..360.0).contains(&ra) && (-90.0..=90.0).contains(&dec)).then_some((ra, dec))
    })
}

/// RA and Dec (degrees, J2000) of a named object, with where they came from.
pub fn resolve(name: &str) -> Result<((f64, f64), String)> {
    let k = key(name);
    if k.is_empty() {
        return Err(PhotonError::InvalidParameter("empty object name".into()));
    }
    let path = cache_path();
    let mut cache: BTreeMap<String, (f64, f64)> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if let Some(p) = cache.get(&k) {
        return Ok((*p, format!("cache {}", path.display())));
    }
    let mut errors = Vec::new();
    for (url, who) in SERVICES {
        // The name is the query string, percent-encoded.
        let q: String = k
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        match ureq::get(&format!("{url}{q}"))
            .timeout(Duration::from_secs(30))
            .set("User-Agent", "EpicPhoton")
            .call()
            .map_err(|e| e.to_string())
            .and_then(|r| r.into_string().map_err(|e| e.to_string()))
        {
            Ok(text) => match parse(&text) {
                Some(p) => {
                    cache.insert(k, p);
                    if let Ok(json) = serde_json::to_vec_pretty(&cache) {
                        let tmp = path.with_extension("tmp");
                        if std::fs::create_dir_all(path.parent().unwrap_or(&path)).is_ok()
                            && std::fs::write(&tmp, json).is_ok()
                        {
                            let _ = std::fs::rename(&tmp, &path);
                        }
                    }
                    return Ok((p, who.to_string()));
                }
                None => {
                    return Err(PhotonError::InvalidParameter(format!(
                        "object \"{name}\" not known to Sesame (SIMBAD, NED, VizieR); \
                         give a catalogue name such as M42 or NGC 1976"
                    )));
                }
            },
            Err(e) => errors.push(format!("{who}: {e}")),
        }
    }
    Err(PhotonError::InvalidParameter(format!(
        "name resolver unavailable ({}); check the internet connection",
        errors.join("; ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_j2000_line_and_normalises_names() {
        let text = "# M42\t#Q123\n#=Sc=Simbad (via url):    1\n%@ 1234\n\
                    %J 083.82208 -05.39111 = 05:35:17.30 -05:23:28.0\n%J.E [...]\n";
        let (ra, dec) = parse(text).unwrap();
        assert!((ra - 83.82208).abs() < 1e-9 && (dec + 5.39111).abs() < 1e-9);
        assert!(parse("#! *** Nothing found ***\n").is_none());
        assert_eq!(key("  ngc   1976 "), "NGC 1976");
        assert_eq!(key("m42"), "M42");
    }
}
