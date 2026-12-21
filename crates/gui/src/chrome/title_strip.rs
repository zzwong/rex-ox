use std::time::Instant;

use gpui_kit::{prelude::*, *};

use super::{
    client_frame_insets, command_tip,
    frame::{WindowSizeIntent, window_drag},
    frame_viewport, icon_button,
};
use crate::{
    header::{BTN, BTN_RADIUS, title::HeaderTitle},
    icons::{IconName, compact, icon},
    settings::ToolbarBehavior,
    theme::{Theme, alpha, color},
    toolbar::{Claim, TOOLBAR_H},
    workspace::{Command, Workspace},
};

/// The title row's height: the whole row with the Left layout, and the top of
/// the Above layout's toolbar as it grows out of it.
pub const TITLE_H: f32 = 36.0;

/// How a tab or pane window's title strip lays out its controls.
#[derive(Clone, Copy)]
pub(crate) struct PresenterStrip {
    /// A pane window shows Restore as an icon, a tab window as a label.
    pub compact_restore: bool,
    /// The owner's `stage_edges`, which the window controls keep to.
    pub edges: [f32; 2],
    pub suspended: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PresenterTitle {
    base: SharedString,
    host: Option<SharedString>,
}

impl PresenterTitle {
    pub(crate) fn plain(base: impl Into<SharedString>) -> Self {
        Self { base: base.into(), host: None }
    }

    pub(crate) fn pane(base: String, host: Option<&str>) -> Self {
        Self { base: base.into(), host: host.map(SharedString::from) }
    }

    fn parts(&self) -> HeaderTitle<'_> {
        HeaderTitle { base: &self.base, host: self.host.as_deref() }
    }

    pub(crate) fn full(&self, suspended: bool) -> SharedString {
        let trailing = presenter_status(suspended);
        match (&self.host, suspended) {
            (None, false) => self.base.clone(),
            _ => format!("{}{trailing}", self.parts().full()).into(),
        }
    }
}

impl From<String> for PresenterTitle {
    fn from(base: String) -> Self {
        Self::plain(base)
    }
}

fn presenter_status(suspended: bool) -> &'static str {
    if suspended { " — Reconnecting…" } else { "" }
}

pub(crate) fn presenter_title_strip(
    title: &PresenterTitle,
    theme: &Theme,
    window: &Window,
    cx: &App,
    PresenterStrip { compact_restore, edges, suspended }: PresenterStrip,
    on_resize: WindowSizeIntent,
    restore: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let groups = super::window_buttons(window, cx, false);
    let pads = row_pads(groups, edges);
    let tight = tight_pane_controls(
        frame_viewport(window).width - px(2.0 * super::WINDOW_BORDER),
        compact_restore,
        groups,
        pads,
    );
    let prefix = format!("presenter:{}", window.window_handle().window_id().as_u64());
    let buttons =
        [0, 1].map(|side| groups[side].render_named(side == 0, theme, window, Some(&prefix), tight, Some(on_resize)));
    let button = presenter_restore_button(theme, compact_restore, tight).on_click(restore);
    presenter_title_row(
        presenter_title_content(title, suspended, theme),
        theme,
        window,
        crate::bounds::watching(button, format!("{prefix}:restore")),
        buttons,
        tight.is_none().then_some(pads),
        on_resize,
    )
}

/// The strip's padding at each end: the stage's button column where window
/// controls sit, so they line up with the pane header buttons below.
fn row_pads(groups: [super::ButtonGroup; 2], edges: [f32; 2]) -> [f32; 2] {
    [0, 1].map(|side| if groups[side].count() > 0 { edges[side] } else { crate::toolbar::PAD_X })
}

fn tight_pane_controls(width: Pixels, pane: bool, groups: [super::ButtonGroup; 2], pads: [f32; 2]) -> Option<Pixels> {
    let group_width: f32 = groups.iter().map(|group| group.width()).sum();
    let gaps = 1 + groups.iter().filter(|group| group.count() > 0).count();
    let regular_width = pads[0] + pads[1] + BTN + group_width + gaps as f32 * 6.0;
    // Other clients can supply narrower bounds than the local float resize grip permits.
    // Share the available width rather than adding columns to that pane's opening grid.
    (pane && width < px(regular_width)).then(|| {
        let buttons = 1 + groups.iter().map(|group| group.count()).sum::<usize>();
        px(((width.as_f32() - 8.0).max(0.0) / buttons as f32).floor().min(BTN))
    })
}

fn presenter_restore_button(theme: &Theme, compact: bool, tight: Option<Pixels>) -> Stateful<Div> {
    let button = div()
        .id("restore")
        .role(Role::Button)
        .flex_shrink_0()
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(|s| s.bg(color(theme.raised)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    if compact {
        // Match the native button hit area rather than widening the terminal to fit a label.
        button
            .aria_label(crate::commands::RESTORE_TAB_WINDOW)
            .w(tight.unwrap_or(px(BTN)))
            .h(px(BTN))
            .rounded(px(BTN_RADIUS))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(crate::icons::compact(IconName::AppWindow))
            .tooltip(crate::settings_window::kit::text_tooltip(crate::commands::RESTORE_TAB_WINDOW.into(), theme))
    } else {
        button.px(px(8.0)).py(px(4.0)).child(crate::commands::RESTORE_TAB_WINDOW)
    }
}

fn presenter_title_content(title: &PresenterTitle, suspended: bool, theme: &Theme) -> AnyElement {
    let full = title.full(suspended);
    let slot = div().flex_1().min_w_0();
    if title.host.is_none() {
        return slot.truncate().child(full).into_any_element();
    }
    let title = title.clone();
    let muted = color(theme.muted);
    slot.id("presenter-pane-title")
        .role(Role::Label)
        .aria_value(full)
        .child(
            canvas(
                move |bounds, window, _| presenter_title_line(&title, suspended, bounds.size.width, muted, window),
                |bounds, line, window, cx| {
                    if let Some(line) = line {
                        let _ = line.paint(bounds.origin, bounds.size.height, TextAlign::Left, None, window, cx);
                    }
                },
            )
            .w_full()
            .h(px(TITLE_H)),
        )
        .into_any_element()
}

fn presenter_title_line(
    title: &PresenterTitle,
    suspended: bool,
    width: Pixels,
    muted: Hsla,
    window: &mut Window,
) -> Option<ShapedLine> {
    let style = window.text_style();
    title.parts().shape_with_style(
        width,
        style.font_size.to_pixels(window.rem_size()),
        style.to_run(0),
        muted,
        presenter_status(suspended),
        window,
    )
}

fn presenter_title_row(
    title: AnyElement,
    theme: &Theme,
    window: &Window,
    restore: Stateful<Div>,
    [left, right]: [Option<Div>; 2],
    pads: Option<[f32; 2]>,
    on_resize: WindowSizeIntent,
) -> Stateful<Div> {
    // The strip paints its own background, outside the frame's rectangular content mask.
    let radii = super::frame_corner_radii(window.window_decorations());
    div()
        .id("presenter-titlebar")
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(TITLE_H))
        .map(|d| match pads {
            Some([left, right]) => d.pl(px(left)).pr(px(right)).gap(px(6.0)),
            None => d.px(px(4.0)),
        })
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .bg(color(theme.chrome))
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            if ev.click_count == 2 {
                on_resize(window, cx);
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |ev, window, _| super::window_menu(window, ev))
        .children(left)
        .child(title)
        .child(restore)
        .children(right)
}

pub(super) fn window_drag_input(cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            // The press belongs to the chrome even when there is no terminal stage,
            // and the pointer can leave the strip before the window starts moving.
            let pressed = this.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = pressed.update(cx, |ws, _| ws.sidebar_top_press = None);
                }
            });
            let moved = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Some(ws) = moved.upgrade()
                    && let Some(start) = ws.read(cx).sidebar_top_press
                {
                    ws.update(cx, |ws, cx| {
                        if ev.pressed_button != Some(MouseButton::Left) || cx.has_active_drag() {
                            ws.sidebar_top_press = None;
                        } else if (ev.position.x - start.x).abs() > px(3.0) || (ev.position.y - start.y).abs() > px(3.0)
                        {
                            ws.sidebar_top_press = None;
                            ws.surface.last_click = None;
                            window.start_window_move();
                            cx.stop_propagation();
                        }
                    });
                }
            });
            let released = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = released.update(cx, |ws, _| ws.sidebar_top_press = None);
                }
            });
        },
    )
    .absolute()
    .size(px(0.0))
}

impl Workspace {
    /// The row over the panes, or under them in the Below layout, which
    /// moves the window and holds its controls. `layout_t` runs from the
    /// sidebar layouts' title row at 0 to the toolbar at 1; between them the
    /// row grows and one content fades out as the other fades in. `bar_h` is
    /// the height the row takes from the layout, which is the strip when the
    /// toolbar folds away.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn titlebar(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        layout_t: f32,
        bar_h: f32,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let [left, right] = self.toolbar.window_buttons;
        let bar = div()
            .id("titlebar")
            .h(px(bar_h))
            .flex_shrink_0()
            .when(theme.high_contrast, |d| d.bg(color(theme.chrome)).text_color(color(theme.text)));
        let bar = if self.pane_drag_captures_pointer() { bar } else { window_drag(bar, cx) };
        // Folded away, the row is only the strip that drags the window; the
        // toolbar itself slides over the panes.
        let layout = self.settings.toolbar_layout;
        if !layout.has_sidebar() && self.settings.toolbar_behavior != ToolbarBehavior::AlwaysShow {
            return bar;
        }
        if layout_t >= 0.5 {
            let fade = ((layout_t - 0.5) * 2.0).clamp(0.0, 1.0);
            let width = viewport.width.as_f32();
            return bar.child(self.above_bar(theme, now, animating, fade, width, window, cx));
        }
        let [pad_left, pad_right] = self.bar_pads();
        let tab = self.stage_tab_entry().map(|(i, tab)| self.window_name(tab.raw(), i)).unwrap_or_default();
        let link = if self.final_disconnect_on_stage() { None } else { self.link_indicator(theme, now, animating) };
        let link_margin = crate::toolbar::LINK_CHIP_MARGIN;
        let link_max = self.link_indicator_width(window, viewport.width.as_f32()) - link_margin;
        let open = self.sidebar.value() >= self.sidebar_content_width(viewport.width.as_f32()) * 0.5;
        let glyph = match (layout.is_right(), open) {
            (false, true) => IconName::PanelLeftClose,
            (false, false) => IconName::PanelLeft,
            (true, true) => IconName::PanelRightClose,
            (true, false) => IconName::PanelRight,
        };
        // The sidebar toggle, which turns as the sidebar folds away. It sits
        // over the sidebar: first in the row, or last before the window
        // controls.
        let toggle = icon_button("toggle-sidebar", theme)
            .role(Role::Button)
            .aria_label(crate::commands::TOGGLE_SIDEBAR)
            .aria_toggled(open.into())
            .child(icon(glyph))
            // A press on the toggle is not a press on the toolbar's empty
            // space beside it.
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::ToggleSidebar, cx)));
        let (lead, trail) = if layout.is_right() {
            (None, Some(toggle.ml(px(crate::toolbar::TOGGLE_GAP))))
        } else {
            (Some(toggle), None)
        };
        let chip = div()
            .id("sidebar-session-chip")
            .role(Role::Button)
            .aria_label(crate::toolbar::CHANGE_SESSION)
            .aria_expanded(self.switcher_is_open())
            .flex()
            .gap(px(8.0))
            .px(px(8.0))
            .rounded(px(7.0))
            .hover(|s| s.bg(color(theme.raised)))
            .cursor_pointer()
            .min_w_0()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, _| ws.toolbar.claim = Some(Claim::Chip)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, _, window, cx| {
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                    ws.open_switcher(window, cx);
                }),
            )
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_switcher(window, cx)));
        let label = div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(self.session_label());
        let tab = div().min_w_0().text_color(color(theme.muted)).truncate().child(tab);
        let (chip, remote_tab) = match self.settings.host_name(self.endpoint()) {
            Some(host) => (
                chip.items_center()
                    .h(px(32.0))
                    // Keep the host and session readable beside a long tab title.
                    .min_w(px(crate::toolbar::CHIP_MIN_W))
                    .child(div().flex_shrink_0().text_color(color(theme.muted)).child(compact(IconName::Globe)))
                    .child(crate::toolbar::remote_session_labels(label.into_any_element(), host, theme)),
                Some(tab.max_w(px(160.0))),
            ),
            None => (
                chip.items_baseline()
                    .py(px(5.0))
                    .child(label)
                    .child(div().flex_shrink_0().text_color(color(theme.faint)).child("/"))
                    .child(tab),
                None,
            ),
        };
        let chip = if self.switcher_is_open() {
            chip
        } else {
            command_tip(
                chip,
                "sidebar-session-chip",
                crate::toolbar::CHANGE_SESSION,
                &Command::OpenSessions,
                &self.keys,
                false,
                theme,
            )
        };
        bar.child(
            div()
                .size_full()
                .flex()
                .flex_row()
                .items_center()
                .pl(px(pad_left))
                .pr(px(pad_right))
                .opacity(((0.5 - layout_t) * 2.0).clamp(0.0, 1.0))
                .children(left.render(true, theme, window))
                .children(lead)
                .child(chip)
                .children(remote_tab)
                .child(div().flex_1())
                .children(link.map(|l| div().min_w_0().max_w(px(link_max)).mr(px(link_margin)).child(l)))
                .child(self.toolbar_actions(theme, true, false, cx))
                .children(trail)
                .children(right.render(false, theme, window)),
        )
    }

    /// The toolbar while it folds away: drawn over the edge of the panes it
    /// is on, sliding out from behind the strip, and never part of the
    /// layout, so showing it moves no terminal.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn folding_toolbar(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        reveal: f32,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let layout = self.settings.toolbar_layout;
        if reveal <= 0.0 || layout.has_sidebar() || self.settings.toolbar_behavior == ToolbarBehavior::AlwaysShow {
            return None;
        }
        let width = viewport.width.as_f32();
        let bar = self.above_bar(theme, now, animating, 1.0, width, window, cx);
        let at = px(crate::toolbar::TOOLBAR_STRIP - TOOLBAR_H * (1.0 - reveal));
        let below = layout.is_below();
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .map(|d| if below { d.bottom(at).border_t(px(1.0)) } else { d.top(at).border_b(px(1.0)) })
                .h(px(TOOLBAR_H))
                // Its own chrome, since it lies over the panes.
                .bg(alpha(theme.chrome, if theme.high_contrast { 1.0 } else { self.settings.opacity }))
                .when(theme.high_contrast, |d| d.text_color(color(theme.text)))
                .border_color(theme.interface_edge(alpha(theme.faint, 0.25)))
                .shadow(vec![BoxShadow {
                    color: alpha(0x000000, 0.18),
                    offset: point(px(0.0), px(if below { -6.0 } else { 6.0 })),
                    blur_radius: px(18.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|ws, ev: &MouseDownEvent, _, cx| ws.open_toolbar_menu(ev.position, cx)),
                )
                .child(bar)
                .into_any_element(),
        )
    }

    pub(crate) fn over_folding_toolbar(&self, p: Point<Pixels>, window: &Window) -> bool {
        let layout = self.settings.toolbar_layout;
        if self.is_quick_terminal()
            || layout.has_sidebar()
            || self.settings.toolbar_behavior == ToolbarBehavior::AlwaysShow
        {
            // No toolbar overlaps the stage.
            return false;
        }
        let insets = client_frame_insets(window.window_decorations());
        let y = p.y - insets.top;
        let height = frame_viewport(window).height;
        let toolbar = px(crate::toolbar::folding_toolbar_extent(self.toolbar.reveal.value()));
        if layout.is_below() { y >= height - toolbar } else { y < toolbar }
    }

    pub(super) fn pane_drag_strip(&self, start: f32, end: f32, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        (!self.pane_drag_captures_pointer()).then(|| {
            let strip = div()
                .id("pane-drag-strip")
                .absolute()
                .left_0()
                .right_0()
                .top(px(start))
                .h(px(end - start))
                .block_mouse_except_scroll()
                .window_control_area(WindowControlArea::Drag)
                .on_any_mouse_down(cx.listener(|ws, ev, window, cx| {
                    ws.chrome_press(ev, true, window, cx);
                    cx.stop_propagation();
                }));
            crate::bounds::watching(strip, "pane-drag-strip")
        })
    }

    /// Whether `p` is on the empty part of the sidebar's top row, which
    /// moves the window as the old title row did.
    pub(super) fn sidebar_top_row_at(&self, p: Point<Pixels>, window: &Window) -> bool {
        let layout = self.settings.toolbar_layout;
        if !layout.has_sidebar() {
            return false;
        }
        let reveal = if self.settings.toolbar_behavior == ToolbarBehavior::AlwaysShow {
            1.0
        } else {
            self.toolbar.reveal.value().clamp(0.0, 1.0)
        };
        let width = self.sidebar.value();
        if reveal <= 0.0 || width <= 1.0 {
            return false;
        }
        // Mouse positions include the client frame's shadow inset; the row
        // is laid out inside it.
        let insets = client_frame_insets(window.window_decorations());
        let p = point(p.x - insets.left, p.y - insets.top);
        if p.y >= px(TITLE_H * reveal) {
            return false;
        }
        let viewport = frame_viewport(window).width;
        if layout.is_right() { p.x >= viewport - px(width) } else { p.x < px(width) }
    }
}

#[cfg(test)]
mod tests;
