use crate::{PhotonError, Result};
use serde::{Deserialize, Serialize};

/// Image dimensions. Every derived size uses checked arithmetic: a malformed header can claim
/// any dimensions, and an overflow must become an error, never a short allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageGeometry {
    pub width: u64,
    pub height: u64,
    pub channels: u32,
}

impl ImageGeometry {
    pub fn new(width: u64, height: u64, channels: u32) -> Result<Self> {
        if width == 0 || height == 0 || channels == 0 {
            return Err(PhotonError::InvalidParameter(format!(
                "image dimensions must be non-zero, got {width}×{height}×{channels}"
            )));
        }
        let g = ImageGeometry {
            width,
            height,
            channels,
        };
        g.bytes(8)?;
        Ok(g)
    }
    /// Pixels in one channel plane.
    pub fn plane_pixels(&self) -> Result<u64> {
        self.width
            .checked_mul(self.height)
            .ok_or(PhotonError::Overflow {
                what: "plane pixel count",
            })
    }
    /// Samples over all channels.
    pub fn samples(&self) -> Result<u64> {
        self.plane_pixels()?
            .checked_mul(u64::from(self.channels))
            .ok_or(PhotonError::Overflow {
                what: "sample count",
            })
    }
    /// Decoded bytes at `bytes_per_sample`.
    pub fn bytes(&self, bytes_per_sample: u64) -> Result<u64> {
        self.samples()?
            .checked_mul(bytes_per_sample)
            .ok_or(PhotonError::Overflow {
                what: "decoded byte count",
            })
    }
    /// `usize` sample count for in-memory buffers, failing on 32-bit overflow.
    pub fn samples_usize(&self) -> Result<usize> {
        usize::try_from(self.samples()?).map_err(|_| PhotonError::Overflow {
            what: "sample count (usize)",
        })
    }
    pub fn plane_pixels_usize(&self) -> Result<usize> {
        usize::try_from(self.plane_pixels()?).map_err(|_| PhotonError::Overflow {
            what: "plane pixels (usize)",
        })
    }
}

impl std::fmt::Display for ImageGeometry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}×{}", self.width, self.height)?;
        if self.channels != 1 {
            write!(f, "×{}", self.channels)?;
        }
        Ok(())
    }
}

/// A rectangular region of one channel plane: rows `y0..y0+rows`, columns `x0..x0+cols`.
/// The unit of out-of-core work: every frame contributes the same band, so per-pixel
/// statistics over all frames stay exact whatever the band size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Band {
    pub channel: u32,
    pub y0: u64,
    pub rows: u64,
    pub x0: u64,
    pub cols: u64,
}

impl Band {
    pub fn pixels(&self) -> Result<u64> {
        self.rows
            .checked_mul(self.cols)
            .ok_or(PhotonError::Overflow {
                what: "band pixel count",
            })
    }
    pub fn pixels_usize(&self) -> Result<usize> {
        usize::try_from(self.pixels()?).map_err(|_| PhotonError::Overflow {
            what: "band pixels (usize)",
        })
    }
    /// Splits every plane of `g` into bands of at most `rows`×`cols`, row-major per channel.
    pub fn tiling(g: &ImageGeometry, rows: u64, cols: u64) -> Result<Vec<Band>> {
        if rows == 0 || cols == 0 {
            return Err(PhotonError::InvalidParameter(
                "band size must be non-zero".into(),
            ));
        }
        let mut out = Vec::new();
        for channel in 0..g.channels {
            let mut y0 = 0;
            while y0 < g.height {
                let r = rows.min(g.height - y0);
                let mut x0 = 0;
                while x0 < g.width {
                    let c = cols.min(g.width - x0);
                    out.push(Band {
                        channel,
                        y0,
                        rows: r,
                        x0,
                        cols: c,
                    });
                    x0 += c;
                }
                y0 += r;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflowing_dimensions_are_errors() {
        assert!(ImageGeometry::new(u64::MAX, 2, 1).is_err());
        assert!(ImageGeometry::new(1 << 40, 1 << 30, 3).is_err());
        assert!(ImageGeometry::new(0, 10, 1).is_err());
        let g = ImageGeometry::new(6000, 4000, 3).unwrap();
        assert_eq!(g.bytes(4).unwrap(), 288_000_000);
    }

    #[test]
    fn tiling_covers_every_pixel_exactly_once() {
        let g = ImageGeometry::new(101, 37, 2).unwrap();
        let bands = Band::tiling(&g, 10, 33).unwrap();
        let total: u64 = bands.iter().map(|b| b.pixels().unwrap()).sum();
        assert_eq!(total, g.samples().unwrap());
        assert!(
            bands
                .iter()
                .all(|b| b.y0 + b.rows <= 37 && b.x0 + b.cols <= 101)
        );
    }
}
