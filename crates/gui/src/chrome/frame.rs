use gpui_kit::{prelude::*, *};

use crate::{
    header::{BTN, BTN_INSET, BTN_PITCH, BTN_RADIUS},
    icons::{IconName, compact},
    settings::{PaneStyle, ToolbarLayout},
    theme::{Theme, alpha, color},
    workspace::Workspace,
};

/// Makes `bar` a window drag area: a press arms a move, a second press
/// maximizes, and a right press opens the window menu. The move starts on the
/// first motion after a press, so a press on a button inside still clicks it.
pub(super) fn window_drag(bar: Stateful<Div>, cx: &mut Context<Workspace>) -> Stateful<Div> {
    bar.window_control_area(WindowControlArea::Drag)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, _: &MouseDownEvent, window, _| {
                // A press on a chip or tab is theirs.
                if ws.pane_drag_captures_pointer() || ws.toolbar.claim.is_some() {
                    return;
                }
                if ws.double_click("titlebar") {
                    ws.title_press = false;
                    window.zoom_window();
                } else {
                    ws.title_press = true;
                }
            }),
        )
        .on_mouse_move(cx.listener(|ws, _, window, _| {
            if std::mem::take(&mut ws.title_press) {
                window.start_window_move();
            }
        }))
        .on_mouse_up(MouseButton::Left, cx.listener(|ws, _, _, _| ws.title_press = false))
        // Empty space in the row is the toolbar's, in every layout: real
        // space beside the pills, or the run between the controls in the
        // sidebar layouts' title row.
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|ws, ev: &MouseDownEvent, _, cx| ws.open_toolbar_menu(ev.position, cx)),
        )
}

pub(crate) fn watch_window_buttons(window: &Window) {
    window.observe_button_layout_changed(|window, _| window.refresh()).detach();
}

pub(super) type WindowSizeIntent = fn(&mut Window, &mut App);

/// Space between a group of window buttons and the controls beside it.
pub(crate) const GROUP_GAP: f32 = 8.0;

/// How far in from the window's left and right edges a group of window
/// buttons over the stage, or in a row across it, keeps its outer button:
/// on the column of the outer button of the pane header beside it.
pub(crate) fn stage_edges(style: PaneStyle) -> [f32; 2] {
    // Only the top inset depends on the toolbar layout.
    let insets = crate::stage::pane_area_insets(ToolbarLayout::default(), style);
    [insets.left + BTN_INSET, insets.right + BTN_INSET]
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ButtonGroup([Option<WindowButton>; MAX_BUTTONS_PER_SIDE]);

impl ButtonGroup {
    pub const FALLBACK: Self =
        Self([Some(WindowButton::Minimize), Some(WindowButton::Maximize), Some(WindowButton::Close)]);

    pub(crate) fn count(self) -> usize {
        self.0.iter().flatten().count()
    }

    /// How wide the buttons draw, on the pane header's button grid.
    pub(crate) fn extent(self) -> f32 {
        match self.count() {
            0 => 0.0,
            n => BTN + (n - 1) as f32 * BTN_PITCH,
        }
    }

    /// The room the group takes in a row: its buttons and the gap on their
    /// inner side.
    pub fn width(self) -> f32 {
        if self.count() == 0 { 0.0 } else { self.extent() + GROUP_GAP }
    }

    /// The group at the `leading` or trailing end of a row, with its gap
    /// toward the row's other controls.
    pub fn render(self, leading: bool, theme: &Theme, window: &Window) -> Option<Div> {
        self.render_named(leading, theme, window, None, None, None)
    }

    pub(crate) fn render_named(
        self,
        leading: bool,
        theme: &Theme,
        window: &Window,
        prefix: Option<&str>,
        tight_width: Option<Pixels>,
        on_resize: Option<WindowSizeIntent>,
    ) -> Option<Div> {
        (self.count() > 0).then(|| {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .when(tight_width.is_none(), |d| {
                    let d = d.gap(px(BTN_PITCH - BTN));
                    if leading { d.mr(px(GROUP_GAP)) } else { d.ml(px(GROUP_GAP)) }
                })
                .children(self.0.into_iter().flatten().map(|button| {
                    window_button(
                        button,
                        theme,
                        window.is_maximized(),
                        prefix,
                        tight_width.unwrap_or(px(BTN)),
                        on_resize,
                    )
                }))
        })
    }
}

pub(crate) fn window_buttons(window: &Window, cx: &App, fallback_left: bool) -> [ButtonGroup; 2] {
    if !matches!(window.window_decorations(), Decorations::Client { .. }) {
        return Default::default();
    }
    let mut groups = [ButtonGroup::default(); 2];
    groups[usize::from(!fallback_left)] = ButtonGroup::FALLBACK;
    if let Some(layout) = desktop_button_layout(cx) {
        groups = [ButtonGroup(layout.left), ButtonGroup(layout.right)];
    }
    let controls = window.window_controls();
    let close = window.supports_close_button();
    groups.map(|group| {
        ButtonGroup(group.0.map(|button| {
            button.filter(|button| match button {
                WindowButton::Minimize => controls.minimize,
                WindowButton::Maximize => controls.maximize,
                WindowButton::Close => close,
            })
        }))
    })
}

#[cfg(not(test))]
fn desktop_button_layout(cx: &App) -> Option<WindowButtonLayout> {
    cx.button_layout()
}

/// The test platform reports no desktop layout, so tests set one here.
#[cfg(test)]
fn desktop_button_layout(cx: &App) -> Option<WindowButtonLayout> {
    TEST_BUTTON_LAYOUT.with(std::cell::Cell::get).or_else(|| cx.button_layout())
}

#[cfg(test)]
thread_local! {
    static TEST_BUTTON_LAYOUT: std::cell::Cell<Option<WindowButtonLayout>> = const { std::cell::Cell::new(None) };
}

/// A desktop button layout for tests, in force until it is dropped.
#[cfg(test)]
pub(crate) struct TestButtonLayout;

#[cfg(test)]
impl TestButtonLayout {
    pub(crate) fn set(layout: &str) -> Self {
        TEST_BUTTON_LAYOUT.set(Some(WindowButtonLayout::parse(layout).expect("a GNOME button layout")));
        Self
    }
}

#[cfg(test)]
impl Drop for TestButtonLayout {
    fn drop(&mut self) {
        TEST_BUTTON_LAYOUT.set(None);
    }
}

pub(crate) fn window_menu(window: &Window, ev: &MouseDownEvent) {
    if matches!(window.window_decorations(), Decorations::Client { .. }) && window.window_controls().window_menu {
        window.show_window_menu(ev.position);
    }
}

fn window_button(
    which: WindowButton,
    theme: &Theme,
    maximized: bool,
    prefix: Option<&str>,
    width: Pixels,
    on_resize: Option<WindowSizeIntent>,
) -> Stateful<Div> {
    let button = |id: &'static str, area: WindowControlArea, glyph: IconName, danger: bool| {
        let (wash, ink) = if danger {
            (
                alpha(theme.danger, crate::header::CLOSE_HOVER_WASH),
                crate::header::close_hover_ink(theme, [theme.chrome, theme.bg]),
            )
        } else {
            (color(theme.raised), color(theme.text))
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(match area {
                WindowControlArea::Min => "Minimize",
                WindowControlArea::Max => "Maximize",
                WindowControlArea::Close => "Close",
                WindowControlArea::Drag => unreachable!("a drag area is not a window button"),
            })
            .when(area == WindowControlArea::Max, |d| d.aria_toggled(maximized.into()))
            .debug_selector(move || format!("window-button:{id}"))
            .w(width)
            .h(px(BTN))
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(BTN_RADIUS))
            .text_color(color(theme.muted))
            .occlude()
            .window_control_area(area)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .hover(move |s| s.bg(wash).text_color(ink))
            .child(compact(glyph))
            .map(|d| match prefix {
                Some(prefix) if crate::bounds::enabled() => crate::bounds::watching(d, format!("{prefix}:{id}")),
                _ => crate::bounds::watching(d, id),
            })
    };
    match which {
        WindowButton::Minimize => {
            button("min", WindowControlArea::Min, IconName::Minus, false).on_click(|_, w, _| w.minimize_window())
        }
        WindowButton::Maximize => {
            button("max", WindowControlArea::Max, if maximized { IconName::Copy } else { IconName::Square }, false)
                .on_click(move |_, w, cx| {
                    if let Some(on_resize) = on_resize {
                        on_resize(w, cx);
                    }
                    w.zoom_window();
                })
        }
        WindowButton::Close => {
            button("close", WindowControlArea::Close, IconName::X, true).on_click(|_, window, cx| {
                let deferred = window
                    .root::<Workspace>()
                    .flatten()
                    .is_some_and(|root| root.update(cx, |ws, cx| ws.defer_transfer_close(window, cx)));
                if !deferred {
                    window.remove_window();
                }
            })
        }
    }
}

/// Corner radius of the outer window when the client draws its own frame.
const WINDOW_RADIUS: f32 = 12.0;
/// Margin reserved around an untiled CSD window for its drop shadow.
pub(crate) const WINDOW_SHADOW: f32 = 20.0;
/// Hairline rim on untiled CSD edges.
pub(crate) const WINDOW_BORDER: f32 = 1.0;
/// How far outside and inside the visible CSD edge a press resizes the window.
const RESIZE_OUTER: f32 = 6.0;
pub(super) const RESIZE_INNER: f32 = 4.0;

pub(super) fn top_resize_inner(pane_strip: Option<f32>) -> f32 {
    // The top edge can use the shadow and rim without covering a compact drag strip.
    if pane_strip.is_some_and(|height| height + WINDOW_BORDER <= RESIZE_INNER) { WINDOW_BORDER } else { RESIZE_INNER }
}

pub fn client_frame_insets(decorations: Decorations) -> Edges<Pixels> {
    let Decorations::Client { tiling } = decorations else {
        return Edges::all(px(0.0));
    };
    if tiling.top && tiling.bottom && tiling.left && tiling.right {
        return Edges::all(px(0.0));
    }
    Edges {
        top: if tiling.top { px(0.0) } else { px(WINDOW_SHADOW) },
        bottom: if tiling.bottom { px(0.0) } else { px(WINDOW_SHADOW) },
        left: if tiling.left { px(0.0) } else { px(WINDOW_SHADOW) },
        right: if tiling.right { px(0.0) } else { px(WINDOW_SHADOW) },
    }
}

/// The space inside each frame edge to leave clear for resizing.
pub(crate) fn frame_resize_clearance(decorations: Decorations) -> Edges<Pixels> {
    let Decorations::Client { tiling } = decorations else {
        return Edges::all(px(0.0));
    };
    let clearance = |tiled| px(if tiled { 0.0 } else { RESIZE_INNER });
    Edges {
        top: clearance(tiling.top),
        bottom: clearance(tiling.bottom),
        left: clearance(tiling.left),
        right: clearance(tiling.right),
    }
}

pub fn frame_corner_radii(decorations: Decorations) -> Corners<Pixels> {
    let Decorations::Client { tiling } = decorations else {
        return Corners::all(px(0.0));
    };
    Corners {
        top_left: if tiling.top || tiling.left { px(0.0) } else { px(WINDOW_RADIUS) },
        top_right: if tiling.top || tiling.right { px(0.0) } else { px(WINDOW_RADIUS) },
        bottom_right: if tiling.bottom || tiling.right { px(0.0) } else { px(WINDOW_RADIUS) },
        bottom_left: if tiling.bottom || tiling.left { px(0.0) } else { px(WINDOW_RADIUS) },
    }
}

/// Keeps a fill inset by the border on the same arc as the frame.
pub(crate) fn frame_content_radii(decorations: Decorations) -> Corners<Pixels> {
    frame_corner_radii(decorations).map(|&radius| (radius - px(WINDOW_BORDER)).max(px(0.0)))
}

pub fn frame_viewport(window: &Window) -> Size<Pixels> {
    visible_frame(window).size
}

/// The frame in the same window-local logical pixels as pointer events.
pub(crate) fn visible_frame(window: &Window) -> Bounds<Pixels> {
    inset_frame(window.viewport_size(), client_frame_insets(window.window_decorations()))
}

/// The workspace's absolute children start inside the client frame's rim.
pub(crate) fn content_frame(window: &Window) -> Bounds<Pixels> {
    let decorations = window.window_decorations();
    let mut insets = client_frame_insets(decorations);
    if let Decorations::Client { tiling } = decorations {
        let scale = window.scale_factor();
        // Match GPUI's layout for positive border widths: at least one device pixel.
        let rim = px((WINDOW_BORDER * scale - 0.5).ceil().max(1.0) / scale);
        insets.top += if tiling.top { px(0.0) } else { rim };
        insets.bottom += if tiling.bottom { px(0.0) } else { rim };
        insets.left += if tiling.left { px(0.0) } else { rim };
        insets.right += if tiling.right { px(0.0) } else { rim };
    }
    inset_frame(window.viewport_size(), insets)
}

pub(crate) fn inset_frame(vp: Size<Pixels>, insets: Edges<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: point(insets.left, insets.top),
        size: size(
            (vp.width - insets.left - insets.right).max(px(0.0)),
            (vp.height - insets.top - insets.bottom).max(px(0.0)),
        ),
    }
}

/// Wraps the app root in client-side window border, drop shadow, and resize
/// edges when running with client decorations; returns `content` directly under
/// server-side decorations.
pub fn window_frame(
    content: Stateful<Div>,
    theme: &Theme,
    decorations: Decorations,
    insets: Edges<Pixels>,
    window: &mut Window,
) -> AnyElement {
    window_frame_on_resize(content, theme, decorations, insets, window, None)
}

pub(crate) fn window_frame_on_resize(
    content: Stateful<Div>,
    theme: &Theme,
    decorations: Decorations,
    insets: Edges<Pixels>,
    window: &mut Window,
    on_resize: Option<WindowSizeIntent>,
) -> AnyElement {
    window_frame_with_top_resize(content, theme, decorations, insets, RESIZE_INNER, window, on_resize)
}

pub(super) fn window_frame_with_top_resize(
    content: Stateful<Div>,
    theme: &Theme,
    decorations: Decorations,
    insets: Edges<Pixels>,
    top_resize_inner: f32,
    window: &mut Window,
    on_resize: Option<WindowSizeIntent>,
) -> AnyElement {
    let content = content.child(crate::kinetic::interruptions());
    let Decorations::Client { tiling } = decorations else {
        return content.into_any_element();
    };
    // Keep the platform client inset stable even when maximized so
    // unmaximizing never double-counts the shadow in Wayland geometry.
    window.set_client_inset(px(WINDOW_SHADOW));
    let border_color = if theme.dark { alpha(0xffffff, 0.08) } else { alpha(0x000000, 0.12) };
    let content = content
        .border_color(border_color)
        .when(!tiling.top, |d| d.border_t(px(WINDOW_BORDER)))
        .when(!tiling.bottom, |d| d.border_b(px(WINDOW_BORDER)))
        .when(!tiling.left, |d| d.border_l(px(WINDOW_BORDER)))
        .when(!tiling.right, |d| d.border_r(px(WINDOW_BORDER)))
        .when(!tiling.is_tiled(), |d| {
            let active = if window.is_window_active() { 1.0 } else { 0.6 };
            d.shadow(vec![
                BoxShadow {
                    color: alpha(0x000000, 0.24 * active),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(12.0),
                    spread_radius: px(-1.0),
                    inset: false,
                },
                BoxShadow {
                    color: alpha(0x000000, 0.20 * active),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ])
        });

    let out = px(RESIZE_OUTER);
    let inn = px(RESIZE_INNER);
    let band = out + inn;
    let corner_out = px(RESIZE_OUTER + 2.0);
    let corner_inn = px(RESIZE_INNER);
    let corner_sz = corner_out + corner_inn;
    let edge = |id: &'static str, which: ResizeEdge, cursor: CursorStyle| {
        div().id(id).absolute().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            if let Some(on_resize) = on_resize {
                on_resize(window, cx);
            }
            window.start_window_resize(which);
        })
    };
    let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    div()
        .id("window-backdrop")
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .bg(transparent_black())
        .pt(insets.top)
        .pb(insets.bottom)
        .pl(insets.left)
        .pr(insets.right)
        .child(content)
        .when(top, |d| {
            d.child(
                edge("edge-t", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top(insets.top - out)
                    .left(insets.left + corner_inn)
                    .right(insets.right + corner_inn)
                    .h(out + px(top_resize_inner)),
            )
        })
        .when(bottom, |d| {
            d.child(
                edge("edge-b", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                    .bottom(insets.bottom - out)
                    .left(insets.left + corner_inn)
                    .right(insets.right + corner_inn)
                    .h(band),
            )
        })
        .when(left, |d| {
            d.child(
                edge("edge-l", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                    .left(insets.left - out)
                    .top(insets.top + corner_inn)
                    .bottom(insets.bottom + corner_inn)
                    .w(band),
            )
        })
        .when(right, |d| {
            d.child(
                edge("edge-r", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                    .right(insets.right - out)
                    .top(insets.top + corner_inn)
                    .bottom(insets.bottom + corner_inn)
                    .w(band),
            )
        })
        .when(top && left, |d| {
            d.child(
                edge("edge-tl", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight)
                    .top(insets.top - corner_out)
                    .left(insets.left - corner_out)
                    .size(corner_sz),
            )
        })
        .when(top && right, |d| {
            d.child(
                edge("edge-tr", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft)
                    .top(insets.top - corner_out)
                    .right(insets.right - corner_out)
                    .size(corner_sz),
            )
        })
        .when(bottom && left, |d| {
            d.child(
                edge("edge-bl", ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft)
                    .bottom(insets.bottom - corner_out)
                    .left(insets.left - corner_out)
                    .size(corner_sz),
            )
        })
        .when(bottom && right, |d| {
            d.child(
                edge("edge-br", ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
                    .bottom(insets.bottom - corner_out)
                    .right(insets.right - corner_out)
                    .size(corner_sz),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests;
