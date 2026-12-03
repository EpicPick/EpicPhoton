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

/// The samples of a rectangle `rect` (channel ignored) of one `width × height` plane, row-major:
/// lets a computation read a window of a plane with the plane's own (global) coordinates, so a
/// window gives bit-identical results to the whole plane (streamed preparation, ADR-012).
#[derive(Clone, Copy, Debug)]
pub struct PlaneWindow<'a> {
    data: &'a [f32],
    rect: Band,
    width: u64,
    height: u64,
}

impl<'a> PlaneWindow<'a> {
    /// Checks that `rect` lies inside the plane and that `data` holds exactly its samples.
    pub fn new(data: &'a [f32], rect: Band, width: u64, height: u64) -> Result<Self> {
        let inside = rect.x0.checked_add(rect.cols).is_some_and(|e| e <= width)
            && rect.y0.checked_add(rect.rows).is_some_and(|e| e <= height);
        if !inside || rect.pixels()? != data.len() as u64 {
            return Err(PhotonError::InvalidParameter(format!(
                "window {}×{} at ({}, {}) with {} samples does not fit a {width}×{height} plane",
                rect.cols,
                rect.rows,
                rect.x0,
                rect.y0,
                data.len()
            )));
        }
        Ok(PlaneWindow {
            data,
            rect,
            width,
            height,
        })
    }

    /// The whole `width × height` plane.
    pub fn whole(data: &'a [f32], width: u64, height: u64) -> Result<Self> {
        Self::new(
            data,
            Band {
                channel: 0,
                y0: 0,
                rows: height,
                x0: 0,
                cols: width,
            },
            width,
            height,
        )
    }

    pub fn rect(&self) -> Band {
        self.rect
    }
    pub fn width(&self) -> usize {
        self.width as usize
    }
    pub fn height(&self) -> usize {
        self.height as usize
    }

    /// True when the global pixel (`x`, `y`) is inside the window.
    #[inline]
    pub fn contains(&self, x: usize, y: usize) -> bool {
        let (x, y) = (x as u64, y as u64);
        x >= self.rect.x0
            && y >= self.rect.y0
            && x < self.rect.x0 + self.rect.cols
            && y < self.rect.y0 + self.rect.rows
    }

    /// Sample at the global pixel (`x`, `y`); panics outside the window (a planning bug).
    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        debug_assert!(self.contains(x, y), "({x}, {y}) outside {:?}", self.rect);
        self.data
            [(y - self.rect.y0 as usize) * self.rect.cols as usize + (x - self.rect.x0 as usize)]
    }
}

/// The source rectangle (of a `width × height` plane) that a reprojection reads for the output
/// rectangle `out` through the affine map `t = [a, b, c, d, tx, ty]` (output → source:
/// `(a·x + b·y + tx, c·x + d·y + ty)`), or `None` when no output pixel can fall inside the source.
/// The image of `out` is bounded by its corners; the Lanczos-3 support adds 2 px before and 3
/// after, and one more pixel each side absorbs the rounding of interior coordinates.
pub fn warp_source_rect(t: [f64; 6], out: &Band, width: u64, height: u64) -> Option<Band> {
    if out.rows == 0
        || out.cols == 0
        || width == 0
        || height == 0
        || t.iter().any(|v| !v.is_finite())
    {
        return None;
    }
    let [a, b, c, d, tx, ty] = t;
    let apply = |x: f64, y: f64| (a * x + b * y + tx, c * x + d * y + ty);
    let (x0, y0) = (out.x0 as f64, out.y0 as f64);
    let (x1, y1) = (
        (out.x0 + out.cols - 1) as f64,
        (out.y0 + out.rows - 1) as f64,
    );
    let corners = [apply(x0, y0), apply(x1, y0), apply(x0, y1), apply(x1, y1)];
    let span = |v: [f64; 4], n: u64| -> Option<(u64, u64)> {
        let lo = v.iter().copied().fold(f64::INFINITY, f64::min).floor() - 3.0;
        let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max).floor() + 4.0;
        let (lo, hi) = (lo.max(0.0), hi.min((n - 1) as f64));
        (lo <= hi).then_some((lo as u64, hi as u64))
    };
    let (sx0, sx1) = span(corners.map(|p| p.0), width)?;
    let (sy0, sy1) = span(corners.map(|p| p.1), height)?;
    Some(Band {
        channel: out.channel,
        x0: sx0,
        y0: sy0,
        cols: sx1 - sx0 + 1,
        rows: sy1 - sy0 + 1,
    })
}

impl Band {
    /// True when `inner` lies inside `self` (channels ignored).
    pub fn contains_rect(&self, inner: &Band) -> bool {
        inner.x0 >= self.x0
            && inner.y0 >= self.y0
            && inner.x0 + inner.cols <= self.x0 + self.cols
            && inner.y0 + inner.rows <= self.y0 + self.rows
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
