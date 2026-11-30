use super::FitsHeader;
use photon_core::{Band, PhotonError, Result, SampleFormat};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Reads rectangular bands of a FITS image, either as stored big-endian bytes
/// ([`FitsReader::read_band_raw`], for GPU-side decoding) or as physical `f32` values
/// ([`FitsReader::read_band`]). The file is opened read-only; originals are never written.
pub struct FitsReader {
    pub header: FitsHeader,
    file: File,
    raw: Vec<u8>,
}

impl FitsReader {
    pub fn open(path: &Path) -> Result<FitsReader> {
        let header = FitsHeader::read(path)?;
        let file = File::open(path).map_err(|e| PhotonError::io(path, e))?;
        Ok(FitsReader {
            header,
            file,
            raw: Vec::new(),
        })
    }

    /// Copies the stored bytes of `band` into `out` (`rows × cols × bytes-per-sample`, row-major,
    /// big-endian as in the file). Full-width bands are one contiguous read.
    pub fn read_band_raw(&mut self, band: &Band, out: &mut [u8]) -> Result<()> {
        let g = self.header.geometry;
        if band.channel >= g.channels
            || band.y0 + band.rows > g.height
            || band.x0 + band.cols > g.width
        {
            return Err(PhotonError::InvalidParameter(format!(
                "band {band:?} outside {g}"
            )));
        }
        let bps = self.header.sample.bytes();
        let row_bytes = band
            .cols
            .checked_mul(bps)
            .ok_or(PhotonError::Overflow { what: "row bytes" })?;
        let total = row_bytes
            .checked_mul(band.rows)
            .ok_or(PhotonError::Overflow { what: "band bytes" })?;
        if out.len() as u64 != total {
            return Err(PhotonError::InvalidParameter(format!(
                "raw buffer holds {} bytes, band needs {total}",
                out.len()
            )));
        }
        let path = &self.header.path;
        // Top-down files: logical (bottom-up) row `y` is stored row `height − 1 − y`. The band's
        // stored rows are read as one range, then their order is reversed.
        let top_down = self.header.top_down();
        let first_row = if top_down {
            g.height - band.y0 - band.rows
        } else {
            band.y0
        };
        let sample_index = |y: u64| -> Result<u64> {
            (u64::from(band.channel) * g.height + y)
                .checked_mul(g.width)
                .and_then(|v| v.checked_add(band.x0))
                .ok_or(PhotonError::Overflow {
                    what: "sample index",
                })
        };
        let full_rows = band.x0 == 0 && band.cols == g.width;
        if full_rows {
            let off = self.header.data_offset + sample_index(first_row)? * bps;
            self.file
                .seek(SeekFrom::Start(off))
                .map_err(|e| PhotonError::io(path, e))?;
            self.file
                .read_exact(out)
                .map_err(|e| PhotonError::io(path, e))?;
        } else {
            let rb = row_bytes as usize;
            for r in 0..band.rows {
                let off = self.header.data_offset + sample_index(first_row + r)? * bps;
                self.file
                    .seek(SeekFrom::Start(off))
                    .map_err(|e| PhotonError::io(path, e))?;
                let dst = &mut out[r as usize * rb..(r as usize + 1) * rb];
                self.file
                    .read_exact(dst)
                    .map_err(|e| PhotonError::io(path, e))?;
            }
        }
        if top_down {
            reverse_rows(out, row_bytes as usize);
        }
        Ok(())
    }

    /// Fills `out` (length `band.rows * band.cols`) with physical values `BZERO + BSCALE·raw`.
    /// Integer `BLANK` and non-finite floats become NaN (missing), never 0.
    pub fn read_band(&mut self, band: &Band, out: &mut [f32]) -> Result<()> {
        let n = band.pixels_usize()?;
        if out.len() != n {
            return Err(PhotonError::InvalidParameter(format!(
                "output holds {} samples, band has {n}",
                out.len()
            )));
        }
        let bytes = n
            .checked_mul(self.header.sample.bytes() as usize)
            .ok_or(PhotonError::Overflow { what: "band bytes" })?;
        let mut raw = std::mem::take(&mut self.raw);
        raw.resize(bytes, 0);
        let r = self.read_band_raw(band, &mut raw);
        if r.is_ok() {
            let h = &self.header;
            decode_samples(h.sample, h.bzero, h.bscale, h.blank, &raw, out);
        }
        self.raw = raw;
        r
    }

    /// Whole channel plane `c`.
    pub fn read_plane(&mut self, c: u32, out: &mut [f32]) -> Result<()> {
        let g = self.header.geometry;
        self.read_band(
            &Band {
                channel: c,
                y0: 0,
                rows: g.height,
                x0: 0,
                cols: g.width,
            },
            out,
        )
    }
}

/// Reverses the order of the `row_bytes`-long rows of `buf` in place.
fn reverse_rows(buf: &mut [u8], row_bytes: usize) {
    if row_bytes == 0 {
        return;
    }
    let rows = buf.len() / row_bytes;
    for i in 0..rows / 2 {
        let (head, tail) = buf.split_at_mut((rows - 1 - i) * row_bytes);
        head[i * row_bytes..(i + 1) * row_bytes].swap_with_slice(&mut tail[..row_bytes]);
    }
}

/// Decodes big-endian FITS samples to physical `f32`: `(f32)(bzero + bscale·raw)` computed in
/// f64 with a separately rounded multiply and add (no fused multiply-add), so the GPU decoder
/// (`ep_decode_*` in `kernels/stacking/stack.cu`) reproduces it bit for bit. Integer samples
/// equal to `blank` and non-finite floats become NaN.
pub fn decode_samples(
    sample: SampleFormat,
    bzero: f64,
    bscale: f64,
    blank: Option<i64>,
    raw: &[u8],
    out: &mut [f32],
) {
    let phys = |v: f64| (bzero + bscale * v) as f32;
    match sample {
        SampleFormat::U8 => {
            for (o, &v) in out.iter_mut().zip(raw) {
                *o = if blank == Some(i64::from(v)) {
                    f32::NAN
                } else {
                    phys(f64::from(v))
                };
            }
        }
        SampleFormat::U16 => {
            for (o, b) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
                let v = u16::from_be_bytes(*b);
                *o = if blank == Some(i64::from(v)) {
                    f32::NAN
                } else {
                    phys(f64::from(v))
                };
            }
        }
        SampleFormat::I16 => {
            for (o, b) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
                let v = i16::from_be_bytes(*b);
                *o = if blank == Some(i64::from(v)) {
                    f32::NAN
                } else {
                    phys(f64::from(v))
                };
            }
        }
        SampleFormat::I32 => {
            for (o, b) in out.iter_mut().zip(raw.as_chunks::<4>().0) {
                let v = i32::from_be_bytes(*b);
                *o = if blank == Some(i64::from(v)) {
                    f32::NAN
                } else {
                    phys(f64::from(v))
                };
            }
        }
        SampleFormat::I64 => {
            for (o, b) in out.iter_mut().zip(raw.as_chunks::<8>().0) {
                let v = i64::from_be_bytes(*b);
                *o = if blank == Some(v) {
                    f32::NAN
                } else {
                    phys(v as f64)
                };
            }
        }
        SampleFormat::F32 => {
            for (o, b) in out.iter_mut().zip(raw.as_chunks::<4>().0) {
                let v = f32::from_be_bytes(*b);
                *o = if v.is_finite() {
                    phys(f64::from(v))
                } else {
                    f32::NAN
                };
            }
        }
        SampleFormat::F64 => {
            for (o, b) in out.iter_mut().zip(raw.as_chunks::<8>().0) {
                let v = f64::from_be_bytes(*b);
                *o = if v.is_finite() { phys(v) } else { f32::NAN };
            }
        }
    }
}
