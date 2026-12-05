//! Publish display-only terminal frames outside of the presenter draw.

use std::{collections::HashSet, time::Instant};

use gpui_kit::{App, Context, Window};

use super::{
    SurfaceKey, Workspace,
    presenters::{Identity, Presenter},
};

impl Workspace {
    fn repaint_owners(&self, blocks: &HashSet<String>) -> HashSet<SurfaceKey> {
        self.frame_owners().filter(|(block, _)| blocks.contains(*block)).map(|(_, surface)| surface).collect()
    }

    fn frame_owners(&self) -> impl Iterator<Item = (&str, SurfaceKey)> {
        let view = self.displayed.snapshot();
        let identity = Identity::new(self.incarnation(), self.endpoint(), self.shown_id());
        let main = self.main_tab_id();
        self.presenters.presented_blocks(&identity, view, main).into_iter().filter_map(|(block, owner)| match owner {
            Presenter::Main => Some((block, SurfaceKey::Main)),
            Presenter::Window(token) => {
                let key = SurfaceKey::Presenter(token);
                self.has_surface(key).then_some((block, key))
            }
        })
    }

    pub(super) fn finish_data_batch(&mut self, touched: &HashSet<String>, cx: &mut Context<Self>) {
        if self.parked_surfaces.is_empty() {
            cx.notify();
            return;
        }
        self.publish_parked_frames(|block, _| touched.contains(block));
        if self.presenters.has_pane_windows() {
            // A legacy mirror can supply an OSC title without a control event.
            for block in touched {
                self.sync_pane_window_title(block, cx);
            }
        }
        // Each stage borrows Workspace during drawing. A workspace notification
        // therefore invalidates all of them, including windows drawing no changed pane.
        for key in self.repaint_owners(touched) {
            self.redraw_surface(key, cx);
        }
    }

    pub(super) fn refresh_parked_frames(&mut self) {
        self.publish_parked_frames(|_, _| true);
    }

    fn publish_parked_frames(&mut self, include: impl Fn(&str, SurfaceKey) -> bool) {
        if self.parked_surfaces.is_empty() {
            return;
        }
        let blocks: Vec<_> = self
            .frame_owners()
            .filter(|(block, key)| *key != SurfaceKey::Main && include(block, *key))
            .map(|(block, _)| block.to_owned())
            .collect();
        let now_ms = crate::images::clock_ms(Instant::now());
        for block in blocks {
            self.terminals.refresh_display_frame(&block, now_ms);
        }
    }

    pub(crate) fn redraw_surface_images(&mut self, key: SurfaceKey, due: Instant, cx: &mut Context<Self>) {
        let Some(true) = self.with_surface(key, |ws| {
            if ws.surface.images_due != Some(due) {
                return false;
            }
            ws.surface.images_due = None;
            true
        }) else {
            return;
        };
        if key == SurfaceKey::Main && self.parked_surfaces.is_empty() {
            cx.notify();
        } else {
            self.publish_parked_frames(|_, owner| owner == key);
            self.redraw_surface(key, cx);
        }
    }

    pub(crate) fn animate_stage_window(&self, window: &Window) {
        if self.has_presenter_windows() {
            // Workspace is a draw dependency in both windows, not the owner of both animations.
            window.on_next_frame(|window, _| window.refresh());
        } else {
            window.request_animation_frame();
        }
    }

    pub(crate) fn redraw_entered_stage(&self, cx: &mut Context<Self>) {
        let key = self.surface.key;
        if key == SurfaceKey::Main && self.parked_surfaces.is_empty() {
            cx.notify();
        } else {
            self.redraw_surface(key, cx);
        }
    }

    fn redraw_surface(&self, key: SurfaceKey, cx: &mut App) {
        if let SurfaceKey::Presenter(token) = key
            && self.presenter_windows.notify(token, cx)
        {
            return;
        }
        let surface = if key == self.surface.key { Some(&self.surface) } else { self.parked_surfaces.get(&key) };
        if let Some(surface) = surface {
            let handle = surface.window_handle;
            if handle.update(cx, |_, window, _| window.refresh()).is_err() {
                // A pointer or key handler may already have the native window borrowed.
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.refresh());
                });
            }
        }
    }

    #[cfg(test)]
    pub(super) fn publish_test_parked_frame(&mut self, block: &str) {
        self.publish_parked_frames(|pane, _| pane == block);
    }
}
