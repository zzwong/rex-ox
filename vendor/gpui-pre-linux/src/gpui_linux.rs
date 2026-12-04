// Modified by the rex-ox project; see patches/README.md.

#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

#[cfg(test)]
#[path = "../../../crates/test_support/property.rs"]
mod property;

#[cfg(all(feature = "glyph-paint-cache", any(feature = "x11", feature = "wayland")))]
pub use gpui_wgpu::glyph_atlas_paint_scope;
#[cfg(all(feature = "atlas-stats", any(feature = "x11", feature = "wayland")))]
pub use linux::atlas_stats::{AtlasFrameStats, atlas_workload, set_atlas_frame_observer};
#[cfg(feature = "wayland")]
pub use linux::activate_wayland_window;
#[cfg(feature = "x11")]
pub use linux::{with_x11_window_activation, x11_user_event_time};
pub use linux::{
    PaneClipboardCandidate, PaneClipboardError, PaneClipboardOffer, PaneClipboardPending,
    PaneClipboardProbe, PaneClipboardRead, PaneClipboardReader, PaneClipboardResolve,
    PaneClipboardSource, PaneClipboardValidation, PreviewKey, current_platform,
    current_platform_with_pane_clipboard, current_platform_with_startup_token,
    current_scroll_is_finger, key_up_info, keyboard_preview, last_key_altgr, last_key_altgr_text,
    last_key_code, last_key_held, last_key_info, last_key_shift, linux_platform, open_url_with_result,
    reveal_path_with_result,
};
