//! Widths and positions of the pills, chip, buttons and sidebar top row, as pure functions of widths and settings.

use super::{
    BUTTON_GAP, BUTTON_W, CHIP_GLYPH, CHIP_MAX_LABEL, CHIP_MIN_W, DRAG_ROOM, FADE_W, ICON_OFFSET, NAV_GAP, NAV_W,
    PAD_X, PILL_MIN, TOGGLE_GAP, TOGGLE_W,
};
use crate::{
    settings::ToolbarLayout,
    tab_status::{TRAIL_GAP, WIDEST_TRAIL},
};

pub(super) fn badge_trail_space(trail: f32, shown: f32) -> f32 {
    // The marks keep their full painted width while only their opacity fades.
    if trail > 0.0 && shown > 0.0 { trail + TRAIL_GAP } else { 0.0 }
}

/// A stacked icon takes title room only once the widest trail fits beside
/// the title and the close button as well.
pub(super) fn visible_icon_count(width: f32, available: usize) -> usize {
    let floor = PILL_MIN + WIDEST_TRAIL + TRAIL_GAP;
    let extra = ((width - floor).max(0.0) / ICON_OFFSET) as usize;
    available.min(1 + extra)
}

/// How much of the divider between two neighbouring tabs shows: none beside
/// the tab in front, and it gives way as the pointer comes onto either side.
pub(super) fn divider_shown(active: (bool, bool), hover: (f32, f32)) -> f32 {
    if active.0 || active.1 { 0.0 } else { 1.0 - hover.0.max(hover.1) }
}

/// Widths for pills that want `natural` widths in `avail` pixels with `gap`
/// between them. When they don't fit, the widest give way first, down to
/// their `floors`; past that they keep the floors and the strip scrolls,
/// which the second value says.
pub fn fit_pills(natural: &[f32], floors: &[f32], avail: f32, gap: f32) -> (Vec<f32>, bool) {
    let n = natural.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let room = avail - gap * (n - 1) as f32;
    let capped = |cap: f32| natural.iter().zip(floors).map(move |(&w, &f)| w.min(cap).max(f.min(w)).floor());
    if natural.iter().sum::<f32>() <= room {
        return (natural.iter().map(|w| w.floor()).collect(), false);
    }
    let least: Vec<_> = capped(0.0).collect();
    if least.iter().sum::<f32>() >= room {
        return (least, true);
    }
    let (mut lo, mut hi) = (0.0_f32, natural.iter().copied().fold(0.0, f32::max));
    for _ in 0..32 {
        let mid = (lo + hi) / 2.0;
        if mid == lo || mid == hi {
            break;
        }
        if capped(mid).sum::<f32>() > room {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    (capped(lo).collect(), false)
}

pub(super) fn chip_natural_width(session_w: f32, host_w: f32) -> f32 {
    // The names are stacked, so only the wider line counts against the tab strip.
    10.0 + CHIP_GLYPH + 8.0 + session_w.max(host_w).ceil().min(CHIP_MAX_LABEL) + 12.0
}

/// Give the fixed controls room first. The chip can truncate and the strip
/// can scroll even when the viewport is narrower than a single pill.
pub(super) fn toolbar_widths(width: f32, right_w: f32, chip_natural: f32) -> (f32, f32) {
    let room = (width - 2.0 * PAD_X - 8.0 - right_w).max(0.0);
    let chip = chip_natural.min((room - PILL_MIN).max(room.min(CHIP_MIN_W)));
    let remaining = room - chip;
    let drag = (remaining - PILL_MIN).clamp(0.0, DRAG_ROOM);
    (chip, remaining - drag)
}

/// Where each pill starts, left to right.
pub fn offsets(widths: &[f32], gap: f32) -> Vec<f32> {
    let mut x = 0.0;
    widths
        .iter()
        .map(|w| {
            let at = x;
            x += w + gap;
            at
        })
        .collect()
}

/// The scroll that shows the span `x..x + w` of a strip `content` wide in a
/// view `view` wide, moving as little as it can from `scroll`, with the
/// span clear of the edge fades.
pub fn scroll_to_show(scroll: f32, x: f32, w: f32, view: f32, content: f32) -> f32 {
    let max = (content - view).max(0.0);
    let to = if x - FADE_W < scroll {
        x - FADE_W
    } else if x + w + FADE_W > scroll + view {
        x + w + FADE_W - view
    } else {
        scroll
    };
    to.clamp(0.0, max)
}

/// How far in from the right edge the Activity button's right side is, past
/// `end`: the row's end padding and the window controls in it. The Right
/// layout's sidebar toggle sits between the buttons and the window controls,
/// over the sidebar.
pub fn eye_right_inset(end: f32, layout: ToolbarLayout) -> f32 {
    let toggle = if layout.is_right() { TOGGLE_W + TOGGLE_GAP } else { 0.0 };
    end + toggle + 3.0 * (BUTTON_W + BUTTON_GAP)
}

/// Where the session chip starts, from the left edge, which is where the
/// session list opens: after the Left layout's sidebar toggle, and after
/// Back and Forward in the toolbar.
pub fn chip_left(layout: ToolbarLayout, back_forward: bool) -> f32 {
    match layout {
        ToolbarLayout::Left => PAD_X + TOGGLE_W,
        ToolbarLayout::Right => PAD_X,
        ToolbarLayout::Above | ToolbarLayout::Below => PAD_X - 4.0 + if back_forward { NAV_W + NAV_GAP } else { 0.0 },
    }
}

/// A control in the sidebar's top row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarControl {
    WindowControls,
    Toggle,
    Back,
    Forward,
    Activity,
    Commands,
    NewTab,
}

/// The sidebar's top row split into the group at each end of it, in the order
/// the controls draw. With the sidebar hidden there is no row: the toggle
/// moves into the first pane's header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarTopRow {
    pub leading: Vec<SidebarControl>,
    pub trailing: Vec<SidebarControl>,
}

pub fn sidebar_top_row(layout: ToolbarLayout, open: bool, has_buttons: bool, back_forward: bool) -> SidebarTopRow {
    if !layout.has_sidebar() || !open {
        return SidebarTopRow::default();
    }
    let mut actions = Vec::new();
    if back_forward {
        actions.extend([SidebarControl::Back, SidebarControl::Forward]);
    }
    actions.extend([SidebarControl::Activity, SidebarControl::Commands, SidebarControl::NewTab]);
    if layout.is_right() {
        // Mirrored: the actions take the end nearest the panes, and the
        // toggle the window's outer edge.
        actions.reverse();
        let mut trailing = vec![SidebarControl::Toggle];
        if has_buttons {
            trailing.push(SidebarControl::WindowControls);
        }
        SidebarTopRow { leading: actions, trailing }
    } else {
        let mut leading = Vec::new();
        if has_buttons {
            leading.push(SidebarControl::WindowControls);
        }
        leading.push(SidebarControl::Toggle);
        SidebarTopRow { leading, trailing: actions }
    }
}

fn sidebar_control_width(control: SidebarControl, buttons: f32) -> f32 {
    match control {
        SidebarControl::WindowControls => buttons,
        SidebarControl::Toggle => TOGGLE_W,
        _ => BUTTON_W,
    }
}

fn sidebar_group_width(controls: &[SidebarControl], buttons: f32) -> f32 {
    let width = controls.iter().map(|c| sidebar_control_width(*c, buttons)).sum::<f32>();
    let gaps = controls.len().saturating_sub(1) as f32 * BUTTON_GAP;
    width + gaps
}

/// How wide a sidebar top row is at its narrowest: both groups, their gaps
/// and the padding at each end.
pub(super) fn sidebar_top_row_width(top: &SidebarTopRow, buttons: f32) -> f32 {
    2.0 * PAD_X + sidebar_group_width(&top.leading, buttons) + sidebar_group_width(&top.trailing, buttons)
}

/// Drops controls until the row fits `width`: Back and Forward together
/// first, then New Tab, then the command key. The toggle and Activity always
/// stay, and a dropped control's key binding still runs it.
pub fn fit_sidebar_top_row(mut top: SidebarTopRow, width: f32, buttons: f32) -> SidebarTopRow {
    if sidebar_top_row_width(&top, buttons) <= width {
        return top;
    }
    for drop in
        [&[SidebarControl::Back, SidebarControl::Forward][..], &[SidebarControl::NewTab], &[SidebarControl::Commands]]
    {
        top.leading.retain(|c| !drop.contains(c));
        top.trailing.retain(|c| !drop.contains(c));
        if sidebar_top_row_width(&top, buttons) <= width {
            break;
        }
    }
    top
}

/// The controls in the first pane's header when the sidebar is hidden.
pub fn header_sidebar_controls(layout: ToolbarLayout, open: bool) -> Vec<SidebarControl> {
    if layout.has_sidebar() && !open { vec![SidebarControl::Toggle] } else { Vec::new() }
}

/// How far in from the window's right edge the Activity button's right side
/// is in a sidebar layout, measured from the animated `sidebar` width. The
/// actions sit at the sidebar's inner edge: right-aligned in the Left layout,
/// left-aligned in the Right one.
pub fn sidebar_eye_right_inset(layout: ToolbarLayout, viewport: f32, sidebar: f32) -> f32 {
    match layout {
        ToolbarLayout::Left => viewport - sidebar + PAD_X + 2.0 * (BUTTON_W + BUTTON_GAP),
        ToolbarLayout::Right => sidebar - PAD_X - 2.0 * (BUTTON_W + BUTTON_GAP) - BUTTON_W,
        ToolbarLayout::Above | ToolbarLayout::Below => 0.0,
    }
}

/// Where the Activity button's left side is in the Left layout, which opens
/// its popover to the right so a card at the window's leading edge stays on
/// screen. The other layouts hang the popover from its right edge.
pub fn sidebar_eye_left(layout: ToolbarLayout, sidebar: f32) -> Option<f32> {
    (layout == ToolbarLayout::Left).then_some(sidebar - PAD_X - 2.0 * (BUTTON_W + BUTTON_GAP) - BUTTON_W)
}

/// The side a tab's card takes beside a sidebar row: away from the window's
/// edge, over the panes.
pub(crate) fn sidebar_card_side(layout: ToolbarLayout) -> crate::tooltip::Side {
    if layout.is_right() { crate::tooltip::Side::Left } else { crate::tooltip::Side::Right }
}

/// The side a chip's card takes: under the strip, or over it in Tabs Below.
pub(crate) fn chip_card_side(layout: ToolbarLayout) -> crate::tooltip::Side {
    if layout.is_below() { crate::tooltip::Side::Above } else { crate::tooltip::Side::Below }
}
