// Modified by the rex-ox project; see patches/README.md.

#[cfg(target_os = "linux")]
mod bitmap_glyph;
#[cfg(target_os = "linux")]
mod colr_glyph;
mod cosmic_text_system;
#[cfg(target_os = "linux")]
mod glyph_tile;
#[cfg(feature = "glyph-paint-cache")]
mod glyph_paint_cache;
mod wgpu_atlas;
mod wgpu_context;
mod wgpu_renderer;

pub use cosmic_text_system::*;
#[cfg(feature = "glyph-paint-cache")]
pub use glyph_paint_cache::{GlyphAtlasPaintScope, glyph_atlas_paint_scope};
pub use wgpu;
pub use wgpu_atlas::*;
pub use wgpu_context::*;
#[cfg(all(
    not(target_family = "wasm"),
    any(test, feature = "bench-support", feature = "test-support")
))]
pub use wgpu_renderer::WgpuHeadlessRenderer;
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
