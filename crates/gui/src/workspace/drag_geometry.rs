use std::collections::{HashMap, HashSet};

use gpui_kit::{App, Bounds, Pixels, Point, Window};
use rex_core::control;
use serde_json::Value;

use super::{Drag, Ordered, SurfaceKey, Workspace};
use crate::{
    drag_resize::{DragUpdate, Geometry, Gesture, Preview, Target},
    split::{Divider, Placement, place_stage_layer, place_stage_tab, place_window},
};

const PANE_WINDOW_RESIZE_NOTICE: &str = "Couldn’t confirm the resize. Check the divider before trying again.";

#[derive(Clone)]
pub(crate) struct GeometryCapture {
    generation: u64,
    window: String,
    target: Target,
    gesture: Gesture,
    pub grab: Point<Pixels>,
    pub area: Bounds<Pixels>,
    pub other_button_released: bool,
    pub drop_start_ratio: Option<f32>,
}

impl GeometryCapture {
    pub(crate) fn gesture(&self) -> &Gesture {
        &self.gesture
    }

    pub(crate) fn layer(&self) -> Option<&str> {
        match &self.target {
            Target::Layer(layer) => Some(layer),
            Target::Split { .. } => None,
        }
    }
}

#[derive(PartialEq)]
pub(super) struct StageFrame(Bounds<Pixels>, Bounds<Pixels>, f32);

impl StageFrame {
    fn of(window: &Window) -> Self {
        Self(window.bounds(), crate::chrome::visible_frame(window), window.scale_factor())
    }
}

#[derive(Default)]
pub(super) struct Previews {
    // The workspace clears the map when its attachment, session or tab changes.
    window: Option<String>,
    targets: HashMap<Target, Preview>,
    snap_once: HashSet<Target>,
}

fn confirmed_size_intent(preview: &Preview, target: &Target, canonical: &Placement) -> bool {
    preview.drop_size_intent
        && !preview.gesture.is_cancelled()
        && canonical
            .dividers
            .iter()
            .any(|divider| divider.has_target(target) && preview.geometry == Geometry::Ratio(f64::from(divider.ratio)))
}

impl Workspace {
    fn geometry_tab(&self) -> Option<(u64, &str)> {
        let id = self.stage_tab()?.id()?;
        let connection = if self.is_layer_stage() {
            self.stage_layer()?;
            self.presenters.is_active().then(|| self.forward_connection()).flatten()?
        } else {
            self.stage_shelf_tab(id)?.connection
        };
        (!self.was_destroyed() && self.last_direct_epoch() == connection).then_some((connection, id))
    }

    pub(crate) fn geometry_bounds_changed(&mut self, window: &Window) -> bool {
        if self.surface.stage_frame.as_ref().is_some_and(|frame| *frame != StageFrame::of(window)) {
            self.surface.stage_frame = None;
            let cancelled = self.cancel_tiled_drag() | self.cancel_geometry_capture();
            if cancelled {
                self.suppress_leading_window_resize(window);
            }
            return cancelled;
        }
        false
    }

    pub(crate) fn note_stage_frame(&mut self, window: &Window) {
        self.geometry_bounds_changed(window);
        self.surface.stage_frame = Some(StageFrame::of(window));
    }

    pub(crate) fn geometry_capture(&self, target: Target, grab: Point<Pixels>, cx: &App) -> Option<GeometryCapture> {
        if self.surface.stage_frame.is_none() || self.transfer_exit_pending(cx) {
            return None;
        }
        // Only the pending final can release the drop hold once its ratio is admitted.
        // Don't let another grab of this divider replace that intent.
        if self.holds_drop_size()
            && self.surface.drag_previews.targets.get(&target).is_some_and(|preview| preview.drop_size_intent)
        {
            return None;
        }
        let (generation, window) = self.geometry_tab()?;
        let authoritative = self.snapshot().window(window)?;
        if self.surface.stage_window.as_deref() != Some(window)
            || !self.geometry_placement(authoritative, &HashMap::new()).target_visible(&target)
        {
            return None;
        }
        Some(GeometryCapture {
            generation,
            window: window.to_owned(),
            target,
            gesture: Gesture::on_surface(self.surface.key, self.is_layer_stage()),
            grab,
            area: self.surface.stage_area,
            other_button_released: false,
            drop_start_ratio: None,
        })
    }

    pub(crate) fn geometry_capture_is_current(&self, capture: &GeometryCapture) -> bool {
        // Accepted views validate the captured target before another input event can use it.
        let layer = match &capture.target {
            Target::Layer(layer) | Target::Split { layer, .. } => layer,
        };
        self.geometry_tab() == Some((capture.generation, capture.window.as_str()))
            && self.surface.stage_area == capture.area
            && (!self.presenters.has_assignments()
                || (self.surface.stage_window.as_deref() == Some(&capture.window)
                    && if self.is_layer_stage() {
                        matches!(&capture.target, Target::Split { .. })
                            && self.stage_layer().is_some_and(|(id, _)| id == layer)
                    } else {
                        !self.stage_lent_layers(&capture.window).contains(layer.as_str())
                    }))
    }

    pub(crate) fn current_header_float(&self, capture: &GeometryCapture, block: &str) -> Option<crate::split::Float> {
        let tab = self.snapshot().window(&capture.window)?;
        self.geometry_placement(tab, &HashMap::new())
            .floats
            .into_iter()
            .find(|card| Some(card.layer.as_str()) == capture.layer() && card.blocks.iter().any(|b| b == block))
    }

    pub(crate) fn has_geometry_sample(&self, capture: &GeometryCapture) -> bool {
        self.surface
            .drag_previews
            .targets
            .get(&capture.target)
            .is_some_and(|preview| preview.gesture == capture.gesture)
    }

    pub(crate) fn geometry_previews(&self) -> &HashMap<Target, Preview> {
        &self.surface.drag_previews.targets
    }

    pub(crate) fn geometry_previews_on(&self, tab: &str) -> Option<&HashMap<Target, Preview>> {
        (self.surface.drag_previews.window.as_deref() == Some(tab)).then(|| self.geometry_previews())
    }

    pub(crate) fn held_float_move_on(&self, tab: &str) -> Option<(&str, [f64; 4])> {
        self.held_float_move().filter(|_| {
            self.surface.drag.as_ref().and_then(Drag::geometry_capture).is_some_and(|capture| capture.window == tab)
        })
    }

    pub(crate) fn held_float_move(&self) -> Option<(&str, [f64; 4])> {
        let Drag::Float { header: Some(header), capture, .. } = self.surface.drag.as_ref()? else { return None };
        let Target::Layer(layer) = &capture.target else { return None };
        Some((layer, header.preview?))
    }

    pub(crate) fn held_float_affects_pane(&self, placement: &Placement, block: &str) -> bool {
        self.held_float_move()
            .is_some_and(|(layer, _)| placement.float_of(block).is_some_and(|card| card.layer == layer))
    }

    pub(crate) fn geometry_affects_pane(&self, placement: &Placement, block: &str) -> bool {
        self.held_float_affects_pane(placement, block)
            || self
                .surface
                .drag_previews
                .targets
                .keys()
                .chain(&self.surface.drag_previews.snap_once)
                .any(|target| placement.target_affects_pane(target, block))
    }

    pub(crate) fn layer_divider_size_pending(&self, placement: &Placement, block: &str) -> bool {
        // The pointer can pause longer than the resize debounce. Keep the
        // preview local until the final ratio has made it into an admitted view.
        self.is_layer_stage()
            && self.surface.drag_previews.targets.keys().any(|target| placement.target_affects_pane(target, block))
    }

    pub(crate) fn finish_geometry_layout(&mut self) {
        self.surface.drag_previews.snap_once.clear();
        if self.surface.drag_previews.targets.is_empty() {
            self.surface.drag_previews.window = None;
        }
    }

    pub(crate) fn update_geometry_preview(
        &mut self,
        capture: &GeometryCapture,
        geometry: Option<Geometry>,
        released: bool,
    ) -> bool {
        let (Some(geometry), Some(tx)) = (geometry, &self.ordered_tx) else { return false };
        if capture.gesture.is_cancelled() {
            return false;
        }
        self.surface.drag_previews.window.get_or_insert_with(|| capture.window.clone());
        let preview = self
            .surface
            .drag_previews
            .targets
            .entry(capture.target.clone())
            .or_insert_with(|| Preview::new(capture.gesture.clone(), geometry));
        if preview.gesture != capture.gesture {
            *preview = Preview::new(capture.gesture.clone(), geometry);
        }
        let serial = tx.serial();
        let changed = preview.geometry != geometry;
        preview.geometry = geometry;
        preview.released = released;
        preview.drop_size_intent =
            released && capture.drop_start_ratio.is_some_and(|start| geometry != Geometry::Ratio(f64::from(start)));
        if preview.should_submit(serial) {
            let sample = preview.submission.as_ref().map_or(1, |last| last.sample + 1);
            let update = DragUpdate {
                generation: capture.generation,
                session: self.shown_id().to_owned(),
                window: capture.window.clone(),
                target: capture.target.clone(),
                gesture: capture.gesture.clone(),
                sample,
                geometry,
            };
            if tx.send(Ordered::DragResize(update)).is_ok() {
                self.surface.drag_previews.targets.get_mut(&capture.target).unwrap().submitted(sample, tx.serial());
                return true;
            }
            // A worker failure racing this sample will clear the gesture via its tagged result.
            if !capture.gesture.is_cancelled() {
                self.cancel_geometry_capture();
                self.surface.drag_previews.targets.remove(&capture.target);
            }
            return true;
        }
        if released {
            self.advance_geometry_preview(&capture.target);
        }
        changed
    }

    pub(super) fn escape_float_header_drag(&mut self) -> bool {
        let Some(Drag::Float { header: Some(_), capture, .. }) = &self.surface.drag else { return false };
        self.suppress_left_drag_release(capture.other_button_released);
        self.cancel_geometry_capture()
    }

    pub(crate) fn cancel_geometry_capture(&mut self) -> bool {
        let Some(capture) = self.surface.drag.as_ref().and_then(Drag::geometry_capture) else { return false };
        if let Some(tx) = &self.ordered_tx {
            tx.cancel_drag(&capture.gesture);
        } else {
            capture.gesture.cancel();
        }
        if self.has_geometry_sample(capture) {
            self.surface.drag_previews.targets.remove(&capture.target);
        }
        if self.held_float_move().is_some() {
            self.surface.drag_previews.snap_once.insert(capture.target.clone());
        }
        self.surface.drag = None;
        true
    }

    pub(super) fn clear_geometry_drags(&mut self) {
        // Close the tiled-navigation gates before locking the resize queue, so a
        // hover preflight that finishes meanwhile cannot still send its focus change.
        self.for_each_surface(|ws| ws.cancel_tiled_navigation());
        if let Some(tx) = &self.ordered_tx {
            tx.cancel_drags();
        }
        self.for_each_surface(|ws| {
            ws.cancel_geometry_capture();
            for preview in ws.surface.drag_previews.targets.values() {
                preview.gesture.cancel();
            }
            ws.surface.drag_previews = Previews::default();
        });
    }

    // Retiring one window must not cancel another window's queued resize.
    pub(super) fn cancel_surface_geometry_drags(&mut self) {
        self.cancel_geometry_capture();
        for preview in self.surface.drag_previews.targets.values() {
            if let Some(tx) = &self.ordered_tx {
                tx.cancel_drag(&preview.gesture);
            } else {
                preview.gesture.cancel();
            }
        }
    }

    pub(super) fn reconcile_geometry_previews(&mut self) {
        self.discard_invalid_queued_drags();
        let capture = self.surface.drag.as_ref().and_then(Drag::geometry_capture);
        let old_window =
            self.surface.drag_previews.window.as_deref().or(capture.map(|capture| capture.window.as_str()));
        let Some(old_window) = old_window else { return };
        let current_tab = self.geometry_tab().is_some_and(|(_, window)| window == old_window);
        let canonical = self
            .snapshot()
            .window(old_window)
            .map(|window| self.geometry_placement(window, &HashMap::new()))
            .unwrap_or_default();
        if capture.is_some_and(|capture| {
            !current_tab || !canonical.target_visible(&capture.target) || matches!(
                &self.surface.drag,
                Some(Drag::Float { header: Some(header), .. })
                    if canonical.float_of(&header.block).is_none_or(|card| Some(card.layer.as_str()) != capture.layer())
            )
        }) {
            self.cancel_geometry_capture();
        }
        let floor = self.view_floor();
        let previews = &mut self.surface.drag_previews;
        let mut release_drop_hold = false;
        previews.targets.retain(|target, preview| {
            if !canonical.target_visible(target) {
                if let Some(tx) = &self.ordered_tx {
                    tx.cancel_drag(&preview.gesture);
                }
                return false;
            }
            if !current_tab {
                // The final resize was ordered before the user left the tab. Keep the job, not the projection.
                return false;
            }
            if preview.ready(floor) {
                release_drop_hold |= confirmed_size_intent(preview, target, &canonical);
                previews.snap_once.insert(target.clone());
                return false;
            }
            true
        });
        if !current_tab {
            *previews = Previews::default();
        }
        if release_drop_hold {
            self.release_drop_size_hold();
        }
        self.validate_divider_parent();
    }

    fn discard_invalid_queued_drags(&self) {
        let Some(tx) = &self.ordered_tx else { return };
        let view = self.snapshot();
        let gap = self.gap();
        let mut placements = HashMap::new();
        // A resize RPC doesn't carry the original window/layer for a split. Keep
        // validating queued finals even after navigation has hidden their previews.
        tx.retain_drags(|update| {
            if update.gesture.surface != self.surface.key {
                return true;
            }
            if update.session != self.shown_id() || update.generation != self.accepted_epoch() {
                return false;
            }
            if self.is_layer_stage() {
                return view
                    .window(&update.window)
                    .is_some_and(|tab| self.geometry_placement(tab, &HashMap::new()).target_visible(&update.target));
            }
            let layer = match &update.target {
                Target::Layer(layer) | Target::Split { layer, .. } => layer,
            };
            if self.presenters.has_assignments() && self.stage_lent_layers(&update.window).contains(layer.as_str()) {
                return false;
            }
            placements
                .entry(update.window.clone())
                .or_insert_with(|| {
                    view.window(&update.window)
                        .map(|w| place_window(w.raw(), self.surface.stage_area, gap))
                        .unwrap_or_default()
                })
                .target_visible(&update.target)
        });
    }

    fn geometry_placement(&self, tab: rex_core::view::Window<'_>, previews: &HashMap<Target, Preview>) -> Placement {
        if self.is_layer_stage() {
            return self.stage_layer().map_or_else(Placement::default, |(layer, layout)| {
                place_stage_layer(layer, layout, self.surface.stage_area, self.gap(), previews)
            });
        }
        let lent = tab.id().map_or_else(HashSet::new, |tab| self.stage_lent_layers(tab));
        place_stage_tab(tab, self.surface.stage_area, self.gap(), previews, &lent, None)
    }

    pub(crate) fn current_divider(&self, divider: &Divider, target: &Target) -> Option<Divider> {
        let window = self.stage_tab()?;
        let empty = HashMap::new();
        let previews = if self.presenters.has_assignments() {
            self.geometry_previews_on(window.id()?).unwrap_or(&empty)
        } else {
            self.geometry_previews()
        };
        self.geometry_placement(window, previews).dividers.into_iter().find(|current| {
            current.has_target(target)
                && (current.start - divider.start).abs() < 0.01
                && (current.len - divider.len).abs() < 0.01
        })
    }

    fn validate_divider_parent(&mut self) {
        if let Some(Drag::Divider { divider, capture, .. }) = &self.surface.drag
            && self.current_divider(divider, &capture.target).is_none()
        {
            self.cancel_geometry_capture();
        }
    }

    fn advance_geometry_preview(&mut self, target: &Target) {
        let floor = self.view_floor();
        let Some(preview) = self.surface.drag_previews.targets.get_mut(target) else { return };
        if preview.ready(floor) {
            let preview = self.surface.drag_previews.targets.remove(target).unwrap();
            if preview.drop_size_intent
                && let Some(tab) = self.stage_tab()
                && confirmed_size_intent(&preview, target, &self.geometry_placement(tab, &HashMap::new()))
            {
                self.release_drop_size_hold();
            }
            self.surface.drag_previews.snap_once.insert(target.clone());
            self.validate_divider_parent();
        } else if let Some((sample, _)) = preview.request_read(floor) {
            let (gesture, geometry) = (preview.gesture.clone(), preview.geometry);
            let Some(window) = self.surface.drag_previews.window.clone() else { return };
            let update = DragUpdate {
                generation: self.accepted_epoch(),
                session: self.shown_id().to_owned(),
                window,
                target: target.clone(),
                gesture,
                sample,
                geometry,
            };
            self.read_shown_view(Some(update));
        }
    }

    fn drag_result_is_current(&self, control_id: u64, update: &DragUpdate) -> bool {
        control_id == self.incarnation()
            && update.session == self.shown_id()
            && self.geometry_tab() == Some((update.generation, update.window.as_str()))
    }

    pub(super) fn on_drag_resize_result(
        &mut self,
        control_id: u64,
        update: DragUpdate,
        result: anyhow::Result<u64>,
        unanswered_notice: Option<String>,
    ) {
        let key = update.gesture.surface;
        if update.gesture.layer_stage
            && let SurfaceKey::Presenter(token) = key
            && !self.has_surface(key)
            && control_id == self.incarnation()
            && update.session == self.shown_id()
            && self.current_control(update.generation)
            && result.as_ref().is_err_and(control::is_unanswered)
        {
            self.pane_window_notice(token, PANE_WINDOW_RESIZE_NOTICE, true);
            self.refresh_view();
            return;
        }
        self.with_surface(key, |ws| {
            ws.apply_drag_resize_result(control_id, update, result, unanswered_notice);
        });
    }

    fn apply_drag_resize_result(
        &mut self,
        control_id: u64,
        update: DragUpdate,
        result: anyhow::Result<u64>,
        unanswered_notice: Option<String>,
    ) {
        if !self.drag_result_is_current(control_id, &update) {
            return;
        }
        let preview =
            self.surface.drag_previews.targets.get_mut(&update.target).filter(|p| p.gesture == update.gesture);
        match result {
            Ok(revision) => {
                if preview.is_some_and(|p| p.acknowledge(&update.gesture, update.sample, revision)) {
                    self.advance_geometry_preview(&update.target);
                }
            }
            Err(error) => {
                let unanswered = control::is_unanswered(&error);
                let owns_preview = preview.is_some();
                if owns_preview {
                    self.surface.drag_previews.targets.remove(&update.target);
                    if self
                        .surface
                        .drag
                        .as_ref()
                        .and_then(Drag::geometry_capture)
                        .is_some_and(|c| c.gesture == update.gesture)
                    {
                        self.surface.drag = None;
                    }
                    if self.is_layer_stage() {
                        self.surface.pane_window_notice = Some(PANE_WINDOW_RESIZE_NOTICE);
                    } else if let Some(notice) = unanswered_notice {
                        self.toast(notice, true);
                    } else if !unanswered {
                        self.toast(format!("Couldn't resize the pane: {error:#}"), true);
                    }
                    self.validate_divider_parent();
                }
                // A cancelled gesture may still have changed the server's geometry.
                if unanswered || owns_preview {
                    self.refresh_view();
                }
            }
        }
    }

    pub(super) fn on_drag_view_result(
        &mut self,
        control_id: u64,
        update: DragUpdate,
        result: anyhow::Result<Value>,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        let key = update.gesture.surface;
        if !self.has_surface(key) || control_id != self.incarnation() || !self.current_control(update.generation) {
            return;
        }
        // View admission belongs to the workspace, not to the gesture's surface.
        let failure = match result {
            Ok(view) => {
                self.on_front_view(view, cx);
                "the view did not include the resize".to_owned()
            }
            Err(error) => format!("{error:#}"),
        };
        self.with_surface(key, |ws| {
            if ws.drag_result_is_current(control_id, &update)
                && ws
                    .surface
                    .drag_previews
                    .targets
                    .get(&update.target)
                    .is_some_and(|preview| preview.released && preview.matches(&update.gesture, update.sample))
            {
                ws.surface.drag_previews.targets.remove(&update.target);
                ws.validate_divider_parent();
                if ws.is_layer_stage() {
                    ws.surface.pane_window_notice = Some(PANE_WINDOW_RESIZE_NOTICE);
                } else {
                    ws.toast(format!("Couldn't confirm the pane resize: {failure}"), true);
                }
            }
        });
    }
}
