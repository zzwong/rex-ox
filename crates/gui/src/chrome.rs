//! Everything around the panes: the titlebar, the sidebar of sessions and
//! tabs, and the notes that rise over the window.

mod badges;
mod connection_stage;
mod find_bar;
mod frame;
mod hover;
mod notices;
mod sidebar_list;
pub(crate) use sidebar_list::ROW_RADIUS as SIDEBAR_ROW_RADIUS;
#[cfg(test)]
pub(crate) use sidebar_list::slot_line_color;
pub(crate) mod sidebar_resize;
mod sidebar_ui;
pub(crate) mod tab_drag;
mod title_strip;

pub use badges::{activity_badge, pie_svg, progress_pie};
pub(crate) use badges::{tab_shortcut_badge, tab_title_width};
use connection_stage::HostAway;
pub(crate) use connection_stage::LinkChip;
#[cfg(test)]
pub use find_bar::FIND_BAR_H;
pub(crate) use find_bar::{FIND_INSET, find_bar_layout};
#[cfg(test)]
pub(crate) use frame::inset_frame;
pub(crate) use frame::window_frame_on_resize;
pub(crate) use frame::{
    ButtonGroup, WINDOW_BORDER, WINDOW_SHADOW, stage_edges, watch_window_buttons, window_buttons, window_menu,
};
#[cfg(test)]
pub(crate) use frame::{GROUP_GAP, TestButtonLayout};
pub use frame::{client_frame_insets, frame_corner_radii, frame_viewport, window_frame};
pub(crate) use frame::{content_frame, frame_content_radii, frame_resize_clearance, visible_frame};
#[cfg(test)]
pub(crate) use hover::CLOSE_READY;
pub(crate) use hover::CloseGuard;
pub use hover::hover_tracker;
#[cfg(test)]
pub(crate) use hover::tip_text;
pub(crate) use hover::{command_tip, hint_tip, plain_tip};
pub use title_strip::TITLE_H;
pub(crate) use title_strip::{PresenterStrip, PresenterTitle, presenter_title_strip};

use std::time::{Duration, Instant};

use gpui_kit::{component::input::Input, prelude::*, *};

use crate::{
    motion::ease_out_cubic,
    popover::Hang,
    settings::ToolbarBehavior,
    stage,
    status_motion::STATUS_FRAME,
    theme::{Theme, alpha, color},
    toolbar::{CLOSE_TAB, Claim, PRESENTED_TAB, TOOLBAR_H},
    workspace::{Command, LEADER_WAIT, Link, PresenterToken, Workspace},
};

/// How close together two clicks on the same row make a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How often spinners and other long-running motion redraw.
const AMBIENT_FRAME: Duration = Duration::from_millis(66);

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The prompt gives the focus back to what had it before this root. Text input registers during this draw.
        if self.focus_after_prompt && !window.has_active_prompt() {
            self.focus_after_prompt = false;
            self.surface.focus.focus(window, cx);
        }
        self.run_pending(window, cx);
        self.settle_ssh_ask(window, cx);
        self.settle_terminal_link(window, cx);
        for cmd in std::mem::take(&mut self.queued) {
            self.command_in(cmd, window, cx);
        }
        self.settle_ssh_ask(window, cx);
        self.settle_prompts(window, cx);
        let navigation = !self.is_quick_terminal();
        if self.sidebar_swipe.in_progress() && (!navigation || self.sidebar_swipe_obscured(window, cx)) {
            self.sidebar_swipe.reset();
        }
        // A leader left waiting gives up rather than eating a later key.
        if self.leader.is_some_and(|at| at.elapsed() > LEADER_WAIT) {
            self.leader = None;
        }
        self.ambient = std::mem::take(&mut self.stage_ambient);
        self.status_interval = None;
        self.activity_sidebar_labels = false;
        // A tab being renamed can vanish: closed elsewhere, or its session left.
        let gone = match self.rename.as_ref().map(|r| &r.target) {
            Some(crate::rename::Target::Tab(w)) => self.snapshot().window(w).is_none(),
            Some(crate::rename::Target::Pane(b)) => self.snapshot().block(b).is_none(),
            _ => false,
        };
        if gone
            && let Some(rename) = self.rename.take()
            && rename.input.read(cx).focus_handle(cx).is_focused(window)
        {
            self.surface.focus.focus(window, cx);
        }
        // A menu outlives neither its pane nor the tab it was opened in.
        if let Some(b) = self.surface.menu.as_ref().and_then(|m| m.target.as_deref())
            && !self.surface.placement.panes.iter().any(|(p, _)| p == b)
        {
            self.close_context_menu(cx);
        }
        self.mark_seen(window);
        self.cancel_invalid_tab_drag();
        if self.tiled_drag_obscured() {
            self.cancel_tiled_drag();
        }
        self.validate_ready_export();
        if self.surface.file_drag.is_some() {
            self.validate_file_drag();
            // Rex Ox takes no paste for a view it hasn't painted yet.
            cx.defer_in(window, |ws, _, cx| ws.settle_file_drag(cx));
        }
        let now = Instant::now();
        self.close_guard.begin_frame(now);
        self.sync_hover_tip(window, cx);
        self.hover_tips.reset_sidebar_anchor();
        let mut animating = false;
        let interface = self.interface_theme();
        let base = interface.high_contrast.then(|| self.base_interface_theme());
        let normal = base.as_ref().unwrap_or(&interface);
        let decorations = window.window_decorations();
        let insets = client_frame_insets(decorations);
        let radii = frame_corner_radii(decorations);
        let frame_origin = point(insets.left, insets.top);
        let viewport = frame_viewport(window);
        let narrow_changed = navigation && self.sync_narrow_sidebar(viewport.width.as_f32());
        if navigation {
            self.sync_sidebar_share(viewport.width.as_f32());
            self.sync_sidebar_window(viewport.width.as_f32(), window, cx);
            self.reconcile_sidebar_hosts();
        }
        self.tab_reorder.begin_frame(navigation && self.session_names_take_drops(window, cx));
        let layout = self.settings.toolbar_layout;
        let horizontal = !layout.has_sidebar();
        let sidebar_out = navigation && self.sidebar_open && !horizontal;
        if !sidebar_out || !window.is_visible() {
            self.sidebar_resize = None;
        }
        let content_width = if navigation { self.sidebar_content_width(viewport.width.as_f32()) } else { 0.0 };
        let target = if sidebar_out { content_width } else { 0.0 };
        let layout_changed = std::mem::take(&mut self.toolbar.layout_changed);
        if !navigation {
            self.sidebar.snap(0.0);
        } else if self.sidebar_resize.is_some() {
            self.sidebar.snap(content_width);
        } else if layout_changed || (narrow_changed && self.surface.stage_window.is_none()) {
            self.sidebar.snap(target);
        } else if target != self.sidebar.target()
            && (target > 0.0) == (self.sidebar.target() > 0.0)
            && self.sidebar.settled()
        {
            // A new width while it stays out comes from the window or its
            // share changing; the edge keeps up instead of trailing behind.
            self.sidebar.snap(target);
        } else if target != self.sidebar.target() {
            let hiding = target < self.sidebar.value();
            self.sidebar.set_feel(if hiding { crate::motion::SIDEBAR_HIDE } else { crate::motion::SIDEBAR_SHOW });
            self.sidebar.set(target);
        }
        if (!navigation || !self.sidebar_open || horizontal)
            && (self.sidebar_filter_focused(window, cx)
                || self.sidebar_filter_button.is_focused(window)
                || self.activity_focus.is_focused(window))
        {
            self.surface.focus.focus(window, cx);
        }
        let sidebar_w =
            self.sidebar.step(self.motion, now).min(sidebar_resize::available_width(viewport.width.as_f32()));
        let sidebar_sliding = !self.sidebar.settled();
        animating |= sidebar_sliding;
        let stage_bounds_moving = (sidebar_sliding && window.is_visible()) || self.sidebar_resize.is_some();
        // The toolbar takes a whole row, or folds into a strip that the
        // toolbar slides back out of over the panes. In the sidebar layouts
        // the same reveal folds the sidebar's own top row.
        let bar_slot = crate::toolbar::bar_slot_height(self.settings.toolbar_behavior, navigation && horizontal);
        let quick = (!navigation).then_some(self.settings.quick_terminal_toolbar);
        let quick_fixed = quick == Some(ToolbarBehavior::AlwaysShow);
        let quick_hover = quick == Some(ToolbarBehavior::ShowOnHover);
        let folds = navigation && self.settings.toolbar_behavior != ToolbarBehavior::AlwaysShow;
        let reveal = if !navigation && !quick_hover {
            self.toolbar.pointer_y = None;
            self.toolbar.left_at = None;
            self.toolbar.reveal.snap(0.0);
            0.0
        } else if folds || quick_hover {
            let target = self.toolbar_reveal_target(window, cx);
            if layout_changed {
                self.toolbar.reveal.snap(target);
            } else {
                self.toolbar.reveal.set(target);
            }
            let v = self.toolbar.reveal.step(self.motion, now).clamp(0.0, 1.0);
            // Either way it is moving, a spring left without frames would stop
            // halfway and leave the toolbar hanging over the panes.
            animating |= !self.toolbar.reveal.settled();
            v
        } else {
            self.toolbar.reveal.snap(1.0);
            1.0
        };
        // How far the bar reaches in from its edge of the window, which is
        // where overlays it opens hang from: the strip's edge while the
        // toolbar is away, or the sidebar's top row while it is out.
        if quick == Some(ToolbarBehavior::Hidden) && self.toolbar.focus.contains_focused(window, cx) {
            self.surface.focus.focus(window, cx);
        }
        let bar_h = if quick_fixed {
            TITLE_H
        } else if !navigation || layout.has_sidebar() {
            TITLE_H * reveal
        } else if folds {
            crate::toolbar::TOOLBAR_STRIP + TOOLBAR_H * reveal
        } else {
            bar_slot
        };
        let below = !quick_fixed && !quick_hover && layout.is_below();
        let hang = if below { Hang::Up(bar_h) } else { Hang::Down(bar_h) };
        let (top_bar, bottom_bar) = if below { (0.0, bar_h) } else { (bar_h, 0.0) };
        let sidebar_shown = layout.has_sidebar() && sidebar_w > 1.0;
        self.toolbar.window_buttons = if navigation {
            window_buttons(window, cx, layout.has_sidebar() && (!sidebar_shown || !layout.is_right()))
        } else {
            Default::default()
        };
        let [left, right] = self.toolbar.window_buttons;
        let bar = if quick_fixed {
            self.quick_toolbar(&interface, Some(frame_content_radii(decorations)), cx)
        } else if !navigation || layout.has_sidebar() {
            div().into_any_element()
        } else {
            self.titlebar(&interface, now, &mut animating, bar_slot, viewport, window, cx).into_any_element()
        };
        let sidebar = if sidebar_w > 0.0 && window.is_visible() {
            self.sidebar(&interface, sidebar_w, now, &mut animating, reveal, window, cx).into_any_element()
        } else {
            div().into_any_element()
        };
        let presented = self.main_tab_id().and_then(|tab| self.presented_tab(tab).map(|token| (tab.to_owned(), token)));
        if self.presented_close_focus().is_some_and(|focus| focus.is_focused(window))
            && presented.as_ref().is_none_or(|(_, token)| !self.presented_tab_close_enabled(*token))
        {
            self.surface.focus.focus(window, cx);
        }
        let mut overlay_groups = if layout.has_sidebar() { [left, right] } else { Default::default() };
        if sidebar_shown {
            overlay_groups[usize::from(layout.is_right())] = ButtonGroup::default();
        }
        // Buttons that fold with the sidebar row use the same overlay policy as
        // the folding toolbar. Only persistent groups can take space from the panes.
        let transient_buttons = sidebar_shown && folds;
        let title_strip = navigation
            && !transient_buttons
            && (presented.is_some() || self.settings.pane_headers != crate::settings::HeaderMode::Always)
            && overlay_groups.iter().any(|group| group.width() > 0.0);
        // Compact chrome also keeps navigation controls out of pane headers.
        self.toolbar.chrome_title_strip = !navigation || title_strip;
        let final_on_stage = self.final_disconnect_on_stage();
        let folding_above = final_on_stage && folds && horizontal && !below;
        let stage_bounds_moving = stage_bounds_moving || (folding_above && !self.toolbar.reveal.settled());
        let stage_disconnect = final_on_stage.then(|| {
            let chip = self.final_disconnect_chip(&interface).expect("final disconnect has a chip");
            let edges = if title_strip { [0.0; 2] } else { overlay_groups.map(|group| group.width()) };
            let row = connection_stage::stage_link_row(chip, edges);
            // The folded toolbar already reserves its strip above the stage.
            row.when(folding_above, |row| row.mt(px(TOOLBAR_H * reveal)))
        });
        // A group that folds with the sidebar's top row stays on that row.
        // Otherwise it shares the row of the pane header beside it.
        let (top, height, shown) = if transient_buttons {
            (0.0, TITLE_H, reveal)
        } else if title_strip {
            (0.0, TITLE_H, 1.0)
        } else {
            (stage::pane_area_insets(layout, self.settings.pane_style).top, crate::header::HEADER, 1.0)
        };
        self.toolbar.header_buttons = [None; 2];
        let edges = frame::stage_edges(self.pane_style());
        let content = frame::content_frame(window);
        let mut overlays = Vec::new();
        let controls = if transient_buttons { &interface } else { normal };
        for (side, group) in overlay_groups.into_iter().enumerate().filter(|_| shown > 0.001) {
            let toggle = (navigation && title_strip && !sidebar_shown && side == usize::from(layout.is_right()))
                .then(|| self.sidebar_control(crate::toolbar::SidebarControl::Toggle, false, controls, window, cx));
            let buttons = group.render(side == 0, controls, window);
            if buttons.is_none() && toggle.is_none() {
                continue;
            }
            let pad = px(if buttons.is_some() { edges[side] } else { crate::toolbar::PAD_X });
            if !title_strip && buttons.is_some() {
                // The pane header gives up the group's span, less its own
                // inset, so its buttons stop GROUP_GAP short of the group.
                let reach = pad + px(group.width() - crate::header::BTN_INSET);
                let x = if side == 0 { content.left() } else { content.right() - reach };
                self.toolbar.header_buttons[side] = Some(Bounds {
                    origin: point(x, frame_origin.y + px(top)),
                    size: size(reach, px(height * shown) + px(1.0)),
                });
            }
            let clip = div().absolute().top(px(top)).h(px(height * shown)).overflow_hidden();
            let row = div().h(px(height)).mt(px(-height * (1.0 - shown))).flex().items_center().when(
                transient_buttons,
                |row| {
                    row.bg(alpha(interface.chrome, if interface.high_contrast { 1.0 } else { self.settings.opacity }))
                },
            );
            let row =
                if side == 0 { row.children(buttons).children(toggle) } else { row.children(toggle).children(buttons) };
            overlays.push(if side == 0 { clip.left(pad) } else { clip.right(pad) }.child(row));
        }
        let mut drawing_stage = false;
        let stage = match self.status() {
            Link::Paused { host_name, .. } => self.paused_stage(host_name, HostAway::Paused, normal, cx),
            Link::Disconnected { host_name, .. } => self.paused_stage(host_name, HostAway::Disconnected, normal, cx),
            Link::StartupFailed(_) => self.startup_failure_stage(normal, cx),
            _ if self.shows_empty_session() => self.empty_stage(normal, cx),
            _ => match &presented {
                Some((tab, token)) => {
                    self.surface.painted.clear();
                    self.surface.painted_grids.clear();
                    crate::images::release_window_textures(std::mem::take(&mut self.surface.images), window);
                    self.presented_stage(tab, *token, normal, cx)
                }
                None => {
                    drawing_stage = true;
                    stage::stage(cx.entity(), stage_bounds_moving, layout_changed).into_any_element()
                }
            },
        };
        if !drawing_stage {
            self.surface.cursor_blink_timer = None;
            self.surface.title_hover = Default::default();
        }
        let stage = match stage_disconnect {
            Some(row) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(row)
                .child(div().flex_1().min_h_0().child(stage))
                .into_any_element(),
            None => stage,
        };
        let title_inset = if title_strip { TITLE_H } else { 0.0 };
        let toolbar_has_link = navigation && horizontal && self.toolbar_shows_transient_link();
        let overlay_has_panes = drawing_stage && self.stage_tab().is_some_and(|tab| tab.blocks().next().is_some());
        let stage_link = self.stage_link_indicator(
            window.is_visible() && overlay_has_panes && !toolbar_has_link,
            &interface,
            &mut animating,
            cx,
        );
        let stage_link = stage_link.map(|chip| {
            let top =
                if navigation { stage::pane_area_insets(layout, self.settings.pane_style).top } else { self.gap() };
            div()
                .absolute()
                .top(px(title_inset + top + crate::header::HEADER + 6.0))
                .left(px(edges[0] + 6.0))
                .right(px(edges[1] + 6.0))
                .flex()
                .justify_center()
                .child(chip)
        });
        let pane_strip = (navigation && layout.has_sidebar())
            .then(|| title_inset + stage::pane_area_insets(layout, self.settings.pane_style).top);
        let top_resize = frame::top_resize_inner(pane_strip);
        let strip_start = if insets.top > px(0.0) { top_resize - frame::WINDOW_BORDER } else { 0.0 };
        let stage = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .pt(px(title_inset))
            .child(stage)
            .children(stage_link)
            .child(Self::file_copy_lifecycle())
            .on_file_drop_lifecycle(cx.listener(Self::file_drop_lifecycle))
            .when(presented.is_none(), |d| {
                d.children(pane_strip.and_then(|height| self.pane_drag_strip(strip_start, height, cx)))
                    .on_drag_move(cx.listener(Self::desktop_drag_moved))
                    .on_drop(cx.listener(Self::drop_on_stage))
            })
            .into_any_element();
        let (first, last) = if layout.is_right() { (stage, sidebar) } else { (sidebar, stage) };
        let body = div().flex().flex_row().flex_1().min_h_0().child(first).child(last);

        // The chrome gives way to the desktop when the window is translucent;
        // overlays on top of it stay solid so their text stays readable.
        let opacity = self.window_opacity();
        let terminal_tab = self.surface.focus.is_focused(window)
            && self.ssh_ask.is_none()
            && self.surface.menu.is_none()
            && self.tab_menu.as_ref().is_none_or(|m| m.reveal.closing)
            && self.stage_focused_block().is_some_and(|block| self.is_terminal_block(block));
        let copy_tab = self.surface.copy.is_some() && self.surface.focus.is_focused(window);
        // The walkthrough needs the raw event so Compose can claim Tab before it moves focus.
        let raw_tab = terminal_tab || copy_tab || self.onboarding_takes_tab(window, cx);
        let root = div()
            .id("rex")
            .key_context(if raw_tab { "Rex RawTab" } else { "Rex" })
            .track_focus(&self.surface.focus)
            .capture_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                // Child fields and overlays may take the press before the workspace sees it.
                ws.surface.momentum.stop();
                ws.dismiss_key_hints(ev, cx);
                if !ev.is_held {
                    ws.forget_held_terminal_key();
                    ws.clear_key_repeat();
                } else if ws.key_repeat_precedes_overlay(ev, window, cx) {
                    // A shortcut that opened an overlay is not a key the field typed.
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                // The link prompt's interceptor answered the key already.
                if ws.pending_terminal_link.is_some() {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                #[cfg(feature = "terminal-bench")]
                if ev.keystroke.key == "escape" {
                    crate::terminal_bench::tab_drag::while_held(window, "escape");
                }
                let escape = ev.keystroke.key == "escape";
                if ws.input_during_file_drag(escape, cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if escape && ws.escape_pane_drag() {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if ev.keystroke.key == "escape" && ws.tab_reorder.cancel() {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
                let mods = ev.keystroke.modifiers;
                if raw_tab && ev.keystroke.key == "tab" && mods.number_of_modifiers() == u8::from(mods.shift) {
                    ws.tab_key(mods.shift, Some(ev), window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_key_up(cx.listener(|ws, _: &KeyUpEvent, _, _| ws.release_terminal_key()))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(|ws, ev: &ModifiersChangedEvent, _, cx| {
                ws.dismiss_title_card(cx);
                if !ws.sidebar_swipe.enabled(ws.settings.sidebar_swipe, ev.modifiers) {
                    ws.sidebar_swipe.reset();
                }
                ws.hover_link(ws.surface.pointer, ev.modifiers.control, cx);
                // A layout, lock key or LevelThree can change the preview without changing GPUI's flags.
                ws.redraw_entered_stage(cx);
            }))
            // A child may stop the press before it bubbles here.
            .capture_any_mouse_down(cx.listener(|ws, _: &MouseDownEvent, _, _| ws.end_question_pause()))
            .on_any_mouse_down(cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                ws.press_elsewhere(ev, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &crate::workspace::SendTab, window, cx| {
                ws.tab_key(false, None, window, cx);
            }))
            .on_action(cx.listener(|ws, _: &crate::workspace::SendBackTab, window, cx| {
                ws.tab_key(true, None, window, cx);
            }))
            .relative()
            .overflow_hidden()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_br(radii.bottom_right)
            .rounded_bl(radii.bottom_left)
            .size_full()
            .flex()
            .flex_col()
            .bg(alpha(normal.chrome, opacity))
            .text_color(color(normal.text))
            .font_family(".SystemUIFont")
            .text_size(px(13.0));
        #[cfg(feature = "terminal-bench")]
        let root = root.child(crate::terminal_bench::tab_drag::input(cx));
        let root = root
            .when(navigation, |root| root.child(title_strip::window_drag_input(cx)))
            .child(self.pane_drop_geometry_start());
        let root = root.map(|d| {
            let (above, below) = if !navigation && !quick_fixed {
                (None, None)
            } else if below {
                (None, Some(bar))
            } else {
                (Some(bar), None)
            };
            let d = d.children(above);
            let d = d.children(self.post_restore_notice(normal, cx));
            d.child(body).children(below)
        });

        let root = root
            .when(navigation, |root| {
                root.children(self.folding_toolbar(&interface, now, &mut animating, reveal, viewport, window, cx))
            })
            .when(quick_hover, |root| {
                // Keep the buttons in the focus order even while the row is above the clip.
                root.child(title_strip::quick_hover_input(cx))
                    .when(bar_h > 0.0, |root| {
                        let content_radii = frame_content_radii(decorations);
                        // GPUI clips overflow to a rectangle, so clip a full-height rounded backdrop from below.
                        root.child(
                            div().absolute().left_0().right_0().top_0().h(px(bar_h)).overflow_hidden().occlude().child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top_0()
                                    .h(px(TITLE_H))
                                    .rounded_tl(content_radii.top_left)
                                    .rounded_tr(content_radii.top_right)
                                    .bg(color(interface.chrome)),
                            ),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(bar_h - TITLE_H))
                            .h(px(TITLE_H))
                            .occlude()
                            .child(self.quick_toolbar(&interface, None, cx)),
                    )
            });
        // What comes later is feedback over the page, which has motion of its own.
        let page_still = !animating;
        let root = root.children(overlays).children(self.onboarding_overlay(drawing_stage, &interface, window, cx));
        let root = root.children(self.chip_overlay(&interface, window, now, &mut animating));
        let root = root.children(self.switcher_overlay(&interface, now, &mut animating, hang, viewport, cx));
        self.sync_switcher_shortcuts(window, cx);
        let (right, left) = if layout.has_sidebar() {
            (
                crate::toolbar::sidebar_eye_right_inset(layout, viewport.width.as_f32(), sidebar_w),
                crate::toolbar::sidebar_eye_left(layout, sidebar_w),
            )
        } else {
            (crate::toolbar::eye_right_inset(self.bar_pads()[1] + right.width(), layout), None)
        };
        let root = root.children(self.activity_overlay(
            &interface,
            now,
            &mut animating,
            hang.inset(4.0),
            right,
            left,
            viewport,
            crate::toolbar::stack_step(window),
            cx,
        ));
        let root = root.children(self.tab_menu_overlay(&interface, now, &mut animating, viewport, window, cx));
        let hints = self.hints_overlay_in(&interface, now, &mut animating, viewport, cx);
        // An outside listener also sees presses on children that occlude the root.
        let root = root
            .when(hints.is_none(), |d| {
                d.child(
                    div()
                        .absolute()
                        .size(px(0.))
                        .on_mouse_down_out(cx.listener(|ws, _, _, cx| ws.cancel_pending_keys(cx))),
                )
            })
            .children(above_bottom_bar(hints, bottom_bar));
        let root =
            root.when(presented.is_none(), |d| d.children(above_bottom_bar(self.mode_chip(&interface), bottom_bar)));
        let root = root.children(self.palette_overlay_in(&interface, now, &mut animating, viewport, window, cx));
        let floating_question = !navigation
            || self.palette.is_some()
            || self.popover_has_keys()
            || (layout.has_sidebar() && !self.sidebar_open);
        // How far the window controls, and a toggle beside them, reach in
        // from each edge; the chip keeps a little clear of them.
        let mut occupied = [0, 1].map(|side| {
            let group = self.toolbar.window_buttons[side];
            if group.count() > 0 { edges[side] + group.width() } else { crate::toolbar::PAD_X }
        });
        if title_strip && !sidebar_shown {
            occupied[usize::from(layout.is_right())] += crate::toolbar::TOGGLE_W;
        }
        let [leading, trailing] = occupied.map(|reach| reach + 4.0);
        let question_right = trailing;
        let question_inset = px(if navigation {
            5.0
        } else if below {
            self.gap()
        } else {
            // Keep the chip clear of the quick toolbar and the pane controls below it.
            top_bar + crate::header::HEADER + 2.0 * self.gap()
        });
        let question_width = (viewport.width.as_f32() - trailing - leading).clamp(0.0, 250.0);
        let question = floating_question
            .then(|| self.question_chip(&interface, question_width, window, cx))
            .flatten()
            .map(|chip| {
                div()
                    .absolute()
                    .right(px(question_right))
                    .map(|d| if below { d.bottom(question_inset) } else { d.top(question_inset) })
                    .child(chip)
            });
        let root = root.children(question);
        let resume_card = self.resume_card_overlay(&interface, frame_origin, viewport, window, cx);
        let resume_open = resume_card.is_some();
        let root = root.children(resume_card);
        let root =
            root.when(presented.is_none(), |d| {
                d.children(self.pane_rename_overlay(&interface, frame_origin, viewport, cx))
                    .children(self.find_overlay(&interface, frame_origin, now, &mut animating, viewport, window, cx))
            });
        let root =
            root.children(self.toast_overlay(&interface, (top_bar, bottom_bar), now, &mut animating, viewport, cx));
        let root = root.when_some(self.switch_result_notice(window.is_a11y_active(), cx), |root, (seq, message)| {
            let status = div().id(("session-result", seq as usize)).absolute().size(px(0.));
            root.child(crate::a11y::notice_status(status, message))
        });
        let root = root.children(self.ssh_ask_overlay(&interface, cx));
        let root =
            root.children(self.context_menu_overlay(&interface, frame_origin, viewport, now, &mut animating, cx));
        let consent = self.link_consent_overlay(&interface, viewport, cx);
        let consent_open = consent.is_some();
        let root = root.children(consent);
        // The Activity popover's filter holds the keys, but its rows still
        // show their cards; every other popup takes every tooltip down.
        let activity_open = self.activity_panel.as_ref().is_some_and(|p| !p.reveal.closing);
        let activity_card = activity_open && self.hover_tips.shows_activity();
        let popup_open = self.pane_drag_captures_pointer()
            || resume_open
            || consent_open
            || self.surface.menu.is_some()
            || self.palette.is_some()
            || self.tab_menu.as_ref().is_some_and(|m| !m.reveal.closing)
            || (self.popover_has_keys() && !activity_card);
        let tooltip = if popup_open {
            self.hover_tips.suppress_sidebar_overlay();
            None
        } else {
            self.tooltip_overlay(&interface, now, &mut animating, window, cx)
        };
        let root = root
            .children(tooltip)
            .when(navigation, |root| root.child(tab_drag::input(cx)))
            .children(self.tiled_drag_ghost(&interface, frame_origin, viewport))
            .children(self.file_drag_ghost(&interface, frame_origin, viewport))
            .when(self.pane_drag_captures_pointer(), |root| root.child(crate::workspace::tiled_drag::hover_input(cx)))
            .child(crate::workspace::pane_gestures::cancelled_release_input(self.surface.key, cx))
            .children(self.opening_overlay(page_still, radii, &mut animating, window, cx));
        self.tab_reorder.end_frame(now);
        if animating {
            self.animate_stage_window(window);
        }
        let ambient = if animating || !window.is_visible() { None } else { self.ambient_interval() };
        self.schedule_ambient(ambient, window, cx);
        // Session, tab and program IDs can disappear between polls. Keep animation
        // state only for rows drawn in this frame, not for every ID ever observed.
        self.row_springs.retain(|_, (frame, _)| *frame >= now);
        self.close_guard.retain_drawn();
        self.session_folds.retain(|_, (frame, _)| *frame >= now);
        #[cfg(feature = "terminal-bench")]
        crate::terminal_bench::finish_ui();
        frame::window_frame_with_top_resize(
            crate::bounds::frames(root),
            normal,
            decorations,
            insets,
            top_resize,
            window,
            None,
        )
    }
}

impl Workspace {
    fn presented_stage(&self, tab: &str, token: PresenterToken, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let tab = tab.to_owned();
        let pending = self.presented_tab_close_pending(token);
        let label = if pending { "Close requested" } else { CLOSE_TAB };
        let focus = self.presented_close_focus().filter(|_| self.presented_tab_close_enabled(token));
        let button = div()
            .id("presented-close-tab")
            .debug_selector(|| "presented-close-tab".into())
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .px(px(12.0))
            .h(px(32.0))
            .flex()
            .items_center()
            .rounded(px(7.0))
            .border_1()
            .border_color(alpha(theme.faint, 0.25))
            .bg(alpha(theme.text, 0.06))
            .text_color(color(if focus.is_some() { theme.text } else { theme.muted }))
            .font_weight(FontWeight::SEMIBOLD)
            .when_some(focus, |d, focus| {
                d.track_focus(focus)
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(color(theme.accent)))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        if !window.has_active_prompt() {
                            ws.close_presented_tab(&tab, token, cx);
                        }
                    }))
            })
            .child(label);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .text_color(color(theme.muted))
            .child(PRESENTED_TAB)
            .child(crate::bounds::watching(crate::a11y::Control::new(button, focus.is_some()), "presented-close-tab"))
            .into_any_element()
    }

    pub(crate) fn tab_drag_obscured(&self) -> bool {
        self.activity_fills_sidebar() || self.drag_obscured_by_overlay()
    }

    pub(crate) fn drag_obscured_by_overlay(&self) -> bool {
        self.palette.is_some()
            || self.ssh_ask.is_some()
            || self.pending_terminal_link.is_some()
            || self.surface.menu.is_some()
            || self.host_filter_menu
            || self.tab_menu.as_ref().is_some_and(|m| !m.reveal.closing)
            || self.popover_has_keys()
    }

    /// Requests a slow redraw for status motion drawn in this frame.
    pub fn status_tick(&mut self) {
        self.request_status_frame(STATUS_FRAME);
    }

    pub(crate) fn request_status_frame(&mut self, after: Duration) {
        if self.motion != crate::motion::Style::Off {
            self.status_interval = Some(self.status_interval.map_or(after, |current| current.min(after)));
        }
    }

    fn ambient_interval(&self) -> Option<Duration> {
        // Elapsed times still advance with reduced motion or only finished programs.
        let elapsed =
            self.activity_panel.as_ref().is_some_and(|p| p.has_elapsed_labels) || self.activity_sidebar_labels;
        [self.ambient.then_some(AMBIENT_FRAME), self.status_interval, elapsed.then_some(Duration::from_secs(1))]
            .into_iter()
            .flatten()
            .min()
    }

    fn schedule_ambient(&mut self, interval: Option<Duration>, window: &Window, cx: &Context<Self>) {
        if self.ambient_tick.as_ref().map(|(pending, _)| *pending) == interval {
            return;
        }
        // Cancel the old timer when the window goes idle or needs a different cadence.
        self.ambient_tick = interval.map(|interval| {
            let task = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(interval).await;
                // The shared workspace may have last rendered in a presenter.
                // Use the window that scheduled the timer, not the entity's current window.
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |ws, _| {
                        ws.ambient_tick = None;
                        if window.is_visible() && ws.ambient_interval() == Some(interval) {
                            window.refresh();
                        }
                    });
                });
            });
            (interval, task)
        });
    }

    /// A row's label, or the field renaming it. A name just saved gets an
    /// underline that sweeps across and fades.
    #[allow(clippy::too_many_arguments)]
    pub fn label_or_editor(
        &mut self,
        key: &str,
        label: Div,
        editable: bool,
        theme: &Theme,
        surface: [u32; 3],
        now: Instant,
        animating: &mut bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(r) = self.rename.as_ref().filter(|_| editable)
            && r.target.row_key() == key
        {
            let text = crate::desktop_text::DesktopTextSize::resolve(self.settings.sidebar_text_size, cx);
            let (text, height) = crate::rename::field_metrics(self.settings.toolbar_layout, text);
            let radius = px(6.0);
            return div()
                .flex_1()
                .min_w_0()
                .h(px(height))
                .flex()
                .items_center()
                .rounded(radius)
                .border_1()
                .border_color(alpha(theme.faint, 0.22))
                .bg(color(theme.bg))
                // Clicks in the field edit the name; they aren't clicks on the row.
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(Self::rename_key))
                .child(
                    Input::new(&r.input)
                        .appearance(false)
                        .bordered(false)
                        .h(px(height - 2.0))
                        .px(px(6.0))
                        .text_size(px(text)),
                )
                .map(|d| crate::bounds::watching(d, "inline-rename"))
                .map(|frame| {
                    crate::text_field_chrome::field_frame(frame, r.input.clone(), radius, theme, surface, true)
                })
                .into_any_element();
        }
        let sweep = match &self.renamed {
            Some((k, at)) if k == key => {
                let t = now.duration_since(*at).as_secs_f32() / 0.9;
                if t >= 1.0 {
                    self.renamed = None;
                    None
                } else {
                    *animating = true;
                    Some(t)
                }
            }
            _ => None,
        };
        let label = label.relative();
        match sweep {
            Some(t) => label
                .child(
                    div()
                        .absolute()
                        .bottom(px(1.0))
                        .left_0()
                        .h(px(2.0))
                        .w(relative(ease_out_cubic((t * 2.5).min(1.0))))
                        .rounded_full()
                        .bg(alpha(theme.accent, 1.0 - ease_out_cubic(((t - 0.4) / 0.6).max(0.0)))),
                )
                .into_any_element(),
            None => label.into_any_element(),
        }
    }

    pub fn close_tab_clicked(&mut self, window_id: &str, cx: &mut Context<Self>) {
        self.command(Command::CloseTab(window_id.to_owned()), cx);
    }

    pub(crate) fn tab_action_has_no_question(&self, window: &Window) -> bool {
        !window.has_active_prompt() && self.pending_terminal_link.is_none() && self.ssh_ask.is_none()
    }

    /// A press anywhere that nothing else claimed: it settles what was left
    /// open, a rename being typed, or a leader waiting for its key.
    pub fn press_elsewhere(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.chrome_press(ev, false, window, cx);
    }

    fn chrome_press(&mut self, ev: &MouseDownEvent, pane_strip: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A press on the chip or the eye is left to their clicks, which
        // close what they opened.
        let claim = self.toolbar.claim.take();
        if claim.is_none() && (pane_strip || self.sidebar_top_row_at(ev.position, window)) {
            match ev.button {
                // Empty space at the top belongs to the toolbar in every layout.
                MouseButton::Right => {
                    self.dismiss_card();
                    self.open_toolbar_menu(ev.position, cx);
                    return;
                }
                MouseButton::Left => {
                    let target = if pane_strip { "pane-strip" } else { "sidebar-top" };
                    if self.record_click(target, ev.click_count == 2) {
                        window.zoom_window();
                    } else {
                        self.sidebar_top_press = Some(ev.position);
                    }
                }
                _ => {}
            }
        }
        self.dismiss_chrome(claim, window, cx);
        if self.sidebar_filter_focused(window, cx) || self.sidebar_filter_button.is_focused(window) {
            self.surface.focus.focus(window, cx);
        }
    }

    fn dismiss_chrome(&mut self, claim: Option<Claim>, window: &mut Window, cx: &mut Context<Self>) {
        // A press takes down a tab's card, even a press on the tab itself.
        if self.dismiss_card() {
            cx.notify();
        }
        if claim != Some(Claim::Chip) {
            self.close_switcher(window, cx);
        }
        // The Activity list in the sidebar is part of it: the eye, Esc and a
        // layout change take it away, a press elsewhere doesn't.
        if claim != Some(Claim::Eye) && !self.activity_sidebar {
            self.close_activity(window, cx);
        }
        self.close_tab_menu(cx);
        self.settle_open(window, cx);
    }

    /// Saves a rename being typed and dismisses a waiting leader.
    pub fn settle_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.is_some() {
            self.finish_rename(true, window, cx);
        }
        if self.leader.take().is_some() | self.key_hints.take().is_some() {
            cx.notify();
        }
    }

    /// Whether a click on this row completes a double click. GPUI counts
    /// clicks across the whole window, so a click on one row and then
    /// another would count as a double click on the second.
    pub fn double_click(&mut self, key: &str) -> bool {
        self.record_click(key, true)
    }

    pub(crate) fn take_double_click(&mut self, key: &str) -> bool {
        self.surface.last_click.take().is_some_and(|(k, at)| k == key && at.elapsed() < DOUBLE_CLICK)
    }

    pub(crate) fn record_click(&mut self, key: &str, can_double: bool) -> bool {
        let now = Instant::now();
        let double = can_double
            && matches!(&self.surface.last_click, Some((k, at)) if k == key && now.duration_since(*at) < DOUBLE_CLICK);
        self.surface.last_click = if double { None } else { Some((key.to_owned(), now)) };
        double
    }

    /// The tab in front has been seen as it is now, while the window is.
    fn mark_seen(&mut self, window: &Window) {
        self.surface.window_active = window.is_window_active();
        let front = self.main_tab_id().map(str::to_owned);
        self.release_unread_hold(front.as_deref());
        if !self.front_tab_counts_as_seen() {
            return;
        }
        let Some(id) = front else { return };
        self.remember_seen(&id);
    }

    pub fn go_to_block(&mut self, block: &str, cx: &mut Context<Self>) {
        if let Some(w) = self.snapshot().window_of(block).and_then(|w| w.id()) {
            self.command(Command::GoToTab(w.to_owned()), cx);
        }
        self.command(Command::FocusBlock(block.to_owned()), cx);
    }
}

impl Workspace {
    /// Moves a tab to just before another, or to the end.
    pub fn move_tab(&self, id: &str, before: Option<&str>) {
        let mut payload = serde_json::json!({"session_id": self.shown_id(), "window_id": id});
        if let Some(b) = before {
            payload["before_window_id"] = serde_json::json!(b);
        }
        self.call("session.move_window", payload);
    }

    /// Moves `session` one place up or down in the order `session.list`
    /// returns for this window's host. The sidebar reorders itself from the
    /// `session_moved` events the server sends back.
    pub(crate) fn move_session(&self, session: &str, forward: bool) {
        let ids: Vec<&str> = self.sessions.entries.iter().map(|s| s.id.as_str()).collect();
        let Some(payload) = crate::workspace::move_session_payload(&ids, session, forward) else { return };
        self.call("session.move", payload);
    }
}

/// Lifts an overlay anchored to the window's bottom edge clear of a toolbar
/// `bar` high along that edge.
fn above_bottom_bar(overlay: Option<AnyElement>, bar: f32) -> Option<AnyElement> {
    let overlay = overlay?;
    if bar <= 0.0 {
        return Some(overlay);
    }
    Some(div().absolute().top_0().left_0().right_0().bottom(px(bar)).child(overlay).into_any_element())
}

pub(crate) fn icon_button(id: &'static str, theme: &Theme) -> Stateful<Div> {
    crate::bounds::watching(
        div()
            .id(id)
            .debug_selector(move || id.into())
            .size(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .text_color(color(theme.muted))
            .cursor_pointer()
            .hover(|s| s.bg(color(theme.raised)).text_color(color(theme.text)))
            .active(|s| s.bg(alpha(theme.accent, 0.25)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        id,
    )
}
