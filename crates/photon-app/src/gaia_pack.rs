//! Offline Gaia DR3 pack (ADR-011): every star brighter than a G limit (12 by default), so
//! wide fields can be solved and calibrated without a network, and a field with no header
//! scale can be searched over many scales without a query per try.
//!
//! **Download** (`epicphoton gaia-pack`, started by the user, never silently): the sky is
//! fetched in **magnitude slices** from the TAP services of [`crate::gaia`] (coordinates and
//! magnitudes, public data): the services index G, while declination bands of the whole sky
//! timed out on both (2026-11-29). Slices are halved until each holds at most 300 000 stars;
//! each is counted first and its answer must hold exactly that many rows, so a service's row
//! limit can never truncate the pack silently. Answers are kept as CSV in `pack/slices-g*/`
//! (atomic writes): an interrupted download resumes where it stopped.
//!
//! **Format** (`*.epgaia`, little-endian, version 1): an 8-byte magic `EPGAIA\0\x01`, the G limit
//! (f32), the zone count (u32), the star count (u64); then one `(first star, count)` u32 pair
//! per zone; then 14-byte records sorted by zone, then by G: RA and Dec as fixed point
//! (u32: `ra · 2³² / 360`, `(dec + 90) · 2³² / 180`, about 0.3 mas), G, BP, RP in
//! millimagnitudes (i16, `i16::MIN` when absent). **Zones**: declination bands of
//! [`ZONE_DEG`], each cut in RA into bins about as wide on the sky (fewer near the poles), so
//! a cone reads only the zones it touches.

use crate::gaia::Cone;
use photon_astrometry::CatalogStar;
use photon_core::{PhotonError, Result};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"EPGAIA\0\x01";
const HEADER: usize = 8 + 4 + 4 + 8;
const RECORD: usize = 14;
/// Zone height and target width (degrees).
const ZONE_DEG: f64 = 2.0;

fn err(msg: impl Into<String>) -> PhotonError {
    PhotonError::InvalidParameter(msg.into())
}

/// Zone layout: per band, its first zone index and its number of RA bins.
fn layout() -> Vec<(u32, u32)> {
    let bands = (180.0 / ZONE_DEG).round() as usize;
    let mut out = Vec::with_capacity(bands);
    let mut first = 0u32;
    for b in 0..bands {
        let mid = -90.0 + (b as f64 + 0.5) * ZONE_DEG;
        let bins = ((360.0 * mid.to_radians().cos() / ZONE_DEG).round() as u32).max(1);
        out.push((first, bins));
        first += bins;
    }
    out
}

fn band_of(dec: f64) -> usize {
    let bands = (180.0 / ZONE_DEG).round() as usize;
    (((dec + 90.0) / ZONE_DEG).floor().max(0.0) as usize).min(bands - 1)
}

fn zone_of(layout: &[(u32, u32)], ra: f64, dec: f64) -> u32 {
    let (first, bins) = layout[band_of(dec)];
    let bin = ((ra.rem_euclid(360.0) / 360.0 * f64::from(bins)).floor() as u32).min(bins - 1);
    first + bin
}

/// Zones a cone may touch (a superset; stars are filtered by distance afterwards).
fn zones_for(layout: &[(u32, u32)], cone: &Cone) -> Vec<u32> {
    let r = cone.radius_deg;
    let (lo, hi) = (cone.dec - r, cone.dec + r);
    let mut out = Vec::new();
    let (b0, b1) = (band_of(lo.max(-90.0)), band_of(hi.min(90.0)));
    for (b, &(first, bins)) in layout.iter().enumerate().take(b1 + 1).skip(b0) {
        let edge = (-90.0 + b as f64 * ZONE_DEG)
            .abs()
            .max((-90.0 + (b + 1) as f64 * ZONE_DEG).abs());
        // RA half-width of the cone at the band's most polar edge.
        let cos = edge.min(89.999).to_radians().cos();
        let half = if lo <= -90.0 || hi >= 90.0 || r / cos >= 180.0 {
            180.0
        } else {
            r / cos
        };
        if half >= 180.0 {
            out.extend(first..first + bins);
            continue;
        }
        let w = 360.0 / f64::from(bins);
        let a = ((cone.ra - half) / w).floor() as i64;
        let z = ((cone.ra + half) / w).floor() as i64;
        let mut seen = std::collections::BTreeSet::new();
        for k in a..=z {
            seen.insert(k.rem_euclid(i64::from(bins)) as u32);
        }
        out.extend(seen.into_iter().map(|k| first + k));
    }
    out
}

fn mmag(v: f32) -> i16 {
    if v.is_finite() {
        (v * 1000.0).round().clamp(-32000.0, 32000.0) as i16
    } else {
        i16::MIN
    }
}

fn from_mmag(v: i16) -> f32 {
    if v == i16::MIN {
        f32::NAN
    } else {
        f32::from(v) / 1000.0
    }
}

/// Writes `stars` as a pack at `path` (temporary sibling, then renamed).
pub fn write_pack(path: &Path, g_max: f32, stars: &[CatalogStar]) -> Result<()> {
    let lay = layout();
    let zones = lay.last().map_or(0, |(f, b)| (f + b) as usize);
    let mut keyed: Vec<(u32, &CatalogStar)> = stars
        .iter()
        .filter(|s| s.ra.is_finite() && s.dec.is_finite() && s.g.is_finite())
        .map(|s| (zone_of(&lay, s.ra, s.dec), s))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.g.total_cmp(&b.1.g)));
    let mut index = vec![(0u32, 0u32); zones];
    for (i, (z, _)) in keyed.iter().enumerate() {
        let e = &mut index[*z as usize];
        if e.1 == 0 {
            e.0 = u32::try_from(i).map_err(|_| err("too many stars for one pack"))?;
        }
        e.1 += 1;
    }
    let mut buf = Vec::with_capacity(HEADER + zones * 8 + keyed.len() * RECORD);
    buf.extend_from_slice(MAGIC);
    buf.extend_from_slice(&g_max.to_le_bytes());
    buf.extend_from_slice(&(zones as u32).to_le_bytes());
    buf.extend_from_slice(&(keyed.len() as u64).to_le_bytes());
    for (f, c) in &index {
        buf.extend_from_slice(&f.to_le_bytes());
        buf.extend_from_slice(&c.to_le_bytes());
    }
    for (_, s) in &keyed {
        let ra = (s.ra.rem_euclid(360.0) / 360.0 * 4_294_967_296.0)
            .floor()
            .min(4_294_967_295.0);
        let dec = ((s.dec + 90.0) / 180.0 * 4_294_967_296.0)
            .floor()
            .clamp(0.0, 4_294_967_295.0);
        buf.extend_from_slice(&(ra as u32).to_le_bytes());
        buf.extend_from_slice(&(dec as u32).to_le_bytes());
        buf.extend_from_slice(&mmag(s.g).to_le_bytes());
        buf.extend_from_slice(&mmag(s.bp).to_le_bytes());
        buf.extend_from_slice(&mmag(s.rp).to_le_bytes());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| PhotonError::io(dir, e))?;
    }
    let tmp = path.with_extension("epgaia.tmp");
    std::fs::write(&tmp, &buf).map_err(|e| PhotonError::io(&tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| PhotonError::io(path, e))?;
    Ok(())
}

/// An opened pack: its G limit and zone index (the records stay on disk).
pub struct Pack {
    path: PathBuf,
    pub g_max: f32,
    pub stars: u64,
    index: Vec<(u32, u32)>,
}

impl Pack {
    /// Opens and validates a pack: magic, zone count, and every zone inside the file.
    pub fn open(path: &Path) -> Result<Pack> {
        let mut f = std::fs::File::open(path).map_err(|e| PhotonError::io(path, e))?;
        let len = f.metadata().map_err(|e| PhotonError::io(path, e))?.len();
        let bad = |why: &str| err(format!("{}: not a valid Gaia pack ({why})", path.display()));
        let mut head = [0u8; HEADER];
        f.read_exact(&mut head).map_err(|_| bad("too short"))?;
        if &head[..8] != MAGIC {
            return Err(bad("unknown format or version"));
        }
        let g_max = f32::from_le_bytes(head[8..12].try_into().unwrap_or_default());
        let zones = u32::from_le_bytes(head[12..16].try_into().unwrap_or_default()) as usize;
        let stars = u64::from_le_bytes(head[16..24].try_into().unwrap_or_default());
        let lay = layout();
        if zones != lay.last().map_or(0, |(a, b)| (a + b) as usize) {
            return Err(bad("zone layout differs"));
        }
        let expected = (zones as u64)
            .checked_mul(8)
            .and_then(|i| {
                stars
                    .checked_mul(RECORD as u64)
                    .and_then(|r| r.checked_add(i))
            })
            .and_then(|v| v.checked_add(HEADER as u64))
            .ok_or_else(|| bad("sizes overflow"))?;
        if expected != len {
            return Err(bad("file length does not match its header"));
        }
        let mut raw = vec![0u8; zones * 8];
        f.read_exact(&mut raw).map_err(|_| bad("truncated index"))?;
        let index: Vec<(u32, u32)> = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                (
                    u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                )
            })
            .collect();
        if index
            .iter()
            .any(|(a, c)| u64::from(*a) + u64::from(*c) > stars)
        {
            return Err(bad("a zone points outside the records"));
        }
        Ok(Pack {
            path: path.to_owned(),
            g_max,
            stars,
            index,
        })
    }

    /// Every star of the pack (blind solving indexes the whole sky).
    pub fn all_stars(&self) -> Result<Vec<CatalogStar>> {
        let io = |e| PhotonError::io(&self.path, e);
        let mut f = std::fs::File::open(&self.path).map_err(io)?;
        let base = (HEADER + self.index.len() * 8) as u64;
        f.seek(SeekFrom::Start(base)).map_err(io)?;
        let n = usize::try_from(self.stars).map_err(|_| err("pack too large for memory"))?;
        let mut buf = vec![
            0u8;
            n.checked_mul(RECORD)
                .ok_or_else(|| err("pack size overflow"))?
        ];
        f.read_exact(&mut buf).map_err(io)?;
        Ok(buf
            .as_chunks::<RECORD>()
            .0
            .iter()
            .map(|r| CatalogStar {
                ra: f64::from(u32::from_le_bytes([r[0], r[1], r[2], r[3]])) / 4_294_967_296.0
                    * 360.0,
                dec: f64::from(u32::from_le_bytes([r[4], r[5], r[6], r[7]])) / 4_294_967_296.0
                    * 180.0
                    - 90.0,
                g: from_mmag(i16::from_le_bytes([r[8], r[9]])),
                bp: from_mmag(i16::from_le_bytes([r[10], r[11]])),
                rp: from_mmag(i16::from_le_bytes([r[12], r[13]])),
            })
            .collect())
    }

    /// Stars of the cone at or brighter than its G limit.
    pub fn stars_in(&self, cone: &Cone) -> Result<Vec<CatalogStar>> {
        let lay = layout();
        let io = |e| PhotonError::io(&self.path, e);
        let mut f = std::fs::File::open(&self.path).map_err(io)?;
        let base = (HEADER + self.index.len() * 8) as u64;
        let mut out = Vec::new();
        let mut buf = Vec::new();
        for z in zones_for(&lay, cone) {
            let (first, count) = self.index[z as usize];
            if count == 0 {
                continue;
            }
            f.seek(SeekFrom::Start(base + u64::from(first) * RECORD as u64))
                .map_err(io)?;
            buf.resize(count as usize * RECORD, 0);
            f.read_exact(&mut buf).map_err(io)?;
            for r in buf.as_chunks::<RECORD>().0 {
                let g = from_mmag(i16::from_le_bytes([r[8], r[9]]));
                if f64::from(g) > cone.g_max {
                    break; // sorted by G within the zone
                }
                let ra = f64::from(u32::from_le_bytes([r[0], r[1], r[2], r[3]])) / 4_294_967_296.0
                    * 360.0;
                let dec = f64::from(u32::from_le_bytes([r[4], r[5], r[6], r[7]])) / 4_294_967_296.0
                    * 180.0
                    - 90.0;
                if photon_astrometry::wcs::separation_deg(cone.ra, cone.dec, ra, dec)
                    <= cone.radius_deg
                {
                    out.push(CatalogStar {
                        ra,
                        dec,
                        g,
                        bp: from_mmag(i16::from_le_bytes([r[10], r[11]])),
                        rp: from_mmag(i16::from_le_bytes([r[12], r[13]])),
                    });
                }
            }
        }
        Ok(out)
    }
}

/// Folder of the pack and of its download (`%APPDATA%\EpicPhoton\gaia\pack`).
pub fn pack_dir() -> PathBuf {
    crate::gaia::cache_dir().join("pack")
}

/// The pack file for a G limit.
pub fn pack_path(g_max: f32) -> PathBuf {
    pack_dir().join(format!("gaia-dr3-g{g_max:.0}.epgaia"))
}

/// The installed pack that reaches `g_max`, if any (the shallowest such one).
pub fn installed(g_max: f64) -> Option<Pack> {
    crate::gaia_embedded::ensure();
    let mut packs: Vec<Pack> = std::fs::read_dir(pack_dir())
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "epgaia"))
        .filter_map(|e| Pack::open(&e.path()).ok())
        .filter(|p| f64::from(p.g_max) >= g_max)
        .collect();
    packs.sort_by(|a, b| a.g_max.total_cmp(&b.g_max));
    packs.into_iter().next()
}

/// Progress of a pack download: bands done, bands in all, stars so far, what happens now.
pub type Progress<'a> = &'a mut dyn FnMut(usize, usize, usize, &str);

/// Downloads the stars at or brighter than `g_max` (band by band, resumable) and writes the
/// pack; returns its path and star count.
pub fn download(g_max: f32, progress: Progress) -> Result<(PathBuf, usize)> {
    let dir = pack_dir().join(format!("slices-g{g_max:.0}"));
    std::fs::create_dir_all(&dir).map_err(|e| PhotonError::io(&dir, e))?;
    // Magnitude slices, halved until each holds at most SLICE_STARS (counts are fast).
    let mut todo: Vec<(f64, f64)> = vec![(-5.0, 8.0)];
    let mut m = 8.0;
    while m < f64::from(g_max) {
        let next = (m + 1.0).min(f64::from(g_max));
        todo.push((m, next));
        m = next;
    }
    todo.reverse();
    let mut slices = Vec::new();
    while let Some((lo, hi)) = todo.pop() {
        let file = dir.join(format!("g{lo:06.3}-{hi:06.3}.csv"));
        if file.exists() {
            slices.push((lo, hi, file));
            continue;
        }
        let count = crate::gaia::count(&slice_filter(lo, hi))?;
        progress(
            slices.len(),
            slices.len() + todo.len() + 1,
            0,
            &format!("G {lo:.3}–{hi:.3}: {count} stars"),
        );
        if count > SLICE_STARS && hi - lo > 0.002 {
            let mid = 0.5 * (lo + hi);
            todo.push((mid, hi));
            todo.push((lo, mid));
        } else {
            slices.push((lo, hi, file));
        }
    }
    let n = slices.len();
    let mut all = Vec::new();
    for (i, (lo, hi, file)) in slices.iter().enumerate() {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(_) => {
                progress(i, n, all.len(), &format!("G {lo:.3}–{hi:.3}: downloading"));
                let (text, _) = crate::gaia::query_complete(&slice_filter(*lo, *hi))?;
                let tmp = file.with_extension("tmp");
                std::fs::File::create(&tmp)
                    .and_then(|mut o| o.write_all(text.as_bytes()))
                    .map_err(|e| PhotonError::io(&tmp, e))?;
                std::fs::rename(&tmp, file).map_err(|e| PhotonError::io(file, e))?;
                text
            }
        };
        let stars =
            crate::gaia::parse_csv(&text).map_err(|e| err(format!("{}: {e}", file.display())))?;
        all.extend(stars);
        progress(i + 1, n, all.len(), &format!("G {lo:.3}–{hi:.3}: done"));
    }
    progress(n, n, all.len(), "writing the pack");
    let path = pack_path(g_max);
    write_pack(&path, g_max, &all)?;
    Ok((path, all.len()))
}

/// Most stars per download query (a slice of about 3 minutes).
const SLICE_STARS: usize = 300_000;

fn slice_filter(lo: f64, hi: f64) -> String {
    format!("phot_g_mean_mag >= {lo} AND phot_g_mean_mag < {hi}")
}

#[cfg(test)]
#[path = "gaia_pack_tests.rs"]
mod tests;
