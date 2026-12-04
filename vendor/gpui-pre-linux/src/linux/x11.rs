// Modified by the rex-ox project; see patches/README.md.

mod activation;
mod client;
mod clipboard;
mod display;
mod event;
pub(super) mod pane_clipboard;
mod scroll;
mod window;
mod xim_handler;

pub use activation::{with_x11_window_activation, x11_user_event_time};
pub(crate) use client::*;
pub(crate) use clipboard::wait_for_clipboard_handovers;
pub(crate) use display::*;
pub(crate) use event::*;
pub(crate) use window::*;
pub(crate) use xim_handler::*;
