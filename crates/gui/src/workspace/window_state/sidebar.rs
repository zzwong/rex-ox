//! Only explicit sidebar visibility changes can request a native window resize.

use std::time::Instant;

use gpui_kit::{Context, Decorations, Task, Window, px, size};

use super::{MIN_FRAME_WIDTH, SETTLE, x11};
use crate::workspace::Workspace;

#[derive(Default)]
pub(in crate::workspace) struct SidebarWindow {
    pending: bool,
    probe: Option<Task<()>>,
    widths: Option<Widths>,
}

impl SidebarWindow {
    pub(in crate::workspace) fn suspend(&mut self) {
        self.pending = false;
        self.probe = None;
        if let Some(widths) = &mut self.widths {
            // Only the last observed normal frame can resume this pair.
            widths.requested = None;
        }
    }

    pub(in crate::workspace) fn take_for_handoff(&mut self) -> Self {
        // The probe callbacks belong to the old workspace entity, not its replacement.
        self.pending |= self.probe.take().is_some();
        std::mem::take(self)
    }
}

// Keep both endpoints: adding the full sidebar back after a clipped shrink would grow the window.
struct Widths {
    open: f32,
    closed: f32,
    observed: f32,
    shadow: f32,
    requested: Option<(f32, Instant)>,
    saved: f32,
    proportional: Option<f32>,
}

impl Widths {
    fn new(show: bool, frame: f32, shadow: f32, sidebar: f32, saved: f32, share: Option<f32>) -> Self {
        let delta = sidebar.round();
        Self {
            open: if show { frame + delta } else { frame },
            closed: if show { frame } else { frame - delta },
            observed: frame,
            shadow,
            requested: None,
            saved,
            proportional: share.map(|fraction| fraction * frame),
        }
    }

    fn target(&mut self, show: bool, maximum: f32, now: Instant) -> Option<f32> {
        let target = if show { self.open.min(maximum) } else { self.closed.max(MIN_FRAME_WIDTH) };
        // A fast reversal must supersede a request the compositor hasn't answered yet.
        if target == self.observed && !self.in_flight(now) {
            return None;
        }
        self.requested = Some((target, now));
        Some(target)
    }

    fn in_flight(&self, now: Instant) -> bool {
        self.requested.is_some_and(|(_, at)| now.saturating_duration_since(at) < SETTLE)
    }

    fn reached_target(&self, frame: f32) -> bool {
        // A configure may round the request to device pixels.
        self.requested.is_some_and(|(target, _)| (frame - target).abs() <= 1.0)
    }

    fn accepts(&self, frame: f32, now: Instant) -> bool {
        frame == self.observed
            || self.reached_target(frame)
            || (self.in_flight(now) && (self.closed..=self.open).contains(&frame))
    }

    fn observe(&mut self, frame: f32, share: &mut Option<f32>, now: Instant) -> bool {
        if frame == self.observed {
            return true;
        }
        if !self.accepts(frame, now) {
            return false;
        }
        if self.reached_target(frame) {
            self.requested = None;
        }
        self.observed = frame;
        // Rebase only our own resize. A later user resize scales from the actual frame.
        *share = self.proportional.map(|pixels| pixels / frame);
        true
    }
}

fn resizable(window: &Window) -> bool {
    window.is_resizable()
        && !window.is_maximized()
        && !window.is_fullscreen()
        && !matches!(window.window_decorations(), Decorations::Client { tiling } if tiling.is_tiled())
}

impl Workspace {
    pub(super) fn sidebar_restore_width(&self, width: f32, now: Instant) -> f32 {
        // Startup opens the sidebar. Bounds notifications can precede the layout that confirms a shrink.
        if !self.sidebar_open
            && !self.settings.preserve_window_width
            && self.settings.toolbar_layout.has_sidebar()
            && let Some(widths) = &self.sidebar_window.widths
            && widths.accepts(width - widths.shadow, now)
        {
            return widths.open + widths.shadow;
        }
        width
    }

    pub(crate) fn set_sidebar_open(&mut self, open: bool) {
        if self.sidebar_open == open {
            return;
        }
        self.sidebar_open = open;
        // Windowless commands can reverse one another before the next layout.
        let state = &mut self.sidebar_window;
        let reversing = state.pending || state.probe.take().is_some();
        state.pending = !reversing && !self.settings.preserve_window_width;
    }

    pub(crate) fn sync_sidebar_window(&mut self, frame: f32, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.sidebar_window;
        if !state.pending && state.probe.is_none() && state.widths.is_none() {
            return;
        }
        if !resizable(window) {
            self.sidebar_window.suspend();
            return;
        }
        if !self.can_resize_for_sidebar(frame) {
            self.sidebar_window = SidebarWindow::default();
            return;
        }
        let state = &mut self.sidebar_window;
        let now = cx.background_executor().now();
        if let Some(widths) = &mut state.widths
            && (widths.saved != self.settings.sidebar_width
                || widths.proportional.is_some() != self.sidebar_share.is_some()
                || !widths.observe(frame, &mut self.sidebar_share, now))
        {
            state.widths = None;
        }
        if !std::mem::take(&mut state.pending) {
            return;
        }
        if cx.compositor_name() == "X11" {
            // GPUI's X screen can span monitors and its maximized flags can trail the WM.
            let Some(xid) = x11::window_id(window) else { return };
            let scale = window.scale_factor();
            let initial = window.viewport_size();
            let device_size = [initial.width, initial.height].map(|v| (v.as_f32() * scale).round());
            let open = self.sidebar_open;
            state.probe = Some(cx.spawn_in(window, async move |this, cx| {
                let output = cx
                    .background_executor()
                    .spawn(async move {
                        let native = x11::frame(xid)?;
                        if native.special || native.device_size.map(f32::from) != device_size {
                            return None;
                        }
                        x11::mapped_monitor(xid, scale)
                    })
                    .await;
                let _ = this.update_in(cx, |ws, window, cx| {
                    ws.sidebar_window.probe = None;
                    if let Some(x11::Placement::Mapped(output)) = output
                        && ws.sidebar_open == open
                        && window.viewport_size() == initial
                        && window.scale_factor() == scale
                        && resizable(window)
                        && ws.can_resize_for_sidebar(frame)
                    {
                        ws.resize_for_sidebar(frame, output.width.as_f32(), window, cx.background_executor().now());
                    }
                });
            }));
        } else if let Some(display) = window.display(cx) {
            let maximum = display.visible_bounds().size.width.as_f32();
            if cx.compositor_name() == "Wayland" {
                // Finish the old buffer before requesting geometry larger than its surface.
                let open = self.sidebar_open;
                let initial = window.viewport_size();
                cx.defer_in(window, move |ws, window, cx| {
                    if ws.sidebar_open == open
                        && window.viewport_size() == initial
                        && resizable(window)
                        && ws.can_resize_for_sidebar(frame)
                    {
                        ws.resize_for_sidebar(frame, maximum, window, cx.background_executor().now());
                    }
                });
            } else {
                self.resize_for_sidebar(frame, maximum, window, now);
            }
        }
    }

    fn can_resize_for_sidebar(&self, frame: f32) -> bool {
        !self.settings.preserve_window_width
            && self.settings.toolbar_layout.has_sidebar()
            && self.sidebar_resize.is_none()
            && frame >= MIN_FRAME_WIDTH
    }

    fn resize_for_sidebar(&mut self, frame: f32, output: f32, window: &mut Window, now: Instant) {
        let current = window.viewport_size();
        let shadow = current.width.as_f32() - frame;
        if output < current.width.as_f32() || !output.is_finite() {
            return;
        }
        let show = self.sidebar_open;
        let sidebar = self.sidebar_content_width(frame);
        let widths = self.sidebar_window.widths.get_or_insert_with(|| {
            Widths::new(show, frame, shadow, sidebar, self.settings.sidebar_width, self.sidebar_share)
        });
        if let Some(target) = widths.target(show, output - shadow, now) {
            window.resize(size(px(target + shadow), current.height));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_or_refused_requests_never_move_the_starting_width() {
        let now = Instant::now();
        let mut share = None;
        for (show, start, requested, actual) in
            [(false, 820., MIN_FRAME_WIDTH, 750.), (true, 1320., 1440., 1410.), (false, 1200., 968., 968.5)]
        {
            let mut widths = Widths::new(show, start, 0., 232., 232., share);
            for _ in 0..3 {
                assert_eq!(widths.target(show, 1440., now), Some(requested));
                assert!(widths.observe(actual, &mut share, now));
                assert_eq!(widths.target(!show, 1440., now), Some(start));
                assert!(widths.observe(start, &mut share, now));
            }
            assert_eq!(widths.target(show, 1440., now), Some(requested));
            assert_eq!(widths.target(!show, 1440., now + SETTLE), None, "no resize was granted");
        }
    }

    #[test]
    fn rapid_reversal_supersedes_the_pending_size_and_a_manual_resize_breaks_the_pair() {
        let now = Instant::now();
        let mut share = Some(0.25);
        let mut widths = Widths::new(false, 1200., 0., 300., 232., share);
        assert_eq!(widths.target(false, 1600., now), Some(900.));
        assert_eq!(widths.target(true, 1600., now), Some(1200.));
        assert!(widths.observe(900., &mut share, now));
        assert_eq!(share, Some(300. / 900.));
        assert!(widths.observe(1200., &mut share, now));
        assert_eq!(share, Some(0.25));
        assert!(!widths.observe(1100., &mut share, now));
        assert_eq!(share, Some(0.25));
    }
}
