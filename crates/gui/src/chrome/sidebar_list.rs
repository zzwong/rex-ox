use std::time::Instant;

use gpui_kit::{HoverListenerMode::InputModalityIndependent, component::input::Input, prelude::*, *};

use super::{
    TITLE_H, frame_resize_clearance, frame_viewport, hint_tip, hover_tracker, icon_button, sidebar_resize, sidebar_ui,
    tab_shortcut_badge, tab_title_width,
};
use crate::{
    icons::{IconName, compact, icon, sized},
    motion::{Feel, Spring},
    scrollbars,
    settings::ToolbarLayout,
    settings_window::kit,
    sidebar::MatchedTab,
    tab_status::{SCRIM_GAP, TrailCover, scrim_fade},
    theme::{Theme, alpha, color},
    toolbar::{IconFocus, TAB_ICON, stack_step, tab_icon_group, tab_icons_width},
    workspace::{Command, Workspace},
};

mod activity;

#[cfg(test)]
mod tests;

/// The sidebar's grid: rows sit this far in from its outer edge, and their
/// content `ROW_PAD` in from the row's. The pane-facing edge gets the same
/// space from the stage gutter.
const SIDE_INSET: f32 = 8.0;
pub(super) const ROW_PAD: f32 = 10.0;
pub(super) const ROW_GAP: f32 = 8.0;
pub(crate) const ROW_INSET_Y: f32 = 2.0;
/// A row's corners, which a pane drop's outline follows.
pub(crate) const ROW_RADIUS: f32 = 7.0;
/// Space above the sidebar's first row. The rows sit below it in the flow;
/// the highlight, placed absolutely, adds it itself.
const LIST_TOP: f32 = ROW_INSET_Y;
const GROUP_GAP: f32 = 8.0;
const HOST_GAP: f32 = 16.0;
pub(super) const CHEVRON_ICON: f32 = 14.0;
/// The sidebar's header row, and its rows at the interface's text size.
const ROW_H: f32 = 30.0;
pub(super) const TAB_CLOSE_SIDE: f32 = 18.0;
const _: () = assert!(
    ROW_PAD >= scrollbars::TRACK_WIDTH_PX
        && crate::activity_panel::ROW_PAD_X >= scrollbars::TRACK_WIDTH_PX
        && SIDE_INSET >= scrollbars::TRACK_WIDTH_PX,
    "a Left sidebar's scroll thumb overlays the end padding of tab and Activity rows, and a Right one's the outer inset"
);

/// A sidebar row's left and right margins in `layout`.
pub(super) fn sidebar_row_insets(layout: ToolbarLayout) -> (Pixels, Pixels) {
    let (outer, inner) = (px(SIDE_INSET), px(0.0));
    if layout.is_right() { (inner, outer) } else { (outer, inner) }
}

/// A sidebar row's height for titles `text` high: the room the titles have
/// above and below them stays as it is at the interface's size.
pub(super) fn sidebar_row_h(text: f32) -> f32 {
    // The chevron and the inline editor still need room at small desktop text sizes.
    (ROW_H + 2.0 * (text - crate::settings::SidebarTextSize::BASE_PX)).max(24.0)
}

/// A length in device pixels as the layout engine will draw it: GPUI snaps
/// every length to whole device pixels on its own, rounding a half toward
/// zero. Offsets added up from unsnapped lengths drift away from the rows
/// they describe at a fractional display scale, by half a device pixel a row
/// at 125%, so the list's offsets are counted in these.
fn drawn_px(logical: f32, scale: f32) -> f32 {
    let device = logical * scale;
    if (device - device.trunc()).abs() == 0.5 { device.trunc() } else { device.round() }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarRowKind {
    HostHeader,
    Session,
}

#[derive(Clone, Copy)]
enum SidebarGap {
    Group,
    Host,
}

impl SidebarGap {
    fn height(self) -> f32 {
        match self {
            Self::Group => GROUP_GAP,
            Self::Host => HOST_GAP,
        }
    }

    fn separator(self, scale: f32) -> Option<(f32, f32)> {
        match self {
            Self::Group => None,
            Self::Host => {
                // Center the line in the space the gap and line actually draw at this scale.
                let height = drawn_px(1.0, scale);
                let top = drawn_px((drawn_px(self.height(), scale) - height) / 2.0, 1.0);
                Some((top / scale, height / scale))
            }
        }
    }
}

#[derive(Default)]
struct SidebarGaps(Option<SidebarRowKind>);

impl SidebarGaps {
    fn before(&mut self, row: SidebarRowKind) -> Option<SidebarGap> {
        use SidebarRowKind::{HostHeader, Session};
        match (self.0.replace(row), row) {
            (None, _) | (Some(HostHeader), Session) => None,
            (_, HostHeader) => Some(SidebarGap::Host),
            (Some(Session), Session) => Some(SidebarGap::Group),
        }
    }

    fn push_before(
        &mut self,
        row: SidebarRowKind,
        rows: &mut Vec<AnyElement>,
        y: &mut f32,
        scale: f32,
        (left, right): (Pixels, Pixels),
        theme: &Theme,
    ) {
        if let Some(gap) = self.before(row) {
            let spacer = div().h(px(gap.height())).when_some(gap.separator(scale), |d, (top, height)| {
                d.relative()
                    .child(div().absolute().top(px(top)).left(left).right(right).h(px(height)).bg(kit::hairline(theme)))
            });
            rows.push(spacer.into_any_element());
            *y += drawn_px(gap.height(), scale);
        }
    }
}

impl Workspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sidebar(
        &mut self,
        theme: &Theme,
        width: f32,
        now: Instant,
        animating: &mut bool,
        reveal: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut active_y = None;
        let mut active_row_ix = None;
        let mut active_session_open = false;
        let mut layout_moving = !self.sidebar.settled() || !self.toolbar.reveal.settled();
        let mut loading_above = !self.sessions.is_loaded() && self.is_connected();
        let mut y = 0.0;
        let scale = window.scale_factor();
        let icon_step = stack_step(window);
        let text_size = crate::desktop_text::DesktopTextSize::resolve(self.settings.sidebar_text_size, cx);
        let row_h = sidebar_row_h(text_size);
        // Rows down to the active tab, in device pixels.
        let row_step = drawn_px(row_h, scale);
        // Names are edited where they show, and without a sidebar that's the toolbar.
        let in_sidebar = self.settings.toolbar_layout.has_sidebar();
        let insets @ (left, right) = sidebar_row_insets(self.settings.toolbar_layout);
        let filter_focused = self.sidebar_filter_focused(window, cx);
        let a11y = window.is_a11y_active();
        let has_query = !self.sidebar_state.filter_query().is_empty();
        let host_filter = self.sidebar_state.host_filter().clone();
        let host_filter_active = !host_filter.is_all();
        let filter_label = sidebar_ui::host_filter_label(&host_filter, &self.sidebar_hosts());

        let viewport = frame_viewport(window).width.as_f32();
        let content_width = px(self.sidebar_content_width(viewport));
        // The row holds the window's controls at the sidebar's outer edge and
        // the actions at its inner one, mirrored in the Right layout.
        let layout = self.settings.toolbar_layout;
        // The inner edge resizes a Left sidebar. A Right sidebar instead meets
        // the window's resize edge. Keep both outside the scroll track.
        let frame = frame_resize_clearance(window.window_decorations());
        let scroll_right = if layout.is_right() { frame.right } else { sidebar_resize::BAND_WIDTH };
        let scroll_top = (frame.top - px(TITLE_H * reveal)).max(px(0.0));

        let list_width = content_width - scroll_right;
        let buttons = self.toolbar.window_buttons[usize::from(layout.is_right())].width();
        let top = crate::toolbar::sidebar_top_row(
            layout,
            true,
            width > 1.0 && buttons > 0.0,
            self.settings.show_back_forward_buttons,
        );
        let top = crate::toolbar::fit_sidebar_top_row(top, content_width.as_f32(), buttons);
        let leading = self.sidebar_row_group(&top.leading, true, theme, window, cx);
        let trailing = self.sidebar_row_group(&top.trailing, true, theme, window, cx);
        let top_row = (reveal > 0.001).then(|| {
            let row = div()
                .h(px(TITLE_H))
                .w_full()
                .px(px(crate::toolbar::PAD_X))
                .flex()
                .items_center()
                .justify_between()
                .child(leading)
                .child(trailing);
            div()
                .id("sidebar-top")
                .w(content_width)
                .h(px(TITLE_H * reveal))
                .flex_shrink_0()
                .overflow_hidden()
                .child(div().mt(px(-TITLE_H * (1.0 - reveal))).child(row))
        });
        let filter_button = icon_button("show-tab-filter", theme)
            .role(Role::Button)
            .aria_label(filter_label.clone())
            .when(host_filter_active, |d| {
                let ink = theme.legible(theme.accent, [crate::themes::mix(theme.chrome, theme.accent, 0.16)]);
                d.bg(alpha(theme.accent, 0.16)).text_color(color(ink))
            })
            .track_focus(&self.sidebar_filter_button)
            .focus_visible(|s| {
                let ink = theme.legible(theme.accent, [theme.raised]);
                let s = s.bg(color(theme.raised)).text_color(color(ink));
                if theme.high_contrast { s.shadow(vec![crate::toolbar::focus_inset(theme)]) } else { s }
            })
            .on_key_down(cx.listener(Self::sidebar_filter_button_key))
            .child(icon(IconName::ListFilter))
            // The click goes on the button, not on the tooltip's wrapper: the
            // button keeps its press from reaching anything around it.
            .on_click(cx.listener(|ws, _, window, cx| {
                ws.open_sidebar_host_filter_menu(window.mouse_position(), window, cx);
            }))
            .map(|d| {
                hint_tip(d, "show-tab-filter", filter_label, self.keys.hint(&Command::FocusTabFilter), false, theme)
            });

        let radius = px(7.0);
        let filter_field = div()
            .id("sidebar-filter-box")
            .flex_1()
            .min_w_0()
            .on_any_mouse_down(cx.listener(|ws, _, window, cx| {
                let had_popover = ws.switcher.is_some() || ws.activity_panel.is_some();
                ws.settle_open(window, cx);
                ws.close_switcher(window, cx);
                if !ws.activity_sidebar {
                    ws.close_activity(window, cx);
                }
                ws.close_tab_menu(cx);
                if had_popover {
                    ws.sidebar_filter.update(cx, |i, cx| i.focus(window, cx));
                }
                cx.stop_propagation();
            }))
            .capture_key_down(cx.listener(Self::sidebar_filter_key))
            .child(
                crate::popover::field_box(theme)
                    .h(px(28.0))
                    .rounded(radius)
                    .border_1()
                    .border_color(theme.interface_edge(alpha(theme.faint, 0.22)))
                    .child(compact(IconName::Search).text_color(if filter_focused {
                        color(theme.legible(theme.accent, [crate::popover::field_ground(theme.chrome, theme)]))
                    } else {
                        color(theme.faint)
                    }))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.sidebar_filter)
                                .role(Role::SearchInput)
                                .aria_label("Filter Tabs")
                                .appearance(false)
                                .bordered(false)
                                .h(px(24.0))
                                .px(px(0.0))
                                .text_size(px(12.5)),
                        ),
                    )
                    .when(has_query, |d| {
                        d.child(
                            div()
                                .id("clear-sidebar-filter")
                                .role(Role::Button)
                                .aria_label(CLEAR_FILTER)
                                .size(px(18.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .text_size(px(13.0))
                                .text_color(color(theme.muted))
                                .cursor_pointer()
                                .hover(|s| s.bg(color(theme.raised)).text_color(color(theme.text)))
                                .child(compact(IconName::X))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|ws, _, window, cx| ws.clear_sidebar_filter(window, cx))),
                        )
                    })
                    .map(|frame| {
                        crate::text_field_chrome::field_frame(
                            frame,
                            self.sidebar_filter.clone(),
                            radius,
                            theme,
                            theme.chrome,
                            true,
                        )
                    }),
            )
            .map(|d| crate::bounds::watching(d, "sidebar-filter-box"));

        // The bottom row holds the filter at one end and the row's buttons at
        // the other.
        const NEW_SESSION: &str = "New Session";
        const ADD_REMOTE_HOST: &str = "Add Remote Host";
        const SETTINGS: &str = crate::toolbar::SETTINGS;
        const CLEAR_FILTER: &str = "Clear filter";
        const RETRY: &str = "Retry";
        let bottom_buttons = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                icon_button("sidebar-new-session", theme)
                    .role(Role::Button)
                    .aria_label(NEW_SESSION)
                    .child(icon(IconName::Plus))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.command_in(Command::NewSession, window, cx);
                    }))
                    .map(|d| {
                        hint_tip(
                            d,
                            "sidebar-new-session",
                            NEW_SESSION,
                            self.keys.hint(&Command::NewSession),
                            true,
                            theme,
                        )
                    }),
            )
            .child(
                icon_button("sidebar-add-host", theme)
                    .role(Role::Button)
                    .aria_label(ADD_REMOTE_HOST)
                    .child(icon(IconName::Globe))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.open_palette(crate::palette::Mode::AddHost, window, cx);
                    }))
                    .map(|d| hint_tip(d, "sidebar-add-host", ADD_REMOTE_HOST, None, true, theme)),
            )
            .child(
                icon_button("sidebar-settings", theme)
                    .role(Role::Button)
                    .aria_label(SETTINGS)
                    .child(icon(IconName::Settings))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.command_in(Command::OpenSettings, window, cx);
                    }))
                    .map(|d| {
                        hint_tip(d, "sidebar-settings", SETTINGS, self.keys.hint(&Command::OpenSettings), true, theme)
                    }),
            );
        let bottom_row = div()
            .id("sidebar-bottom")
            .w(content_width)
            .flex_shrink_0()
            .px(px(SIDE_INSET))
            .pt(px(2.0))
            .pb(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(if filter_focused || has_query || self.host_filter_menu {
                filter_field.into_any_element()
            } else {
                filter_button.into_any_element()
            })
            .child(bottom_buttons);

        use sidebar_ui::{CloseReach, CloseTarget, SidebarGroup, TabLane, row_key};
        let mut active_reordering = false;
        let mut lifted_tab = None;

        let activity_full = self.activity_fills_sidebar();
        let pane_drag = self.pane_drag_captures_pointer();
        let tab_shortcuts = if activity_full { Default::default() } else { self.tab_shortcut_hints(window, cx) };
        let numbers = if activity_full { Default::default() } else { crate::toolbar::TabNumbers::new(self, window) };
        let mut groups = if activity_full { Vec::new() } else { self.sidebar_groups() };
        let multi_host = groups.len() > 1;
        let tab_count: usize = groups.iter().map(|g| g.tree.navigable.len()).sum();
        let selected_key = if filter_focused {
            self.sidebar_state.clamped_selection(tab_count).and_then(|ix| {
                groups
                    .iter()
                    .flat_map(SidebarGroup::navigable)
                    .nth(ix)
                    .map(|(host, sid, wid)| (host.canonical.clone(), sid.clone(), wid.clone()))
            })
        } else {
            None
        };
        let mut selected_row_ix = None;
        let filtering = !activity_full && self.sidebar_state.is_filtering();
        let loading_sessions: usize =
            groups.iter().filter(|g| self.sidebar_host_loading(&g.host)).map(|g| g.tree.loading_sessions).sum();
        let unavailable_sessions: usize = groups.iter().map(|g| g.tree.unavailable_sessions).sum();
        let can_retry = groups.iter().any(|g| g.host.is_current && g.tree.unavailable_sessions > 0);
        // Notes that stand in for a session's tabs start where tab titles do.
        let title_x = ROW_PAD + if self.settings.show_tab_icons > 0 { TAB_ICON + ROW_GAP } else { 0.0 };

        let view_h = self.sidebar_scroll.bounds().size.height.as_f32();
        let offset_y = LIST_TOP + self.sidebar_scroll.offset().y.as_f32();
        let sidebar_shown = in_sidebar && self.sidebar_open && width > 1.0;
        if sidebar_shown && !activity_full {
            // Compare the tree, not the rows built for this scroll position.
            let tabs = groups
                .iter_mut()
                .flat_map(|group| {
                    let host = &group.host.canonical;
                    std::mem::take(&mut group.tree.navigable)
                        .into_iter()
                        .map(move |(session, tab)| (host.clone(), session, tab))
                })
                .collect();
            let at = if self.surface.drag.is_none() && !self.tab_reorder.carrying() && !cx.has_active_drag() {
                self.hover_tips.sidebar_pointer_position(window).filter(|p| self.sidebar_scroll.bounds().contains(p))
            } else {
                None
            };
            self.hover_tips.track_sidebar_tabs(tabs, at);
        } else {
            self.hover_tips.clear_sidebar_tabs();
        }
        let changed = sidebar_shown && !activity_full && self.sidebar_active_tab_changed();
        let keep_all = a11y || filter_focused || self.rename.is_some() || pane_drag || view_h == 0.0;
        let screen = frame_viewport(window).height.as_f32() * scale + row_step;
        let revealing = changed || self.sidebar_reveal_pending;
        // GPUI can clamp the offset in prepaint if the list shrinks. Full-height
        // tabs alone give a lower bound on the new content height. Leave a row
        // above the viewport and keep earlier rows during jumps and folds.
        let viewport_top = -offset_y * scale;
        let skip_before = if revealing || !self.session_rows.is_empty() || !self.session_folds.is_empty() {
            0.0
        } else {
            (viewport_top - row_step).min(tab_count as f32 * row_step - screen)
        };
        let can_skip = |i: usize, moving: bool, y: f32, active: Option<f32>| {
            // The first slot measures the drag lane even when clipped.
            !keep_all
                && i != 0
                && !moving
                && (y + row_step < skip_before
                    // A jump can expose another window below the active tab.
                    || (y > viewport_top + screen && (!revealing || active.is_some_and(|top| y > top + screen))))
        };
        let spacer = || div().h(px(row_h)).flex_shrink_0().into_any_element();
        let row_visible = |y: f32, height: f32| {
            let top = y / scale + offset_y;
            width > 1.0 && (view_h == 0.0 || (top < view_h && top + height > 0.0))
        };
        // A session fold moves the rows under it, so the active row's
        // highlight has to move with them rather than trail on its spring.
        let mut fold_running = false;
        let mut gaps = SidebarGaps::default();
        #[cfg(feature = "terminal-bench")]
        let mut tab_ordinal = 0;
        for (host, session) in groups.iter_mut().flat_map(|group| group.rows(multi_host)) {
            let Some(s) = session else {
                gaps.push_before(SidebarRowKind::HostHeader, &mut rows, &mut y, scale, insets, theme);
                rows.push(self.sidebar_host_header(host, theme, now, animating, width > 1.0, cx));
                #[cfg(feature = "terminal-bench")]
                {
                    tab_ordinal = 0;
                }
                y += row_step;
                continue;
            };
            let current = host.is_current && s.current;
            active_session_open |= current && !s.collapsed;
            let leaving = s.leaving;
            let key = format!("s:{}", s.id);
            let skey = row_key(host, multi_host, &key);
            let hover = if leaving { 0.0 } else { self.hover_amount(&skey, now, animating) };
            // Grown in, 0 to 1: rows of sessions made or moved elsewhere
            // open into place, and rows of closed ones fold shut.
            let shown = match host.is_current.then(|| self.session_rows.get_mut(&s.id)).flatten() {
                Some(row) => {
                    let v = row.step(self.motion, now).clamp(0.0, 1.0);
                    *animating |= !row.settled();
                    layout_moving |= !row.settled();
                    if row.settled() && row.target() == 1.0 {
                        self.session_rows.remove(&s.id);
                    }
                    v
                }
                None => 1.0,
            };
            if leaving && shown <= 0.0 {
                self.leaving.retain(|(_, l)| l.id != s.id);
                self.session_rows.remove(&s.id);
                continue;
            }
            let id = s.id.clone();
            let menu_id = s.id.clone();
            let toggle_host = host.clone();
            let chevron_color = if filtering {
                color(theme.faint)
            } else if current {
                color(theme.muted)
            } else {
                alpha(theme.muted, 0.72)
            };
            let open = if filtering || !s.collapsed { 1.0 } else { 0.0 };
            // How far open the session is while it folds, 0 to 1; its tab
            // rows and its chevron both follow it.
            let mut folding = None;
            if !self.session_folds.is_empty() {
                let fold_key =
                    crate::workspace::session_fold_key((!host.is_current).then_some(host.canonical.as_str()), &s.id);
                if let Some((frame, fold)) = self.session_folds.get_mut(&fold_key) {
                    *frame = now;
                    let v = fold.step(self.motion, now).clamp(0.0, 1.0);
                    let done = fold.settled() || filtering;
                    if done {
                        // The rows were listed for this frame, so they still
                        // draw, at the final height; the next frame lists
                        // them as the session now is.
                        self.session_folds.remove(&fold_key);
                    }
                    fold_running |= !filtering;
                    *animating = true;
                    folding = (!filtering).then_some(v);
                }
            }
            let turned = folding.unwrap_or(open);
            // Settled, the chevron is Lucide's own down or right; turning, it
            // is the right one rotated, which matches the down one at 90°.
            let glyph = match turned {
                t if t >= 1.0 => sized(IconName::ChevronDown, CHEVRON_ICON),
                t if t <= 0.0 => sized(IconName::ChevronRight, CHEVRON_ICON),
                t => sized(IconName::ChevronRight, CHEVRON_ICON).rotate(radians(t * std::f32::consts::FRAC_PI_2)),
            };
            let chevron = div()
                .id(SharedString::from(row_key(host, multi_host, &format!("toggle-session:{}", s.id))))
                .w(px(18.0))
                .h(px(22.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_color(chevron_color)
                .child(glyph);
            let renaming = host.is_current && self.rename.as_ref().is_some_and(|r| r.target.row_key() == key);
            let controls = if hover > 0.0 && !leaving && !renaming {
                let new_tab = self.new_tab_button(host.clone(), s.id.clone(), theme, cx);
                let chevron = (!filtering).then(|| chevron.into_any_element());
                let buttons = div()
                    .debug_selector(|| format!("session-buttons:{}", s.id))
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(new_tab)
                    .children(chevron);
                let buttons = self.tab_reorder.cover_drops(buttons).into_any_element();
                Some(row_end_overlay([buttons], row_fill(theme, hover), hover, true))
            } else {
                None
            };
            let context = (host.is_current && !leaving)
                .then(|| self.session_context(&s.id, host.is_current, width < 220.0))
                .flatten();
            let label = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .text_size(px(text_size - 1.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(theme.muted))
                .child(div().min_w_0().truncate().child(s.name.clone()))
                .children(context.map(|context| {
                    div()
                        .min_w_0()
                        .truncate()
                        .ml(px(5.0))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(color(theme.muted))
                        .child(context)
                }));
            let label = if host.is_current {
                self.label_or_editor(
                    &key,
                    label,
                    in_sidebar && !filtering,
                    theme,
                    [row_fill(theme, hover), theme.chrome, theme.chrome],
                    now,
                    animating,
                    cx,
                )
            } else {
                label.into_any_element()
            };
            let slot_line = self.takes_dragged_tab(&host.canonical, &s.id, true).then(|| color(slot_line_color(theme)));
            let label = if in_sidebar && !leaving && !renaming && !activity_full {
                let wash = self.takes_dragged_tab(&host.canonical, &s.id, false).then(|| alpha(theme.accent, 0.30));
                self.tab_reorder.session_label(label, &host.canonical, &s.id, wash)
            } else {
                label
            };
            let row = self
                .row(&skey, theme, hover, row_h)
                .when(!leaving, |row| {
                    row.role(Role::TreeItem)
                        .aria_label(s.name.clone())
                        .aria_selected(current)
                        .aria_expanded(open > 0.0)
                        .aria_level(if multi_host { 2 } else { 1 })
                })
                .gap(px(4.0))
                .child(label)
                .children(controls)
                .when(!leaving, |row| {
                    // A session on another host opens the same menu, with the
                    // rows that host can't take shown disabled.
                    let menu_host = host.clone();
                    row.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            ws.settle_open(window, cx);
                            ws.open_sidebar_session_menu(&menu_host, &menu_id, ev.position, window, cx);
                        }),
                    )
                })
                .when(!leaving && !filtering && !renaming, |row| {
                    row.on_click(cx.listener(move |ws, ev, _, cx| {
                        if !ws.tab_reorder.suppress_click(ev) {
                            ws.toggle_host_session_collapsed(&toggle_host, &id, cx);
                        }
                    }))
                });
            gaps.push_before(SidebarRowKind::Session, &mut rows, &mut y, scale, insets, theme);
            rows.push(if shown < 1.0 {
                div().h(px(row_h * shown)).overflow_hidden().opacity(shown).child(row).into_any_element()
            } else {
                row.into_any_element()
            });
            y += drawn_px(row_h * shown, scale);
            if leaving || shown < 1.0 {
                continue;
            }
            let (tabs_from, tabs_y) = (rows.len(), y);
            let tab_drop_row = |ws: &Workspace, row: Stateful<Div>, lifted, tabs: &[MatchedTab], i| {
                if lifted {
                    ws.tab_reorder.cover_drops(row)
                } else if !s.collapsed {
                    let tab = |i| tabs.get(i).map(|m: &MatchedTab| m.tab.window_id.as_str());
                    row.children(ws.tab_reorder.drop_slots(&host.canonical, &s.id, tab(i), tab(i + 1), slot_line))
                } else {
                    row
                }
            };
            match s.status {
                crate::sidebar::FilteredSessionStatus::Collapsed => {}
                crate::sidebar::FilteredSessionStatus::Loading => {
                    loading_above |= active_row_ix.is_none() && self.sidebar_host_loading(host);
                    let key = row_key(host, multi_host, &format!("loading:{}", s.id));
                    rows.push(
                        quiet_sidebar_row(key, "Loading tabs…", title_x, row_h, insets, theme).into_any_element(),
                    );
                    y += row_step;
                }
                crate::sidebar::FilteredSessionStatus::Unavailable(_) => {
                    let retry_id = s.id.clone();
                    rows.push(
                        div()
                            .id(SharedString::from(row_key(host, multi_host, &format!("unavailable:{}", s.id))))
                            .h(px(row_h))
                            .ml(left)
                            .mr(right)
                            .pl(px(title_x))
                            .pr(px(ROW_PAD))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .text_color(color(theme.faint))
                            .child(div().min_w_0().truncate().child("Tabs unavailable"))
                            .when(host.is_current, |d| {
                                d.child(
                                    div()
                                        .id(SharedString::from(format!("retry:{}", s.id)))
                                        .role(Role::Button)
                                        .aria_label(RETRY)
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .text_size(px(11.0))
                                        .text_color(color(theme.muted))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(color(theme.raised)).text_color(color(theme.text)))
                                        .child(RETRY)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |ws, _, _, cx| {
                                            cx.stop_propagation();
                                            ws.retry_session_tabs(&retry_id, cx);
                                        })),
                                )
                            })
                            .into_any_element(),
                    );
                    y += row_step;
                }
                crate::sidebar::FilteredSessionStatus::Loaded(matched_tabs) if !current => {
                    if matched_tabs.is_empty() {
                        let key = row_key(host, multi_host, &format!("empty:{}", s.id));
                        rows.push(
                            quiet_sidebar_row(key, "No tabs", title_x, row_h, insets, theme)
                                .when(!s.collapsed, |d| {
                                    let slots = &self.tab_reorder;
                                    d.children(slots.drop_slots(&host.canonical, &s.id, None, None, slot_line))
                                })
                                .into_any_element(),
                        );
                        y += row_step;
                    } else {
                        let step = row_step / scale;
                        let lane =
                            TabLane::new(self, host, &s.id, filtering || filter_focused, &matched_tabs, step, row_h);
                        for (i, m) in matched_tabs.iter().enumerate() {
                            let wid = m.tab.window_id.clone();
                            let (position, lifted, moving) =
                                lane.as_ref().map_or((i as f32 * step, false, false), |lane| {
                                    lane.position(self, i, &wid, now, animating)
                                });
                            if can_skip(i, moving, y, active_y) {
                                rows.push(spacer());
                                y += row_step;
                                continue;
                            }
                            // A moved window can still appear in its old session’s cached view.
                            let tkey = row_key(host, multi_host, &format!("cached:{}:{}:{wid}", s.id.len(), s.id));
                            let thover = self.hover_amount(&tkey, now, animating);
                            let is_kbd_selected = selected_key
                                .as_ref()
                                .is_some_and(|(h, sid, kwid)| h == &host.canonical && sid == &s.id && kwid == &wid);
                            if is_kbd_selected {
                                selected_row_ix = Some(rows.len());
                            }
                            let base_color = if host.is_current && m.tab.is_active {
                                alpha(theme.text, 0.85)
                            } else {
                                color(theme.muted)
                            };
                            let close = self.sidebar_close_button(
                                CloseTarget { host, session: &s.id, tab: &wid, title: &m.tab.name },
                                CloseReach { hover: thover, selected: is_kbd_selected, a11y },
                                theme,
                                cx,
                            );
                            let (sid, go_wid) = (s.id.clone(), wid.clone());
                            let (menu_sid, menu_wid) = (sid.clone(), go_wid.clone());
                            let other_host = (!host.is_current).then(|| host.clone());
                            let menu_open = host.is_current
                                && self.tab_menu.as_ref().is_some_and(|m| {
                                    m.session.as_deref() == Some(sid.as_str())
                                        && m.window.as_ref() == Some(&go_wid)
                                        && !m.reveal.closing
                                });
                            // No tab of a session off screen is in front, so
                            // none takes the active tab's icon.
                            let clock = row_visible(y, row_h).then_some(now);
                            let (status, has_focused_pane) =
                                self.sidebar_cached_tab_state(host, &s.id, &m.tab, width > 1.0);
                            #[cfg(feature = "terminal-bench")]
                            if clock.is_some() {
                                crate::terminal_bench::tab(host.is_local, tab_ordinal, &m.tab.name, status.mark);
                                tab_ordinal += 1;
                            }
                            let icon_group = tab_icon_group(
                                theme,
                                &m.tab.icons,
                                IconFocus { tab_active: false, pane_focused: has_focused_pane },
                                status.mark,
                                self.tab_icon_style(),
                                icon_step,
                                1.0,
                                true,
                            );
                            let surface = if is_kbd_selected {
                                crate::themes::mix(theme.chrome, theme.accent, 0.16)
                            } else if lifted {
                                theme.raised
                            } else {
                                row_fill(theme, thover)
                            };
                            let shown = close.as_ref().map_or(0.0, |c| c.shown);
                            let trail = crate::tab_status::trail_width(&status, m.tab.icons.is_empty());
                            let end = tab_row_end(None, shown, 0.0);
                            let label = sidebar_tab_label(&m.tab.name, &m.match_positions, base_color, theme);
                            let label = self.status_title(&m.tab.name, label, &status, clock).text_color(base_color);
                            let label = self.with_covering_status_trail(
                                label,
                                &status,
                                m.tab.icons.is_empty(),
                                clock,
                                TrailCover { shift: end.trail_shift, fill: surface, shown },
                                theme,
                            );
                            let close = close.map(|c| row_end_overlay([c.element], surface, c.shown, trail == 0.0));
                            let card_source = if host.is_current {
                                crate::tab_card::Source::Session {
                                    session: s.id.clone().into(),
                                    window: go_wid.clone().into(),
                                }
                            } else {
                                crate::tab_card::Source::Host {
                                    host: host.canonical.clone().into(),
                                    session: s.id.clone().into(),
                                    window: go_wid.clone().into(),
                                }
                            };
                            rows.push(
                                self.row(&tkey, theme, thover, row_h)
                                    .role(Role::TreeItem)
                                    .aria_label(m.tab.name.clone())
                                    .aria_selected(is_kbd_selected)
                                    .aria_level(if multi_host { 3 } else { 2 })
                                    .when(lifted, |d| d.bg(color(theme.raised)))
                                    .when(is_kbd_selected, |d| {
                                        d.bg(alpha(theme.accent, 0.16))
                                            .border_1()
                                            .border_color(alpha(theme.accent, 0.55))
                                    })
                                    .children(icon_group)
                                    .child(label)
                                    .children(close)
                                    .map(|row| tab_drop_row(self, row, lifted, &matched_tabs, i))
                                    .when(host.is_current, |d| {
                                        d.on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                ws.settle_open(window, cx);
                                                ws.open_session_tab_menu(
                                                    &menu_sid,
                                                    &menu_wid,
                                                    crate::tab_menu::Place::Sidebar,
                                                    ev.position,
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )
                                    })
                                    .on_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                                        if ws.tab_reorder.suppress_click(ev) {
                                            return;
                                        }
                                        if let Some(host) = &other_host {
                                            ws.choose_sidebar_host_target(
                                                host,
                                                sid.clone(),
                                                Some(go_wid.clone()),
                                                window,
                                                cx,
                                            );
                                        } else {
                                            ws.switch_to_tab(sid.clone(), Some(go_wid.clone()));
                                        }
                                        if ws.sidebar_filter_focused(window, cx) {
                                            ws.surface.focus.focus(window, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .map(|d| {
                                        if menu_open {
                                            d
                                        } else {
                                            self.sidebar_tab_tip(
                                                d,
                                                &tkey,
                                                crate::tab_card::Tab {
                                                    title: m.tab.name.clone().into(),
                                                    source: card_source.clone(),
                                                },
                                                theme,
                                            )
                                        }
                                    })
                                    .map(|row| match &lane {
                                        Some(lane) => {
                                            let top = (drawn_px(LIST_TOP, scale) + y - i as f32 * row_step) / scale
                                                + position;
                                            lane.row(
                                                row,
                                                i,
                                                &wid,
                                                position,
                                                lifted.then_some((&mut lifted_tab, top)),
                                                cx,
                                            )
                                        }
                                        None => row.into_any_element(),
                                    }),
                            );
                            y += row_step;
                        }
                    }
                }
                crate::sidebar::FilteredSessionStatus::Loaded(matched_tabs) => {
                    let step = row_step / scale;
                    let lane = TabLane::new(self, host, &s.id, filtering || filter_focused, &matched_tabs, step, row_h);
                    for (i, m) in matched_tabs.iter().enumerate() {
                        let wid = m.tab.window_id.clone();
                        let (position, lifted, moving) =
                            lane.as_ref().map_or((i as f32 * step, false, false), |lane| {
                                lane.position(self, i, &wid, now, animating)
                            });
                        let is_active = m.tab.is_active;
                        // The shared highlight can't be clipped with the rows,
                        // so a folding session's active row draws its own; a
                        // lifted one is drawn under the pointer instead.
                        if is_active && folding.is_none() {
                            active_y = (!lifted).then_some(y + (position - i as f32 * step) * scale);
                            active_reordering = moving;
                            if !s.collapsed && !moving {
                                active_row_ix = Some(rows.len());
                            }
                        }
                        if can_skip(i, moving, y, active_y) {
                            rows.push(spacer());
                            y += row_step;
                            continue;
                        }
                        let is_kbd_selected = selected_key
                            .as_ref()
                            .is_some_and(|(h, sid, kwid)| h == &host.canonical && sid == &s.id && kwid == &wid);
                        if is_kbd_selected {
                            selected_row_ix = Some(rows.len());
                        }
                        let key = format!("w:{wid}");
                        let tkey = row_key(host, multi_host, &key);
                        let hover = self.hover_amount(&tkey, now, animating);
                        let go = wid.clone();
                        let restore = self.sidebar_restore_button(host, &s.id, &wid, theme, cx);
                        let presented = restore.is_some();
                        // The inline editor takes the whole column; the close button stays off it.
                        let renaming =
                            in_sidebar && !filtering && self.rename.as_ref().is_some_and(|r| r.target.row_key() == key);
                        let close = if presented {
                            None
                        } else {
                            self.sidebar_close_button(
                                CloseTarget { host, session: &s.id, tab: &wid, title: &m.tab.name },
                                CloseReach {
                                    hover: if renaming { 0.0 } else { hover },
                                    selected: is_kbd_selected,
                                    a11y,
                                },
                                theme,
                                cx,
                            )
                        };
                        let clock = row_visible(y, row_h).then_some(now);
                        let snapshot = self.snapshot();
                        let tab = snapshot
                            .window_at(m.tab.index)
                            .filter(|tab| tab.id() == Some(&wid))
                            .or_else(|| snapshot.window(&wid));
                        let has_focused_pane = tab.is_some_and(|tab| {
                            tab.focused_block_id()
                                .is_some_and(|id| !id.is_empty() && tab.blocks().any(|b| b.id() == Some(id)))
                        });
                        let status = tab.filter(|_| width > 1.0).map(|w| self.tab_status(w.raw())).unwrap_or_default();
                        #[cfg(feature = "terminal-bench")]
                        if clock.is_some() {
                            crate::terminal_bench::tab(host.is_local, tab_ordinal, &m.tab.name, status.mark);
                            tab_ordinal += 1;
                        }
                        let menu = wid.clone();
                        // The menu opens over the row, so its tooltip would cover the menu.
                        let menu_open = self
                            .tab_menu
                            .as_ref()
                            .is_some_and(|m| m.window.as_ref() == Some(&wid) && !m.reveal.closing);
                        let base_color = color(if is_active { theme.text } else { theme.muted });
                        let label = sidebar_tab_label(&m.tab.name, &m.match_positions, base_color, theme);
                        let label = self.status_title(&m.tab.name, label, &status, clock).text_color(base_color);
                        let surface = if is_kbd_selected {
                            let base = if is_active && folding.is_none() { theme.raised } else { theme.chrome };
                            crate::themes::mix(base, theme.accent, 0.16)
                        } else if is_active || lifted {
                            theme.raised
                        } else {
                            row_fill(theme, hover)
                        };
                        let label = self.label_or_editor(
                            &key,
                            label,
                            in_sidebar && !filtering,
                            theme,
                            [surface, theme.chrome, surface],
                            now,
                            animating,
                            cx,
                        );
                        let shown = close.as_ref().map_or(0.0, |c| c.shown);
                        let trail = crate::tab_status::trail_width(&status, m.tab.icons.is_empty());
                        let trail_space = if trail > 0.0 { trail + crate::tab_status::TRAIL_GAP } else { 0.0 };
                        let end = tab_row_end(presented.then_some(TAB_CLOSE_SIDE), shown, trail_space);
                        let label = self.with_covering_status_trail(
                            label,
                            &status,
                            m.tab.icons.is_empty(),
                            clock,
                            TrailCover { shift: end.trail_shift, fill: surface, shown },
                            theme,
                        );
                        let hint = tab_shortcuts.get(&wid).and_then(|key| {
                            let title = tab_title_width(
                                &m.tab.name,
                                status.message.as_deref().filter(|_| self.settings.animate_blocked_tabs),
                                text_size,
                                if m.match_positions.is_empty() { FontWeight::NORMAL } else { FontWeight::BOLD },
                                window,
                            )?;
                            let lead = ROW_PAD
                                + numbers.space(ROW_GAP)
                                + tab_icons_width(m.tab.icons.len())
                                + if m.tab.icons.is_empty() { 0.0 } else { ROW_GAP };
                            let free = badge_room((list_width - left - right).as_f32(), lead, title, end);
                            tab_shortcut_badge(key, free, end.badge, row_h, theme, window)
                        });
                        let close = close.map(|c| row_end_overlay([c.element], surface, c.shown, trail == 0.0));
                        rows.push(
                            self.row(&tkey, theme, if is_active { 0.0 } else { hover }, row_h)
                                // Before the row's children, so its close button is on top of it.
                                .when(pane_drag, |d| self.watch_pane_drop_row(d, wid.clone()))
                                .role(Role::TreeItem)
                                .aria_label(m.tab.name.clone())
                                .map(|row| match numbers.position(&wid) {
                                    Some((position, total)) => {
                                        row.aria_position_in_set(position).aria_size_of_set(total)
                                    }
                                    None => row,
                                })
                                // While the filter owns the keys, selection describes what Enter will open.
                                .aria_selected(if filter_focused { is_kbd_selected } else { is_active })
                                .aria_level(if multi_host { 3 } else { 2 })
                                .when(presented, |d| d.aria_description(crate::toolbar::PRESENTED_TAB))
                                .when(is_active && folding.is_some(), |d| d.rounded_full().bg(color(theme.raised)))
                                .when(lifted, |d| d.bg(color(theme.raised)))
                                .when(is_kbd_selected, |d| {
                                    d.bg(alpha(theme.accent, 0.16)).border_1().border_color(alpha(theme.accent, 0.55))
                                })
                                .children(numbers.label(&wid, theme))
                                .children(tab_icon_group(
                                    theme,
                                    &m.tab.icons,
                                    IconFocus { tab_active: is_active, pane_focused: has_focused_pane },
                                    status.mark,
                                    self.tab_icon_style(),
                                    icon_step,
                                    if presented { 0.55 } else { 1.0 },
                                    true,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .when(presented, |d| d.opacity(0.55))
                                        .debug_selector(|| format!("sidebar-title:{tkey}"))
                                        .child(label),
                                )
                                .children(restore)
                                .children(close)
                                .children(hint)
                                .map(|row| tab_drop_row(self, row, lifted, &matched_tabs, i))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        ws.settle_open(window, cx);
                                        ws.open_tab_menu(
                                            &menu,
                                            crate::tab_menu::Place::Sidebar,
                                            ev.position,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .on_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                                    if ws.tab_reorder.suppress_click(ev) {
                                        return;
                                    }
                                    if !filtering && ws.double_click(&format!("w:{go}")) {
                                        ws.start_rename(crate::rename::Target::Tab(go.clone()), window, cx);
                                    } else {
                                        ws.command(Command::GoToTab(go.clone()), cx);
                                        if ws.sidebar_filter_focused(window, cx) {
                                            ws.surface.focus.focus(window, cx);
                                        }
                                    }
                                }))
                                .map(|d| {
                                    if menu_open || presented {
                                        d
                                    } else {
                                        self.sidebar_tab_tip(
                                            d,
                                            &tkey,
                                            crate::tab_card::Tab {
                                                title: m.tab.name.clone().into(),
                                                source: crate::tab_card::Source::Live { window: wid.clone().into() },
                                            },
                                            theme,
                                        )
                                    }
                                })
                                .map(|row| match &lane {
                                    Some(lane) => {
                                        let top =
                                            (drawn_px(LIST_TOP, scale) + y - i as f32 * row_step) / scale + position;
                                        lane.row(row, i, &wid, position, lifted.then_some((&mut lifted_tab, top)), cx)
                                    }
                                    None => row.into_any_element(),
                                }),
                        );
                        y += row_step;
                    }
                }
            }
            if let Some(open) = folding {
                // The rows shrink out under the session's row: clipped from
                // below, with everything after them following the edge up.
                let tabs = rows.split_off(tabs_from);
                if selected_row_ix.is_some_and(|ix| ix >= tabs_from) {
                    selected_row_ix = Some(tabs_from);
                }
                let height = (y - tabs_y) * open;
                rows.push(
                    div().flex_shrink_0().h(px(height / scale)).overflow_hidden().children(tabs).into_any_element(),
                );
                y = tabs_y + height;
            }
        }

        if filtering && rows.is_empty() {
            rows.push(
                div()
                    .id("sidebar-no-matches")
                    .ml(left)
                    .mr(right)
                    .px(px(ROW_PAD))
                    .py(px(14.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.0))
                    .child(div().text_size(px(12.5)).text_color(color(theme.muted)).child("No matching tabs"))
                    .child(
                        div()
                            .id("clear-sidebar-filter-empty")
                            .role(Role::Button)
                            .aria_label(CLEAR_FILTER)
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(alpha(theme.raised, 0.8))
                            .text_size(px(11.5))
                            .text_color(color(theme.text))
                            .cursor_pointer()
                            .hover(|s| s.bg(color(theme.raised)))
                            .child(CLEAR_FILTER)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|ws, _, window, cx| ws.clear_sidebar_filter(window, cx))),
                    )
                    .into_any_element(),
            );
        }

        if filtering && (loading_sessions > 0 || unavailable_sessions > 0) {
            let note = match (loading_sessions, unavailable_sessions) {
                (l, 0) => format!("{l} {} still loading…", if l == 1 { "session" } else { "sessions" }),
                (0, u) => format!("{u} {} unavailable", if u == 1 { "session" } else { "sessions" }),
                (l, u) => format!("{l} loading · {u} unavailable"),
            };
            rows.push(
                div()
                    .id("sidebar-filter-partial")
                    .h(px(row_h))
                    .ml(left)
                    .mr(right)
                    .px(px(ROW_PAD))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .text_color(color(theme.faint))
                    .child(div().min_w_0().truncate().child(note))
                    .when(can_retry, |d| {
                        d.child(
                            div()
                                .id("retry-sidebar-filter")
                                .role(Role::Button)
                                .aria_label(RETRY)
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .text_size(px(11.0))
                                .text_color(color(theme.muted))
                                .cursor_pointer()
                                .hover(|s| s.bg(color(theme.raised)).text_color(color(theme.text)))
                                .child(RETRY)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|ws, _, _, cx| {
                                    cx.stop_propagation();
                                    ws.refresh_other_session_tabs();
                                    cx.notify();
                                })),
                        )
                    })
                    .into_any_element(),
            );
        }

        // Use one highlight so Natural can slide it between rows.
        let highlight = if let Some(target) = active_y {
            let s = self.tab_highlight.get_or_insert_with(|| Spring::pixels(target, Feel::Quick));
            if fold_running || active_reordering {
                s.snap(target);
            } else {
                s.set(target);
            }
            let y = s.step(self.motion.natural_only(), now);
            *animating |= !s.settled();
            // Match the bounds of the tab's hit area, including at fractional scale.
            Some(
                div()
                    .absolute()
                    .top(px((drawn_px(LIST_TOP, scale) + y) / scale))
                    .left(left)
                    .right(right)
                    .h(px(row_h))
                    .rounded_full()
                    .bg(color(theme.raised)),
            )
        } else {
            self.tab_highlight = None;
            None
        };

        let filter_scroll = self.sidebar_state.take_scroll_to_selected().then_some(selected_row_ix).flatten();
        // Shrinking the tree should keep a visible active tab in sight, but
        // leave the user where they scrolled if they were looking elsewhere.
        let split = std::mem::take(&mut self.sidebar_activity.splitting);
        let keep_visible = split && active_y.is_some_and(|top| row_visible(top, row_h));
        self.sidebar_reveal_pending = sidebar_shown
            && active_session_open
            && !activity_full
            && !filter_focused
            && !filtering
            && !self.tab_reorder.carrying()
            && (revealing || keep_visible);
        if self.sidebar_reveal_pending && !loading_above {
            // Until the first inventory arrives, a host has no session rows to wait for.
            loading_above = groups.iter().map(|group| &group.host).take_while(|host| !host.is_current).any(|host| {
                !self.sidebar_state.is_host_collapsed(&host.canonical) && self.sidebar_host_awaiting_first_list(host)
            });
        }
        if changed || !self.sidebar_reveal_pending {
            self.sidebar_reveal_layout = None;
        }
        let child_ix = |ix| ix + usize::from(highlight.is_some());
        let active_ix = self.sidebar_reveal_pending.then_some(active_row_ix).flatten().map(child_ix);
        if let Some(ix) = filter_scroll.map(child_ix).or(active_ix) {
            self.sidebar_scroll.scroll_to_item(ix);
            // GPUI applies the offset in prepaint. Re-evaluate which tab clocks are visible afterwards.
            if filter_scroll.is_some() {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
        layout_moving |= fold_running || active_reordering;

        div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .when(theme.high_contrast, |d| d.bg(color(theme.chrome)).text_color(color(theme.text)))
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            // Folding away, its contents ride on its inner edge and slide off
            // past the outer one, so they and the panes move as one piece.
            .when(!self.settings.toolbar_layout.is_right(), |d| d.items_end())
            .children(top_row)
            .children(
                (in_sidebar && self.sidebar_open && self.palette.is_none() && !self.popover_has_keys())
                    .then(|| {
                        self.question_chip(theme, (content_width - left - right).as_f32().max(1.0), cx)
                            .map(|chip| div().flex_shrink_0().pl(left).pr(right).py(px(3.0)).child(chip))
                    })
                    .flatten(),
            )
            .when(!activity_full, |d| {
                d.child(
                    div()
                        .relative()
                        .w(content_width)
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .when(self.sidebar_reveal_pending || crate::bounds::enabled(), |d| {
                                    let ws = cx.weak_entity();
                                    let track_reveal = self.sidebar_reveal_pending;
                                    let scroll = self.sidebar_scroll.clone();
                                    let offset = scroll.offset();
                                    d.on_children_prepainted(move |_, window, cx| {
                                        if crate::bounds::enabled() {
                                            crate::bounds::painted("sidebar-rows", scroll.bounds(), window);
                                        }
                                        if track_reveal {
                                            let _ = ws.update(cx, |ws, cx| {
                                                // Compare unscrolled bounds so the reveal itself cannot extend the wait.
                                                // Loading already sends a redraw when its rows arrive.
                                                if layout_moving || loading_above {
                                                    ws.sidebar_reveal_layout = None;
                                                } else {
                                                    let layout = active_ix
                                                        .and_then(|ix| scroll.bounds_for_item(ix))
                                                        .map(|row| (scroll.bounds(), row));
                                                    ws.sidebar_reveal_pending =
                                                        layout.is_some() && layout != ws.sidebar_reveal_layout;
                                                    ws.sidebar_reveal_layout = layout;
                                                }
                                                if (!layout_moving && !loading_above && ws.sidebar_reveal_pending)
                                                    || offset != scroll.offset()
                                                {
                                                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                                                }
                                            });
                                        }
                                    })
                                })
                                .id("sidebar-rows")
                                .role(Role::Tree)
                                .aria_label("Sessions and tabs")
                                .relative()
                                .w(list_width)
                                .h_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.sidebar_scroll)
                                .when(self.sidebar_reveal_pending, |d| {
                                    d.on_scroll(cx.listener(|ws, event: &ScrollEvent, _, _| {
                                        if event.delta.pixel_delta(px(1.0)) != Point::default() {
                                            ws.sidebar_reveal_pending = false;
                                        }
                                    }))
                                })
                                .pt(px(LIST_TOP))
                                .pb(px(SIDE_INSET))
                                .text_size(px(text_size))
                                .children(highlight)
                                .children(rows)
                                .children(
                                    lifted_tab.map(|row| {
                                        div().absolute().top_0().left_0().w(list_width).h(px(0.0)).child(row)
                                    }),
                                ),
                        )
                        .child(
                            scrollbars::vertical(&self.sidebar_scroll, theme)
                                .inset_top(scroll_top)
                                .thumb_only(!layout.is_right())
                                .on_press(cx.listener(|ws, _, window, cx| {
                                    ws.sidebar_reveal_pending = false;
                                    ws.dismiss_chrome(None, window, cx);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(self.activity_sidebar, |d| {
                d.child(self.activity_section(theme, now, icon_step, content_width, window, cx))
            })
            .when(!activity_full, |d| d.child(bottom_row))
            .when(pane_drag && !activity_full, |d| d.child(self.pane_drop_row_preview(theme.accent, cx)))
            .children(
                (in_sidebar && self.sidebar_open && self.sidebar.settled())
                    .then(|| sidebar_resize::handle(self, viewport, cx)),
            )
    }

    fn sidebar_active_tab_changed(&mut self) -> bool {
        let shown = self.main_tab_id().map(|tab| [self.endpoint(), self.shown_id(), tab]);
        if shown == self.sidebar_shown_tab.as_ref().map(|tab| tab.each_ref().map(String::as_str)) {
            return false;
        }
        // Remember even hidden selections so leaving a filter or a fold
        // doesn't replay a switch made while its row was absent.
        self.sidebar_shown_tab = shown.map(|tab| tab.map(str::to_owned));
        true
    }

    fn new_tab_button(
        &self,
        host: crate::sidebar_hosts::SidebarHost,
        session: String,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("new-tab:{}:{session}", host.canonical));
        div()
            .id(id.clone())
            .role(Role::Button)
            .aria_label(crate::toolbar::NEW_TAB)
            .size(px(18.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .text_color(color(theme.muted))
            // The row under it is already lit with the raised colour, so the
            // button's own wash is ink, which shows on light themes too.
            .hover(|s| s.bg(alpha(theme.text, 0.08)).text_color(color(theme.text)))
            .child(compact(IconName::Plus))
            .map(|d| hint_tip(d, id.clone(), crate::toolbar::NEW_TAB, self.keys.hint(&Command::NewTab), false, theme))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, _, window, cx| {
                    // Don't also collapse the row beneath the button.
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                }),
            )
            .on_click(cx.listener(move |ws, _, window, cx| {
                cx.stop_propagation();
                ws.sidebar_row_action(&host, session.clone(), None, window, cx);
            }))
            .map(|d| crate::bounds::watching(d, id))
            .into_any_element()
    }

    fn row(&self, key: &str, theme: &Theme, hover: f32, height: f32) -> Stateful<Div> {
        let key_owned = key.to_owned();
        let probed = key_owned.clone();
        let (left, right) = sidebar_row_insets(self.settings.toolbar_layout);
        crate::bounds::watching(
            div()
                .id(SharedString::from(key.to_owned()))
                .relative()
                .h(px(height))
                .ml(left)
                .mr(right)
                .px(px(ROW_PAD))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(ROW_GAP))
                .rounded(px(ROW_RADIUS))
                .bg(alpha(theme.raised, 0.7 * hover))
                .cursor_pointer()
                .on_hover(hover_tracker(key_owned))
                .when(self.tab_reorder.carrying(), |d| d.hover_listener_mode(InputModalityIndependent))
                .active(|s| s.bg(alpha(theme.raised, 1.0))),
            probed,
        )
    }
}

fn row_fill(theme: &Theme, hover: f32) -> u32 {
    crate::themes::mix(theme.chrome, theme.raised, 0.7 * hover)
}

/// The shade nearest the accent that reads on both the lit row the line is drawn on and the plain row beside it.
pub(crate) fn slot_line_color(theme: &Theme) -> u32 {
    use crate::themes::{contrast_ratio, mix};
    let (plain, lit) = (theme.chrome, row_fill(theme, 1.0));
    let worst = |shade: u32| contrast_ratio(shade, plain).min(contrast_ratio(shade, lit));
    let shades = (0..=20).flat_map(|step| [0x000000, 0xffffff].map(|end| mix(theme.accent, end, step as f32 / 20.0)));
    let readable = shades.clone().find(|shade| worst(*shade) >= 3.0);
    readable.or_else(|| shades.max_by(|a, b| worst(*a).total_cmp(&worst(*b)))).unwrap_or(theme.accent)
}

/// The end of a tab row, measured in from the row's right edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TabRowEnd {
    /// Where the title column ends. The pointer doesn't move it.
    pub column: f32,
    /// How far a trail moves left to clear the close button.
    pub trail_shift: f32,
    /// Where a shortcut badge's right edge goes, left of the trail.
    pub badge: f32,
}

/// The end of a tab row's title column and what covers it; a restore button keeps its own room.
pub(super) fn tab_row_end(restore: Option<f32>, shown: f32, trail_space: f32) -> TabRowEnd {
    if let Some(restore) = restore {
        let column = ROW_PAD + restore + ROW_GAP;
        return TabRowEnd { column, trail_shift: 0.0, badge: column + trail_space };
    }
    let out = shown > 0.0;
    let cover = TAB_CLOSE_SIDE + SCRIM_GAP;
    TabRowEnd {
        column: ROW_PAD,
        trail_shift: cover * shown,
        badge: ROW_PAD + if out { cover } else { 0.0 } + trail_space,
    }
}

/// The room a tab row `row` wide leaves a shortcut badge, past the title and left of the trail and close button.
pub(super) fn badge_room(row: f32, lead: f32, title: f32, end: TabRowEnd) -> f32 {
    row - lead - title - ROW_GAP - end.badge
}

/// Controls over the end of a row's title; with `scrim` they sit on the row's fill, faded over the title.
fn row_end_overlay(controls: impl IntoIterator<Item = AnyElement>, fill: u32, shown: f32, scrim: bool) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(ROW_PAD))
        .flex()
        .items_center()
        .opacity(shown)
        .when(scrim, |d| d.child(scrim_fade(fill, 1.0)))
        .child(
            div()
                .h_full()
                .pl(px(SCRIM_GAP))
                .flex()
                .items_center()
                .gap(px(4.0))
                .when(scrim, |d| d.bg(color(fill)))
                .children(controls),
        )
}

fn quiet_sidebar_row(
    id: String,
    text: &'static str,
    x: f32,
    row_h: f32,
    (left, right): (Pixels, Pixels),
    theme: &Theme,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .relative()
        .h(px(row_h))
        .ml(left)
        .mr(right)
        .pl(px(x))
        .pr(px(ROW_PAD))
        .flex()
        .items_center()
        .text_size(px(12.0))
        .text_color(color(theme.faint))
        .child(text)
}

fn sidebar_tab_label(title: &str, positions: &[usize], base_color: Hsla, theme: &Theme) -> Div {
    if positions.is_empty() {
        return div().flex_1().min_w_0().truncate().text_color(base_color).child(title.to_owned());
    }
    let picked = [theme.chrome, theme.raised].map(|row| crate::themes::mix(row, theme.accent, 0.16));
    let hit_color = color(theme.legible(theme.accent, [theme.chrome, theme.raised, picked[0], picked[1]]));
    let mut runs = Vec::new();
    let mut run = String::new();
    let mut on = false;
    for (i, ch) in title.chars().enumerate() {
        let hit = positions.contains(&i);
        if hit != on && !run.is_empty() {
            runs.push((std::mem::take(&mut run), on));
        }
        on = hit;
        run.push(ch);
    }
    if !run.is_empty() {
        runs.push((run, on));
    }
    div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().flex().flex_row().children(runs.into_iter().map(
        move |(text, hit)| {
            div()
                .text_color(if hit { hit_color } else { base_color })
                .when(hit, |d| d.font_weight(FontWeight::BOLD))
                .child(text)
        },
    ))
}
