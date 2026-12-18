//! The toolbar of the Above and Below layouts, as the Rex app has it: the
//! session chip, a pill for each tab, and the Activity, Commands, New Tab and
//! Settings buttons, in the one row over or under the panes.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::session;
use serde_json::Value;

mod pane_drop;

pub(crate) use pane_drop::PaneDropStripHit;
use pane_drop::{PaneDropStrip, Part as DropPart};

use crate::{
    activity::{Progress, Record, State, SummaryMark, TabMark, TabStatus, TabStatusMark},
    chrome::{
        self,
        tab_drag::{Axis, Grab, Layout},
    },
    commands::{NAVIGATE_BACK, NAVIGATE_FORWARD},
    icons::{self, IconName, compact, icon},
    marks::tile_paint::{self, ProgramTile},
    motion::{Feel, SIDEBAR_HIDE, SIDEBAR_SHOW, Spring, Style, TOOLBAR_TAB, ease_out_cubic},
    rename::Target,
    settings::{ShellIconTheme, TabIconColor, ToolbarBehavior, ToolbarLayout},
    tab_status::{TRAIL_GAP, WIDEST_TRAIL},
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{Command, PresenterToken, Workspace},
};

const SHOW_ACTIVITY: &str = "Show Activity";
pub(crate) const SETTINGS: &str = "Settings";
const COMMAND_PALETTE: &str = "Command Palette";
pub(crate) const NEW_TAB: &str = "New Tab";
pub(crate) const CHANGE_SESSION: &str = "Change Session";
pub(crate) const CLOSE_TAB: &str = "Close Tab";
pub(crate) const PRESENTED_TAB: &str = "This tab is in its own window.";

pub const TOOLBAR_H: f32 = 38.0;
/// What the toolbar folds down to when it can hide: a strip that drags the
/// window and that a hover brings the toolbar back out of.
pub const TOOLBAR_STRIP: f32 = 6.0;
/// How long a hover mode toolbar stays up after the pointer leaves it.
pub const TOOLBAR_LINGER: Duration = Duration::from_millis(350);
/// How long Reveal Toolbar holds a hidden toolbar up.
pub const TOOLBAR_REVEAL: Duration = Duration::from_secs(3);
pub const PAD_X: f32 = 8.0;
/// The recessed track every tab sits in, and how far inside it the tab in
/// front sits.
const TRACK_H: f32 = 32.0;
const TRACK_INSET: f32 = 2.0;
/// How far in from the track's ends a strip that scrolls is cut off, so a
/// tab passing under a rounded end can't show outside it.
const SCROLL_INSET: f32 = 8.0;
const PILL_H: f32 = TRACK_H - 2.0 * TRACK_INSET;
/// Tabs touch: a divider, not a gap, separates two that aren't in front.
const PILL_GAP: f32 = 0.0;
const DIVIDER_H: f32 = 16.0;
/// How much of the text color a tab under the pointer takes on as its fill.
const HOVER_FILL: f32 = 0.04;
const TITLE_FADE: f32 = 14.0;
/// Every tab is this wide while they fit, whatever its title, as in the Rex
/// app, so they all give way alike when they don't.
const PILL_IDEAL: f32 = 240.0;
/// The border, a primary icon, a letter of the title and the hover close
/// target, so twelve tabs fit a 1292 px window beside three window buttons.
/// A status trail takes the title's room on a tab this narrow instead of
/// widening it: no width depends on the report.
const PILL_MIN: f32 = PILL_EDGES + PILL_PAD_L + TAB_ICON + 2.0 * PILL_INNER_GAP + MIN_TITLE + CLOSE + PILL_PAD_R;
/// The pill's 1 px border on either side.
const PILL_EDGES: f32 = 2.0;
const MIN_TITLE: f32 = 7.0;
const RENAME_MIN: f32 = 200.0;
// The wider icon takes room from the gaps, not the title or the close button.
const PILL_PAD_L: f32 = 6.0;
/// The right padding with the close button out, and without it, when a
/// title cut short stops clear of the divider.
const PILL_PAD_R: f32 = 4.0;
const PILL_PAD_REST: f32 = 10.0;
const PILL_INNER_GAP: f32 = 5.0;
pub(crate) const TAB_ICON_HEIGHT: f32 = 20.0;
pub(crate) const TAB_ICON: f32 = (TAB_ICON_HEIGHT * tile_paint::ASPECT + 0.5) as u32 as f32;
/// How far each tile in a stack sits right and up from the one in front, so
/// only a hair of every rear tile shows.
const ICON_OFFSET: f32 = 2.0;
const CLOSE: f32 = 20.0;
const CLOSE_ARMED: f32 = 54.0;
/// A tab asking whether to close keeps room for the question beside its icon.
const ARMED_MIN: f32 = PILL_MIN + CLOSE_ARMED - CLOSE;

/// A filtered sidebar and a strip hiding a temporary drop holder can both
/// omit tabs. Only the full shortcut order gives their actual positions.
#[derive(Default)]
pub(crate) struct TabNumbers {
    positions: HashMap<String, usize>,
    width: f32,
}

const NUMBER_SIZE: f32 = 11.0;

impl TabNumbers {
    pub(crate) fn new(ws: &Workspace, window: &mut Window) -> Self {
        if !ws.settings.show_tab_numbers {
            return Self::default();
        }
        let order = ws.shown_tab_order();
        let digits = order.len().to_string().len();
        let widest = ('0'..='9')
            .map(|digit| text_width(window, &digit.to_string(), NUMBER_SIZE, FontWeight::MEDIUM))
            .fold(0.0, f32::max);
        Self {
            positions: order.into_iter().enumerate().map(|(i, id)| (id.to_owned(), i + 1)).collect(),
            width: (widest * digits as f32).ceil(),
        }
    }

    pub(crate) fn space(&self, gap: f32) -> f32 {
        if self.positions.is_empty() { 0.0 } else { self.width + gap }
    }

    pub(crate) fn position(&self, id: &str) -> Option<(usize, usize)> {
        Some((*self.positions.get(id)?, self.positions.len()))
    }

    pub(crate) fn label(&self, id: &str, theme: &Theme) -> Option<Div> {
        // The parent exposes position and set size once to assistive technology.
        let (position, _) = self.position(id)?;
        Some(
            div()
                .flex_shrink_0()
                .w(px(self.width))
                .text_right()
                .text_size(px(NUMBER_SIZE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(theme.muted))
                .child(position.to_string()),
        )
    }
}

fn badge_trail_space(trail: f32, shown: f32) -> f32 {
    // The marks keep their full painted width while only their opacity fades.
    if trail > 0.0 && shown > 0.0 { trail + TRAIL_GAP } else { 0.0 }
}

/// A stacked icon takes title room only once the widest trail fits beside
/// the title and the close button as well.
fn visible_icon_count(width: f32, armed: bool, available: usize) -> usize {
    let floor = if armed { ARMED_MIN } else { PILL_MIN } + WIDEST_TRAIL + TRAIL_GAP;
    let extra = ((width - floor).max(0.0) / ICON_OFFSET) as usize;
    available.min(1 + extra)
}
const BUTTON_W: f32 = 32.0;
const BUTTON_GAP: f32 = 2.0;
const ACTIONS_W: f32 = 4.0 * BUTTON_W + 3.0 * BUTTON_GAP;
/// Back and Forward, and the space between them and the session chip.
const NAV_W: f32 = 2.0 * BUTTON_W + BUTTON_GAP;
const NAV_GAP: f32 = 4.0;
/// The sidebar toggle in the title row, with the space it keeps from the
/// buttons beside it in the Right layout.
pub const TOGGLE_W: f32 = 24.0;
pub const TOGGLE_GAP: f32 = 4.0;
const CHIP_H: f32 = 34.0;
pub(crate) const CHIP_MIN_W: f32 = 72.0;
const CHIP_MAX_LABEL: f32 = 220.0;
const CHIP_GLYPH: f32 = 16.0;
const HOST_LABEL_SIZE: f32 = 11.0;
/// Room kept free between the last pill and the buttons, to drag the window by.
const DRAG_ROOM: f32 = 56.0;
/// The fades at a scrolled strip's edges, and how far a tab brought into
/// view sits clear of them.
const FADE_W: f32 = 24.0;
const LABEL_SIZE: f32 = 13.0;
/// Space held for the connection notice beside the buttons.
const LINK_W: f32 = 150.0;
pub(crate) const STARTUP_LINK_W: f32 = 192.0;

/// What a press in the toolbar landed on. The window under it moves only
/// for presses on nothing, and a popover stays open for a press on its own
/// button, whose click then closes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    Chip,
    Eye,
    Other,
}

struct PillMotion {
    x: Spring,
    w: Spring,
}

impl PillMotion {
    fn visible_at_target(&self, scroll: f32, view: f32) -> bool {
        // During a resize the tab and the scroll may be at different points in their animations.
        let x = self.x.target();
        view > 0.0 && x + self.w.target() > scroll && x < scroll + view
    }

    fn place(&mut self, x: f32, width: f32, replacing_placeholder: bool) {
        if replacing_placeholder {
            // The placeholder and the readable pill trade places on the same frame.
            self.x.snap(x);
            self.w.snap(width);
        } else {
            self.w.set(width);
        }
    }
}

/// A tab that closed, shrinking to nothing where it stood while the others
/// close up over the room it gives back.
struct Leaving {
    title: String,
    x: f32,
    w: f32,
    shown: Spring,
}

pub struct Toolbar {
    pub(crate) focus: FocusHandle,
    /// 0 with the sidebar and its title row, 1 with the toolbar row.
    pub layout: Spring,
    /// Snap the sidebar width on the next render, when its target is known.
    pub(crate) snap_sidebar_layout: bool,
    /// 0 with the toolbar folded into its strip, 1 with it fully out.
    pub reveal: Spring,
    /// How far the pointer last was from the edge of the window's content
    /// the toolbar is on. `None` until it moves over the window.
    pub pointer_y: Option<f32>,
    /// When the pointer left the toolbar and its strip.
    pub left_at: Option<Instant>,
    /// Until when Reveal Toolbar holds a hidden toolbar up.
    pub revealed_until: Option<Instant>,
    pills: HashMap<String, PillMotion>,
    tab_focus: HashMap<String, FocusHandle>,
    leaving: Vec<Leaving>,
    /// The tabs as last drawn: ID, title, x and width.
    drawn: Vec<(String, String, f32, f32)>,
    /// Whose tabs are drawn. Another session's arrive without motion.
    session: String,
    scroll: Spring,
    /// The tab last brought into view and whether it had keyboard focus.
    kept_in_view: Option<(String, bool)>,
    /// Window button widths, visible strip width and space for each tab number.
    tab_view: ([f32; 2], f32, f32),
    chip_press: Spring,
    pane_drop: PaneDropStrip,
    pub claim: Option<Claim>,
    pub(crate) window_buttons: [chrome::ButtonGroup; 2],
    pub(crate) header_buttons: [Option<Bounds<Pixels>>; 2],
    pub(crate) chrome_title_strip: bool,
}

impl Toolbar {
    pub fn new(above: bool, focus: FocusHandle) -> Self {
        Self {
            focus,
            layout: Spring::new(if above { 1.0 } else { 0.0 }, Feel::Move),
            snap_sidebar_layout: false,
            // Folded away until a hover or Reveal Toolbar says otherwise.
            reveal: Spring::new(0.0, Feel::Move),
            pointer_y: None,
            left_at: None,
            revealed_until: None,
            pills: HashMap::new(),
            tab_focus: HashMap::new(),
            leaving: Vec::new(),
            drawn: Vec::new(),
            session: String::new(),
            scroll: Spring::pixels(0.0, Feel::Move),
            kept_in_view: None,
            tab_view: Default::default(),
            chip_press: Spring::new(0.0, Feel::Quick),
            pane_drop: PaneDropStrip::default(),
            claim: None,
            window_buttons: Default::default(),
            header_buttons: Default::default(),
            chrome_title_strip: false,
        }
    }
}

/// The tab strip's colors, from the theme: the track, the tab in front and
/// its edge, and the dividers between the others. The track is the chrome
/// moved toward the text, so it reads as set into the toolbar in light
/// themes and dark ones alike.
struct StripColors {
    track: u32,
    front: u32,
    front_edge: Hsla,
    divider: Hsla,
}

impl StripColors {
    fn new(theme: &Theme) -> Self {
        if theme.dark {
            let track = if theme.untinted { theme.bg } else { mix(theme.chrome, theme.text, 0.08) };
            Self {
                track,
                front: if theme.untinted { theme.raised } else { mix(track, theme.text, 0.08) },
                front_edge: theme.interface_edge(alpha(theme.text, 0.12)),
                divider: theme.interface_edge(alpha(theme.text, 0.20)),
            }
        } else {
            Self {
                track: mix(theme.chrome, theme.text, 0.07),
                front: theme.raised,
                front_edge: theme.interface_edge(alpha(theme.text, 0.10)),
                divider: theme.interface_edge(alpha(theme.text, 0.18)),
            }
        }
    }
}

/// How much of the divider between two neighbouring tabs shows: none beside
/// the tab in front, and it gives way as the pointer comes onto either side.
fn divider_shown(active: (bool, bool), hover: (f32, f32)) -> f32 {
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

/// [`fit_pills`], except that a tab asking whether to close doesn't switch
/// the strip to scrolling by itself. The question is up for a moment, so the
/// tabs at the ordinary floor lend it its extra room, down to their icon and
/// close target. Its left edge moves left by no more than it grows, so the ×
/// under the pointer stays inside the wider "Close?".
fn fit_with_armed(natural: &[f32], floors: &[f32], armed: Option<usize>, avail: f32, gap: f32) -> (Vec<f32>, bool) {
    let fit = fit_pills(natural, floors, avail, gap);
    let Some(armed) = armed.filter(|_| fit.1) else {
        return fit;
    };
    let ordinary = floors[armed] - (ARMED_MIN - PILL_MIN);
    let lenders = floors.iter().enumerate().filter(|&(i, &f)| i != armed && f == ordinary).count();
    let lend = (ARMED_MIN - PILL_MIN) / lenders.max(1) as f32;
    if lenders == 0 || lend > MIN_TITLE {
        return fit;
    }
    let lent: Vec<f32> =
        floors.iter().enumerate().map(|(i, &f)| if i != armed && f == ordinary { f - lend } else { f }).collect();
    let refit = fit_pills(natural, &lent, avail, gap);
    if refit.1 { fit } else { refit }
}

fn chip_natural_width(session_w: f32, host_w: f32) -> f32 {
    // The names are stacked, so only the wider line counts against the tab strip.
    10.0 + CHIP_GLYPH + 8.0 + session_w.max(host_w).ceil().min(CHIP_MAX_LABEL) + 12.0
}

pub(crate) fn remote_session_labels(label: AnyElement, host: String, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .min_w_0()
        .max_w(px(CHIP_MAX_LABEL))
        .line_height(px(15.0))
        .child(label)
        .child(
            div()
                .truncate()
                .text_size(px(HOST_LABEL_SIZE))
                .line_height(px(12.0))
                .text_color(color(theme.muted))
                .child(host),
        )
}

/// Give the fixed controls room first. The chip can truncate and the strip
/// can scroll even when the viewport is narrower than a single pill.
fn toolbar_widths(width: f32, right_w: f32, chip_natural: f32) -> (f32, f32) {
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

/// How far out the toolbar should be now: 1 shown, 0 folded into its strip.
///
/// `reveal` is the visible fraction of the toolbar, `held` whether something it
/// belongs to is open, and `left_long_enough` whether the pointer has been
/// away past [`TOOLBAR_LINGER`], which is what lets a hover mode toolbar go.
fn reveal_target(
    behavior: ToolbarBehavior,
    pointer_y: Option<f32>,
    reveal: f32,
    held: bool,
    revealed_until_future: bool,
    left_long_enough: bool,
) -> f32 {
    if behavior == ToolbarBehavior::AlwaysShow || held || revealed_until_future {
        return 1.0;
    }
    let over_toolbar = over_folding_toolbar(pointer_y, reveal);
    let on_strip = pointer_y.is_some_and(|y| y < TOOLBAR_STRIP);
    let up = match behavior {
        ToolbarBehavior::AlwaysShow => true,
        ToolbarBehavior::ShowOnHover => on_strip || over_toolbar || !left_long_enough,
        // A hidden toolbar ignores the strip; only Reveal Toolbar, or a
        // pointer left resting on the toolbar itself, brings it out.
        ToolbarBehavior::Hidden => revealed_until_future || over_toolbar,
    };
    if up { 1.0 } else { 0.0 }
}

pub(crate) fn folding_toolbar_extent(reveal: f32) -> f32 {
    TOOLBAR_STRIP + TOOLBAR_H * reveal.clamp(0.0, 1.0)
}

fn over_folding_toolbar(pointer_y: Option<f32>, reveal: f32) -> bool {
    reveal > 0.5 && pointer_y.is_some_and(|y| y < folding_toolbar_extent(reveal))
}

/// The height the bar over or under the panes takes from the layout: the
/// whole toolbar row, or the strip it folds to when it can hide. `layout_t`
/// runs from the sidebar layouts' title row at 0 to the toolbar row at 1.
pub fn bar_slot_height(behavior: ToolbarBehavior, layout_t: f32) -> f32 {
    let full = if behavior == ToolbarBehavior::AlwaysShow { TOOLBAR_H } else { TOOLBAR_STRIP };
    // At 0 the sidebar layouts own the row, so the window's row is not there.
    full * layout_t
}

/// How wide `text` is in the interface font.
pub fn text_width(window: &mut Window, text: &str, size: f32, weight: FontWeight) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let run = TextRun {
        len: text.len(),
        font: Font { weight, ..font(".SystemUIFont") },
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(text.to_owned().into(), px(size), &[run], None).width.as_f32()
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
fn sidebar_top_row_width(top: &SidebarTopRow, buttons: f32) -> f32 {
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

/// A tab as its pill shows it.
struct PillInfo {
    id: String,
    title: String,
    active: bool,
    status: TabStatus,
    icons: Vec<Option<TabMark>>,
    has_focused_pane: bool,
    armed: bool,
    renaming: bool,
    presenter: Option<PresenterToken>,
}

/// One tile per pane, including idle shells. An empty view still has a shell tile.
pub(crate) fn select_tab_icons<T>(programs: impl IntoIterator<Item = Option<T>>, limit: u8) -> Vec<Option<T>> {
    let limit = usize::from(limit);
    if limit == 0 {
        return Vec::new();
    }
    let mut out: Vec<_> = programs.into_iter().take(limit).collect();
    if out.is_empty() {
        out.push(None);
    }
    out
}

impl Workspace {
    /// Moves the chrome from the `from` layout to the one in the settings,
    /// closing what was open from the old toolbar.
    pub fn follow_toolbar_layout(&mut self, from: ToolbarLayout, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_open(window, cx);
        self.close_switcher(window, cx);
        self.close_activity(window, cx);
        self.close_tab_menu(cx);
        let to = self.settings.toolbar_layout;
        if to.has_sidebar() && self.toolbar.focus.contains_focused(window, cx) {
            self.surface.focus.focus(window, cx);
        }
        if from.has_sidebar() && !to.has_sidebar() {
            self.prune_unused_ssh_tunnels(cx);
        }
        let t = if to.has_sidebar() { 0.0 } else { 1.0 };
        // The toolbar and the title row share one row, which grows from one
        // into the other where it stays on the same edge. Gliding while it
        // jumps to the other edge would show the old row there first.
        self.toolbar.snap_sidebar_layout = self.motion == Style::Snappy;
        if self.motion == Style::Natural && from.is_below() == to.is_below() {
            // The row and the sidebar's width move as one, on the sidebar's
            // span for the direction it is taking.
            self.toolbar.layout.set_feel(if to.has_sidebar() { SIDEBAR_SHOW } else { SIDEBAR_HIDE });
            self.toolbar.layout.set(t);
        } else {
            self.toolbar.layout.snap(t);
        }
        cx.notify();
    }

    /// The reveal the toolbar wants now, from where the pointer is and what
    /// is open around it, and the bookkeeping the hover linger needs.
    pub fn toolbar_reveal_target(&mut self, now: Instant, window: &Window, cx: &App) -> f32 {
        let pointer_y = self.toolbar.pointer_y;
        let reveal = self.toolbar.reveal.value();
        // Leaving the toolbar and its strip starts the wait; coming back ends it.
        let over = pointer_y.is_some_and(|y| y < TOOLBAR_STRIP) || over_folding_toolbar(pointer_y, reveal);
        if over {
            self.toolbar.left_at = None;
        } else if self.toolbar.left_at.is_none() && pointer_y.is_some() {
            self.toolbar.left_at = Some(now);
        }
        let left_long_enough =
            self.toolbar.left_at.is_none_or(|at| now.saturating_duration_since(at) >= TOOLBAR_LINGER);
        // A list the toolbar opened keeps it in reach while it is up.
        let held = self.toolbar.focus.contains_focused(window, cx)
            || self.switcher.is_some()
            || self.activity_panel.is_some()
            || self.tab_menu.is_some()
            || matches!(self.rename.as_ref().map(|r| &r.target), Some(Target::Tab(_) | Target::Session(_)))
            || self.toolbar.claim.is_some()
            || self.show_waiting_question()
            || (!self.settings.toolbar_layout.has_sidebar() && self.tab_reorder.carrying());
        reveal_target(
            self.settings.toolbar_behavior,
            pointer_y,
            reveal,
            held,
            self.toolbar.revealed_until.is_some_and(|at| now < at),
            left_long_enough,
        )
    }

    pub(crate) fn toolbar_pointer_at(&mut self, position: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let top = chrome::client_frame_insets(window.window_decorations()).top;
        let height = chrome::frame_viewport(window).height.as_f32();
        self.toolbar_pointer(Some(((position.y - top).as_f32(), height)), window, cx);
    }

    /// Follows the pointer for a toolbar that can hide. `at` is the
    /// pointer's height from the top of the window's content and that
    /// content's height, or `None` once the pointer has left the window. A
    /// hover mode toolbar lingers after the pointer goes, so a redraw is
    /// scheduled for when the wait is over.
    pub fn toolbar_pointer(&mut self, at: Option<(f32, f32)>, window: &Window, cx: &mut Context<Self>) {
        let below = self.settings.toolbar_layout.is_below();
        self.toolbar.pointer_y = at.map(|(y, h)| if below { h - y } else { y });
        let was_out = self.toolbar.left_at.is_some();
        let before = self.toolbar.reveal.target();
        let target = self.toolbar_reveal_target(Instant::now(), window, cx);
        if !was_out && self.toolbar.left_at.is_some() && target > 0.0 {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TOOLBAR_LINGER).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        if target != before {
            cx.notify();
        }
    }

    /// Back and Forward, when the setting shows them. Each is dimmed, and
    /// does nothing, while there is nowhere for it to go.
    fn nav_button(
        &self,
        id: &'static str,
        glyph: IconName,
        cmd: Command,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let forward = cmd == Command::NavigateForward;
        let enabled = self.can_navigate(forward);
        let label = if forward { NAVIGATE_FORWARD } else { NAVIGATE_BACK };
        // A press on either is never a window drag, even while dimmed.
        let claim = cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other));
        let button = if enabled {
            self.focusable_toolbar_button(tool_button(id, label, theme, false), theme)
                .on_click(cx.listener(move |ws, _, _, cx| ws.command(cmd.clone(), cx)))
        } else {
            button_frame(id, label).text_color(color(theme.faint))
        };
        let button = button.on_mouse_down(MouseButton::Left, claim).child(icon(glyph));
        if self.settings.toolbar_layout.has_sidebar() || enabled {
            button.into_any_element()
        } else {
            crate::a11y::Control::new(button, false).into_any_element()
        }
    }

    fn nav_buttons(&self, theme: &Theme, cx: &mut Context<Self>, reverse: bool) -> Option<Div> {
        if !self.settings.show_back_forward_buttons {
            return None;
        }
        let group = div().flex().items_center().flex_shrink_0().gap(px(BUTTON_GAP));
        let group = group
            .child(self.nav_button("toolbar-back", IconName::ChevronLeft, Command::NavigateBack, theme, cx))
            .child(self.nav_button("toolbar-forward", IconName::ChevronRight, Command::NavigateForward, theme, cx));
        Some(if reverse { group.flex_row_reverse() } else { group })
    }

    pub(crate) fn focus_toolbar_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.toolbar_layout.has_sidebar() {
            self.focus_sidebar_filter(window, cx);
            return;
        }
        self.after_palette_closed(window, cx, |ws, window, cx| {
            let Some(id) = ws.main_tab_id().map(str::to_owned) else { return };
            ws.toolbar.revealed_until = Some(Instant::now() + TOOLBAR_REVEAL);
            cx.on_next_frame(window, move |ws, window, cx| {
                if ws.main_tab_id() == Some(id.as_str())
                    && ws.stage_input_in(window)
                    && let Some(focus) = ws.toolbar.tab_focus.get(&id)
                {
                    focus.focus(window, cx);
                    cx.notify();
                }
            });
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TOOLBAR_REVEAL).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
            cx.notify();
        });
    }

    /// Holds a hidden toolbar up for a moment, as Reveal Pane Header does for
    /// a hidden pane's bar.
    pub fn reveal_toolbar(&mut self, cx: &mut Context<Self>) {
        if self.settings.toolbar_behavior != ToolbarBehavior::Hidden {
            return;
        }
        self.toolbar.revealed_until = Some(Instant::now() + TOOLBAR_REVEAL);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOOLBAR_REVEAL).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
    }

    fn focusable_toolbar_button(&self, button: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
        button.when(!self.settings.toolbar_layout.has_sidebar(), |d| toolbar_focus_style(d.tab_index(0), theme))
    }

    pub(crate) fn pane_drop_strip_hit(&self, at: Point<Pixels>) -> Option<PaneDropStripHit> {
        self.toolbar.pane_drop.hit(at)
    }

    /// A sidebar row takes a dragged pane like its tab's pill in the strip.
    pub(crate) fn watch_pane_drop_row<T: ParentElement>(&self, row: T, tab: String) -> T {
        self.toolbar.pane_drop.watch(row, DropPart::Row(tab))
    }

    /// A visible close button on a sidebar row blocks the row's drop, as on a pill.
    pub(crate) fn watch_pane_drop_close<T: ParentElement>(&self, button: T, tab: String) -> T {
        self.toolbar.pane_drop.watch_close(button, tab, true)
    }

    /// Paints after the sidebar's rows, so the outline is on top of them.
    pub(crate) fn pane_drop_row_preview(&self, accent: u32, cx: &Context<Self>) -> impl IntoElement + use<> {
        pane_drop::preview(accent, cx)
    }

    /// Start with no targets, including on frames where the toolbar is hidden.
    pub(crate) fn pane_drop_geometry_start(&self) -> impl IntoElement + use<> {
        self.toolbar.pane_drop.frame_start()
    }

    /// The toolbar row, `width` wide, its content faded in by
    /// `fade`.
    #[allow(clippy::too_many_arguments)]
    pub fn above_bar(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        fade: f32,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let [left, right] = self.toolbar.window_buttons;
        if self.toolbar.session != self.shown_id() {
            self.toolbar.session = self.shown_id().to_owned();
            self.toolbar.pills.clear();
            self.toolbar.tab_focus.clear();
            self.toolbar.leaving.clear();
            self.toolbar.drawn.clear();
            self.toolbar.scroll.snap(0.0);
            self.toolbar.kept_in_view = None;
        }
        let label = self.session_label();
        let startup_failed = matches!(self.status(), crate::workspace::Link::StartupFailed(_));
        let host = if startup_failed {
            Some(self.startup_host_name())
        } else if rex_core::server::same_server(self.endpoint(), &self.local_server) {
            Some(self.current_host_name())
        } else {
            self.settings.host_name(self.endpoint())
        };
        let renaming_session =
            matches!(self.rename.as_ref().map(|r| &r.target), Some(Target::Session(id)) if id == self.shown_id());
        let mut label_w = text_width(window, &label, LABEL_SIZE, FontWeight::SEMIBOLD);
        if renaming_session {
            label_w = label_w.max(160.0);
        }
        // Keep the host's width during an inline rename so bringing the subtitle
        // back doesn't take space away from the tab strip.
        let host_w = host.as_ref().map_or(0.0, |name| text_width(window, name, HOST_LABEL_SIZE, FontWeight::NORMAL));
        let link = self.link_indicator(theme, now, animating);
        let nav = self.nav_buttons(theme, cx, false);
        let question_w = (width * 0.28).clamp(84.0, 210.0);
        let question = if self.palette.is_none() && !self.popover_has_keys() {
            self.question_chip(theme, question_w, cx)
                .map(|chip| chip.when(!self.has_script_question_card(), |d| self.focusable_toolbar_button(d, theme)))
        } else {
            None
        };
        let link_w = if startup_failed { STARTUP_LINK_W } else { LINK_W };
        let [pad_left, pad_right] = self.bar_pads();
        let fixed_w = ACTIONS_W
            + if question.is_some() { question_w + 6.0 } else { 0.0 }
            + left.width()
            + right.width()
            + (pad_left - PAD_X)
            + (pad_right - PAD_X)
            + if link.is_some() { link_w } else { 0.0 }
            + if nav.is_some() { NAV_W + NAV_GAP } else { 0.0 };
        let (chip_w, avail) = toolbar_widths(width, fixed_w, chip_natural_width(label_w, host_w));
        let placeholder = matches!(self.tiled_drag_strip_preview(), Some(PaneDropStripHit::NewTab));
        // A label drop needs a placeholder even when the tabs fill or overflow the strip.
        let track_avail = if placeholder { avail - avail.min(pane_drop::PLACEHOLDER_WIDTH) } else { avail };

        let landing = self.surface.tiled_drop_presentation.new_tab_landing(self.snapshot()).map(str::to_owned);
        let tab_shortcuts = self.tab_shortcut_hints(window, cx);
        let numbers = TabNumbers::new(self, window);
        let mut pills = self.pill_infos();
        self.tab_reorder.project(self.shown_id(), &mut pills, |p| &p.id);
        let flat_single = self.settings.tabs_fill_space && pills.len() == 1;
        let mut natural = vec![PILL_IDEAL; pills.len()];
        let room = (track_avail - 2.0 * TRACK_INSET).max(0.0);
        if self.settings.tabs_fill_space && !pills.is_empty() {
            let share = ((room - PILL_GAP * (pills.len() as f32 - 1.0)) / pills.len() as f32).max(0.0);
            for w in &mut natural {
                *w = w.max(share);
            }
        }
        let number_space = numbers.space(PILL_INNER_GAP);
        let floors: Vec<f32> = pills
            .iter()
            .map(|p| {
                number_space
                    + if p.renaming {
                        RENAME_MIN
                    } else if p.armed {
                        ARMED_MIN
                    } else {
                        PILL_MIN
                    }
            })
            .collect();
        let armed = pills.iter().position(|p| p.armed);
        let (widths, overflow) = fit_with_armed(&natural, &floors, armed, room, PILL_GAP);
        let xs = offsets(&widths, PILL_GAP);
        let content_w = xs.last().zip(widths.last()).map_or(0.0, |(x, w)| x + w);
        let track_w = if pills.is_empty() { 0.0 } else { (content_w + 2.0 * TRACK_INSET).min(track_avail).max(0.0) };
        // Tabs that fit sit just inside the track. A strip that scrolls is
        // cut off further in, where the track is still its full height.
        let inset = if overflow { SCROLL_INSET } else { TRACK_INSET };
        let view_w = (track_w - 2.0 * inset).max(0.0);
        let button_widths = [left.width(), right.width()];
        let (old_buttons, old_view_w, old_number_space) =
            std::mem::replace(&mut self.toolbar.tab_view, (button_widths, view_w, number_space));
        let old_scroll = self.toolbar.scroll.target();
        // Wider numbers can move a visible tab out of the clip even when
        // the strip itself hasn't shrunk. Preserve manual scrolling away.
        let keep_visible = (view_w < old_view_w || old_buttons != button_widths || old_number_space != number_space)
            && self
                .toolbar
                .kept_in_view
                .as_ref()
                .and_then(|(id, _)| self.toolbar.pills.get(id))
                .is_some_and(|tab| tab.visible_at_target(old_scroll, old_view_w));

        let style = self.motion;
        // Follow keyboard focus even before the user activates that tab.
        let max_scroll = (content_w - view_w).max(0.0);
        let focused_at = pills
            .iter()
            .position(|p| self.toolbar.tab_focus.get(&p.id).is_some_and(|focus| focus.contains_focused(window, cx)));
        let mut target = old_scroll;
        if let Some(i) = focused_at.or_else(|| pills.iter().position(|p| p.active)) {
            let id = &pills[i].id;
            let focused = focused_at.is_some();
            if keep_visible
                || self
                    .toolbar
                    .kept_in_view
                    .as_ref()
                    .is_none_or(|(last, had_focus)| last != id || (focused && !had_focus))
            {
                target = scroll_to_show(target, xs[i], widths[i], view_w, content_w);
                self.toolbar.kept_in_view = Some((id.clone(), focused));
            } else if let Some((_, had_focus)) = &mut self.toolbar.kept_in_view {
                *had_focus = focused;
            }
        }
        self.toolbar.scroll.set(target.clamp(0.0, max_scroll));
        // Move the tabs with the shrinking clip edge instead of chasing it a few frames later.
        let track = self.tab_reorder.track(&self.toolbar.session, Axis::X);
        let moving = self.tab_reorder.moving(&track);
        let strip_style = if keep_visible && overflow && view_w < old_view_w && !moving { Style::Off } else { style };
        let scroll = self.toolbar.scroll.step(strip_style, now);
        *animating |= !self.toolbar.scroll.settled();
        // A still lane draws the pills where they sit; only a drag or a
        // landing builds the slots it moves them between.
        let tabs = if moving {
            let ids: Vec<&str> = pills.iter().map(|p| p.id.as_str()).collect();
            self.tab_reorder.layout(track.clone(), &ids, &widths, PILL_GAP, scroll)
        } else {
            Layout::still()
        };

        // Tabs gone since the last frame fade where they were.
        let mut drawn = std::mem::take(&mut self.toolbar.drawn);
        if !drawn.is_empty() && !drawn.iter().map(|(id, ..)| id).eq(tabs.order(pills.len()).map(|i| &pills[i].id)) {
            let live: HashSet<_> = pills.iter().map(|p| p.id.as_str()).collect();
            for (id, title, x, w) in drawn.drain(..) {
                if live.contains(id.as_str()) {
                    continue;
                }
                self.toolbar.pills.remove(&id);
                if self.toolbar.tab_focus.remove(&id).is_some_and(|focus| focus.contains_focused(window, cx)) {
                    self.surface.focus.focus(window, cx);
                }
                if style != Style::Off {
                    let mut shown = Spring::new(1.0, TOOLBAR_TAB);
                    shown.set(0.0);
                    self.toolbar.leaving.push(Leaving { title, x, w, shown });
                }
            }
        } else {
            drawn.clear();
        }

        let colors = StripColors::new(theme);
        let mut hover_key = String::from("p:");
        let count = pills.len();
        let fresh = self.toolbar.pills.is_empty();
        let mut elements: Vec<AnyElement> = Vec::new();
        let mut lifted_pill = None;
        let mut flat_span = None;
        let mut dividers = Vec::new();
        let mut before: Option<(bool, f32, f32)> = None;
        // Keep clipped tabs in the accessibility tree and focus order so a
        // screen reader can reach them before the strip scrolls them into view.
        let expose_clipped_tabs = window.is_a11y_active() || self.toolbar.focus.contains_focused(window, cx);
        // How far the tabs reach as drawn, so the track grows and shrinks
        // with them instead of jumping to where they are headed. A chip held
        // by the pointer is out of the lane, so its own slot counts and the
        // track neither stretches out to it nor shrinks behind it.
        let mut drawn_w: f32 = tabs.extent(&widths).unwrap_or(0.0);
        for i in tabs.order(count) {
            let p = &mut pills[i];
            hover_key.truncate(2);
            hover_key.push_str(&p.id);
            let hover = self.hover_amount_with_style(&hover_key, style.natural_only(), now, animating);
            let (tx, tw) = (xs[i], widths[i]);
            let m = self.toolbar.pills.entry(p.id.clone()).or_insert_with(|| {
                // A new tab opens out from nothing where it lands; the first
                // tabs drawn are simply there.
                let mut w = Spring::pixels(if fresh { tw } else { 0.0 }, TOOLBAR_TAB);
                w.set(tw);
                PillMotion { x: Spring::pixels(tx, TOOLBAR_TAB), w }
            });
            m.place(tx, tw, landing.as_deref() == Some(p.id.as_str()));
            let (x, lifted) = tabs.step(i, tx, &mut m.x, strip_style, now);
            let w = m.w.step(strip_style, now);
            *animating |= !m.x.settled() || !m.w.settled();
            if tabs.has_landed(i, lifted) {
                self.tab_reorder.landed();
            }
            if !lifted {
                drawn_w = drawn_w.max(x + w);
            }
            let grown = (w / tw.max(1.0)).clamp(0.0, 1.0);
            // A divider straddles the edge of its tab. Keep both halves
            // at the clip, even if the tab itself has scrolled out.
            if let Some((active, previous_hover, shown)) = before
                && !lifted
                && (!overflow || (x + 0.5 > scroll && x - 0.5 < scroll + view_w))
            {
                let show =
                    divider_shown((active, p.active), (previous_hover, hover)) * shown.min(ease_out_cubic(grown));
                if show > 0.0 {
                    dividers.push(
                        div()
                            .absolute()
                            .left(px(x - scroll - 0.5))
                            .top(px((PILL_H - DIVIDER_H) / 2.0))
                            .w(px(1.0))
                            .h(px(DIVIDER_H))
                            .bg(colors.divider)
                            .opacity(show)
                            .into_any_element(),
                    );
                }
            }
            before = Some((p.active || lifted, hover, ease_out_cubic(grown)));
            let visible = x + w > scroll && x < scroll + view_w;
            if lifted || visible || expose_clipped_tabs {
                let left = x - scroll + if lifted { inset } else { 0.0 };
                let focus = self
                    .toolbar
                    .tab_focus
                    .entry(p.id.clone())
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone();
                let pill = self.pill(
                    p,
                    left,
                    w,
                    grown,
                    hover,
                    lifted,
                    flat_single,
                    fade,
                    &colors,
                    theme,
                    &focus,
                    &numbers,
                    tab_shortcuts.get(&p.id).map(String::as_str),
                    window,
                    now,
                    animating,
                    cx,
                );
                let grab = (!p.renaming).then(|| Grab { track: track.clone(), tab: p.id.clone(), start: x });
                let (position, total) = numbers.position(&p.id).unwrap_or((i + 1, count));
                let pill =
                    chrome::tab_drag::press(pill.aria_position_in_set(position).aria_size_of_set(total), grab, cx);
                if lifted {
                    lifted_pill = Some(pill);
                } else {
                    if flat_single && w > 0.0 {
                        flat_span = Some((left, left + w));
                    }
                    if visible && fade > 0.0 && w > 0.0 {
                        // Measure beside the pill to include its border. The close
                        // button records after it, inside the pill's tighter mask.
                        elements.push(
                            self.toolbar
                                .pane_drop
                                .measure(DropPart::Tab(p.id.clone()))
                                .left(px(left))
                                .w(px(w))
                                .h(px(PILL_H))
                                .into_any_element(),
                        );
                    }
                    elements.push(pill.into_any_element());
                }
            }
            drawn.push((std::mem::take(&mut p.id), std::mem::take(&mut p.title), x, w));
        }
        self.toolbar.drawn = drawn;

        let mut ghosts = Vec::new();
        for l in &mut self.toolbar.leaving {
            let shown = l.shown.step(style, now).clamp(0.0, 1.0);
            *animating |= !l.shown.settled();
            let width = l.w * shown;
            drawn_w = drawn_w.max(l.x + width);
            let left = l.x - scroll;
            let right = left + width;
            let ghost = |x| {
                div()
                    .absolute()
                    .left(px(x))
                    .w(px(width))
                    .h(px(PILL_H))
                    .opacity(shown)
                    .px(px(PILL_PAD_L + TAB_ICON + PILL_INNER_GAP))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_color(color(theme.muted))
                    .child(div().truncate().child(l.title.clone()))
            };
            if let Some((tab_left, tab_right)) = flat_span.filter(|&(a, b)| left < b && right > a) {
                // The flat tab has no fill to hide a closing title. Clip it rather
                // than shrink it so the text doesn't reflow.
                for (start, end) in [(left, tab_left), (tab_right, right)] {
                    if end > start {
                        ghosts.push(
                            div()
                                .absolute()
                                .left(px(start))
                                .w(px(end - start))
                                .h(px(PILL_H))
                                .overflow_hidden()
                                .child(ghost(left - start))
                                .into_any_element(),
                        );
                    }
                }
            } else {
                ghosts.push(ghost(left).into_any_element());
            }
        }
        self.toolbar.leaving.retain(|l| !l.shown.settled());
        let track_w =
            if overflow || drawn_w <= 0.0 { track_w } else { (drawn_w + 2.0 * TRACK_INSET).min(track_avail).max(0.0) };

        // Fades say there are tabs past the edge of a strip that scrolls.
        let track_color = colors.track;
        let fade_edge = |left: bool, amount: f32| {
            let solid = alpha(track_color, amount);
            let clear = alpha(track_color, 0.0);
            let d = div().absolute().top_0().bottom_0().w(px(FADE_W));
            if left {
                d.left_0().bg(linear_gradient(90.0, linear_color_stop(solid, 0.0), linear_color_stop(clear, 1.0)))
            } else {
                d.right_0().bg(linear_gradient(90.0, linear_color_stop(clear, 0.0), linear_color_stop(solid, 1.0)))
            }
        };
        let left_fade = (scroll / FADE_W).clamp(0.0, 1.0);
        let right_fade = ((max_scroll - scroll) / FADE_W).clamp(0.0, 1.0);
        // Keep the horizontal scroll clip, but give an inline editor the toolbar's vertical clearance.
        let clearance = if self.rename.as_ref().is_some_and(|r| matches!(r.target, Target::Tab(_))) {
            crate::text_field_chrome::RING_WIDTH
        } else {
            Pixels::ZERO
        };

        let track = div()
            .id("tab-track")
            .role(Role::TabList)
            .aria_label("Tabs")
            .relative()
            .flex_shrink_0()
            .w(px(track_w))
            .h(px(TOOLBAR_H))
            .on_scroll(cx.listener(move |ws, ev: &ScrollEvent, _, cx| {
                let d = ev.delta.pixel_delta(px(PILL_H));
                // A wheel moves the strip sideways; so does a sideways swipe.
                let by = if d.x.as_f32().abs() > d.y.as_f32().abs() { -d.x.as_f32() } else { -d.y.as_f32() };
                let to = (ws.toolbar.scroll.target() + by).clamp(0.0, max_scroll);
                ws.toolbar.scroll.set(to);
                cx.notify();
            }))
            .when(track_w > 0.0, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px((TOOLBAR_H - TRACK_H) / 2.0))
                        .h(px(TRACK_H))
                        .rounded_full()
                        .bg(color(track_color)),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(px(inset))
                    .right(px(inset))
                    .top(px((TOOLBAR_H - PILL_H) / 2.0) - clearance)
                    .h(px(PILL_H) + clearance * 2.0)
                    .pt(clearance)
                    .overflow_hidden()
                    .child(
                        track.watch(
                            div()
                                .relative()
                                .h(px(PILL_H))
                                .children(ghosts)
                                .children(dividers)
                                .children(elements)
                                .when(left_fade > 0.0, |d| d.child(fade_edge(true, left_fade)))
                                .when(right_fade > 0.0, |d| d.child(fade_edge(false, right_fade))),
                            None,
                        ),
                    ),
            )
            .children(lifted_pill.map(|pill| {
                div().absolute().top(px((TOOLBAR_H - PILL_H) / 2.0)).left_0().w_full().h(px(PILL_H)).child(pill)
            }));
        let tail = div()
            .relative()
            .flex_1()
            .h_full()
            .min_w_0()
            .when(fade > 0.0, |d| self.toolbar.pane_drop.watch(d, DropPart::Tail));
        // The reveal slides the strip in from the left. The margin belongs
        // to the strip, so what it clips is the lifted chip and not itself.
        let strip = div()
            .flex()
            .items_center()
            .flex_1()
            .min_w(px(track_w))
            .h_full()
            .ml(px(-8.0 * (1.0 - fade)))
            .overflow_hidden()
            .child(track)
            .child(tail);

        let chip = self
            .session_chip(theme, now, animating, chip_w, label, host, renaming_session, cx)
            .when(fade > 0.0, |d| self.toolbar.pane_drop.watch(d, DropPart::Session));
        div()
            .id("workspace-toolbar")
            .role(Role::Toolbar)
            .aria_label("Workspace toolbar")
            .track_focus(&self.toolbar.focus)
            .tab_group()
            .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                if ws.rename.is_some() {
                    return;
                }
                if ev.keystroke.modifiers == Modifiers::default()
                    && matches!(ev.keystroke.key.as_str(), "left" | "right")
                {
                    let current = ws.toolbar.drawn.iter().position(|(id, ..)| {
                        ws.toolbar.tab_focus.get(id).is_some_and(|focus| focus.contains_focused(window, cx))
                    });
                    if let Some(current) = current {
                        let next = if ev.keystroke.key == "left" {
                            current.saturating_sub(1)
                        } else {
                            (current + 1).min(ws.toolbar.drawn.len() - 1)
                        };
                        if let Some(focus) = ws.toolbar.tab_focus.get(&ws.toolbar.drawn[next].0) {
                            focus.focus(window, cx);
                            cx.notify();
                        }
                    }
                }
                if ev.keystroke.key == "escape" && ev.keystroke.modifiers == Modifiers::default() {
                    if ws.armed_close.take().is_some() {
                        cx.notify();
                    }
                    ws.surface.focus.focus(window, cx);
                }
                // The focused control has had the press. The terminal must not get it as well.
                cx.stop_propagation();
            }))
            .when(self.rename.is_none(), |d| {
                // A pointer click on the chrome leaves the pane ready for typing.
                d.capture_any_mouse_down(|_, window, _| window.prevent_default())
            })
            .flex()
            .flex_row()
            .items_center()
            .size_full()
            .pl(px(pad_left))
            .pr(px(pad_right))
            .opacity(fade)
            .children(left.render(true, theme, window))
            .children(nav.map(|n| n.mr(px(NAV_GAP))))
            .child(chip)
            .child(div().w(px(8.0)).flex_shrink_0())
            .child(strip)
            .children(question.map(|chip| chip.w(px(question_w)).ml(px(6.0))))
            .children(link.map(|l| div().flex_shrink_0().max_w(px(link_w - 6.0)).mr(px(6.0)).child(l)))
            .child(self.toolbar_actions(theme, false, false, cx))
            .children(right.render(false, theme, window))
            .when(fade > 0.0 && (self.pane_drag_captures_pointer() || self.new_tab_drop_pending()), |d| {
                d.child(pane_drop::preview(theme.accent, cx))
            })
    }

    pub(crate) fn question_chip(&self, theme: &Theme, max_width: f32, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let label = self.waiting_question_label()?;
        let button = div()
            .id("script-question-chip")
            .when(!self.has_script_question_card(), |d| d.role(Role::Button).aria_label(label.clone()))
            .occlude()
            .flex_shrink_0()
            .max_w(px(max_width))
            .h(px(28.0))
            .px(px(9.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .bg(color(mix(theme.raised, theme.accent, 0.16)))
            .text_color(color(theme.text))
            .text_size(px(12.0))
            .child(div().min_w_0().truncate().child(label))
            .when(!self.has_script_question_card(), |d| {
                d.cursor_pointer().hover(|d| d.bg(color(mix(theme.raised, theme.accent, 0.28)))).on_click(cx.listener(
                    |ws, _, window, cx| {
                        ws.open_waiting_question(window, cx);
                    },
                ))
            });
        Some(crate::bounds::watching(button, "script-question-chip"))
    }

    /// Common actions are in both title rows, outside the scrollable tab
    /// strip. The sidebar's title row has Back and Forward among them.
    fn activity_button(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let eye_open = self.activity_open();
        let summary = self.activity_summary();
        let button = self
            .focusable_toolbar_button(tool_button("toolbar-activity", SHOW_ACTIVITY, theme, eye_open), theme)
            .aria_toggled(eye_open.into())
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Eye)))
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_activity(window, cx)))
            .child(eye_glyph(theme, eye_open, summary));
        // The popover hangs from this button, so its own tooltip would sit
        // over it.
        if eye_open {
            button
        } else {
            chrome::command_tip(
                button,
                "toolbar-activity",
                SHOW_ACTIVITY,
                &Command::ShowActivity,
                &self.keys,
                self.settings.toolbar_layout.is_below(),
                theme,
            )
        }
        .into_any_element()
    }

    fn commands_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let button = self
            .focusable_toolbar_button(tool_button("toolbar-commands", COMMAND_PALETTE, theme, false), theme)
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
            .on_click(cx.listener(|ws, _, window, cx| ws.command_in(Command::OpenPalette, window, cx)))
            .child(icon(IconName::Command));
        if self.palette.is_some() {
            button
        } else {
            chrome::command_tip(
                button,
                "toolbar-commands",
                COMMAND_PALETTE,
                &Command::OpenPalette,
                &self.keys,
                self.settings.toolbar_layout.is_below(),
                theme,
            )
        }
        .into_any_element()
    }

    fn new_tab_action_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let new_tab = self
            .focusable_toolbar_button(tool_button("toolbar-new-tab", NEW_TAB, theme, false), theme)
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
            .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::NewTab, cx)))
            .child(icon(IconName::Plus));
        chrome::command_tip(
            new_tab,
            "toolbar-new-tab",
            NEW_TAB,
            &Command::NewTab,
            &self.keys,
            self.settings.toolbar_layout.is_below(),
            theme,
        )
        .into_any_element()
    }

    /// Linux desktops have no app menu, so this is the window's visible way
    /// into Settings besides its shortcut and the palette.
    pub(crate) fn settings_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let settings = self
            .focusable_toolbar_button(tool_button("toolbar-settings", SETTINGS, theme, false), theme)
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Other)))
            .on_click(cx.listener(|ws, _, window, cx| ws.command_in(Command::OpenSettings, window, cx)))
            .child(icon(IconName::Settings));
        chrome::command_tip(
            settings,
            "toolbar-settings",
            SETTINGS,
            &Command::OpenSettings,
            &self.keys,
            self.settings.toolbar_layout.is_below(),
            theme,
        )
        .into_any_element()
    }

    /// The toolbar row's padding at each end. Window controls at an end keep
    /// their outer button on the column of the outer pane header buttons.
    pub(crate) fn bar_pads(&self) -> [f32; 2] {
        let edges = chrome::stage_edges(self.settings.pane_style);
        let groups = self.toolbar.window_buttons;
        [0, 1].map(|side| if groups[side].count() > 0 { edges[side] } else { PAD_X })
    }

    /// One control of the sidebar's top row, as it draws there.
    pub fn sidebar_control(
        &mut self,
        control: SidebarControl,
        open: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match control {
            SidebarControl::WindowControls => {
                let right = self.settings.toolbar_layout.is_right();
                self.toolbar.window_buttons[usize::from(right)]
                    .render(!right, theme, window)
                    .unwrap_or_else(div)
                    .into_any_element()
            }
            SidebarControl::Toggle => {
                let glyph = match (self.settings.toolbar_layout.is_right(), open) {
                    (false, true) => IconName::PanelLeftClose,
                    (false, false) => IconName::PanelLeft,
                    (true, true) => IconName::PanelRightClose,
                    (true, false) => IconName::PanelRight,
                };
                chrome::icon_button("toggle-sidebar", theme)
                    .role(Role::Button)
                    .aria_label(crate::commands::TOGGLE_SIDEBAR)
                    .aria_toggled(open.into())
                    .child(icon(glyph))
                    .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::ToggleSidebar, cx)))
                    .into_any_element()
            }
            SidebarControl::Back => {
                self.nav_button("toolbar-back", IconName::ChevronLeft, Command::NavigateBack, theme, cx)
            }
            SidebarControl::Forward => {
                self.nav_button("toolbar-forward", IconName::ChevronRight, Command::NavigateForward, theme, cx)
            }
            SidebarControl::Activity => self.activity_button(theme, cx),
            SidebarControl::Commands => self.commands_button(theme, cx),
            SidebarControl::NewTab => self.new_tab_action_button(theme, cx),
        }
    }

    pub fn sidebar_row_group(
        &mut self,
        controls: &[SidebarControl],
        open: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let children = controls.iter().map(|c| self.sidebar_control(*c, open, theme, window, cx)).collect::<Vec<_>>();
        div().flex().items_center().flex_shrink_0().gap(px(BUTTON_GAP)).children(children)
    }

    pub fn toolbar_actions(&mut self, theme: &Theme, with_nav: bool, reverse: bool, cx: &mut Context<Self>) -> Div {
        let mut items: Vec<AnyElement> = Vec::new();
        if with_nav && let Some(nav) = self.nav_buttons(theme, cx, reverse) {
            items.push(nav.into_any_element());
        }
        items.push(self.activity_button(theme, cx));
        items.push(self.commands_button(theme, cx));
        items.push(self.new_tab_action_button(theme, cx));
        items.push(self.settings_button(theme, cx));
        if reverse {
            items.reverse();
        }
        div().flex().items_center().flex_shrink_0().gap(px(BUTTON_GAP)).children(items)
    }

    fn pill_infos(&self) -> Vec<PillInfo> {
        let snapshot = self.snapshot();
        let active = self.main_tab_id().unwrap_or_default();
        let now = Instant::now();
        session::windows(snapshot.raw())
            .enumerate()
            .filter(|(_, w)| !self.is_pane_drop_holder_tab(rex_core::view::Window::of(w)))
            .map(|(i, w)| {
                let id = w["window_id"].as_str().unwrap_or_default().to_owned();
                let armed = matches!(&self.armed_close, Some((a, at)) if *a == id
                    && now.duration_since(*at) < chrome::ARMED_CLOSE);
                let renaming = matches!(self.rename.as_ref().map(|r| &r.target), Some(Target::Tab(t)) if *t == id);
                PillInfo {
                    title: self.window_name(w, i),
                    active: id == active,
                    status: self.tab_status(w),
                    icons: self.window_tab_icons(w, self.settings.show_tab_icons),
                    has_focused_pane: w["focused_block_id"].as_str().is_some_and(|id| {
                        !id.is_empty() && session::window_blocks(w).any(|block| block["block_id"].as_str() == Some(id))
                    }),
                    armed,
                    renaming,
                    presenter: self.presented_tab(&id),
                    id,
                }
            })
            .collect()
    }

    /// Live tabs already have the pane flavors. Only a stale focus needs
    /// the session and sidebar lookup used for cached tabs.
    pub(crate) fn window_tab_icons(&self, w: &Value, limit: u8) -> Vec<Option<TabMark>> {
        let window = rex_core::view::Window::of(w);
        let focused = window.focused_block_id();
        let mark = |id, b: rex_core::view::Block<'_>| {
            self.tab_mark_for_view(id, rex_core::block_view::View::for_kind(b.flavor()))
        };
        let first = focused.into_iter().map(|id| match window.block(id) {
            Some(b) => mark(id, b),
            None => self.pane_tab_mark(id),
        });
        let others = window
            .blocks()
            .filter_map(|b| Some((b.id()?, b)))
            .filter(|(id, _)| Some(*id) != focused)
            .map(|(id, b)| mark(id, b));
        select_tab_icons(first.chain(others), limit)
    }

    /// The icons a tab shows, in the toolbar and the sidebar alike: the
    /// programs its panes run, focused pane first, at most `limit` of them,
    /// or the shell's when none is known. A known program's mark is the one
    /// its pane's header shows.
    pub(crate) fn tab_icons<'a>(
        &self,
        focused: Option<&'a str>,
        blocks: impl IntoIterator<Item = &'a str>,
        limit: u8,
    ) -> Vec<Option<TabMark>> {
        let others = blocks.into_iter().filter(|id| Some(*id) != focused);
        select_tab_icons(focused.into_iter().chain(others).map(|b| self.pane_tab_mark(b)), limit)
    }

    pub(crate) fn pane_tab_mark(&self, block: &str) -> Option<TabMark> {
        self.tab_mark_for_view(block, self.block_presentation(block).view)
    }

    fn tab_mark_for_view(&self, block: &str, view: rex_core::block_view::View) -> Option<TabMark> {
        match view {
            rex_core::block_view::View::Terminal => self.activity.tab_mark(block),
            view => Some(TabMark::Block(view)),
        }
    }

    pub(crate) fn tab_card_icon(&self, mark: Option<&TabMark>, focus: IconFocus, theme: &Theme) -> AnyElement {
        tab_icon_at_height(theme, mark, focus, self.tab_icon_style(), true, crate::tooltip::LIST_ICON_HEIGHT)
            .into_any_element()
    }

    pub(crate) fn tab_icon_style(&self) -> TabIconStyle {
        TabIconStyle { tint: self.settings.tab_icon_color, shell: self.settings.shell_icon_theme }
    }

    pub(crate) fn tab_restore_button(
        &self,
        tab: &str,
        token: PresenterToken,
        side: f32,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let id = format!("tab-restore:{tab}");
        let button = div()
            .id(SharedString::from(id.clone()))
            .role(Role::Button)
            .aria_label(crate::commands::RESTORE_TAB_WINDOW)
            .size(px(side))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(color(theme.text))
            .cursor_pointer()
            .hover(|d| d.bg(alpha(theme.text, 0.12)))
            .child(compact(IconName::AppWindow))
            .tooltip(crate::settings_window::kit::text_tooltip(crate::commands::RESTORE_TAB_WINDOW.into(), theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |ws, _, window, cx| {
                cx.stop_propagation();
                if ws.toolbar_tab_action_available(window) {
                    ws.restore_presented_tab(token, cx);
                }
            }))
            .on_a11y_action(accesskit::Action::Click, {
                let ws = cx.weak_entity();
                move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| {
                        if ws.toolbar_tab_action_available(window) {
                            ws.restore_presented_tab(token, cx);
                        }
                    });
                }
            });
        crate::bounds::watching(self.focusable_toolbar_button(button, theme), id)
    }

    #[allow(clippy::too_many_arguments)]
    fn pill(
        &mut self,
        p: &PillInfo,
        x: f32,
        w: f32,
        grown: f32,
        hover: f32,
        lifted: bool,
        flat_single: bool,
        row_fade: f32,
        colors: &StripColors,
        theme: &Theme,
        focus: &FocusHandle,
        numbers: &TabNumbers,
        shortcut: Option<&str>,
        window: &mut Window,
        now: Instant,
        animating: &mut bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hover_key = format!("p:{}", p.id);
        let id = p.id.clone();
        let (go, menu, close, accessible_go) = (id.clone(), id.clone(), id.clone(), id.clone());
        let ink = if p.active { color(theme.text) } else { color(mix(theme.muted, theme.text, hover)) };
        // Every tab's close button comes out under the pointer and takes its
        // room from the title then, so a narrow tab keeps its letters at rest.
        let close_shown = if p.presenter.is_some() || p.armed || (!p.renaming && focus.contains_focused(window, cx)) {
            1.0
        } else {
            hover
        };
        let close_w = if p.armed && p.presenter.is_none() { CLOSE_ARMED } else { CLOSE };
        let guard_key = format!("toolbar-close:{id}");
        self.close_guard.note(&guard_key, if p.presenter.is_some() { 0.0 } else { close_shown }, now);
        let number_space = numbers.space(PILL_INNER_GAP);
        let icon_count = visible_icon_count(w - number_space, p.armed, p.icons.len());
        let icons = &p.icons[..icon_count];
        let lead = number_space
            + PILL_EDGES
            + PILL_PAD_L
            + tab_icons_width(icon_count)
            + if icons.is_empty() { 0.0 } else { PILL_INNER_GAP };
        // The label column, at rest and with the close button out.
        let rest_column = w - lead - PILL_PAD_REST;
        let open_column = w - lead - PILL_INNER_GAP - close_w - PILL_PAD_R;
        let trail = crate::tab_status::trail_width(&p.status, icons.is_empty());
        // At rest the trail may take the padding that keeps a cut title clear
        // of the divider; that is what fits the widest trail at the floor.
        let pad_rest = PILL_PAD_REST - (trail - rest_column).clamp(0.0, PILL_PAD_REST - PILL_PAD_R);
        let pad_r = PILL_PAD_R + (pad_rest - PILL_PAD_R) * (1.0 - close_shown);
        // A trail that can't sit whole beside the close button and a letter of
        // the title fades out while the button is out, rather than showing cut
        // off at its left or leaving the tab without a name.
        let trail_shown =
            if trail > 0.0 && trail + TRAIL_GAP + MIN_TITLE > open_column { 1.0 - close_shown } else { 1.0 };
        let column = w - lead - pad_r - close_shown * (close_w + PILL_INNER_GAP);
        let title_room = column - if trail > 0.0 { (trail + TRAIL_GAP) * trail_shown } else { 0.0 };
        // A fade wider than half the title would hide its last letter.
        let title_fade_w = TITLE_FADE.min(title_room / 2.0).max(0.0);
        let front = p.active && (!flat_single || lifted);
        let fill = if front {
            colors.front
        } else if lifted {
            theme.raised
        } else {
            mix(colors.track, theme.text, HOVER_FILL * hover)
        };
        // Fade clipped titles instead of spending space on an ellipsis.
        // On a flat tab the gradient repaints the track, which shows through
        // as a stripe while the row is translucent.
        let title_fade = !flat_single || lifted || row_fade >= 1.0;
        let label = div()
            .relative()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .child(self.status_title(&p.title, div().child(p.title.clone()), &p.status, Some(now)))
            .when(title_fade, |d| {
                d.child(div().absolute().top_0().bottom_0().right_0().w(px(title_fade_w)).bg(linear_gradient(
                    90.0,
                    linear_color_stop(alpha(fill, 0.0), 0.0),
                    linear_color_stop(color(fill), 1.0),
                )))
            });
        let here = !self.settings.toolbar_layout.has_sidebar();
        // The ring reaches past the pill onto the track and toolbar, under the pill's light-mode shadow.
        let shadow = if front && !theme.dark { 0.08 } else { 0.0 };
        let surface = [fill, mix(colors.track, 0, shadow), mix(theme.chrome, 0, shadow)];
        let label = self.label_or_editor(&format!("w:{id}"), label, here, theme, surface, now, animating, cx);
        let close_id = SharedString::from(if p.armed { format!("close-confirm:{id}") } else { format!("close:{id}") });
        // The tab menu opens over the pill, so the close button keeps its
        // tooltip out of the menu's way.
        let menu_open =
            self.tab_menu.as_ref().is_some_and(|m| m.window.as_deref() == Some(id.as_str()) && !m.reveal.closing);
        let accessible_close = close.clone();
        let close_name = if p.armed { "Confirm Close Tab" } else { CLOSE_TAB };
        let close_button = div()
            .id(SharedString::from(format!("tab-close-button:{id}")))
            .role(Role::Button)
            .aria_label(format!("{close_name}: {}", p.title))
            .h(px(CLOSE))
            .w(px(close_w))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .when(p.armed, |d| d.bg(alpha(theme.danger, 0.16)).text_color(color(theme.danger)).text_size(px(11.0)))
            .when(!p.armed, |d| {
                d.text_color(color(theme.muted)).text_size(px(13.0)).hover(|s| {
                    s.bg(alpha(theme.danger, crate::header::CLOSE_HOVER_WASH)).text_color(color(theme.danger))
                })
            })
            .when(p.armed, |d| d.child("Close?"))
            .when(!p.armed, |d| d.child(compact(IconName::X)))
            .on_mouse_down(MouseButton::Left, {
                let (guard_key, armed_key) = (guard_key.clone(), id.clone());
                cx.listener(move |ws, _, window, cx| {
                    // A press before the button has settled under the pointer
                    // goes on to the pill, which selects the tab or starts a drag.
                    if ws.close_guard.press(&guard_key, Instant::now(), ws.close_armed(&armed_key)) {
                        cx.stop_propagation();
                        ws.settle_open(window, cx);
                    }
                })
            })
            .on_click(cx.listener(move |ws, ev: &ClickEvent, _, cx| {
                if matches!(ev, ClickEvent::Mouse(_)) && !ws.close_guard.take_press(&guard_key) {
                    return;
                }
                cx.stop_propagation();
                ws.close_tab_clicked(&close, cx);
            }))
            .on_a11y_action(accesskit::Action::Click, {
                let workspace = cx.weak_entity();
                move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        if ws.toolbar_tab_action_available(window) {
                            ws.close_tab_clicked(&accessible_close, cx);
                        }
                    });
                }
            })
            .when(!p.renaming, |d| toolbar_focus_style(d.tab_index(0), theme))
            .map(|d| crate::bounds::watching(d, close_id))
            .when(!lifted && row_fade > 0.0, |d| {
                self.toolbar.pane_drop.watch_close(d, id.clone(), self.pane_drag_captures_pointer())
            });
        let close_button = if menu_open {
            close_button
        } else {
            chrome::command_tip(
                close_button,
                format!("tab-close:{id}"),
                CLOSE_TAB,
                &Command::CloseCurrentTab,
                &self.keys,
                self.settings.toolbar_layout.is_below(),
                theme,
            )
        };
        let trailing_button = if let Some(token) = p.presenter {
            self.tab_restore_button(&id, token, CLOSE, theme, cx)
        } else {
            close_button
        };
        let hint = shortcut.and_then(|key| {
            let title = chrome::tab_title_width(
                &p.title,
                p.status.message.as_deref().filter(|_| self.settings.animate_blocked_tabs),
                13.0,
                FontWeight::MEDIUM,
                window,
            )?;
            let trail_space = badge_trail_space(trail, trail_shown);
            let right = pad_r + close_shown * (close_w + PILL_INNER_GAP) + trail_space + PILL_EDGES / 2.0;
            chrome::tab_shortcut_badge(key, column - trail_space - title - PILL_INNER_GAP, right, PILL_H, theme, window)
        });
        // The pill's contents are one anchored block, so the card can measure
        // the chip they fill and hang from its middle.
        let contents = div()
            .id(SharedString::from(format!("pill-contents:{id}")))
            .relative()
            .h(px(PILL_H))
            .w_full()
            .flex()
            .items_center()
            .gap(px(PILL_INNER_GAP))
            .pl(px(PILL_PAD_L))
            .pr(px(pad_r))
            .when(!p.renaming, |d| d.overflow_hidden())
            .children(numbers.label(&id, theme))
            .children(tab_icon_group(
                theme,
                icons,
                IconFocus { tab_active: p.active, pane_focused: p.has_focused_pane },
                p.status.mark,
                self.tab_icon_style(),
                stack_step(window),
                if p.presenter.is_some() { 0.55 } else { 1.0 },
                grown >= 1.0 && row_fade >= 1.0,
            ))
            .child({
                let label =
                    self.with_fading_status_trail(label, &p.status, icons.is_empty(), Some(now), trail_shown, theme);
                if p.presenter.is_some() {
                    div().flex_1().min_w_0().opacity(0.55).child(label).into_any_element()
                } else {
                    label
                }
            })
            .when(close_shown > 0.0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .w(px(close_w * close_shown))
                        .ml(px(-PILL_INNER_GAP * (1.0 - close_shown)))
                        .h(px(CLOSE))
                        .overflow_hidden()
                        .opacity(close_shown)
                        .child(trailing_button),
                )
            })
            .children(hint);
        let contents = if menu_open || p.presenter.is_some() {
            contents
        } else {
            crate::tooltip::anchor_tab(
                contents,
                format!("tab-card:{id}"),
                p.title.clone().into(),
                id.clone().into(),
                chip_card_side(self.settings.toolbar_layout),
                theme,
            )
        };
        let pill_id = SharedString::from(format!("pill:{id}"));
        div()
            .id(pill_id.clone())
            .role(Role::Tab)
            .aria_label(p.title.clone())
            .aria_selected(p.active)
            .when(p.presenter.is_some(), |d| d.aria_description(PRESENTED_TAB))
            .on_a11y_action(accesskit::Action::Click, {
                let workspace = cx.weak_entity();
                move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| {
                        if ws.toolbar_tab_action_available(window) {
                            ws.command(Command::GoToTab(accessible_go.clone()), cx);
                        }
                    });
                }
            })
            .absolute()
            .left(px(x))
            .top_0()
            .w(px(w))
            .h(px(PILL_H))
            .opacity(ease_out_cubic(grown))
            .rounded_full()
            .border_1()
            .when(!p.renaming, |d| d.overflow_hidden())
            .map(|d| {
                if front {
                    d.bg(color(fill)).border_color(colors.front_edge).when(!theme.dark, |d| {
                        d.shadow(vec![BoxShadow {
                            color: alpha(0x000000, 0.08),
                            offset: point(px(0.0), px(1.0)),
                            blur_radius: px(2.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                    })
                } else if lifted {
                    d.bg(color(fill)).border_color(colors.front_edge)
                } else {
                    // Flat on the track, lifting a little under the pointer.
                    d.bg(alpha(theme.text, HOVER_FILL * hover)).border_color(alpha(theme.text, 0.0))
                }
            })
            .when(!p.renaming, |d| {
                // The tab's hitbox blocks the toolbar's mouse capture handler.
                toolbar_focus_style(d.track_focus(focus), theme)
                    .capture_any_mouse_down(|_, window, _| window.prevent_default())
            })
            .cursor_pointer()
            .on_hover(chrome::hover_tracker(hover_key))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                    ws.open_tab_menu(&menu, crate::tab_menu::Place::Toolbar, ev.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                if ws.tab_reorder.suppress_click(ev) {
                    return;
                }
                if matches!(ev, ClickEvent::Mouse(_)) {
                    if ws.double_click(&format!("w:{go}")) {
                        ws.start_rename(Target::Tab(go.clone()), window, cx);
                        return;
                    }
                    ws.surface.focus.focus(window, cx);
                }
                ws.command(Command::GoToTab(go.clone()), cx);
                if matches!(ev, ClickEvent::Keyboard(_)) {
                    ws.surface.focus.focus(window, cx);
                }
            }))
            .child(contents)
            .map(|d| crate::bounds::watching(d, pill_id))
    }

    pub(crate) fn toolbar_tab_action_available(&self, window: &Window) -> bool {
        !window.has_active_prompt() && self.pending_terminal_link.is_none() && self.ssh_ask.is_none()
    }

    #[allow(clippy::too_many_arguments)]
    fn session_chip(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        width: f32,
        session: String,
        host: Option<String>,
        renaming: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self.switcher_is_open();
        let hover = self.hover_amount("chip", now, animating);
        let press = self.toolbar.chip_press.step(self.motion, now).clamp(0.0, 1.0);
        *animating |= !self.toolbar.chip_press.settled();
        let elsewhere = self.elsewhere_summary();
        let lit = open || hover > 0.5;
        let ink = if lit { theme.text } else { theme.muted };
        let glyph = if rex_core::server::same_server(self.endpoint(), &self.local_server) {
            IconName::Monitor
        } else if host.is_some() {
            IconName::Globe
        } else {
            IconName::Layers2
        };
        let stacked = host.is_some() && !renaming;
        let session_name = session.clone();
        let label = div()
            .min_w_0()
            .when(!stacked, |d| d.flex_1())
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(if stacked { theme.text } else { ink }))
            .child(session);
        let key = format!("s:{}", self.shown_id());
        let here = !self.settings.toolbar_layout.has_sidebar();
        let chip_alpha = if open { 1.0 } else { 0.6 * hover };
        let fill = mix(theme.chrome, theme.raised, chip_alpha);
        let label = self.label_or_editor(&key, label, here, theme, [fill, theme.chrome, fill], now, animating, cx);
        // The inline editor needs the chip's height to itself.
        let label = match host.filter(|_| stacked) {
            Some(host) => remote_session_labels(label, host, theme).flex_1().into_any_element(),
            None => label,
        };
        div()
            .id("session-chip")
            .role(Role::Button)
            .aria_label(CHANGE_SESSION)
            .aria_description(session_name)
            .aria_expanded(open)
            .flex_shrink_0()
            .w(px(width))
            .overflow_hidden()
            .h(px(CHIP_H - 4.0 * press))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(9.0))
            .bg(alpha(theme.raised, chip_alpha))
            .when(!renaming, |d| self.focusable_toolbar_button(d, theme))
            .cursor_pointer()
            .on_hover(chrome::hover_tracker("chip".into()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, _, _, cx| {
                    ws.toolbar.claim = Some(Claim::Chip);
                    ws.toolbar.chip_press.snap(1.0);
                    ws.toolbar.chip_press.set(0.0);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, _, window, cx| {
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                    ws.open_switcher(window, cx);
                }),
            )
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_switcher(window, cx)))
            .child(session_glyph(glyph, theme, ink, elsewhere))
            .child(label)
            .map(|d| crate::bounds::watching(d, "session-chip"))
            // The picker hangs from the chip, so the chip keeps its tooltip
            // out of the way while the picker is open.
            .map(|d| {
                if open {
                    d
                } else {
                    chrome::command_tip(
                        d,
                        "session-chip",
                        CHANGE_SESSION,
                        &Command::OpenSessions,
                        &self.keys,
                        self.settings.toolbar_layout.is_below(),
                        theme,
                    )
                }
            })
    }
}

fn toolbar_focus_style(button: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    button.focus(|s| s.shadow(vec![focus_inset(theme)]))
}

pub(crate) fn focus_inset(theme: &Theme) -> BoxShadow {
    BoxShadow {
        color: color(if theme.high_contrast { theme.text } else { theme.accent }),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(if theme.high_contrast { 2.0 } else { 1.0 }),
        inset: true,
    }
}

/// The word a pill shows beside its badge: what a waiting program waits
/// for, how one ended, or how far the tab's work has got.
pub(crate) fn pill_word(r: &Record, progress: Option<Progress>) -> Option<String> {
    match progress {
        Some(p) if r.state == State::Working && !p.blocked => Some(format!("{}%", p.percent)),
        _ => r.word().map(str::to_owned),
    }
}

/// A toolbar button's size and shape, with nothing to press.
fn button_frame(id: &'static str, label: &'static str) -> Stateful<Div> {
    crate::bounds::watching(
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .flex_shrink_0()
            .w(px(BUTTON_W))
            .h(px(30.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(9.0)),
        id,
    )
}

fn tool_button(id: &'static str, label: &'static str, theme: &Theme, pressed: bool) -> Stateful<Div> {
    button_frame(id, label)
        .debug_selector(move || id.into())
        .text_color(color(if pressed { theme.text } else { theme.muted }))
        .when(pressed, |d| d.bg(color(theme.raised)))
        .cursor_pointer()
        .hover(|s| s.bg(color(theme.raised)).text_color(color(theme.text)))
        .active(|s| s.bg(alpha(theme.accent, 0.22)))
        // A press on a button is not a press on the toolbar's empty space.
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

/// Whether an icon takes its program's colour, independent of highlights.
pub(crate) fn icon_tinted(color: TabIconColor, tab_active: bool, pane_focused: bool) -> bool {
    match color {
        TabIconColor::Always => true,
        TabIconColor::ActivePanes => pane_focused,
        TabIconColor::ActiveOnly => tab_active,
        TabIconColor::Never => false,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct IconFocus {
    pub tab_active: bool,
    pub pane_focused: bool,
}

pub(crate) fn tab_icons_width(count: usize) -> f32 {
    if count == 0 { 0.0 } else { TAB_ICON + (count - 1) as f32 * ICON_OFFSET }
}

/// The gap between stacked tiles, rounded to whole device pixels so every tile
/// sits the same distance right and up from the one in front.
pub(crate) fn stack_step(window: &Window) -> Pixels {
    window.pixel_snap(px(ICON_OFFSET))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_icon_group(
    theme: &Theme,
    icons: &[Option<TabMark>],
    focus: IconFocus,
    mark: Option<TabStatusMark>,
    style: TabIconStyle,
    step: Pixels,
    opacity: f32,
    show_artwork: bool,
) -> Option<Div> {
    tab_icon_group_with_chrome(theme, icons, focus, focus.tab_active, mark, style, step, opacity, show_artwork)
}

/// Paint back to front so the lead tile and its status are never obscured.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_icon_group_with_chrome(
    theme: &Theme,
    icons: &[Option<TabMark>],
    focus: IconFocus,
    chrome_tab_active: bool,
    mark: Option<TabStatusMark>,
    style: TabIconStyle,
    step: Pixels,
    opacity: f32,
    show_artwork: bool,
) -> Option<Div> {
    (!icons.is_empty()).then(|| {
        let depth = (icons.len() - 1) as f32;
        let step = f32::from(step);
        icons.iter().enumerate().rev().fold(
            div()
                .relative()
                .flex_shrink_0()
                .w(px(tab_icons_width(icons.len())))
                .h(px(TAB_ICON_HEIGHT + depth * ICON_OFFSET))
                .when(opacity < 1.0, |d| d.opacity(opacity)),
            |d, (i, prog)| {
                let mark = mark.filter(|_| i == 0);
                let pie = matches!(mark, Some(TabStatusMark::Progress(_)));
                let focus = IconFocus { pane_focused: focus.pane_focused && i == 0, ..focus };
                let face = if pie {
                    IconFace::Symbol {
                        glyph: None,
                        fill: theme.bg,
                        edge: tile_paint::neutral_edge(theme.text, chrome_tab_active),
                    }
                } else {
                    style.resolve(theme, prog.as_ref(), focus, chrome_tab_active, show_artwork)
                };
                let tile = icon_tile(face, TAB_ICON_HEIGHT);
                d.child(
                    tile.absolute()
                        .left(px(step * i as f32))
                        .top(px(step * (depth - i as f32)))
                        .children(crate::tab_status::icon_mark(mark, theme).map(|glyph| {
                            div().child(glyph).when(!pie, |d| d.absolute().top(px(-1.0)).right(px(-1.0)))
                        })),
                )
            },
        )
    })
}

pub(crate) fn tab_icon(
    theme: &Theme,
    program: Option<&TabMark>,
    focus: IconFocus,
    style: TabIconStyle,
    show_artwork: bool,
) -> Div {
    tab_icon_at_height(theme, program, focus, style, show_artwork, TAB_ICON_HEIGHT)
}

pub(crate) fn tab_icon_at_height(
    theme: &Theme,
    program: Option<&TabMark>,
    focus: IconFocus,
    style: TabIconStyle,
    show_artwork: bool,
    height: f32,
) -> Div {
    icon_tile(style.resolve(theme, program, focus, true, show_artwork), height)
}

// Keep the Default shell ground and ink independent of the theme.
const SHELL_PLATE: u32 = 0x2a2d31;
const SHELL_GREEN: u32 = 0x6fc478;
const SHELL_NEUTRAL: u32 = 0xaeb5b1;

#[derive(Clone, Copy)]
pub(crate) struct TabIconStyle {
    pub tint: TabIconColor,
    pub shell: ShellIconTheme,
}

#[derive(Debug, PartialEq)]
enum IconFace {
    Program(ProgramTile),
    Symbol { glyph: Option<(IconName, Hsla)>, fill: u32, edge: Hsla },
}

impl TabIconStyle {
    fn resolve(
        self,
        theme: &Theme,
        program: Option<&TabMark>,
        focus: IconFocus,
        active: bool,
        show_artwork: bool,
    ) -> IconFace {
        let tinted = icon_tinted(self.tint, focus.tab_active, focus.pane_focused);
        if let Some(TabMark::Known(p)) = program {
            return IconFace::Program(ProgramTile::new(*p, theme, tinted, active, show_artwork));
        }
        let (name, is_shell) = match program {
            Some(TabMark::Block(view)) => (crate::block_view::icon(*view), false),
            Some(TabMark::Shell(role)) => (role.icon(), true),
            _ => (IconName::Terminal, true),
        };
        let (ink, fill, edge) = if is_shell && self.shell == ShellIconTheme::Default {
            (color(if tinted { SHELL_GREEN } else { SHELL_NEUTRAL }), SHELL_PLATE, 0xffffff)
        } else {
            let ink = if !tinted || !is_shell {
                theme.muted
            } else if self.shell == ShellIconTheme::Accent {
                theme.accent
            } else {
                theme.fg
            };
            (alpha(ink, if active { 1.0 } else { 0.8 }), theme.bg, theme.text)
        };
        IconFace::Symbol { glyph: Some((name, ink)), fill, edge: tile_paint::neutral_edge(edge, active) }
    }
}

fn icon_tile(face: IconFace, height: f32) -> Div {
    let dimensions = tile_paint::dimensions(height);
    div()
        .relative()
        .w(dimensions.width)
        .h(dimensions.height)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let bounds = tile_paint::centered(bounds, dimensions, window);
                    match face {
                        IconFace::Program(tile) => tile.paint(bounds, window, cx),
                        IconFace::Symbol { glyph, fill, edge } => {
                            tile_paint::plate(bounds, color(fill), edge, window);
                            if let Some((name, ink)) = glyph {
                                icons::paint(name, bounds, tile_paint::shell_side(bounds), ink, window, cx);
                            }
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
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

/// The session's icon, with a badge when another session has something for
/// the user.
fn session_glyph(glyph: IconName, theme: &Theme, ink: u32, news: Option<SummaryMark>) -> impl IntoElement {
    let dot = news.map(|mark| {
        crate::tab_status::status_badge(mark, theme)
            .absolute()
            .top(px(-3.0))
            .right(px(-4.0))
            .border_1()
            .border_color(color(theme.chrome))
    });
    div()
        .relative()
        .w(px(CHIP_GLYPH))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_color(color(ink))
        .child(icon(glyph))
        .children(dot)
}

/// An eye: an outline with a pupil, and a badge at its top right while
/// something wants the user. It doesn't move: work alone leaves it plain.
fn eye_glyph(theme: &Theme, open: bool, summary: Option<SummaryMark>) -> impl IntoElement {
    let ink = if open { theme.text } else { theme.muted };
    // The outline belongs to a sibling so its border paints below the badge.
    let eye = div()
        .size_full()
        .rounded_full()
        .border(px(1.5))
        .border_color(color(ink))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(if open { 5.0 } else { 4.5 })).rounded_full().bg(color(ink)));
    div().relative().w(px(18.0)).h(px(12.0)).child(eye).children(
        summary.map(|mark| crate::tab_status::status_badge(mark, theme).absolute().top(px(-4.0)).right(px(-4.0))),
    )
}

/// The room three window buttons take in a row.
#[cfg(test)]
pub const CONTROLS_W: f32 = 78.0;

#[cfg(test)]
mod tests {
    use rex_core::program::Program;

    use super::*;
    use crate::marks::optical::Variant;

    #[::core::prelude::v1::test]
    fn toolbar_button_frames_export_their_names() {
        for (id, label) in [
            ("toolbar-activity", SHOW_ACTIVITY),
            ("toolbar-commands", COMMAND_PALETTE),
            ("toolbar-new-tab", NEW_TAB),
            ("toolbar-settings", SETTINGS),
            ("toolbar-back", NAVIGATE_BACK),
            ("toolbar-forward", NAVIGATE_FORWARD),
        ] {
            let button = button_frame(id, label);
            let mut node = accesskit::Node::new(button.a11y_role().unwrap());
            button.write_a11y_info(&mut node);
            assert_eq!(node.role(), Role::Button, "{id}");
            assert!(!label.is_empty(), "{id}");
            assert_eq!(node.label(), Some(label), "{id}");
        }
    }

    #[::core::prelude::v1::test]
    fn snappy_toolbar_layout_change_snaps_the_row_and_sidebar() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "snappy_toolbar_layout_change_snaps_the_row_and_sidebar",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.motion = Style::Snappy;
                        ws.toolbar.layout.snap(1.0);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.follow_toolbar_layout(ToolbarLayout::Above, window, cx);
                        assert_eq!(ws.toolbar.layout.value(), 0.0);
                        assert!(ws.toolbar.layout.settled());
                        assert!(ws.toolbar.snap_sidebar_layout);
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn untinted_dark_tab_strip_uses_the_interface_well_and_raised_surfaces() {
        let interface = Theme::kiln().for_interface(false, true);
        let strip = StripColors::new(&interface);
        assert_eq!(strip.track, interface.bg);
        assert_eq!(strip.front, interface.raised);
    }

    #[::core::prelude::v1::test]
    fn tab_icon_colour_picks_the_panes_or_the_tabs_that_are_live() {
        // Always colours every icon; Never none.
        for (tab_active, pane_focused) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(icon_tinted(TabIconColor::Always, tab_active, pane_focused));
            assert!(!icon_tinted(TabIconColor::Never, tab_active, pane_focused));
        }
        // For active panes colours the focused pane's icon in any tab.
        assert!(icon_tinted(TabIconColor::ActivePanes, false, true));
        assert!(!icon_tinted(TabIconColor::ActivePanes, true, false));
        // For active tabs colours every icon of the tab on screen.
        assert!(icon_tinted(TabIconColor::ActiveOnly, true, false));
        assert!(!icon_tinted(TabIconColor::ActiveOnly, false, true));
    }

    #[::core::prelude::v1::test]
    fn tab_icon_colour_follows_tab_and_pane_focus_even_when_artwork_is_hidden() {
        let theme = Theme::kiln();
        for &tint in TabIconColor::ALL {
            let style = TabIconStyle { tint, shell: ShellIconTheme::Default };
            for program in [Program::ClaudeCode, Program::Lua] {
                for (tab_active, pane_focused) in [(false, false), (false, true), (true, false), (true, true)] {
                    let focus = IconFocus { tab_active, pane_focused };
                    let allowed = icon_tinted(tint, tab_active, pane_focused);
                    for show_artwork in [false, true] {
                        let mark = TabMark::Known(program);
                        let IconFace::Program(tile) = style.resolve(&theme, Some(&mark), focus, true, show_artwork)
                        else {
                            panic!("expected a program tile")
                        };
                        assert_eq!(tile.colour, allowed);
                        assert_eq!(tile.show_artwork, show_artwork);
                        assert_eq!(tile.backdrop, theme.bg);
                    }
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn tab_icon_colour_shell_roles_only_replace_the_glyph() {
        let role = crate::shell_roles::ShellRole::Manual;
        let mark = TabMark::Shell(role);
        for theme in [Theme::kiln(), Theme::paper()] {
            for &tint in TabIconColor::ALL {
                for &shell in ShellIconTheme::ALL {
                    let style = TabIconStyle { tint, shell };
                    for tab_active in [true, false] {
                        for pane_focused in [true, false] {
                            let focus = IconFocus { tab_active, pane_focused };
                            let plain = style.resolve(&theme, None, focus, true, true);
                            let IconFace::Symbol { glyph: Some((IconName::Terminal, ink)), fill, edge } = plain else {
                                panic!("expected shell tile")
                            };
                            let command = style.resolve(&theme, Some(&mark), focus, true, true);
                            assert_eq!(command, IconFace::Symbol { glyph: Some((role.icon(), ink)), fill, edge });
                            if shell == ShellIconTheme::Default {
                                let tinted = icon_tinted(tint, tab_active, pane_focused);
                                assert_eq!(ink, color(if tinted { SHELL_GREEN } else { SHELL_NEUTRAL }));
                            }
                        }
                    }
                }
            }
        }
    }

    /// A shell symbol scales with its tile: it stays inside a small tile and
    /// grows past the toolbar's compact size on a large one.
    #[::core::prelude::v1::test]
    fn shell_glyph_scales_with_its_tile() {
        use crate::marks::test_scene::SceneProbe;

        struct Tiles;

        impl Render for Tiles {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let tile = |height: f32| {
                    icon_tile(
                        IconFace::Symbol {
                            glyph: Some((IconName::Terminal, color(0xf0f0f0))),
                            fill: SHELL_PLATE,
                            edge: tile_paint::neutral_edge(0xffffff, true),
                        },
                        height,
                    )
                };
                div().flex().gap(px(8.0)).p(px(10.0)).child(tile(16.0)).child(tile(48.0))
            }
        }

        let probe = SceneProbe::default();
        let mut app = probe.app();
        let handle = app.open_window(size(px(120.0), px(80.0)), |_, cx| cx.new(|_| Tiles)).unwrap();
        app.update_window(handle.into(), |_, window, _| {
            let scene = probe.capture(window);
            let scale = window.scale_factor();
            let plate = |height: f32| {
                let size = tile_paint::dimensions(height).map(|v| window.pixel_snap(v)).scale(scale);
                scene.quads.iter().find(|quad| quad.bounds.size == size).expect("the shell tile").bounds
            };
            let glyph = |height: f32| {
                let plate = plate(height);
                *scene
                    .glyphs
                    .iter()
                    .find(|glyph| plate.contains(&glyph.bounds.center()))
                    .expect("the shell glyph in its tile")
            };
            let inside = |outer: Bounds<ScaledPixels>, inner: Bounds<ScaledPixels>| {
                outer.left() <= inner.left()
                    && outer.right() >= inner.right()
                    && outer.top() <= inner.top()
                    && outer.bottom() >= inner.bottom()
            };
            let (small_tile, large_tile) = (plate(16.0), plate(48.0));
            let (small, large) = (glyph(16.0), glyph(48.0));
            assert!(inside(small_tile, small.bounds), "the glyph stays inside a 16 px tile");
            assert!(inside(large_tile, large.bounds), "the glyph stays inside a 48 px tile");
            assert!(small.bounds.size.height.as_f32() < small_tile.size.height.as_f32());
            assert!(large.bounds.size.height.as_f32() > 16.0 * scale, "the glyph grows with a large tile");
        })
        .unwrap();
    }

    /// Each tile behind the lead sits a whole number of device pixels right
    /// and up from its neighbour at every display scale, so the gap does not
    /// come out as a different fraction per pair. A tile centred in a
    /// fractional slot lands on whole device pixels too.
    #[::core::prelude::v1::test]
    fn stacked_cards_step_by_whole_device_pixels_at_each_scale() {
        use crate::marks::test_scene::SceneProbe;

        struct Stacked;

        impl Render for Stacked {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let icons: [Option<TabMark>; 4] = std::array::from_fn(|_| Some(TabMark::Known(Program::ClaudeCode)));
                div().child(
                    tab_icon_group(
                        &Theme::paper(),
                        &icons,
                        IconFocus { tab_active: true, pane_focused: true },
                        None,
                        TabIconStyle { tint: TabIconColor::Always, shell: ShellIconTheme::Theme },
                        stack_step(window),
                        1.0,
                        true,
                    )
                    .unwrap(),
                )
            }
        }

        let probe = SceneProbe::default();
        let mut app = probe.app();
        let window = app.open_window(size(px(80.0), px(40.0)), |_, cx| cx.new(|_| Stacked)).unwrap();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            app.simulate_window_scale_factor_change(window.into(), scale);
            app.update_window(window.into(), |_, window, _| {
                let scene = probe.capture(window);
                let expected = f32::from(stack_step(window)) * scale;
                assert_eq!(expected.fract(), 0.0, "the step is whole device pixels at {scale}x");
                let tile = tile_paint::dimensions(TAB_ICON_HEIGHT).map(|v| window.pixel_snap(v)).scale(scale);
                let mut cards: Vec<(f32, f32)> = scene
                    .quads
                    .iter()
                    .filter(|quad| quad.bounds.size == tile && quad.background.as_solid().is_none())
                    .map(|quad| {
                        for edge in
                            [quad.bounds.left(), quad.bounds.top(), quad.bounds.size.width, quad.bounds.size.height]
                        {
                            assert!((edge.as_f32() - edge.as_f32().round()).abs() < 0.001, "{edge:?} at {scale}x");
                        }
                        (quad.bounds.left().as_f32(), quad.bounds.top().as_f32())
                    })
                    .collect();
                cards.sort_by(|a, b| a.0.total_cmp(&b.0));
                cards.dedup();
                assert_eq!(cards.len(), 4, "four tiles at {scale}x");
                for pair in cards.windows(2) {
                    assert_eq!(pair[1].0 - pair[0].0, expected, "each tile sits {expected} right at {scale}x");
                    assert_eq!(pair[0].1 - pair[1].1, expected, "and {expected} above at {scale}x");
                }

                // Layout rounds a card's own offset, so the fractional slot is
                // made here and handed to the centring the cards use.
                let dimensions = tile_paint::dimensions(TAB_ICON_HEIGHT);
                let slot = Bounds { origin: point(px(2.5), px(1.5)), size: dimensions };
                let centred = tile_paint::centered(slot, dimensions, window);
                for edge in [centred.left(), centred.top(), centred.size.width, centred.size.height] {
                    let device = edge.as_f32() * scale;
                    assert!(
                        (device - device.round()).abs() < 0.001,
                        "a centred tile lands on the device grid at {scale}x: {edge:?}"
                    );
                }
            })
            .unwrap();
        }
    }

    #[::core::prelude::v1::test]
    fn tab_icon_colour_paints_one_plate_and_dims_the_presented_stack() {
        use crate::marks::{artwork, test_scene::SceneProbe, tiles};

        struct TabTile(f32);

        impl Render for TabTile {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let icons = [Some(TabMark::Known(Program::Lua))];
                tab_icon_group(
                    &Theme::paper(),
                    &icons,
                    IconFocus { tab_active: true, pane_focused: true },
                    None,
                    TabIconStyle { tint: TabIconColor::Always, shell: ShellIconTheme::Default },
                    stack_step(window),
                    self.0,
                    true,
                )
                .unwrap()
            }
        }

        let probe = SceneProbe::default();
        let mut app = probe.app();
        let viewport = size(px(120.0), px(40.0));
        let failed = app
            .open_window(viewport, |window, cx| {
                let bounds = Bounds { origin: Point::default(), size: tile_paint::dimensions(TAB_ICON_HEIGHT) };
                let bounds = window.pixel_snap_bounds(bounds);
                artwork::fail_raster_for_test(
                    Program::Lua,
                    tile_paint::glyph_bounds(bounds, Program::Lua, Variant::Colour, window),
                    window,
                    cx,
                );
                cx.new(|_| TabTile(1.0))
            })
            .unwrap();
        let presented = app.open_window(viewport, |_, cx| cx.new(|_| TabTile(0.55))).unwrap();
        let capture = |app: &mut HeadlessAppContext, window| {
            app.update_window(window, |_, window, _| probe.capture(window)).unwrap()
        };
        let failure = capture(&mut app, failed.into());
        let [glyph] = failure.glyphs.as_slice() else { panic!("expected a painted terminal glyph") };
        let tile = tiles::tile(Program::Lua);
        let fill = tile_paint::gradient(tile.top, tile.bottom, 1.0);
        let dim = fill.opacity(0.55);
        assert_eq!(glyph.color, color(0x171717));
        assert!(failure.artwork.is_empty());
        assert!(
            failure
                .quads
                .iter()
                .any(|plate| { plate.background == fill && plate.bounds.contains(&glyph.bounds.center()) })
        );

        app.simulate_window_scale_factor_change(presented.into(), 1.0);
        let pending = capture(&mut app, presented.into());
        assert!(pending.artwork.is_empty());
        assert_eq!(pending.glyphs.len(), 1);
        assert!(pending.quads.iter().any(|plate| plate.background == dim));
        app.run_until_parked();
        let ready = capture(&mut app, presented.into());
        assert!(ready.glyphs.is_empty());
        let [logo] = ready.artwork.as_slice() else { panic!("expected a painted Lua logo") };
        assert_eq!(logo.opacity, 0.55);
        assert_eq!(logo.bounds.size, size(px(9.0), px(9.0)).scale(1.0));
        let plate = ready.quads.iter().position(|plate| plate.background == dim).unwrap();
        let plate_batch = ready
            .batches
            .iter()
            .position(|batch| matches!(batch, PrimitiveBatch::Quads(range) if range.contains(&plate)));
        let logo_batch =
            ready.batches.iter().position(|batch| matches!(batch, PrimitiveBatch::PolychromeSprites { .. }));
        assert!(plate_batch.unwrap() < logo_batch.unwrap());
    }

    #[::core::prelude::v1::test]
    fn stacked_tiles_paint_white_dark_and_colour_glyphs_with_their_plates() {
        use crate::marks::{
            test_scene::SceneProbe,
            tiles::{self, Glyph},
        };

        const PROGRAMS: [Program; 3] = [Program::GeminiCli, Program::Pi, Program::Git];
        struct Stacked(TabIconColor);
        impl Render for Stacked {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                tab_icon_group(
                    &Theme::kiln(),
                    &PROGRAMS.map(|p| Some(TabMark::Known(p))),
                    IconFocus { tab_active: true, pane_focused: true },
                    None,
                    TabIconStyle { tint: self.0, shell: ShellIconTheme::Default },
                    stack_step(window),
                    1.0,
                    true,
                )
                .unwrap()
            }
        }
        let probe = SceneProbe::default();
        let mut app = probe.app();
        let window =
            app.open_window(size(px(100.0), px(40.0)), |_, cx| cx.new(|_| Stacked(TabIconColor::Always))).unwrap();
        app.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        app.run_until_parked();
        app.update_window(window.into(), |root, window, cx| {
            let scene = probe.capture(window);
            let [white, dark, colour] = PROGRAMS.map(tiles::tile);
            assert_eq!([white.glyph, dark.glyph, colour.glyph], [Glyph::White, Glyph::Dark, Glyph::Colour]);
            for (i, tile) in [white, dark, colour].into_iter().enumerate() {
                let plate = scene
                    .quads
                    .iter()
                    .find(|q| q.background == tile_paint::gradient(tile.top, tile.bottom, 1.0))
                    .unwrap();
                assert!(
                    (plate.bounds.left().as_f32()
                        - (stack_step(window) * i as f32).scale(window.scale_factor()).as_f32())
                    .abs()
                        < 0.01
                );
                if let Some(ink) = [Some(0xffffff), Some(0x171717), None][i] {
                    assert!(
                        scene.glyphs.iter().any(|g| g.color == color(ink) && plate.bounds.contains(&g.bounds.center()))
                    );
                } else {
                    assert_eq!(scene.artwork.len(), 1);
                    assert!(plate.bounds.contains(&scene.artwork[0].bounds.center()));
                }
            }
            root.downcast::<Stacked>().unwrap().update(cx, |stacked, cx| {
                stacked.0 = TabIconColor::Never;
                cx.notify();
            });
            window.draw(cx).clear(cx);
            let scene = probe.capture(window);
            let mut grounds: Vec<_> = scene
                .quads
                .iter()
                .filter(|q| q.background.as_solid() == Some(color(Theme::kiln().bg)))
                .map(|q| q.bounds.left().as_f32())
                .collect();
            grounds.sort_by(f32::total_cmp);
            grounds.dedup();
            assert_eq!(grounds.len(), 3);
            assert!(scene.artwork.is_empty());
            assert_eq!(scene.glyphs.len(), 3);
            assert!(scene.glyphs.iter().all(|g| g.color == color(Theme::kiln().text)));
        })
        .unwrap();
    }

    #[::core::prelude::v1::test]
    fn tab_icon_colour_stacks_mixed_tiles_and_paints_status_on_the_lead() {
        use crate::{
            marks::test_scene::SceneProbe,
            workspace::tests::{test_workspace_child, test_workspace_root},
        };

        const NAME: &str = "tab_icon_colour_stacks_mixed_tiles_and_paints_status_on_the_lead";
        if !test_workspace_child(module_path!(), NAME, |_, _| {}) {
            return;
        }

        struct PillScene(Entity<Workspace>, TabStatusMark, TabIconColor);

        impl Render for PillScene {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::paper();
                let pill = PillInfo {
                    id: "sample-tab".to_owned(),
                    title: "Feature work".to_owned(),
                    active: true,
                    status: TabStatus { mark: Some(self.1), ..TabStatus::default() },
                    icons: vec![
                        Some(TabMark::Known(Program::Lua)),
                        Some(TabMark::Shell(crate::shell_roles::ShellRole::Top)),
                    ],
                    has_focused_pane: true,
                    armed: false,
                    renaming: false,
                    presenter: None,
                };
                div().relative().size_full().child(self.0.update(cx, |ws, cx| {
                    let focus = ws.toolbar.focus.clone();
                    ws.settings.tab_icon_color = self.2;
                    ws.pill(
                        &pill,
                        0.0,
                        PILL_IDEAL,
                        1.0,
                        0.0,
                        false,
                        false,
                        1.0,
                        &StripColors::new(&theme),
                        &theme,
                        &focus,
                        &TabNumbers::default(),
                        None,
                        window,
                        Instant::now(),
                        &mut false,
                        cx,
                    )
                }))
            }
        }

        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let probe = SceneProbe::default();
        let mut app = probe.app();
        let tab = app
            .open_window(size(px(PILL_IDEAL), px(60.0)), |window, cx| {
                gpui_kit::init(cx);
                let workspace = cx.new(|cx| {
                    let mut ws = test_workspace_root(rt.handle(), window, cx);
                    ws.settings.shell_icon_theme = ShellIconTheme::Default;
                    ws
                });
                cx.new(|_| PillScene(workspace, TabStatusMark::Done, TabIconColor::Always))
            })
            .unwrap();
        app.update_window(tab.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        app.run_until_parked();

        let theme = Theme::paper();
        let mut dot_bounds = None;
        for (mark, tint) in [
            (TabStatusMark::Done, TabIconColor::Always),
            (TabStatusMark::Done, TabIconColor::Never),
            (TabStatusMark::Blocked { percent: Some(25) }, TabIconColor::Never),
            (TabStatusMark::Error, TabIconColor::Never),
            (TabStatusMark::Progress(50), TabIconColor::Always),
        ] {
            app.update_window(tab.into(), |root, window, cx| {
                root.downcast::<PillScene>().unwrap().update(cx, |root, cx| {
                    root.1 = mark;
                    root.2 = tint;
                    cx.notify();
                });
                window.draw(cx).clear(cx);
                let scene = probe.capture(window);
                let scale = window.scale_factor();
                let tile_size = tile_paint::dimensions(TAB_ICON_HEIGHT).map(|v| window.pixel_snap(v)).scale(scale);
                let tile = |background| {
                    scene.quads.iter().find(|quad| quad.bounds.size == tile_size && quad.background == background).unwrap()
                };
                let rear = tile(color(SHELL_PLATE).into());
                let branded = tint == TabIconColor::Always && mark == TabStatusMark::Done;
                let lua = crate::marks::tiles::tile(Program::Lua);
                let lead = tile(if branded { tile_paint::gradient(lua.top, lua.bottom, 1.0) } else { color(theme.bg).into() });
                let step = stack_step(window);
                assert_eq!(rear.bounds.origin - lead.bounds.origin, point(step, -step).scale(scale));
                let shell = scene.glyphs.iter().position(|glyph| glyph.bounds.center() == rear.bounds.center()).unwrap();
                let shell_batch = scene
                    .batches
                    .iter()
                    .position(|batch| matches!(batch, PrimitiveBatch::MonochromeSprites { range, .. } if range.contains(&shell)))
                    .unwrap();
                // Rounded tiles can split their fill into quads with different clip bounds.
                // Check the part of the lead that actually overlaps the rear glyph.
                let lead_index = scene
                    .quads
                    .iter()
                    .position(|quad| {
                        quad.bounds == lead.bounds
                            && quad.background.as_solid() == lead.background.as_solid()
                            && quad.content_mask.bounds.contains(&rear.bounds.center())
                    })
                    .unwrap();
                let lead_batch = scene
                    .batches
                    .iter()
                    .position(|batch| matches!(batch, PrimitiveBatch::Quads(range) if range.contains(&lead_index)))
                    .unwrap();
                assert!(lead_batch > shell_batch, "the lead tile covers the rear glyph: {mark:?}, {tint:?}");
                if mark == TabStatusMark::Done {
                    if tint == TabIconColor::Always {
                        let [logo] = scene.artwork.as_slice() else { panic!("expected one Lua logo") };
                        let offset = logo.bounds.center() - lead.bounds.center();
                        assert!(offset.x.as_f32().abs() <= 0.5 && offset.y.as_f32().abs() <= 0.5);
                        assert_eq!(logo.opacity, 1.0);
                    } else {
                        assert!(scene.artwork.is_empty());
                    }
                    let dot = scene
                        .quads
                        .iter()
                        .find(|quad| quad.background.as_solid() == Some(color(theme.ansi[4])))
                        .unwrap();
                    assert!(dot.bounds.intersects(&lead.bounds));
                    assert!(dot.bounds.center().x > lead.bounds.center().x);
                    assert!(dot.bounds.center().y < lead.bounds.center().y);
                    if let Some(on) = dot_bounds.replace(dot.bounds) {
                        assert_eq!(on, dot.bounds, "artwork and fallback use the same status inset");
                    }
                } else if matches!(mark, TabStatusMark::Error | TabStatusMark::Blocked { .. }) {
                    let failed = mark == TabStatusMark::Error;
                    let tone = if failed { theme.danger } else { theme.ansi[4] };
                    let badge = scene.quads.iter().find(|q| q.background.as_solid() == Some(color(tone))).unwrap();
                    assert!(badge.bounds.intersects(&lead.bounds));
                    let strokes: Vec<_> = scene.quads.iter()
                        .filter(|q| q.background.as_solid() == Some(Theme::on_color(tone))
                            && badge.bounds.contains(&q.bounds.center()))
                        .map(|q| q.bounds.center())
                        .collect();
                    assert_eq!(strokes.len(), 2);
                    assert_eq!(strokes[0].x == strokes[1].x, failed);
                    assert_eq!(strokes[0].y == strokes[1].y, !failed);
                } else {
                    assert!(scene.artwork.is_empty(), "progress replaces the lead logo");
                    let pie = scene.glyphs.iter().find(|glyph| glyph.color == color(theme.ok)).unwrap();
                    assert_eq!(pie.bounds.center(), lead.bounds.center());
                }
            })
            .unwrap();
        }
    }

    #[::core::prelude::v1::test]
    fn a_tooltips_text_names_the_action_and_the_key_it_has() {
        let keys = crate::keybind::Keymap::default();
        assert_eq!(
            crate::chrome::tip_text("New Tab", &Command::NewTab, &keys),
            ("New Tab".to_owned(), Some("Ctrl+Shift+T".to_owned()))
        );
        let mut entries = crate::settings::default_shortcuts();
        entries.iter_mut().find(|e| e.id == "tab.new").unwrap().custom_keys = Some(vec!["Ctrl+Alt+7".to_owned()]);
        let rebound = crate::keybind::Keymap::new(&entries);
        assert_eq!(
            crate::chrome::tip_text("New Tab", &Command::NewTab, &rebound),
            ("New Tab".to_owned(), Some("Ctrl+Alt+7".to_owned()))
        );
        // A command the user has no key for shows its name alone.
        assert_eq!(crate::chrome::tip_text("Close Tab", &Command::CloseCurrentTab, &keys).1, None);
    }

    #[::core::prelude::v1::test]
    fn a_drop_tab_replaces_its_placeholder_at_full_width_without_changing_normal_tab_motion() {
        let start = || PillMotion { x: Spring::pixels(30.0, TOOLBAR_TAB), w: Spring::pixels(0.0, TOOLBAR_TAB) };
        let mut usual = start();
        usual.place(40.0, 140.0, false);
        assert!(!usual.w.settled());
        assert_eq!(usual.w.value(), 0.0);
        let mut dropped = start();
        dropped.place(40.0, 140.0, true);
        assert!(dropped.w.settled());
        assert_eq!(dropped.w.value(), 140.0);
        assert_eq!(dropped.x.value(), 40.0);
    }

    #[::core::prelude::v1::test]
    fn reveal_follows_the_behavior() {
        use ToolbarBehavior::{AlwaysShow, Hidden, ShowOnHover};
        let hover = |y: Option<f32>, shown: bool, left_long_enough: bool| {
            reveal_target(ShowOnHover, y, if shown { 1.0 } else { 0.0 }, false, false, left_long_enough)
        };

        // Always show keeps the row out.
        assert_eq!(reveal_target(AlwaysShow, Some(400.0), 0.0, false, false, true), 1.0);

        // Hovering the strip, or the row it brought out, keeps it up. The
        // sidebar layouts use the same rule for their own top row.
        assert_eq!(hover(Some(TOOLBAR_STRIP - 1.0), false, true), 1.0);
        assert_eq!(hover(Some(TOOLBAR_H - 1.0), true, true), 1.0);
        assert_eq!(hover(Some(40.0), true, true), 1.0);
        assert_eq!(hover(Some(TOOLBAR_STRIP + TOOLBAR_H), true, true), 0.0);
        assert_eq!(reveal_target(ShowOnHover, Some(40.0), 0.8, false, false, true), 0.0);
        assert_eq!(reveal_target(ShowOnHover, Some(400.0), 0.0, false, true, true), 1.0);
        // Away from both, it lingers before it goes.
        assert_eq!(hover(Some(400.0), false, false), 1.0);
        assert_eq!(hover(Some(400.0), false, true), 0.0);
        // Shown on hover, a row that has not been seen yet starts folded.
        assert_eq!(hover(None, false, true), 0.0);

        // Hidden ignores the strip and waits to be asked.
        assert_eq!(reveal_target(Hidden, Some(1.0), 0.0, false, false, true), 0.0);
        assert_eq!(reveal_target(Hidden, Some(400.0), 0.0, false, false, true), 0.0);
        assert_eq!(reveal_target(Hidden, Some(1.0), 0.0, false, true, true), 1.0);
        assert_eq!(reveal_target(Hidden, None, 0.0, false, true, true), 1.0);
        // A pointer resting on a row that is out keeps it out.
        assert_eq!(reveal_target(Hidden, Some(TOOLBAR_H - 1.0), 1.0, false, false, true), 1.0);

        // Anything the row opened keeps it in reach, in both modes.
        for behavior in [ShowOnHover, Hidden] {
            assert_eq!(reveal_target(behavior, Some(400.0), 0.0, true, false, true), 1.0);
            assert_eq!(reveal_target(behavior, None, 0.0, true, false, true), 1.0);
        }
    }

    #[::core::prelude::v1::test]
    fn the_bar_takes_the_strip_height_when_it_can_hide() {
        assert_eq!(bar_slot_height(ToolbarBehavior::AlwaysShow, 1.0), TOOLBAR_H);
        // The sidebar layouts own the row at 0, so the window's row is gone.
        assert_eq!(bar_slot_height(ToolbarBehavior::AlwaysShow, 0.0), 0.0);
        for behavior in [ToolbarBehavior::ShowOnHover, ToolbarBehavior::Hidden] {
            assert_eq!(bar_slot_height(behavior, 1.0), TOOLBAR_STRIP);
            assert_eq!(bar_slot_height(behavior, 0.0), 0.0);
            assert_eq!(bar_slot_height(behavior, 0.5), TOOLBAR_STRIP / 2.0);
        }
    }

    #[::core::prelude::v1::test]
    fn the_sidebar_top_row_holds_the_controls_at_each_end() {
        use SidebarControl::{Activity, Back, Commands, Forward, NewTab, Toggle, WindowControls};
        use ToolbarLayout::{Above, Below, Left, Right};

        // The toolbar layouts have no sidebar row and no header toggle.
        for layout in [Above, Below] {
            assert_eq!(sidebar_top_row(layout, true, true, true), SidebarTopRow::default());
            assert!(header_sidebar_controls(layout, false).is_empty());
        }

        // Left: the toggle at the window's leading edge with the window
        // controls outside it, and the actions right-aligned at the panes.
        assert_eq!(
            sidebar_top_row(Left, true, false, false),
            SidebarTopRow { leading: vec![Toggle], trailing: vec![Activity, Commands, NewTab] }
        );
        assert_eq!(
            sidebar_top_row(Left, true, true, true),
            SidebarTopRow {
                leading: vec![WindowControls, Toggle],
                trailing: vec![Back, Forward, Activity, Commands, NewTab],
            }
        );

        // Right: the actions at the panes and the toggle at the outer edge,
        // with Back and Forward mirrored beside Activity.
        assert_eq!(
            sidebar_top_row(Right, true, false, false),
            SidebarTopRow { leading: vec![NewTab, Commands, Activity], trailing: vec![Toggle] }
        );
        assert_eq!(
            sidebar_top_row(Right, true, true, true),
            SidebarTopRow {
                leading: vec![NewTab, Commands, Activity, Forward, Back],
                trailing: vec![Toggle, WindowControls],
            }
        );

        // Hiding the sidebar takes the row with it; only the toggle remains,
        // in the first pane's header.
        for layout in [Left, Right] {
            assert_eq!(sidebar_top_row(layout, false, true, true), SidebarTopRow::default());
            assert_eq!(header_sidebar_controls(layout, false), vec![Toggle]);
            assert!(header_sidebar_controls(layout, true).is_empty());
        }
    }

    #[::core::prelude::v1::test]
    fn the_sidebar_top_row_drops_controls_until_it_fits() {
        use SidebarControl::{Activity, Commands, NewTab, Toggle, WindowControls};
        use ToolbarLayout::{Left, Right};

        let at = |width, client_side, back_forward| {
            fit_sidebar_top_row(sidebar_top_row(Left, true, client_side, back_forward), width, CONTROLS_W)
        };
        // 420 fits everything, with or without the window's own buttons.
        for client_side in [false, true] {
            for back_forward in [false, true] {
                assert_eq!(
                    at(420.0, client_side, back_forward),
                    sidebar_top_row(Left, true, client_side, back_forward)
                );
            }
        }
        // At 180 the window's buttons leave room for the toggle and Activity
        // alone; without them the actions keep their room.
        assert_eq!(
            at(180.0, true, true),
            SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity] }
        );
        assert_eq!(
            at(180.0, true, false),
            SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity] }
        );
        assert_eq!(
            at(180.0, false, true),
            SidebarTopRow { leading: vec![Toggle], trailing: vec![Activity, Commands, NewTab] }
        );
        // At 214 with the window's buttons, Back and Forward go first, then
        // New Tab; the command key stays.
        assert_eq!(
            at(214.0, true, true),
            SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity, Commands] }
        );
        assert_eq!(
            at(214.0, true, false),
            SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity, Commands] }
        );
        // The Right layout mirrors the same choices.
        assert_eq!(
            fit_sidebar_top_row(sidebar_top_row(Right, true, true, true), 180.0, CONTROLS_W),
            SidebarTopRow { leading: vec![Activity], trailing: vec![Toggle, WindowControls] }
        );
        for width in [180.0, 214.0, 420.0] {
            for layout in [Left, Right] {
                for client_side in [false, true] {
                    for back_forward in [false, true] {
                        let top = fit_sidebar_top_row(
                            sidebar_top_row(layout, true, client_side, back_forward),
                            width,
                            CONTROLS_W,
                        );
                        assert!(
                            sidebar_top_row_width(&top, CONTROLS_W) <= width,
                            "{layout:?} {width} {client_side} {back_forward}"
                        );
                    }
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn a_tabs_card_opens_away_from_the_windows_edge() {
        use crate::tooltip::Side;
        use ToolbarLayout::{Above, Below, Left, Right};

        // A sidebar on the left sends its cards right, over the panes; one on
        // the right sends them left.
        assert_eq!(sidebar_card_side(Left), Side::Right);
        assert_eq!(sidebar_card_side(Right), Side::Left);
        // Chips hang under the toolbar, and over it in Tabs Below.
        assert_eq!(chip_card_side(Above), Side::Below);
        assert_eq!(chip_card_side(Below), Side::Above);
    }

    #[::core::prelude::v1::test]
    fn the_sidebar_rows_activity_button_is_anchored_by_its_end() {
        use ToolbarLayout::{Left, Right};
        let action_end = 2.0 * (BUTTON_W + BUTTON_GAP);
        // Left: actions right-aligned in the sidebar, so the eye is two
        // buttons in from its trailing edge.
        assert_eq!(sidebar_eye_right_inset(Left, 1280.0, 240.0), 1280.0 - 240.0 + PAD_X + action_end);
        // Right: actions left-aligned, so the eye is two buttons and itself
        // in from the sidebar's leading edge.
        assert_eq!(sidebar_eye_right_inset(Right, 1280.0, 240.0), 240.0 - PAD_X - action_end - BUTTON_W);
        // The Left layout's card opens to the right of the eye.
        assert_eq!(sidebar_eye_left(Left, 240.0), Some(240.0 - PAD_X - action_end - BUTTON_W));
        assert_eq!(sidebar_eye_left(Right, 240.0), None);
    }

    #[::core::prelude::v1::test]
    fn the_wider_chip_label_sets_the_width() {
        assert_eq!(chip_natural_width(60.1, 50.0), chip_natural_width(60.1, 0.0));
        assert_eq!(chip_natural_width(60.0, 100.0), chip_natural_width(100.0, 0.0));
        assert_eq!(chip_natural_width(300.0, 400.0), chip_natural_width(CHIP_MAX_LABEL, 0.0));
    }

    #[::core::prelude::v1::test]
    fn narrow_toolbar_keeps_fixed_actions_visible_with_long_chip_labels() {
        let fixed = ACTIONS_W + CONTROLS_W + LINK_W;
        let window = 474.0;
        let natural = chip_natural_width(300.0, 400.0);
        let (chip, track) = toolbar_widths(window, fixed, natural);
        assert!(chip < natural);
        assert!(track < PILL_MIN);
        assert!(2.0 * PAD_X + 8.0 + fixed + chip + track <= window);
    }

    #[::core::prelude::v1::test]
    fn back_and_forward_take_their_room_before_the_chip_does() {
        let fixed = ACTIONS_W + CONTROLS_W + NAV_W + NAV_GAP;
        for window in [480.0, 640.0, 1280.0] {
            let (chip, track) = toolbar_widths(window, fixed, 360.0);
            assert!(2.0 * PAD_X + 8.0 + fixed + chip + track <= window, "{window}");
        }
        // With the connection notice up too, at the narrowest window.
        let (chip, track) = toolbar_widths(480.0, fixed + LINK_W, 360.0);
        assert!(2.0 * PAD_X + 8.0 + fixed + LINK_W + chip + track <= 480.0);
    }

    #[::core::prelude::v1::test]
    fn popovers_open_under_the_controls_that_opened_them() {
        use ToolbarLayout::{Above, Below, Left, Right};
        // The Activity button keeps its place except in the Right layout's
        // title row, where the sidebar toggle comes after it.
        for layout in [Above, Below, Left] {
            assert_eq!(eye_right_inset(PAD_X + CONTROLS_W, layout), PAD_X + CONTROLS_W + 3.0 * (BUTTON_W + BUTTON_GAP));
        }
        assert_eq!(eye_right_inset(0.0, Right), eye_right_inset(0.0, Left) + TOGGLE_W + TOGGLE_GAP);
        // The session list starts at the chip: after the Left layout's toggle,
        // first in the Right layout's row, after Back and Forward in a toolbar.
        assert_eq!(chip_left(Left, true), PAD_X + TOGGLE_W);
        assert_eq!(chip_left(Right, true), PAD_X);
        for layout in [Above, Below] {
            assert_eq!(chip_left(layout, false), PAD_X - 4.0);
            assert_eq!(chip_left(layout, true), PAD_X - 4.0 + NAV_W + NAV_GAP);
        }
    }

    #[::core::prelude::v1::test]
    fn pills_keep_their_width_when_they_fit() {
        let (w, overflow) = fit_pills(&[180.0, 200.0], &[76.0, 132.0], 500.0, 4.0);
        assert_eq!(w, [180.0, 200.0]);
        assert!(!overflow);
        assert_eq!(offsets(&w, 4.0), [0.0, 184.0]);
        assert_eq!(fit_pills(&[], &[], 100.0, 4.0), (vec![], false));
    }

    #[::core::prelude::v1::test]
    fn the_widest_pills_give_way_first() {
        let (w, overflow) = fit_pills(&[240.0, 120.0, 240.0], &[76.0, 76.0, 76.0], 484.0, 2.0);
        assert!(!overflow);
        // 480 to share: the short pill keeps its 120, the wide ones split the rest.
        assert_eq!(w[1], 120.0);
        assert!((w[0] - 180.0).abs() <= 1.0 && (w[2] - 180.0).abs() <= 1.0, "{w:?}");
        assert!(w.iter().sum::<f32>() <= 480.0);
    }

    /// The toolbar's fixed controls beside three window buttons, including
    /// the extra end padding that puts them on the Comfortable pane column.
    fn fixed_with_controls() -> f32 {
        ACTIONS_W + CONTROLS_W + crate::chrome::stage_edges(crate::settings::PaneStyle::Comfortable)[1] - PAD_X
    }

    #[::core::prelude::v1::test]
    fn tabs_that_dont_fit_all_shrink_alike_before_the_strip_scrolls() {
        // Twelve tabs in a 1326 px window with three window buttons, beside
        // a chip for a short session on This Computer.
        let (_, avail) = toolbar_widths(1326.0, fixed_with_controls(), chip_natural_width(20.0, 72.0));
        let room = avail - 2.0 * TRACK_INSET;
        let (w, overflow) = fit_pills(&[PILL_IDEAL; 12], &[PILL_MIN; 12], room, PILL_GAP);
        assert!(!overflow, "{room}");
        assert!(w.iter().all(|&x| x == w[0]), "{w:?}");
        assert!(w[0] < PILL_IDEAL && w[0] >= PILL_MIN);
        assert!(w.iter().sum::<f32>() <= room);
        // Three tabs in the same window keep their full width.
        let (w, overflow) = fit_pills(&[PILL_IDEAL; 3], &[PILL_MIN; 3], room, PILL_GAP);
        assert!(!overflow);
        assert_eq!(w, [PILL_IDEAL; 3]);
        // Only once every tab is at its floor does the strip scroll.
        let (w, overflow) = fit_pills(&[PILL_IDEAL; 30], &[PILL_MIN; 30], 1000.0, PILL_GAP);
        assert!(overflow);
        assert!(w.iter().all(|&x| x == PILL_MIN));
    }

    #[::core::prelude::v1::test]
    fn arming_a_tab_at_the_floor_borrows_room_instead_of_scrolling() {
        let (_, avail) = toolbar_widths(1326.0, fixed_with_controls(), chip_natural_width(20.0, 72.0));
        let room = avail - 2.0 * TRACK_INSET;
        let natural = [PILL_IDEAL; 12];
        let (rest, overflow) = fit_pills(&natural, &[PILL_MIN; 12], room, PILL_GAP);
        assert!(!overflow);
        let rest_xs = offsets(&rest, PILL_GAP);
        for armed in 0..12 {
            let mut floors = [PILL_MIN; 12];
            floors[armed] = ARMED_MIN;
            assert!(fit_pills(&natural, &floors, room, PILL_GAP).1, "the plain fit would scroll");
            let (w, overflow) = fit_with_armed(&natural, &floors, Some(armed), room, PILL_GAP);
            assert!(!overflow, "{armed}: {w:?}");
            assert_eq!(w[armed], ARMED_MIN);
            assert!(w.iter().all(|&x| x >= PILL_MIN - MIN_TITLE), "{w:?}");
            // The × the pointer pressed lies inside the "Close?" that replaces it.
            let xs = offsets(&w, PILL_GAP);
            let close_end = |x: f32, w: f32| x + w - PILL_EDGES / 2.0 - PILL_PAD_R;
            let (x_end, q_end) = (close_end(rest_xs[armed], rest[armed]), close_end(xs[armed], w[armed]));
            assert!(q_end - CLOSE_ARMED <= x_end - CLOSE && x_end <= q_end, "{armed}");
        }
        let column = 14.0 + PILL_INNER_GAP;
        let mut numbered = [PILL_MIN + column; 12];
        numbered[9] = ARMED_MIN + column;
        let (widths, overflow) = fit_with_armed(&natural, &numbered, Some(9), room + 12.0 * column, PILL_GAP);
        assert!(!overflow);
        assert_eq!(widths[9], ARMED_MIN + column);
        assert!(widths.iter().all(|&width| width >= PILL_MIN + column - MIN_TITLE));

        // Past the floor the strip scrolls as before, and too few tabs to lend
        // the room leave the armed one to scroll too.
        let mut floors = [PILL_MIN; 15];
        floors[7] = ARMED_MIN;
        assert!(fit_with_armed(&[PILL_IDEAL; 15], &floors, Some(7), room, PILL_GAP).1);
        let room = 2.0 * PILL_MIN + 10.0;
        assert!(fit_with_armed(&[PILL_IDEAL; 2], &[ARMED_MIN, PILL_MIN], Some(0), room, PILL_GAP).1);
        assert_eq!(
            fit_with_armed(&[PILL_IDEAL; 2], &[PILL_MIN; 2], None, room, PILL_GAP),
            fit_pills(&[PILL_IDEAL; 2], &[PILL_MIN; 2], room, PILL_GAP)
        );
    }

    #[::core::prelude::v1::test]
    fn a_squeezed_tab_leaves_room_for_marks_and_close_before_showing_more_icons() {
        assert_eq!(PILL_MIN, 75.0);
        for (armed, floor, close) in [(false, PILL_MIN, CLOSE), (true, ARMED_MIN, CLOSE_ARMED)] {
            let lead = PILL_EDGES + PILL_PAD_L + TAB_ICON + PILL_INNER_GAP;
            // At the floor the close button keeps its whole target beside a letter.
            assert!(floor - lead - PILL_INNER_GAP - close - PILL_PAD_R >= MIN_TITLE);
            // At rest the widest trail fits once it takes the title's room
            // and the padding that keeps a cut title off the divider.
            if !armed {
                assert!(floor - lead - PILL_PAD_R >= WIDEST_TRAIL);
            }
            // A second icon waits until the trail fits beside a letter and the close button.
            let stack = floor + WIDEST_TRAIL + TRAIL_GAP;
            assert!(stack - lead - PILL_INNER_GAP - close - PILL_PAD_R >= WIDEST_TRAIL + TRAIL_GAP + MIN_TITLE);
            assert_eq!(visible_icon_count(0.0, armed, 3), 1);
            assert_eq!(visible_icon_count(floor, armed, 3), 1);
            assert_eq!(visible_icon_count(stack, armed, 3), 1);
            for (count, grow) in [(2, 2.0), (3, 4.0), (4, 6.0), (5, 8.0)] {
                assert_eq!(tab_icons_width(count), TAB_ICON + grow);
                assert_eq!(visible_icon_count(stack + grow - 0.25, armed, 5), count - 1);
                assert_eq!(visible_icon_count(stack + grow, armed, 5), count);
                assert_eq!(visible_icon_count(stack + grow, armed, 1), 1);
                let stack_lead = lead - TAB_ICON + tab_icons_width(count);
                let title_room = stack + grow - stack_lead - PILL_INNER_GAP - close - PILL_PAD_R;
                assert!(title_room >= WIDEST_TRAIL + TRAIL_GAP + MIN_TITLE);
            }
            assert_eq!(visible_icon_count(floor, armed, 0), 0);
            assert_eq!(tab_icons_width(0), 0.0);
        }
    }

    #[::core::prelude::v1::test]
    fn tab_numbers_follow_shortcut_order_across_filters_moves_and_new_snapshots() {
        use crate::workspace::tests::{show_test_session, show_test_snapshot, with_test_workspace};
        use serde_json::json;
        with_test_workspace(
            module_path!(),
            "tab_numbers_follow_shortcut_order_across_filters_moves_and_new_snapshots",
            |handle, app| {
                handle
                    .update(app, |ws, window, _| {
                        let view = |session: &str, n: usize| {
                            let tabs: Vec<_> =
                                (1..=n).map(|i| json!({"window_id":format!("w{i}"), "name":"Lab"})).collect();
                            json!({"session_id":session,"revision":n,"windows":tabs})
                        };
                        show_test_session(ws, "s");
                        show_test_snapshot(ws, view("s", 1));
                        assert_eq!(TabNumbers::new(ws, window).space(PILL_INNER_GAP), 0.0);
                        ws.settings.show_tab_numbers = true;
                        for count in [1, 9, 10, 12] {
                            show_test_snapshot(ws, view("s", count));
                            let numbers = TabNumbers::new(ws, window);
                            assert_eq!(numbers.position(&format!("w{count}")), Some((count, count)));
                        }
                        ws.sidebar_state.set_filter_query("w9".into());
                        assert_eq!(TabNumbers::new(ws, window).position("w9"), Some((9, 12)));
                        ws.tab_reorder.submit(
                            "s".into(),
                            chrome::tab_drag::Move { tab: "w12".into(), before: Some("w1".into()) },
                        );
                        let moved = TabNumbers::new(ws, window);
                        assert_eq!(moved.position("w12"), Some((1, 12)));
                        assert_eq!(moved.position("w9"), Some((10, 12)));
                        ws.tab_reorder = Default::default();
                        let mut closed = view("s", 11);
                        closed["revision"] = json!(13);
                        show_test_snapshot(ws, closed);
                        assert_eq!(TabNumbers::new(ws, window).position("w12"), None);
                        let mut restored = view("s", 12);
                        restored["revision"] = json!(14);
                        show_test_snapshot(ws, restored);
                        assert_eq!(TabNumbers::new(ws, window).position("w12"), Some((12, 12)));
                        show_test_session(ws, "other");
                        show_test_snapshot(ws, view("other", 1));
                        let other = TabNumbers::new(ws, window);
                        assert_eq!(other.position("w1"), Some((1, 1)));
                        assert_eq!(other.position("w9"), None);
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn tab_shortcut_badge_keeps_clear_of_the_whole_fading_activity_trail() {
        let trail = WIDEST_TRAIL;
        assert_eq!(badge_trail_space(trail, 1.0), trail + TRAIL_GAP);
        assert_eq!(badge_trail_space(trail, 0.5), trail + TRAIL_GAP);
        assert_eq!(badge_trail_space(trail, 0.0), 0.0);
        assert_eq!(badge_trail_space(0.0, 1.0), 0.0);
    }

    #[::core::prelude::v1::test]
    fn dividers_show_only_between_two_quiet_tabs() {
        assert_eq!(divider_shown((false, false), (0.0, 0.0)), 1.0);
        assert_eq!(divider_shown((true, false), (0.0, 0.0)), 0.0);
        assert_eq!(divider_shown((false, true), (0.0, 0.0)), 0.0);
        assert_eq!(divider_shown((false, false), (0.0, 1.0)), 0.0);
        assert_eq!(divider_shown((false, false), (0.25, 0.0)), 0.75);
    }

    #[::core::prelude::v1::test]
    fn past_their_floors_pills_overflow_and_keep_their_floors() {
        let natural = [240.0; 8];
        let mut floors = [76.0; 8];
        floors[3] = 132.0;
        let (w, overflow) = fit_pills(&natural, &floors, 400.0, 4.0);
        assert!(overflow);
        assert_eq!(w[3], 132.0);
        assert!(w.iter().enumerate().all(|(i, &x)| i == 3 || x == 76.0));
        // A floor never makes a short pill wider than it wants.
        let (w, _) = fit_pills(&[60.0, 240.0], &[76.0, 76.0], 100.0, 0.0);
        assert_eq!(w[0], 60.0);
    }

    #[::core::prelude::v1::test]
    fn compact_strip_follows_visible_tabs_when_number_width_changes() {
        use serde_json::json;
        crate::workspace::tests::with_test_native_input_workspace(
            module_path!(),
            "compact_strip_follows_visible_tabs_when_number_width_changes",
            |workspace, cx| {
                cx.simulate_resize(size(px(720.), px(480.)));
                let draw = |cx: &mut VisualTestContext, revision, count, numbered, selected| {
                    workspace
                        .update(cx, |ws, _, cx| {
                            ws.settings.toolbar_layout = ToolbarLayout::Above;
                            ws.settings.show_tab_numbers = numbered;
                            ws.motion = Style::Off;
                            let tabs: Vec<_> =
                                (1..=count).map(|i| json!({"window_id":format!("t{i}"),"layers":[]})).collect();
                            ws.on_view(
                                json!({"revision":revision,"windows":tabs,"active_window_id":format!("t{selected}")}),
                            );
                            cx.notify();
                        })
                        .unwrap();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    workspace
                        .update(cx, |ws, _, _| {
                            let bar = &ws.toolbar;
                            let x = bar.pills[&format!("t{selected}")].x.target() - bar.scroll.target();
                            let width = bar.pills[&format!("t{selected}")].w.target();
                            (x >= -0.01 && x + width <= bar.tab_view.1 + 0.01, bar.scroll.target())
                        })
                        .unwrap()
                };
                assert!(draw(cx, 1, 12, false, 12).0);
                assert!(draw(cx, 2, 12, true, 12).0);
                assert!(draw(cx, 3, 9, true, 9).0);
                assert!(draw(cx, 4, 10, true, 9).0);
                workspace.update(cx, |ws, _, _| ws.toolbar.scroll.snap(0.)).unwrap();
                assert_eq!(draw(cx, 5, 10, false, 9), (false, 0.));
            },
        );
    }

    #[::core::prelude::v1::test]
    fn resize_checks_the_target_tab_bounds_during_motion() {
        let mut tab = PillMotion { x: Spring::pixels(564.0, TOOLBAR_TAB), w: Spring::pixels(186.0, TOOLBAR_TAB) };
        tab.x.set(225.0);
        tab.w.set(73.0);
        assert!(tab.visible_at_target(0.0, 298.0));
        assert!(tab.visible_at_target(150.0, 148.0));
        assert!(!tab.visible_at_target(0.0, 148.0));
        assert!(!tab.visible_at_target(298.0, 148.0));
        assert!(!tab.visible_at_target(230.0, 0.0));
    }

    #[::core::prelude::v1::test]
    fn scrolling_brings_a_pill_clear_of_the_fades_and_no_further() {
        // A 300 wide view on 1000 of pills.
        assert_eq!(scroll_to_show(0.0, 100.0, 80.0, 300.0, 1000.0), 0.0);
        assert_eq!(scroll_to_show(0.0, 500.0, 100.0, 300.0, 1000.0), 600.0 + FADE_W - 300.0);
        assert_eq!(scroll_to_show(400.0, 200.0, 100.0, 300.0, 1000.0), 200.0 - FADE_W);
        assert_eq!(scroll_to_show(0.0, 900.0, 100.0, 300.0, 1000.0), 700.0);
        assert_eq!(scroll_to_show(50.0, 0.0, 100.0, 300.0, 1000.0), 0.0);
        // Nothing to scroll when everything fits.
        assert_eq!(scroll_to_show(0.0, 200.0, 100.0, 300.0, 250.0), 0.0);
    }

    #[::core::prelude::v1::test]
    fn only_departing_tabs_lose_focus_and_fade() {
        use serde_json::json;
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "only_departing_tabs_lose_focus_and_fade",
            |workspace, cx| {
                let draw = |cx: &mut App, revision, ids: &[&str]| {
                    workspace
                        .update(cx, |ws, _, cx| {
                            ws.settings.toolbar_layout = ToolbarLayout::Above;
                            ws.motion = Style::Natural;
                            let tabs: Vec<_> =
                                ids.iter().map(|id| json!({"window_id":id, "label":id, "layers":[]})).collect();
                            ws.on_view(json!({"revision":revision,"windows":tabs,"active_window_id":"one"}));
                            cx.notify();
                        })
                        .unwrap();
                    cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                };
                draw(cx, 1, &["one", "two"]);
                draw(cx, 2, &["two", "one"]);
                workspace
                    .update(cx, |ws, _, _| {
                        assert!(ws.toolbar.leaving.is_empty());
                        assert!(ws.toolbar.tab_focus.contains_key("two"));
                    })
                    .unwrap();
                draw(cx, 3, &["one"]);
                workspace
                    .update(cx, |ws, _, _| {
                        assert!(ws.toolbar.tab_focus.contains_key("one"));
                        assert!(!ws.toolbar.tab_focus.contains_key("two"));
                        assert!(!ws.toolbar.pills.contains_key("two"));
                        assert_eq!(ws.toolbar.leaving.len(), 1);
                        assert_eq!(ws.toolbar.leaving[0].title, "two");
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn live_tab_icons_match_id_lookups_across_layers_and_stale_focus() {
        use serde_json::json;
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "live_tab_icons_match_id_lookups_across_layers_and_stale_focus",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        let mut w = json!({"window_id":"tab", "layers":[
                            {"blocks":[{"block_id":"shell", "label":"Build"}, {}]},
                            {"blocks":[{"block_id":"help","flavor":"com.superlogical.onboarding.onboarding"},
                                       {"block_id":"other","flavor":"example.invalid"}]}
                        ]});
                        ws.on_view(json!({"revision":1, "windows":[w], "active_window_id":"tab"}));
                        for focus in [Some("help"), Some("shell"), Some("gone"), None] {
                            w["focused_block_id"] = json!(focus);
                            for limit in [0, 1, 2, 4] {
                                let ids = session::window_blocks(&w).filter_map(|b| b["block_id"].as_str());
                                assert_eq!(ws.window_tab_icons(&w, limit), ws.tab_icons(focus, ids, limit));
                            }
                        }
                        w["focused_block_id"] = json!("shell");
                        assert_eq!(ws.window_name(&w, 0), "Build");
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn stacked_icons_count_panes_including_idle_shells_up_to_the_setting() {
        use rex_core::program::Program::{self, ClaudeCode, Codex, Pi};
        assert!(select_tab_icons([Some(ClaudeCode), Some(Pi)], 0).is_empty());
        assert_eq!(select_tab_icons::<Program>([], 3), vec![None]);
        assert_eq!(select_tab_icons::<Program>([None; 5], 3), vec![None; 3]);
        assert_eq!(
            select_tab_icons([Some(ClaudeCode), Some(ClaudeCode), Some(Pi)], 3),
            vec![Some(ClaudeCode), Some(ClaudeCode), Some(Pi)]
        );
        assert_eq!(select_tab_icons([Some(ClaudeCode), Some(Pi), Some(Codex)], 2), vec![Some(ClaudeCode), Some(Pi)]);
    }
}

#[cfg(test)]
mod close_hover;
