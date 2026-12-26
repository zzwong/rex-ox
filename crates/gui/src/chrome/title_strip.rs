use std::time::Instant;

use gpui_kit::{prelude::*, *};

use super::{
    client_frame_insets,
    frame::{WindowSizeIntent, window_drag},
    frame_viewport,
};
use crate::{
    header::{BTN, BTN_RADIUS, title::HeaderTitle},
    icons::IconName,
    settings::ToolbarBehavior,
    theme::{Theme, alpha, color},
    toolbar::TOOLBAR_H,
    workspace::Workspace,
};

/// The height of the title row in the sidebar layouts.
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

// Track the edge even when a connection message replaces the terminal stage.
pub(super) fn quick_hover_input(cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let moved = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && !cx.has_active_drag() {
                    let _ = moved.update(cx, |ws, cx| ws.toolbar_pointer_at(ev.position, window, cx));
                }
            });
            window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = this.update(cx, |ws, cx| ws.toolbar_pointer(None, window, cx));
                }
            });
        },
    )
    .absolute()
    .size(px(0.0))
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
    /// The row that drags the window in the Above and Below layouts.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn titlebar(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        bar_h: f32,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let bar = div()
            .id("titlebar")
            .debug_selector(|| "titlebar".into())
            .h(px(bar_h))
            .flex_shrink_0()
            .when(theme.high_contrast, |d| d.bg(color(theme.chrome)).text_color(color(theme.text)));
        let bar = if self.pane_drag_captures_pointer() { bar } else { window_drag(bar, cx) };
        // Folded away, the row is only the strip that drags the window; the
        // toolbar itself slides over the panes.
        bar.when(self.settings.toolbar_behavior == ToolbarBehavior::AlwaysShow, |bar| {
            bar.child(self.above_bar(theme, now, animating, viewport.width.as_f32(), window, cx))
        })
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
        let bar = self.above_bar(theme, now, animating, width, window, cx);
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
        if self.is_quick_terminal() {
            let y = p.y - super::frame::content_frame(window).top();
            return self.settings.quick_terminal_toolbar == ToolbarBehavior::ShowOnHover
                && y >= px(0.)
                && y < px(TITLE_H * self.toolbar.reveal.value().clamp(0., 1.));
        }
        if layout.has_sidebar() || self.settings.toolbar_behavior == ToolbarBehavior::AlwaysShow {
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
