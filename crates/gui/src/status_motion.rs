//! Motion shared by the Working indicators.

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

pub(crate) const STATUS_FRAME: Duration = Duration::from_millis(333);

pub fn working_dots(ink: Hsla, now: Instant, moving: bool) -> AnyElement {
    let lit = if moving {
        static START: OnceLock<Instant> = OnceLock::new();
        let elapsed = now.saturating_duration_since(*START.get_or_init(|| now));
        (elapsed.as_millis() / STATUS_FRAME.as_millis()) % 3
    } else {
        1
    };
    div()
        .size(px(14.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .children((0..3).map(|i| div().size(px(3.0)).rounded_full().bg(ink.opacity(if i == lit { 1.0 } else { 0.35 }))))
        .into_any_element()
}
