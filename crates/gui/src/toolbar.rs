//! The toolbar of the Above and Below layouts, as the Rex app has it: the
//! session chip, a pill for each tab, and the Activity, Commands, New Tab and
//! Settings buttons, in the one row over or under the panes.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

mod buttons;
mod layout;
mod pane_drop;
mod pill;
mod reveal;
mod session_chip;
mod tab_icon;

pub(crate) use buttons::focus_inset;
pub(crate) use layout::{
    SidebarControl, chip_left, eye_right_inset, fit_sidebar_top_row, header_sidebar_controls, sidebar_card_side,
    sidebar_eye_left, sidebar_eye_right_inset, sidebar_top_row,
};
use layout::{chip_natural_width, divider_shown, fit_pills, offsets, scroll_to_show, toolbar_widths};
pub(crate) use pane_drop::PaneDropStripHit;
use pane_drop::{PaneDropStrip, Part as DropPart};
pub(crate) use pill::pill_word;
pub use reveal::bar_slot_height;
pub(crate) use reveal::folding_toolbar_extent;
pub(crate) use tab_icon::{
    IconFocus, TabIconStyle, icon_tinted, select_tab_icons, stack_step, tab_icon, tab_icon_at_height, tab_icon_group,
    tab_icon_group_with_chrome, tab_icons_width, tab_mark_for_presentation,
};

use crate::{
    activity::{TabMark, TabStatus},
    chrome::{
        self,
        tab_drag::{Axis, Grab, Layout},
    },
    marks::tile_paint,
    motion::{Feel, Spring, Style, TOOLBAR_TAB, ease_out_cubic},
    rename::Target,
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{PresenterToken, Workspace},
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
pub(crate) const TAB_ICON_HEIGHT: f32 = 18.0;
pub(crate) const TAB_ICON: f32 = (TAB_ICON_HEIGHT * tile_paint::ASPECT + 0.5) as u32 as f32;
/// How far each tile in a stack sits right and up from the one in front, so
/// only a hair of every rear tile shows.
const ICON_OFFSET: f32 = 2.0;
const CLOSE: f32 = 20.0;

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
pub(crate) const LINK_W: f32 = 150.0;
pub(crate) const LINK_CHIP_MARGIN: f32 = 6.0;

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
    /// Cut to the new layout on the next render, when the viewport is known.
    pub(crate) layout_changed: bool,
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
    flick: crate::kinetic::Flick,
    /// The tab last brought into view and whether it had keyboard focus.
    kept_in_view: Option<(String, bool)>,
    /// Window button widths, visible strip width and space for each tab number.
    tab_view: ([f32; 2], f32, f32),
    tabs_reframed: bool,
    chip_press: Spring,
    pane_drop: PaneDropStrip,
    pub claim: Option<Claim>,
    pub(crate) window_buttons: [chrome::ButtonGroup; 2],
    pub(crate) header_buttons: [Option<Bounds<Pixels>>; 2],
    pub(crate) chrome_title_strip: bool,
}

impl Toolbar {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            layout_changed: false,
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
            flick: Default::default(),
            kept_in_view: None,
            tab_view: Default::default(),
            tabs_reframed: false,
            chip_press: Spring::new(0.0, Feel::Quick),
            pane_drop: PaneDropStrip::default(),
            claim: None,
            window_buttons: Default::default(),
            header_buttons: Default::default(),
            chrome_title_strip: false,
        }
    }

    fn reset_tabs(&mut self) {
        self.pills.clear();
        self.tab_focus.clear();
        self.leaving.clear();
        self.drawn.clear();
        self.scroll.snap(0.0);
        self.flick.stop();
        self.kept_in_view = None;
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

/// A tab as its pill shows it.
struct PillInfo {
    id: String,
    title: String,
    active: bool,
    status: TabStatus,
    icons: Vec<Option<TabMark>>,
    has_focused_pane: bool,
    renaming: bool,
    presenter: Option<PresenterToken>,
}

impl Workspace {
    /// The toolbar row above or below the panes.
    #[allow(clippy::too_many_arguments)]
    pub fn above_bar(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let [left, right] = self.toolbar.window_buttons;
        if self.toolbar.session != self.shown_id() {
            self.toolbar.session = self.shown_id().to_owned();
            self.toolbar.reset_tabs();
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
        use crate::workspace::Link;
        let transient = matches!(self.status(), Link::Connecting | Link::Lost(_) | Link::Restored(_));
        let link = if self.final_disconnect_on_stage()
            || (transient && !(self.toolbar_shows_transient_link() && window.is_visible()))
        {
            None
        } else {
            self.link_indicator(theme, cx.background_executor().now(), animating)
        };
        let nav = self.nav_buttons(theme, cx, false);
        let question_w = (width * 0.28).clamp(84.0, 210.0);
        let question = if self.palette.is_none() && !self.popover_has_keys() {
            self.question_chip(theme, question_w, window, cx)
                .map(|chip| chip.when(!self.has_script_question_card(), |d| self.focusable_toolbar_button(d, theme)))
        } else {
            None
        };
        let link_w = self.link_indicator_width(window, width);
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
        let floors: Vec<f32> =
            pills.iter().map(|p| number_space + if p.renaming { RENAME_MIN } else { PILL_MIN }).collect();
        let (widths, overflow) = fit_pills(&natural, &floors, room, PILL_GAP);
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
        // The first draw at the new edge may be after the toolbar unfolds.
        let reframed = std::mem::take(&mut self.toolbar.tabs_reframed);
        if reframed {
            self.toolbar.leaving.clear();
        }
        // Follow keyboard focus even before the user activates that tab.
        let max_scroll = (content_w - view_w).max(0.0);
        let focused_at = pills
            .iter()
            .position(|p| self.toolbar.tab_focus.get(&p.id).is_some_and(|focus| focus.contains_focused(window, cx)));
        if !window.is_window_active() || reframed {
            self.toolbar.flick.stop();
        }
        let travel = self.toolbar.flick.step(cx);
        let mut target = old_scroll + travel;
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
        let fresh = self.toolbar.pills.is_empty();
        let target = target.clamp(0.0, max_scroll);
        if travel != 0. && (target == 0. || target == max_scroll) {
            self.toolbar.flick.stop();
        }
        *animating |= self.toolbar.flick.running();
        if fresh || travel != 0. {
            self.toolbar.scroll.snap(target);
        } else {
            self.toolbar.scroll.set(target);
        }
        // Move the tabs with the shrinking clip edge instead of chasing it a few frames later.
        let track = self.tab_reorder.track(&self.toolbar.session, Axis::X);
        let moving = self.tab_reorder.moving(&track);
        let strip_style = if keep_visible && overflow && view_w < old_view_w && !moving { Style::Off } else { style };
        let width_style = if reframed { Style::Off } else { strip_style };
        let position_style = if moving { strip_style } else { width_style };
        let scroll = self.toolbar.scroll.step(width_style, now);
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
                if !reframed && style != Style::Off {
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
            let (x, lifted) = tabs.step(i, tx, &mut m.x, position_style, now);
            let w = m.w.step(width_style, now);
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
                    if visible && w > 0.0 {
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
            .debug_selector(|| "tab-track".into())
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
                ws.toolbar.flick.input(ev, by, cx);
                if crate::kinetic::finger(ev) {
                    ws.toolbar.scroll.snap(to);
                } else {
                    ws.toolbar.scroll.set(to);
                }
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
        let tail =
            div().relative().flex_1().h_full().min_w_0().map(|d| self.toolbar.pane_drop.watch(d, DropPart::Tail));
        let strip =
            div().flex().items_center().flex_1().min_w(px(track_w)).h_full().overflow_hidden().child(track).child(tail);

        let chip = self
            .session_chip(theme, now, animating, chip_w, label, host, renaming_session, cx)
            .map(|d| self.toolbar.pane_drop.watch(d, DropPart::Session));
        div()
            .id("workspace-toolbar")
            .debug_selector(|| "workspace-toolbar".into())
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
            .children(left.render(true, theme, window))
            .children(nav.map(|n| n.mr(px(NAV_GAP))))
            .child(chip)
            .child(div().w(px(8.0)).flex_shrink_0())
            .child(strip)
            .children(question.map(|chip| chip.w(px(question_w)).ml(px(6.0))))
            .children(
                link.map(|l| {
                    div().flex_shrink_0().max_w(px(link_w - LINK_CHIP_MARGIN)).mr(px(LINK_CHIP_MARGIN)).child(l)
                }),
            )
            .child(self.toolbar_actions(theme, false, false, cx))
            .children(right.render(false, theme, window))
            .when(self.pane_drag_captures_pointer() || self.new_tab_drop_pending(), |d| {
                d.child(pane_drop::preview(theme.accent, cx))
            })
    }

    /// The toolbar row's padding at each end. Window controls at an end keep
    /// their outer button on the column of the outer pane header buttons.
    pub(crate) fn bar_pads(&self) -> [f32; 2] {
        let edges = chrome::stage_edges(self.settings.pane_style);
        let groups = self.toolbar.window_buttons;
        [0, 1].map(|side| if groups[side].count() > 0 { edges[side] } else { PAD_X })
    }
}

/// The room three window buttons take in a row.
#[cfg(test)]
pub const CONTROLS_W: f32 = 78.0;

#[cfg(test)]
mod edge_tests;
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod popover_tests;
#[cfg(test)]
mod tab_icon_tests;

#[cfg(test)]
mod close_hover;
