// Modified by the rex-ox project; see patches/README.md.

#[cfg(all(feature = "atlas-stats", any(feature = "x11", feature = "wayland")))]
pub(crate) mod atlas_stats;
mod dispatcher;
mod display_connection;
mod headless;
mod keyboard;
mod keyboard_preview;
mod pane_clipboard;
mod platform;
#[cfg(any(feature = "wayland", feature = "x11"))]
mod power;
mod system_notifications;
#[cfg(any(feature = "wayland", feature = "x11"))]
mod text_system;
#[cfg(feature = "wayland")]
mod wayland;
#[cfg(feature = "x11")]
mod x11;

#[cfg(any(feature = "wayland", feature = "x11"))]
mod xdg_desktop_portal;

pub use dispatcher::*;
pub(crate) use display_connection::{Backend, DisplayConnection, select_backend};
pub(crate) use headless::*;
pub(crate) use keyboard::*;
pub use keyboard_preview::{PreviewKey, keyboard_preview};
pub use pane_clipboard::*;
pub(crate) use platform::*;
pub use platform::{
    current_scroll_is_finger, key_up_info, last_key_altgr, last_key_altgr_text, last_key_code,
    last_key_held, last_key_info, last_key_shift, open_url_with_result, reveal_path_with_result,
};
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) use text_system::*;
#[cfg(feature = "wayland")]
pub use wayland::activate_wayland_window;
#[cfg(feature = "wayland")]
pub(crate) use wayland::*;
#[cfg(feature = "x11")]
pub(crate) use x11::*;
#[cfg(feature = "x11")]
pub use x11::{with_x11_window_activation, x11_user_event_time};

use std::rc::Rc;

use gpui::WindowingModes;

/// Returns the default platform implementation for the current OS.
///
/// A windowed platform connects to the display server the process environment names, or starts
/// headless when it names none, and can switch between those modes later. A headless platform
/// stays headless.
pub fn current_platform(headless: bool) -> Rc<dyn gpui::Platform> {
    linux_platform(default_windowing_modes(headless))
}

/// Like [`current_platform`], but uses the supplied Wayland startup token, if any,
/// instead of reading `XDG_ACTIVATION_TOKEN`.
///
/// # Safety
/// Call during single-threaded startup: the platform still takes any inherited
/// `WAYLAND_SOCKET` from the environment.
pub unsafe fn current_platform_with_startup_token(
    headless: bool,
    activation_token: Option<String>,
) -> Rc<dyn gpui::Platform> {
    Rc::new(LinuxPlatform::with_startup_token(
        default_windowing_modes(headless),
        activation_token,
    ))
}

/// Like [`current_platform_with_startup_token`], with a pane-specific clipboard reader.
///
/// # Safety
/// Call during single-threaded startup: the platform still takes any inherited
/// `WAYLAND_SOCKET` from the environment.
pub unsafe fn current_platform_with_pane_clipboard(
    headless: bool,
    activation_token: Option<String>,
) -> (Rc<dyn gpui::Platform>, PaneClipboardReader) {
    let platform = Rc::new(LinuxPlatform::with_startup_token(
        default_windowing_modes(headless),
        activation_token,
    ));
    let reader = PaneClipboardReader(Rc::downgrade(&platform));
    (platform, reader)
}

fn default_windowing_modes(headless: bool) -> WindowingModes {
    if headless || std::env::var_os("ZED_HEADLESS").is_some() {
        WindowingModes::HEADLESS
    } else {
        WindowingModes::all()
    }
}

/// Returns a platform that may switch among `allowed_modes`.
///
/// It starts windowed in the process's own environment, or headless if that names no allowed
/// display server. Set another initial mode with [`gpui::Application::with_windowing`].
pub fn linux_platform(allowed_modes: WindowingModes) -> Rc<dyn gpui::Platform> {
    Rc::new(LinuxPlatform::new(allowed_modes))
}
