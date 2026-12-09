// Modified by the rex-ox project; see patches/README.md.

use std::{
    cell::RefCell,
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui_util::collections::FxHashMap;
use gpui::{AtlasTile, RenderGlyphParams};

thread_local! {
    static CACHE: RefCell<GlyphPaintCache> = RefCell::new(GlyphPaintCache::default());
}

#[derive(Default)]
struct GlyphPaintCache {
    depth: usize,
    epoch: u64,
    slots: Vec<Option<(RenderGlyphParams, AtlasTile)>>,
    overflow: FxHashMap<RenderGlyphParams, AtlasTile>,
}

impl GlyphPaintCache {
    const SLOT_COUNT: usize = 256;

    // Consecutive glyphs at one size and offset are common. Use the index only
    // to select a slot: all parameters still participate in equality.
    fn slot(params: &RenderGlyphParams) -> usize {
        (params.glyph_id.0 as usize
            ^ (params.subpixel_variant.x as usize * 67)
            ^ (params.subpixel_variant.y as usize * 97))
            & (Self::SLOT_COUNT - 1)
    }

    fn reset(&mut self) {
        self.slots.clear();
        self.overflow.clear();
    }
}

/// Enables glyph tile reuse until the outermost paint guard is dropped.
/// Tiles never survive the paint, but the map allocation can be reused.
pub fn glyph_atlas_paint_scope() -> GlyphAtlasPaintScope {
    CACHE.with_borrow_mut(|cache| cache.depth += 1);
    GlyphAtlasPaintScope(PhantomData)
}

#[must_use = "dropping the guard ends the paint scope"]
pub struct GlyphAtlasPaintScope(PhantomData<*const ()>);

impl Drop for GlyphAtlasPaintScope {
    fn drop(&mut self) {
        CACHE.with_borrow_mut(|cache| {
            cache.depth -= 1;
            if cache.depth == 0 {
                cache.reset();
                cache.epoch = 0;
            }
        });
    }
}

pub(crate) enum ScopedGlyph {
    Unscoped,
    Hit(AtlasTile),
    Miss(ScopedGlyphMiss),
}

pub(crate) struct ScopedGlyphMiss {
    epoch: u64,
    params: RenderGlyphParams,
}

impl ScopedGlyphMiss {
    pub(crate) fn remember(self, tile: AtlasTile) {
        // The atlas builder may use another atlas. Don't overwrite that atlas's cache.
        CACHE.with_borrow_mut(|cache| {
            if cache.epoch == self.epoch {
                let slot = &mut cache.slots[GlyphPaintCache::slot(&self.params)];
                if slot.is_none() {
                    *slot = Some((self.params, tile));
                } else {
                    cache.overflow.insert(self.params, tile);
                }
            }
        });
    }
}

// A unique epoch identifies both an atlas and the lifetime of its current tiles.
pub(crate) struct GlyphCacheEpoch(AtomicU64);

fn next_epoch() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Default for GlyphCacheEpoch {
    fn default() -> Self {
        Self(AtomicU64::new(next_epoch()))
    }
}

impl GlyphCacheEpoch {
    // Publish under the atlas lock before invalidating tiles. Readers that see
    // the new epoch must resolve under that lock before caching any tile again.
    pub(crate) fn invalidate(&self) {
        self.0.store(next_epoch(), Ordering::Release);
    }

    #[inline]
    pub(crate) fn lookup(&self, params: &RenderGlyphParams) -> ScopedGlyph {
        CACHE.with_borrow_mut(|cache| {
            if cache.depth == 0 {
                return ScopedGlyph::Unscoped;
            }
            let epoch = self.0.load(Ordering::Acquire);
            if cache.epoch != epoch {
                cache.reset();
                cache.slots.resize_with(GlyphPaintCache::SLOT_COUNT, || None);
                cache.epoch = epoch;
            }
            if let Some((key, tile)) = &cache.slots[GlyphPaintCache::slot(params)] {
                if key == params {
                    return ScopedGlyph::Hit(*tile);
                }
                if let Some(tile) = cache.overflow.get(params) {
                    return ScopedGlyph::Hit(*tile);
                }
            }
            ScopedGlyph::Miss(ScopedGlyphMiss {
                epoch,
                params: params.clone(),
            })
        })
    }
}
