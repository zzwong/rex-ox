use gpui_kit::{prelude::*, *};

use crate::{
    settings::{ToolbarLayout, clamp_sidebar_width},
    workspace::Workspace,
};

#[derive(Clone, Copy)]
pub(crate) struct SidebarResize {
    pub(super) layout: ToolbarLayout,
    pub(super) width: f32,
    start_x: Pixels,
    start_width: f32,
    max_width: f32,
    /// The window width the drag is happening in, for the share Preserve
    /// width keeps.
    viewport: f32,
}

/// Leave the stage room for two narrow panes if a sidebar is explicitly
/// reopened in a small window. This constraint does not change the preference.
pub(super) fn available_width(viewport: f32) -> f32 {
    clamp_sidebar_width(viewport - 200.0)
}

impl SidebarResize {
    fn new(layout: ToolbarLayout, start_x: Pixels, width: f32, viewport: f32) -> Self {
        let max_width = available_width(viewport);
        let width = width.min(max_width);
        Self { layout, width, start_x, start_width: width, max_width, viewport }
    }

    fn width_at(self, x: Pixels) -> f32 {
        let delta = (x - self.start_x).as_f32();
        clamp_sidebar_width(self.start_width + if self.layout.is_right() { -delta } else { delta }).min(self.max_width)
    }
}

impl Workspace {
    pub(super) fn sidebar_content_width(&self, viewport: f32) -> f32 {
        let width = match self.sidebar_resize {
            Some(drag) => drag.width,
            None => self.settings.sidebar_width_at(viewport, self.sidebar_share),
        };
        width.min(available_width(viewport))
    }

    /// Measures the share a resized window keeps the sidebar at, once, when
    /// Preserve width is off. Turning it back on drops the share, and the
    /// saved pixel width shows again.
    pub(super) fn sync_sidebar_share(&mut self, viewport: f32) {
        if self.settings.preserve_sidebar_width {
            self.sidebar_share = None;
        } else if self.sidebar_share.is_none() && viewport > 0.0 {
            self.sidebar_share = Some(clamp_sidebar_width(self.settings.sidebar_width) / viewport);
        }
    }

    fn move_sidebar_resize(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.sidebar_resize else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.sidebar_resize = None;
            cx.notify();
        } else {
            let width = drag.width_at(ev.position.x);
            if width != drag.width {
                drag.width = width;
                cx.notify();
            }
        }
    }

    fn finish_sidebar_resize(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.sidebar_resize.take() else { return };
        let width = drag.width_at(x);
        if self.sidebar_open
            && self.settings.toolbar_layout == drag.layout
            && width != drag.start_width
            && width != self.settings.sidebar_width
        {
            self.sidebar.snap(width);
            self.settings.sidebar_width = width;
            self.save_settings(window, cx);
        }
        // A width dragged while the sidebar keeps the window's share becomes
        // that share, so it doesn't jump back on the next frame.
        if !self.settings.preserve_sidebar_width {
            self.sidebar_share = Some(width / drag.viewport);
        }
        cx.notify();
    }
}

pub(super) const BAND_WIDTH: Pixels = px(6.0);

pub(super) fn handle(ws: &Workspace, viewport: f32, cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let layout = ws.settings.toolbar_layout;
    let this = cx.entity().downgrade();
    let band = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll),
        move |_, hitbox, window, cx| {
            let Some(ws) = this.upgrade() else { return };
            if ws.read(cx).sidebar_resize.is_some() {
                window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
            } else {
                window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
            }
            let start = this.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left && hitbox.is_hovered(window) {
                    let _ = start.update(cx, |ws, cx| {
                        if ws.sidebar_open && ws.settings.toolbar_layout == layout {
                            // The drag starts where the sidebar is drawn, which
                            // without Preserve width isn't the saved width.
                            let width = ws.sidebar_content_width(viewport);
                            ws.sidebar_resize = Some(SidebarResize::new(layout, ev.position.x, width, viewport));
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                }
            });
            // Capture the rest of the gesture even over panes or off the sidebar.
            let moved = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && let Some(ws) = moved.upgrade()
                    && ws.read(cx).sidebar_resize.is_some()
                {
                    ws.update(cx, |ws, cx| ws.move_sidebar_resize(ev, cx));
                    cx.stop_propagation();
                }
            });
            let ended = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && ev.button == MouseButton::Left
                    && let Some(ws) = ended.upgrade()
                    && ws.read(cx).sidebar_resize.is_some()
                {
                    ws.update(cx, |ws, cx| ws.finish_sidebar_resize(ev.position.x, window, cx));
                    cx.stop_propagation();
                }
            });
        },
    );
    ws.tab_reorder
        .cover_drops(div().child(band.absolute().inset_0()))
        .absolute()
        .top_0()
        .h_full()
        .w(BAND_WIDTH)
        .map(|d| if layout.is_right() { d.left_0() } else { d.right_0() })
}

#[cfg(test)]
mod tests {
    use super::{SidebarResize, ToolbarLayout, px};

    #[test]
    fn narrow_drag_starts_at_the_displayed_width_not_the_preference() {
        let drag = SidebarResize::new(ToolbarLayout::Left, px(280.0), 420.0, 480.0);
        assert_eq!(drag.width_at(px(290.0)), 280.0);
        assert_eq!(drag.width_at(px(250.0)), 250.0);
    }

    #[test]
    fn sidebar_resize_mirrors_the_delta_and_clamps_without_moving_the_anchor() {
        for (layout, outward) in [(ToolbarLayout::Left, 1.0), (ToolbarLayout::Right, -1.0)] {
            let drag = SidebarResize::new(layout, px(500.0), 232.0, 1200.0);
            let at = |delta: f32| drag.width_at(px(500.0 + outward * delta));
            assert_eq!(at(0.0), 232.0);
            assert_eq!(at(40.5), 272.5);
            assert_eq!(at(600.0), 420.0);
            assert_eq!(at(60.0), 292.0);
            assert_eq!(at(-400.0), 180.0);
            assert_eq!(at(-10.0), 222.0);
        }
    }
}
