use gpui_kit::{Hsla, Pixels, px};

use crate::theme::{Theme, alpha};

pub(crate) const WIDTH: Pixels = px(3.0);
pub(crate) const RADIUS: Pixels = px(2.0);
pub(crate) const MIN_LENGTH: f32 = 18.0;
pub(crate) const OVERFLOW_TOLERANCE: f32 = 0.5;

pub(crate) fn thumb_color(theme: &Theme) -> Hsla {
    alpha(theme.muted, 0.7)
}
