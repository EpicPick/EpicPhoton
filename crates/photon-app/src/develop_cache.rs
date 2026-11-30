//! Second and third cache levels of the develop preview (ADR-008, amendment 2026-11-30).
//!
//! The first level (`develop::PRE_CACHE`) keeps the steps up to the deconvolution. Measured on
//! Orion (3865 × 2561, release, median of 3 runs) a preview with that level warm still took
//! 11.5 s: noise reduction 4.2 s, colour clean-up 3.1 s, luminance grain 1.7 s, adaptive
//! stretch measure 1.1 s, star mask 0.9 s, render 1.8 s. Those steps depend on few settings:
//!
//! - **post** (noise reduction, colour and luminance clean-up, and the star mask measured on
//!   their result): the first level's key plus `noise_reduction`, `adaptive_noise` and
//!   `stretch`. Star reduction, detail, saturation and curves reuse it.
//! - **render** (star reduction, stretch, detail, saturation: the rendering before the curves,
//!   its histogram and the linear image): the post key plus `star_reduction`, `detail`,
//!   `saturation`. Curves reuse it.
//!
//! Each level holds one entry (bounded to one image of the source's size, plus its star mask;
//! the render level also its 16-bit rendering). Results are those of the uncached chain, bit
//! for bit: the same functions run in the same order on the same inputs (tests).

use crate::develop::StarMask;
use photon_core::{ImageF32, Result};
use photon_processing::develop::{DevelopParams, DevelopReport, Rendered};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

/// The developed linear image after noise reduction and the colour and luminance clean-up,
/// and the star mask measured on it when it was needed.
#[derive(Clone)]
pub(crate) struct Post {
    pub out: Arc<ImageF32>,
    pub report: DevelopReport,
    pub mask: Option<Arc<StarMask>>,
}

/// The rendering before the curves, with what the preview builds from it.
#[derive(Clone)]
pub(crate) struct Render {
    pub lin: Arc<ImageF32>,
    pub report: DevelopReport,
    pub stars: Option<Arc<StarMask>>,
    pub rendered: Arc<Rendered>,
    pub histogram: Arc<Vec<f32>>,
}

static POST: Mutex<Option<(u64, Post)>> = Mutex::new(None);
static RENDER: Mutex<Option<(u64, Render)>> = Mutex::new(None);

fn hash_with(base: u64, parts: &impl serde::Serialize) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    base.hash(&mut h);
    serde_json::to_string(parts)
        .unwrap_or_default()
        .hash(&mut h);
    h.finish()
}

pub(crate) fn post_key(img: &ImageF32, p: &DevelopParams) -> u64 {
    hash_with(
        crate::develop::pre_key(img, p),
        &(p.noise_reduction, p.adaptive_noise, p.stretch),
    )
}

/// Key of the "Before" layer: its first-level key plus the stretch and saturation it uses
/// and the display step.
pub(crate) fn before_key(pre: u64, bare: &DevelopParams, step: u32) -> u64 {
    hash_with(pre, &(bare.stretch, bare.saturation, step))
}

pub(crate) fn render_key(img: &ImageF32, p: &DevelopParams) -> u64 {
    hash_with(
        post_key(img, p),
        &(p.star_reduction, p.detail, p.saturation),
    )
}

/// The post level for `img` and `p`, computed by `compute` on a miss; with `need_mask`, the
/// star mask is measured (once) on its image.
pub(crate) fn post(
    img: &ImageF32,
    p: &DevelopParams,
    need_mask: bool,
    compute: impl FnOnce() -> Result<(ImageF32, DevelopReport, Option<StarMask>)>,
) -> Result<Post> {
    let key = post_key(img, p);
    let hit = POST
        .lock()
        .ok()
        .and_then(|c| c.as_ref().filter(|c| c.0 == key).map(|c| c.1.clone()));
    let mut entry = match hit {
        Some(e) => e,
        None => {
            let (out, report, mask) = compute()?;
            Post {
                out: Arc::new(out),
                report,
                mask: mask.map(Arc::new),
            }
        }
    };
    if need_mask && entry.mask.is_none() {
        entry.mask = Some(Arc::new(crate::develop::star_mask_of(&entry.out)));
    }
    if let Ok(mut c) = POST.lock() {
        *c = Some((key, entry.clone()));
    }
    Ok(entry)
}

/// The render level for `key`, computed by `compute` on a miss.
pub(crate) fn render(key: u64, compute: impl FnOnce() -> Result<Render>) -> Result<Render> {
    if let Some(hit) = RENDER
        .lock()
        .ok()
        .and_then(|c| c.as_ref().filter(|c| c.0 == key).map(|c| c.1.clone()))
    {
        return Ok(hit);
    }
    let fresh = compute()?;
    if let Ok(mut c) = RENDER.lock() {
        *c = Some((key, fresh.clone()));
    }
    Ok(fresh)
}

/// Empties every level (tests compare cached and uncached results).
#[cfg(test)]
pub(crate) fn clear() {
    crate::develop::clear_pre_cache();
    if let Ok(mut c) = POST.lock() {
        *c = None;
    }
    if let Ok(mut c) = RENDER.lock() {
        *c = None;
    }
}

#[cfg(test)]
#[path = "develop_cache_tests.rs"]
mod tests;
