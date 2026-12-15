// Modified by the rex-ox project; see patches/README.md.

use std::cell::Cell;

use gpui::WindowId;
use gpui_renderer_wgpu::WgpuAtlas;
pub use gpui_renderer_wgpu::{AtlasFrameStats, atlas_workload};

type FrameObserver = fn(WindowId, bool, AtlasFrameStats);

thread_local! {
    static OBSERVER: Cell<Option<FrameObserver>> = const { Cell::new(None) };
}

/// Installs an observer on the window thread before opening windows. The bool
/// indicates whether the renderer presented. The observer must not re-enter it.
pub fn set_atlas_frame_observer(observer: FrameObserver) {
    OBSERVER.set(Some(observer));
}

pub(crate) fn enable(atlas: &WgpuAtlas) {
    if OBSERVER.get().is_some() {
        atlas.enable_frame_stats();
    }
}

pub(crate) fn record(atlas: &WgpuAtlas, window: WindowId, presented: bool) {
    if let Some(observer) = OBSERVER.get()
        && let Some(stats) = atlas.take_frame_stats()
    {
        observer(window, presented, stats);
    }
}
