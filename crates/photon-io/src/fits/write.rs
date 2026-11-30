use super::{BLOCK, CARD};
use crate::atomic::write_atomic;
use photon_core::{ImageGeometry, PhotonError, Result};
use std::io::Write;
use std::path::Path;

/// Extra header content: `(keyword, value-as-FITS-text, comment)` cards and HISTORY lines.
#[derive(Clone, Debug, Default)]
pub struct FitsWriteOptions {
    pub cards: Vec<(String, String, String)>,
    pub history: Vec<String>,
    pub overwrite: bool,
}

impl FitsWriteOptions {
    pub fn card(mut self, key: &str, value: impl std::fmt::Display, comment: &str) -> Self {
        self.cards
            .push((key.to_string(), value.to_string(), comment.to_string()));
        self
    }
    /// A string-valued card, quoted and escaped.
    pub fn card_str(self, key: &str, value: &str, comment: &str) -> Self {
        let v = format!("'{:<8}'", value.replace('\'', "''"));
        self.card(key, v, comment)
    }
}

/// Writes a linear 32-bit float image (`BITPIX = -32`) atomically.
pub fn write_fits_f32(
    path: &Path,
    g: ImageGeometry,
    data: &[f32],
    opts: &FitsWriteOptions,
) -> Result<()> {
    check_len(g, data.len())?;
    let header = header_bytes(g, -32, &[], opts)?;
    write_atomic(path, opts.overwrite, |w| {
        w.write_all(&header)?;
        let mut buf = Vec::with_capacity(4 * 65536);
        for chunk in data.chunks(65536) {
            buf.clear();
            chunk
                .iter()
                .for_each(|v| buf.extend_from_slice(&v.to_be_bytes()));
            w.write_all(&buf)?;
        }
        pad(w, data.len() * 4)
    })
}

/// Writes unsigned 16-bit sensor values exactly using the FITS unsigned convention.
pub fn write_fits_u16(
    path: &Path,
    g: ImageGeometry,
    data: &[u16],
    opts: &FitsWriteOptions,
) -> Result<()> {
    check_len(g, data.len())?;
    let header = header_bytes(g, 16, &[("BZERO", "32768", "unsigned 16-bit offset")], opts)?;
    write_atomic(path, opts.overwrite, |w| {
        w.write_all(&header)?;
        let mut buf = Vec::with_capacity(2 * 65536);
        for chunk in data.chunks(65536) {
            buf.clear();
            for &value in chunk {
                buf.extend_from_slice(&((value ^ 0x8000) as i16).to_be_bytes());
            }
            w.write_all(&buf)?;
        }
        pad(w, data.len() * 2)
    })
}

/// Writes unsigned 32-bit counts (rejection, coverage maps) as `BITPIX = 32` with
/// `BZERO = 2147483648`, the standard unsigned convention, so counts above 2^24 stay exact.
pub fn write_fits_u32(
    path: &Path,
    g: ImageGeometry,
    data: &[u32],
    opts: &FitsWriteOptions,
) -> Result<()> {
    check_len(g, data.len())?;
    let header = header_bytes(
        g,
        32,
        &[
            ("BZERO", "2147483648", "unsigned 32-bit offset"),
            ("BSCALE", "1", ""),
        ],
        opts,
    )?;
    write_atomic(path, opts.overwrite, |w| {
        w.write_all(&header)?;
        let mut buf = Vec::with_capacity(4 * 65536);
        for chunk in data.chunks(65536) {
            buf.clear();
            chunk.iter().for_each(|v| {
                buf.extend_from_slice(&((*v as i64 - 2_147_483_648) as i32).to_be_bytes())
            });
            w.write_all(&buf)?;
        }
        pad(w, data.len() * 4)
    })
}

fn check_len(g: ImageGeometry, len: usize) -> Result<()> {
    if g.samples_usize()? != len {
        return Err(PhotonError::InvalidParameter(format!(
            "{len} samples for geometry {g}"
        )));
    }
    Ok(())
}

fn pad(w: &mut impl Write, written: usize) -> std::io::Result<()> {
    let rem = written % BLOCK;
    if rem != 0 {
        w.write_all(&vec![0u8; BLOCK - rem])?;
    }
    Ok(())
}

fn fixed(key: &str, value: &str, comment: &str) -> Result<[u8; CARD]> {
    if key.len() > 8
        || !key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(PhotonError::InvalidParameter(format!(
            "invalid FITS keyword {key:?}"
        )));
    }
    let mut s = format!("{key:<8}= {value:>20}");
    if !comment.is_empty() {
        s.push_str(" / ");
        s.push_str(comment);
    }
    Ok(card_bytes(&s))
}

fn card_bytes(s: &str) -> [u8; CARD] {
    let mut card = [b' '; CARD];
    for (dst, b) in card
        .iter_mut()
        .zip(s.bytes().filter(|b| (0x20..=0x7e).contains(b)))
    {
        *dst = b;
    }
    card
}

fn header_bytes(
    g: ImageGeometry,
    bitpix: i64,
    extra: &[(&str, &str, &str)],
    opts: &FitsWriteOptions,
) -> Result<Vec<u8>> {
    let mut cards: Vec<[u8; CARD]> = vec![
        fixed("SIMPLE", "T", "conforms to FITS standard")?,
        fixed("BITPIX", &bitpix.to_string(), "")?,
        fixed("NAXIS", if g.channels > 1 { "3" } else { "2" }, "")?,
        fixed("NAXIS1", &g.width.to_string(), "width")?,
        fixed("NAXIS2", &g.height.to_string(), "height")?,
    ];
    if g.channels > 1 {
        cards.push(fixed("NAXIS3", &g.channels.to_string(), "channels")?);
    }
    for (k, v, c) in extra {
        cards.push(fixed(k, v, c)?);
    }
    for (k, v, c) in &opts.cards {
        cards.push(fixed(k, v, c)?);
    }
    for line in &opts.history {
        // Long provenance lines wrap over several HISTORY cards.
        let chars: Vec<char> = line.chars().collect();
        for piece in chars.chunks(70) {
            let s: String = piece.iter().collect();
            cards.push(card_bytes(&format!("HISTORY {s}")));
        }
    }
    cards.push(card_bytes("END"));
    let mut bytes: Vec<u8> = cards.concat();
    let rem = bytes.len() % BLOCK;
    if rem != 0 {
        bytes.resize(bytes.len() + BLOCK - rem, b' ');
    }
    Ok(bytes)
}
