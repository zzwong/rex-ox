use std::time::Instant;

use gpui_kit::{Context, Pixels, Size, Window};

use super::{Workspace, terminal_streams::RESIZE_SETTLE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowResize {
    Debounced,
    Discrete,
    Leading,
}

#[derive(Clone, Copy, PartialEq)]
struct WindowSample {
    fullscreen: bool,
    maximized: bool,
    viewport: Size<Pixels>,
}

#[derive(Default)]
pub(super) struct WindowResizes {
    layout: Option<WindowSample>,
    last_change: Option<(Size<Pixels>, Instant)>,
    leading: bool,
    suppress_leading: bool,
}

impl WindowResizes {
    fn observe(&mut self, viewport: Size<Pixels>, now: Instant) -> bool {
        if let Some((previous, changed_at)) = self.last_change {
            if previous == viewport {
                return false;
            }
            // Several bounds changes can precede the first layout of a drag.
            self.leading |= now.duration_since(changed_at) >= RESIZE_SETTLE;
        }
        self.last_change = Some((viewport, now));
        true
    }

    fn sample(&mut self, current: WindowSample) -> WindowResize {
        let previous = self.layout.replace(current);
        let leading = self.leading && !self.suppress_leading;
        // A reversal can leave nothing new to offer on this repaint.
        self.leading = leading && previous == Some(current);
        self.suppress_leading = false;
        // Some backends report mode and geometry separately. Don't carry a
        // mode change over to a later layout that might be an ordinary drag.
        match previous {
            Some(old) if old.viewport == current.viewport => WindowResize::Debounced,
            Some(old) if old.fullscreen != current.fullscreen || old.maximized != current.maximized => {
                WindowResize::Discrete
            }
            Some(_) if leading => WindowResize::Leading,
            _ => WindowResize::Debounced,
        }
    }
}

impl Workspace {
    pub(super) fn suppress_leading_window_resize(&mut self, window: &Window) {
        // A bounds observer can cancel the gesture before the stage sees the new viewport.
        let resizes = &mut self.surface.window_resizes;
        if resizes.layout.is_some_and(|sample| sample.viewport != window.viewport_size()) {
            resizes.suppress_leading = true;
        }
    }

    pub(super) fn observe_window_viewport(&mut self, window: &Window, cx: &Context<Self>) {
        // A drag can reverse between layouts or stay within a single grid cell.
        if self.surface.window_resizes.observe(window.viewport_size(), cx.background_executor().now()) {
            self.cancel_stage_sizes();
        }
    }

    pub(crate) fn sample_window_resize(&mut self, window: &Window, cx: &Context<Self>) -> WindowResize {
        self.observe_window_viewport(window, cx);
        self.surface.window_resizes.sample(WindowSample {
            fullscreen: window.is_fullscreen(),
            maximized: window.is_maximized(),
            viewport: window.viewport_size(),
        })
    }

    /// Returns whether this pane should use confirmed geometry instead of the preview in this layout.
    pub(crate) fn want_confirmed_stage_size(
        &mut self,
        block: &str,
        (cols, rows): (u16, u16),
        cell: (u32, u32),
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.offers_stage_size(block) || !self.terminals.has_ready_sized_mirror(block) {
            return false;
        }
        self.want_size(block, cols, rows, cell, true, cx);
        true
    }
}

#[cfg(test)]
mod tests;
