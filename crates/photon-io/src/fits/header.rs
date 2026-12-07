use super::{BLOCK, CARD};
use photon_core::{
    FrameId, FrameInfo, FrameKind, ImageGeometry, PhotonError, Result, SampleFormat,
};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Logical(bool),
    Int(i64),
    Float(f64),
    Str(String),
    None,
}

impl Value {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub keyword: String,
    pub value: Value,
    pub comment: String,
}

/// A parsed, validated image HDU with the derived data layout.
#[derive(Clone, Debug)]
pub struct FitsHeader {
    pub path: PathBuf,
    pub cards: Vec<Card>,
    pub sample: SampleFormat,
    pub geometry: ImageGeometry,
    pub bzero: f64,
    pub bscale: f64,
    pub blank: Option<i64>,
    /// Byte offset of the first data byte.
    pub data_offset: u64,
    /// Bytes of pixel data (without trailing block padding).
    pub data_bytes: u64,
    pub file_bytes: u64,
}

/// A CFA pattern string written for top-down storage (`ROWORDER = 'TOP-DOWN'`, the capture
/// software's convention) expressed for the FITS bottom-up order the reader presents: logical
/// row `r` is stored row `height − 1 − r`, so pattern row `r` becomes `(height − 1 − r) mod n`.
/// Strings that are not an `n × n` pattern are returned unchanged (and refused later).
pub fn flip_pattern(pattern: &str, height: u64) -> String {
    let chars: Vec<char> = pattern.trim().chars().collect();
    let n = (chars.len() as f64).sqrt() as usize;
    if n == 0 || n * n != chars.len() {
        return pattern.to_string();
    }
    let last = (height.max(1) - 1) as usize;
    (0..n)
        .flat_map(|r| {
            let src = (last + n * n - r) % n; // (height − 1 − r) mod n, without underflow
            chars[src * n..(src + 1) * n].to_vec()
        })
        .collect()
}

impl FitsHeader {
    /// True when the file stores its first row at the top (`ROWORDER = 'TOP-DOWN'`, written by
    /// N.I.N.A., PixInsight, ASCOM drivers). [`crate::FitsReader`] then presents the rows in the
    /// FITS bottom-up order, so the whole engine sees one orientation.
    pub fn top_down(&self) -> bool {
        self.get_str(&["ROWORDER"])
            .is_some_and(|s| s.eq_ignore_ascii_case("TOP-DOWN"))
    }

    pub fn get(&self, keyword: &str) -> Option<&Value> {
        self.cards
            .iter()
            .find(|c| c.keyword == keyword)
            .map(|c| &c.value)
    }
    fn get_f64(&self, keys: &[&str]) -> Option<f64> {
        keys.iter()
            .find_map(|k| self.get(k).and_then(Value::as_f64))
            .filter(|v| v.is_finite())
    }
    fn get_str(&self, keys: &[&str]) -> Option<String> {
        keys.iter()
            .find_map(|k| self.get(k).and_then(Value::as_str))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// Finds the primary image, or the first IMAGE extension of an empty primary HDU.
    pub fn read(path: &Path) -> Result<FitsHeader> {
        let mut file = File::open(path).map_err(|e| PhotonError::io(path, e))?;
        let file_bytes = file.metadata().map_err(|e| PhotonError::io(path, e))?.len();
        let (primary, primary_end) =
            Self::read_cards(path, &mut file, 0, file_bytes, b"SIMPLE  =")?;
        if card_value(&primary, "SIMPLE") != Some(&Value::Logical(true))
            || card_value(&primary, "NAXIS") != Some(&Value::Int(0))
            || card_value(&primary, "GROUPS") == Some(&Value::Logical(true))
        {
            return Self::from_cards(path, primary, primary_end, file_bytes);
        }
        if !matches!(card_value(&primary, "BITPIX"), Some(Value::Int(n)) if SampleFormat::from_bitpix(*n).is_some())
        {
            return Err(PhotonError::format(
                path,
                "invalid or missing primary BITPIX",
            ));
        }
        let mut offset = primary_end;
        let mut compressed = false;
        while offset < file_bytes {
            let (cards, data_start) =
                Self::read_cards(path, &mut file, offset, file_bytes, b"XTENSION=")?;
            let kind = card_value(&cards, "XTENSION")
                .and_then(Value::as_str)
                .map(str::trim);
            if kind == Some("IMAGE") && card_value(&cards, "NAXIS") != Some(&Value::Int(0)) {
                let mut header = Self::from_cards(path, cards, data_start, file_bytes)?;
                if header.get("INHERIT") == Some(&Value::Logical(true)) {
                    // Structural fields and scaling are local to the image HDU.
                    header.cards.extend(primary.into_iter().filter(|card| {
                        let key = card.keyword.as_str();
                        !key.starts_with("NAXIS")
                            && !matches!(
                                key,
                                "BITPIX"
                                    | "BSCALE"
                                    | "BZERO"
                                    | "BLANK"
                                    | "PCOUNT"
                                    | "GCOUNT"
                                    | "SIMPLE"
                            )
                    }));
                }
                return Ok(header);
            }
            compressed |= card_value(&cards, "ZIMAGE") == Some(&Value::Logical(true));
            let data_size = extension_data_size(path, &cards)?;
            let data_end = data_start
                .checked_add(data_size)
                .ok_or(PhotonError::Overflow {
                    what: "FITS extension end",
                })?;
            if data_end > file_bytes {
                return Err(PhotonError::format(path, "truncated FITS extension data"));
            }
            let padded_size = data_size
                .div_ceil(BLOCK as u64)
                .checked_mul(BLOCK as u64)
                .ok_or(PhotonError::Overflow {
                    what: "FITS extension padding",
                })?;
            offset = data_start
                .checked_add(padded_size)
                .ok_or(PhotonError::Overflow {
                    what: "next FITS HDU offset",
                })?;
            if offset > file_bytes {
                return Err(PhotonError::format(
                    path,
                    "truncated FITS extension padding",
                ));
            }
        }
        Err(PhotonError::Unsupported {
            path: path.into(),
            reason: if compressed {
                "tile-compressed FITS image"
            } else {
                "no primary image or IMAGE extension"
            }
            .into(),
        })
    }

    fn read_cards(
        path: &Path,
        file: &mut File,
        start: u64,
        file_bytes: u64,
        first_card: &[u8],
    ) -> Result<(Vec<Card>, u64)> {
        file.seek(SeekFrom::Start(start))
            .map_err(|e| PhotonError::io(path, e))?;
        let mut cards = Vec::new();
        let mut block = [0u8; BLOCK];
        let mut offset = start;
        let mut ended = false;
        while !ended {
            if file_bytes - offset < BLOCK as u64 {
                return Err(PhotonError::format(
                    path,
                    "file ends before the header's END card (truncated or not FITS)",
                ));
            }
            file.read_exact(&mut block)
                .map_err(|e| PhotonError::io(path, e))?;
            let first_block = offset == start;
            offset += BLOCK as u64;
            for raw in block.as_chunks::<CARD>().0 {
                if first_block && cards.is_empty() && !raw.starts_with(first_card) {
                    return Err(PhotonError::format(
                        path,
                        format!(
                            "expected {} at FITS HDU offset {start}",
                            String::from_utf8_lossy(first_card)
                        ),
                    ));
                }
                if !raw.iter().all(|b| (0x20..=0x7e).contains(b)) {
                    return Err(PhotonError::format(
                        path,
                        "header contains non-ASCII-text bytes",
                    ));
                }
                let card = parse_card(raw);
                if card.keyword == "END" {
                    ended = true;
                    break;
                }
                if !card.keyword.is_empty() {
                    cards.push(card);
                }
            }
        }
        Ok((cards, offset))
    }

    fn from_cards(
        path: &Path,
        cards: Vec<Card>,
        data_offset: u64,
        file_bytes: u64,
    ) -> Result<FitsHeader> {
        let find = |k: &str| cards.iter().find(|c| c.keyword == k).map(|c| &c.value);
        let int = |k: &str| -> Result<i64> {
            match find(k) {
                Some(Value::Int(i)) => Ok(*i),
                Some(_) => Err(PhotonError::format(path, format!("{k} is not an integer"))),
                None => Err(PhotonError::format(
                    path,
                    format!("missing mandatory keyword {k}"),
                )),
            }
        };
        let is_image_ext = find("XTENSION")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim() == "IMAGE");
        if is_image_ext {
            if int("PCOUNT")? != 0 || int("GCOUNT")? != 1 {
                return Err(PhotonError::format(
                    path,
                    "IMAGE extension requires PCOUNT=0 and GCOUNT=1",
                ));
            }
        } else if find("SIMPLE") != Some(&Value::Logical(true)) {
            return Err(PhotonError::Unsupported {
                path: path.into(),
                reason: "SIMPLE = F (non-conforming file)".into(),
            });
        }
        let bitpix = int("BITPIX")?;
        let sample = SampleFormat::from_bitpix(bitpix)
            .ok_or_else(|| PhotonError::format(path, format!("invalid BITPIX {bitpix}")))?;
        let naxis = int("NAXIS")?;
        if !(0..=999).contains(&naxis) {
            return Err(PhotonError::format(path, format!("invalid NAXIS {naxis}")));
        }
        if find("GROUPS") == Some(&Value::Logical(true)) {
            return Err(PhotonError::Unsupported {
                path: path.into(),
                reason: "random-groups FITS".into(),
            });
        }
        if naxis == 0 {
            return Err(PhotonError::Unsupported {
                path: path.into(),
                reason: "empty image HDU".into(),
            });
        }
        let mut axes = Vec::with_capacity(naxis as usize);
        for n in 1..=naxis {
            let len = int(&format!("NAXIS{n}"))?;
            if len < 0 {
                return Err(PhotonError::format(path, format!("negative NAXIS{n}")));
            }
            axes.push(len as u64);
        }
        while axes.len() > 3 && axes.last() == Some(&1) {
            axes.pop();
        }
        let geometry = match axes.as_slice() {
            [w, h] => ImageGeometry::new(*w, *h, 1),
            [w, h, c] => {
                let c =
                    u32::try_from(*c).map_err(|_| PhotonError::format(path, "NAXIS3 too large"))?;
                ImageGeometry::new(*w, *h, c)
            }
            [_] => {
                return Err(PhotonError::Unsupported {
                    path: path.into(),
                    reason: "1-D data".into(),
                });
            }
            _ => {
                return Err(PhotonError::Unsupported {
                    path: path.into(),
                    reason: format!("{}-D cube", axes.len()),
                });
            }
        }
        .map_err(|e| PhotonError::format(path, e.to_string()))?;
        let data_bytes = geometry.bytes(sample.bytes())?;
        let end = data_offset
            .checked_add(data_bytes)
            .ok_or(PhotonError::Overflow {
                what: "FITS data end",
            })?;
        if end > file_bytes {
            return Err(PhotonError::format(
                path,
                format!(
                    "truncated: header declares {data_bytes} data bytes but only {} remain",
                    file_bytes - data_offset
                ),
            ));
        }
        let fnum = |k: &str, d: f64| -> Result<f64> {
            match find(k) {
                None => Ok(d),
                Some(v) => v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(|| PhotonError::format(path, format!("{k} is not a number"))),
            }
        };
        let bscale = fnum("BSCALE", 1.0)?;
        let bzero = fnum("BZERO", 0.0)?;
        if bscale == 0.0 {
            return Err(PhotonError::format(path, "BSCALE = 0"));
        }
        let blank = match (find("BLANK"), sample) {
            (
                Some(Value::Int(b)),
                SampleFormat::U8 | SampleFormat::I16 | SampleFormat::I32 | SampleFormat::I64,
            ) => Some(*b),
            _ => None,
        };
        Ok(FitsHeader {
            path: path.into(),
            cards,
            sample,
            geometry,
            bzero,
            bscale,
            blank,
            data_offset,
            data_bytes,
            file_bytes,
        })
    }

    /// Frame metadata from common acquisition keywords; absent values stay `None`.
    pub fn frame_info(&self, id: FrameId) -> FrameInfo {
        FrameInfo {
            id,
            path: self.path.clone(),
            geometry: self.geometry,
            sample: self.sample,
            kind: self
                .get_str(&["IMAGETYP", "FRAME", "FRAMETYP"])
                .map(|s| FrameKind::from_header(&s))
                .unwrap_or(FrameKind::Unknown),
            exposure_s: self.get_f64(&["EXPTIME", "EXPOSURE"]),
            gain: self.get_f64(&["GAIN"]),
            iso: match self.get("ISOSPEED") {
                Some(Value::Int(n)) => u32::try_from(*n).ok(),
                _ => None,
            },
            // Seestar telescopes write no INSTRUME but name the model as the capture program
            // (`CREATOR = 'ZWO Seestar S30 Pro'`): that names the camera too (ADR-013).
            camera: self.get_str(&["INSTRUME"]).or_else(|| {
                self.get_str(&["CREATOR"])
                    .filter(|c| c.to_ascii_lowercase().contains("seestar"))
            }),
            temperature_c: self.get_f64(&["CCD-TEMP", "CCD_TEMP", "SENSOR-TEMP"]),
            filter: self.get_str(&["FILTER"]),
            object: self.get_str(&["OBJECT"]),
            date_obs: self.get_str(&["DATE-OBS"]),
            bayer_pattern: self.get_str(&["BAYERPAT", "CFAPAT"]).map(|p| {
                if self.top_down() {
                    flip_pattern(&p, self.geometry.height)
                } else {
                    p
                }
            }),
            file_bytes: self.file_bytes,
            bzero: self.bzero,
            bscale: self.bscale,
            blank: self.blank,
            band_read_factor: 1,
            black_level: self.get_f64(&["BLKLEVEL"]),
            white_level: self.get_f64(&["WHITELVL"]),
            color_matrix: {
                let v: Vec<f64> = photon_core::COLOR_MATRIX_KEYS
                    .iter()
                    .filter_map(|k| self.get_f64(&[k]).filter(|x| x.is_finite()))
                    .collect();
                <[f64; 9]>::try_from(v).ok()
            },
            pointing: {
                let (ra, dec) = (self.get_f64(&["RA"]), self.get_f64(&["DEC"]));
                match (ra, dec) {
                    // Capture software writes 0/0 when it does not know.
                    (Some(r), Some(d))
                        if r.is_finite()
                            && d.is_finite()
                            && (0.0..360.0).contains(&r)
                            && (-90.0..=90.0).contains(&d)
                            && (r, d) != (0.0, 0.0) =>
                    {
                        Some(photon_core::Pointing {
                            ra_deg: r,
                            dec_deg: d,
                            focal_mm: self.get_f64(&["FOCALLEN"]).filter(|v| *v > 0.0),
                            pixel_um: self.get_f64(&["XPIXSZ"]).filter(|v| *v > 0.0),
                        })
                    }
                    _ => None,
                }
            },
        }
    }
}

fn card_value<'a>(cards: &'a [Card], key: &str) -> Option<&'a Value> {
    cards
        .iter()
        .find(|card| card.keyword == key)
        .map(|c| &c.value)
}

fn extension_data_size(path: &Path, cards: &[Card]) -> Result<u64> {
    let integer = |key: &str| match card_value(cards, key) {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err(PhotonError::format(
            path,
            format!("missing or invalid extension {key}"),
        )),
    };
    let nonnegative = |key: &str| {
        u64::try_from(integer(key)?)
            .map_err(|_| PhotonError::format(path, format!("negative extension {key}")))
    };
    let sample = SampleFormat::from_bitpix(integer("BITPIX")?)
        .ok_or_else(|| PhotonError::format(path, "invalid extension BITPIX"))?;
    let naxis = nonnegative("NAXIS")?;
    if naxis > 999 {
        return Err(PhotonError::format(path, "extension NAXIS exceeds 999"));
    }
    let overflow = || PhotonError::Overflow {
        what: "FITS extension size",
    };
    let mut values = u64::from(naxis > 0);
    for axis in 1..=naxis {
        values = values
            .checked_mul(nonnegative(&format!("NAXIS{axis}"))?)
            .ok_or_else(overflow)?;
    }
    let parameters = nonnegative("PCOUNT")?;
    let groups = nonnegative("GCOUNT")?;
    if groups == 0 {
        return Err(PhotonError::format(
            path,
            "extension GCOUNT must be positive",
        ));
    }
    values
        .checked_add(parameters)
        .and_then(|n| n.checked_mul(groups))
        .and_then(|n| n.checked_mul(sample.bytes()))
        .ok_or_else(overflow)
}

/// Parses one 80-byte card (FITS 4.0 §4.1–4.2). Never fails: unparseable values become
/// `Value::None` and keep the raw text in the comment.
pub(crate) fn parse_card(raw: &[u8]) -> Card {
    let text = String::from_utf8_lossy(raw);
    let keyword = text.get(..8).unwrap_or("").trim_end().to_string();
    if keyword == "COMMENT"
        || keyword == "HISTORY"
        || keyword.is_empty()
        || text.get(8..10) != Some("= ")
    {
        return Card {
            keyword,
            value: Value::None,
            comment: text.get(8..).unwrap_or("").trim_end().to_string(),
        };
    }
    let rest = text.get(10..).unwrap_or("");
    let trimmed = rest.trim_start();
    if let Some(after) = trimmed.strip_prefix('\'') {
        // String: '' is an escaped quote; the closing quote is a lone '.
        let mut s = String::new();
        let mut chars = after.chars().peekable();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    s.push('\'');
                } else {
                    closed = true;
                    break;
                }
            } else {
                s.push(ch);
            }
        }
        let tail: String = chars.collect();
        let comment = tail
            .split_once('/')
            .map(|(_, c)| c.trim().to_string())
            .unwrap_or_default();
        let value = if closed {
            Value::Str(s.trim_end().to_string())
        } else {
            Value::None
        };
        return Card {
            keyword,
            value,
            comment,
        };
    }
    let (val, comment) = match trimmed.split_once('/') {
        Some((v, c)) => (v.trim(), c.trim().to_string()),
        None => (trimmed.trim(), String::new()),
    };
    let value = match val {
        "T" => Value::Logical(true),
        "F" => Value::Logical(false),
        "" => Value::None,
        v => {
            if let Ok(i) = v.parse::<i64>() {
                Value::Int(i)
            } else if let Ok(f) = v.replace(['D', 'd'], "E").parse::<f64>() {
                Value::Float(f)
            } else {
                Value::None
            }
        }
    };
    Card {
        keyword,
        value,
        comment,
    }
}
