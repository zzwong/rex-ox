use crate::split::Placement;

/// Compare panes in the origin's layer using the stage's geometry, not Rex's current focus.
pub(in crate::workspace) fn directional_pane<'a>(
    stage: &'a Placement,
    origin: &str,
    direction: &str,
    wrap: bool,
    displayed: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    use gpui_kit::{Bounds, Pixels};
    let axes = |r: Bounds<Pixels>| {
        let (x, y, w, h) = (r.origin.x.as_f32(), r.origin.y.as_f32(), r.size.width.as_f32(), r.size.height.as_f32());
        match direction {
            "left" => (-x - w, -x, y, y + h),
            "right" => (x, x + w, y, y + h),
            "up" => (-y - h, -y, x, x + w),
            _ => (y, y + h, x, x + w),
        }
    };
    let (_, end, cross_start, cross_end) = axes(stage.bounds_of(origin)?);
    let layer = |pane: &str| stage.float_of(pane).map(|f| &f.layer);
    let from_layer = layer(origin);
    stage
        .panes
        .iter()
        .filter_map(|(pane, rect)| {
            if pane == origin || layer(pane) != from_layer || !displayed(pane) {
                return None;
            }
            let (start, _, low, high) = axes(*rect);
            if low >= cross_end || high <= cross_start {
                return None;
            }
            let behind = start + 0.01 < end;
            (!behind || wrap).then_some((behind, start, pane.as_str()))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
        .map(|(_, _, pane)| pane)
}

pub(super) fn cycle<'a>(ids: &[&'a str], origin: &str, forward: bool, wrap: bool) -> Option<&'a str> {
    let at = ids.iter().position(|id| *id == origin)?;
    if ids.len() < 2 {
        return None;
    }
    let next = if forward {
        ids.get(at + 1).or_else(|| wrap.then(|| ids.first()).flatten())
    } else {
        at.checked_sub(1).and_then(|i| ids.get(i)).or_else(|| wrap.then(|| ids.last()).flatten())
    };
    next.copied()
}
