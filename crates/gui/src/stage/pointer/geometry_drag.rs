use super::*;

impl Workspace {
    pub(super) fn start_divider_drag(&mut self, divider: Divider, grab: Point<Pixels>, cx: &App) {
        let target = divider.target();
        // The accepted view may have moved the parent since the hitbox was painted.
        let Some(current) = self.current_divider(&divider, &target) else { return };
        let Some(mut capture) = self.geometry_capture(target, grab, cx) else { return };
        capture.drop_start_ratio = self.holds_drop_size().then_some(current.ratio);
        let inset = header::tiled_inset(self.settings.pane_headers);
        let minimum = self.surface.metrics.as_ref().map_or(60.0, |m| {
            let (width, height) = m.min_pane_size(inset);
            if divider.is_vertical_line() { width } else { height }
        });
        self.surface.drag = Some(Drag::Divider { divider, gap: self.gap(), minimum, capture });
    }

    pub(super) fn sample_geometry_drag(&mut self, at: Point<Pixels>, released: bool, cx: &mut Context<Self>) {
        let Some(capture) = self.surface.drag.as_ref().and_then(Drag::geometry_capture).cloned() else { return };
        if !self.geometry_capture_is_current(&capture) {
            self.cancel_geometry_capture();
            self.redraw_entered_stage(cx);
            return;
        }
        if released {
            self.surface.header_press = None;
        }
        let sampled = self.has_geometry_sample(&capture);
        let geometry = match &self.surface.drag {
            Some(Drag::Float { start, action, header, .. }) => {
                let sampled = header.as_ref().map_or(sampled, |header| !released && header.preview.is_some());
                float_geometry(*start, capture.area, capture.grab, at, *action, sampled)
            }
            Some(Drag::Divider { divider, gap, minimum, .. }) => {
                if sampled {
                    let at_grab =
                        if divider.is_vertical_line() { at.x == capture.grab.x } else { at.y == capture.grab.y };
                    if let Some(ratio) = capture.drop_start_ratio.filter(|_| at_grab) {
                        // A round trip must not turn pixel rounding at the grab into sizing intent.
                        Some(crate::drag_resize::Geometry::Ratio(f64::from(ratio)))
                    } else {
                        divider_geometry(divider, capture.grab, at, *gap, *minimum, true)
                    }
                } else {
                    // A view can change the ratio without changing the captured parent.
                    let Some(current) = self.current_divider(divider, &divider.target()) else {
                        self.cancel_geometry_capture();
                        self.redraw_entered_stage(cx);
                        return;
                    };
                    divider_geometry(&current, capture.grab, at, *gap, *minimum, false)
                }
            }
            _ => unreachable!("only geometry drags have this capture"),
        };
        if let Some(Drag::Float { header: Some(header), .. }) = &mut self.surface.drag {
            if !released {
                if let Some(crate::drag_resize::Geometry::BoundsFractions(bounds)) = geometry
                    && header.preview.replace(bounds) != Some(bounds)
                {
                    self.redraw_entered_stage(cx);
                }
                return;
            }
            if geometry.is_none() {
                self.cancel_geometry_capture();
                self.redraw_entered_stage(cx);
                return;
            }
        }
        if released {
            self.surface.drag = None;
        }
        if self.update_geometry_preview(&capture, geometry, released) || released {
            self.redraw_entered_stage(cx);
        }
    }

    pub(super) fn release_geometry_drag(&mut self, ev: &MouseUpEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        if ev.button != MouseButton::Left || self.surface.drag.as_ref().and_then(Drag::geometry_capture).is_none() {
            return false;
        }
        if self.geometry_bounds_changed(window) {
            return true;
        }
        if let Some(Drag::Float { header: Some(header), capture, .. }) = &self.surface.drag {
            let release = float_header_release(capture.gesture(), ev.position, crate::chrome::visible_frame(window));
            if release.is_none()
                || !self.geometry_capture_is_current(capture)
                || self.current_header_float(capture, &header.block).is_none()
            {
                self.cancel_geometry_capture();
                self.redraw_entered_stage(cx);
                return true;
            }
            let main = self.stage_input_in(window);
            if release == Some(FloatHeaderRelease::Outside) && main {
                let (capture, header) = (capture.clone(), header.clone());
                // Discard the local move. The starting wire bounds were never overwritten.
                self.cancel_geometry_capture();
                self.show_dragged_pane_window(&capture, &header, ev.position, window, cx);
                self.redraw_entered_stage(cx);
            } else {
                if main {
                    let block = header.block.clone();
                    self.focus_pane(&block, cx);
                }
                self.sample_geometry_drag(ev.position, true, cx);
            }
        } else {
            self.sample_geometry_drag(ev.position, true, cx);
        }
        true
    }
}
