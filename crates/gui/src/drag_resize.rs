//! Local geometry and ordered receipts for pointer resizes.

use std::sync::{Arc, Mutex};

use gpui_kit::{Bounds, Pixels, Point};
use serde_json::{Value, json};

use crate::{float_resize::FloatDrag, split::Divider, workspace::SurfaceKey};

#[derive(Clone, Debug, Default)]
pub struct Gesture {
    cancelled: Arc<Mutex<bool>>,
    pub(crate) surface: SurfaceKey,
    pub(crate) layer_stage: bool,
}

impl Gesture {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn on_surface(surface: SurfaceKey, layer_stage: bool) -> Self {
        Self { surface, layer_stage, ..Self::default() }
    }

    pub fn cancel(&self) {
        *self.cancelled.lock().unwrap() = true;
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.lock().unwrap()
    }

    /// Serialize the cancellation check with synchronous submission, not with the reply wait.
    pub(crate) fn submit_if_live<T>(&self, submit: impl FnOnce() -> T) -> Option<T> {
        let cancelled = self.cancelled.lock().unwrap();
        (!*cancelled).then(submit)
    }
}

impl PartialEq for Gesture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cancelled, &other.cancelled)
    }
}

impl Eq for Gesture {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FloatHeaderRelease {
    Inside,
    Outside,
}

pub(crate) fn float_header_release(
    gesture: &Gesture,
    position: Point<Pixels>,
    visible_frame: Bounds<Pixels>,
) -> Option<FloatHeaderRelease> {
    // The tab drag's containment test alone can treat unusable geometry as outside.
    // Reject it here so it cannot qualify for drag-out.
    if gesture.is_cancelled()
        || visible_frame.is_empty()
        || !position.x.as_f32().is_finite()
        || !position.y.as_f32().is_finite()
    {
        return None;
    }
    Some(if visible_frame.contains(&position) { FloatHeaderRelease::Inside } else { FloatHeaderRelease::Outside })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Layer(String),
    Split { layer: String, direction: &'static str, before: String, after: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Geometry {
    BoundsFractions([f64; 4]),
    Ratio(f64),
}

#[derive(Clone, Debug)]
pub struct DragUpdate {
    pub generation: u64,
    pub session: String,
    pub window: String,
    pub target: Target,
    pub gesture: Gesture,
    pub sample: u64,
    pub geometry: Geometry,
}

impl DragUpdate {
    pub fn request(&self) -> (&'static str, Value) {
        match (&self.target, self.geometry) {
            (Target::Layer(layer), Geometry::BoundsFractions(bounds)) => {
                ("session.resize_layer", json!({"session_id": self.session, "layer_id": layer, "bounds": bounds}))
            }
            (Target::Split { direction, before, after, .. }, Geometry::Ratio(ratio)) => (
                "session.resize_pane",
                json!({"session_id": self.session, "direction": direction, "before_block_id": before, "after_block_id": after, "ratio": ratio}),
            ),
            _ => unreachable!("drag geometry must match its target"),
        }
    }
}

#[derive(Debug)]
pub struct Submission {
    pub sample: u64,
    pub geometry: Geometry,
    pub serial: u64,
    pub revision: Option<u64>,
    pub read_requested: bool,
}

#[derive(Debug)]
pub struct Preview {
    pub gesture: Gesture,
    pub geometry: Geometry,
    pub released: bool,
    pub(crate) drop_size_intent: bool,
    pub submission: Option<Submission>,
}

impl Preview {
    pub fn new(gesture: Gesture, geometry: Geometry) -> Self {
        Self { gesture, geometry, released: false, drop_size_intent: false, submission: None }
    }

    /// `serial` is the last enqueue's serial, not the serial of the prospective submission.
    pub fn should_submit(&self, serial: u64) -> bool {
        if self.gesture.is_cancelled() {
            return false;
        }
        let Some(last) = &self.submission else { return true };
        if self.released {
            return self.geometry != last.geometry || serial != last.serial;
        }
        match (self.geometry, last.geometry) {
            (Geometry::Ratio(now), Geometry::Ratio(then)) => (now - then).abs() > 0.001,
            _ => self.geometry != last.geometry,
        }
    }

    pub fn submitted(&mut self, sample: u64, serial: u64) {
        self.submission =
            Some(Submission { sample, geometry: self.geometry, serial, revision: None, read_requested: false });
    }

    pub fn matches(&self, gesture: &Gesture, sample: u64) -> bool {
        self.gesture == *gesture && self.submission.as_ref().is_some_and(|last| last.sample == sample)
    }

    pub fn acknowledge(&mut self, gesture: &Gesture, sample: u64, revision: u64) -> bool {
        if !self.matches(gesture, sample) {
            return false;
        }
        if let Some(last) = &mut self.submission {
            last.revision = Some(revision);
        }
        true
    }

    fn final_submission(&self) -> Option<&Submission> {
        self.submission.as_ref().filter(|last| self.released && last.geometry == self.geometry)
    }

    pub fn ready(&self, accepted_revision: u64) -> bool {
        self.final_submission().and_then(|last| last.revision).is_some_and(|revision| accepted_revision >= revision)
    }

    pub fn request_read(&mut self, accepted_revision: u64) -> Option<(u64, u64)> {
        let last = self.final_submission()?;
        let revision = last.revision?;
        if accepted_revision >= revision || last.read_requested {
            return None;
        }
        let last = self.submission.as_mut()?;
        last.read_requested = true;
        Some((last.sample, revision))
    }
}

const FLOAT_MIN_W: f64 = 180.0;
const FLOAT_MIN_H: f64 = 110.0;

fn float_minimums(width: f64, height: f64) -> [f64; 2] {
    [(FLOAT_MIN_W / width).min(1.0), (FLOAT_MIN_H / height).min(1.0)]
}

fn valid_axis(origin: f64, extent: f64, minimum: f64) -> bool {
    origin >= 0.0 && extent >= minimum && origin + extent <= 1.0
}

pub fn float_drag_start(
    mut wire: [f64; 4],
    drawn: Bounds<Pixels>,
    area: Bounds<Pixels>,
    animation_target: Option<Bounds<Pixels>>,
) -> [f64; 4] {
    let pixels = |value: Pixels| f64::from(value.as_f32());
    let (width, height) = (pixels(area.size.width), pixels(area.size.height));
    let local = drawn.origin - area.origin;
    let visible = [local.x, local.y, drawn.size.width, drawn.size.height];
    let offset = animation_target.map(|target| {
        let shift = drawn.origin - target.origin;
        [shift.x, shift.y, drawn.size.width - target.size.width, drawn.size.height - target.size.height]
    });
    for (axis, (length, minimum)) in [width, height].into_iter().zip(float_minimums(width, height)).enumerate() {
        let extent = axis + 2;
        if !valid_axis(wire[axis], wire[extent], minimum) {
            // The wire axis may include pixels the user can't see. Let the drag
            // clamp the visible axis rather than moving or resizing the hidden part.
            wire[axis] = pixels(visible[axis]) / length;
            wire[extent] = pixels(visible[extent]) / length;
        } else if let Some(offset) = offset {
            // A move can grab a card before it reaches its animation target.
            wire[axis] += pixels(offset[axis]) / length;
            wire[extent] += pixels(offset[extent]) / length;
        }
    }
    wire
}

/// `started` means this gesture already changed the preview. A stationary tap doesn't create one.
pub fn float_geometry(
    start: [f64; 4],
    area: Bounds<Pixels>,
    grab: Point<Pixels>,
    position: Point<Pixels>,
    action: FloatDrag,
    started: bool,
) -> Option<Geometry> {
    if area.is_empty() || (!started && position == grab) {
        return None;
    }
    // Only convert the pointer delta. Round trips through drawn pixels would
    // perturb fixed edges and lose the exact bounds when returning to the grab.
    let delta = position - grab;
    let (width, height) = (f64::from(area.size.width.as_f32()), f64::from(area.size.height.as_f32()));
    let (dx, dy) = (f64::from(delta.x.as_f32()) / width, f64::from(delta.y.as_f32()) / height);
    let [min_w, min_h] = float_minimums(width, height);
    let [x, y, w, h] = start;
    let ((x, w), (y, h)) = match action {
        FloatDrag::Move => (move_axis(x, w, dx, min_w), move_axis(y, h, dy, min_h)),
        FloatDrag::Resize(handle) => {
            let dx = if handle.left() || handle.right() { dx } else { 0.0 };
            let dy = if handle.top() || handle.bottom() { dy } else { 0.0 };
            if !started && dx == 0.0 && dy == 0.0 {
                return None;
            }
            (resize_axis(x, w, dx, min_w, handle.left()), resize_axis(y, h, dy, min_h, handle.top()))
        }
    };
    let bounds = [x, y, w, h];
    (started || bounds != start).then_some(Geometry::BoundsFractions(bounds))
}

fn move_axis(origin: f64, extent: f64, delta: f64, minimum: f64) -> (f64, f64) {
    let extent = extent.clamp(minimum, 1.0);
    let limit = 1.0 - extent;
    let origin = (origin.clamp(0.0, limit) + delta).clamp(0.0, limit);
    (origin, extent)
}

fn resize_axis(mut origin: f64, mut extent: f64, delta: f64, minimum: f64, leading: bool) -> (f64, f64) {
    if !valid_axis(origin, extent, minimum) {
        origin = origin.clamp(0.0, 1.0 - minimum);
        extent = extent.clamp(minimum, (1.0 - origin).max(minimum));
    }
    if delta == 0.0 {
        return (origin, extent);
    }
    if leading {
        let far = origin + extent;
        let resized = (extent - delta).clamp(minimum, far);
        (if resized == extent { origin } else { far - resized }, resized)
    } else {
        (origin, (extent + delta).clamp(minimum, (1.0 - origin).max(extent)))
    }
}

pub fn divider_geometry(
    divider: &Divider,
    grab: Point<Pixels>,
    position: Point<Pixels>,
    gap: f32,
    minimum: f32,
    started: bool,
) -> Option<Geometry> {
    let along = |p: Point<Pixels>| if divider.is_vertical_line() { p.x } else { p.y };
    if !started && along(position) == along(grab) {
        return None;
    }
    let ratio = divider.ratio_at(along(position).as_f32(), gap, minimum);
    (started || ratio != f64::from(divider.ratio)).then_some(Geometry::Ratio(ratio))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};

    use super::*;
    use crate::float_resize::Handle::{self, *};

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn float_header_release_uses_all_four_window_edges() {
        let gesture = Gesture::new();
        let frame = rect(0.0, 0.0, 800.0, 600.0);
        let release = |x, y| float_header_release(&gesture, point(px(x), px(y)), frame);
        assert_eq!(release(400.0, 300.0), Some(FloatHeaderRelease::Inside));
        for (x, y) in [(-2.0, 300.0), (802.0, 300.0), (400.0, -2.0), (400.0, 602.0)] {
            assert_eq!(release(x, y), Some(FloatHeaderRelease::Outside), "{x}, {y}");
        }
    }

    #[test]
    fn float_header_release_uses_the_visible_frame_with_or_without_a_shadow() {
        use crate::chrome::{client_frame_insets, inset_frame};
        use gpui_kit::{Decorations, Tiling};

        let gesture = Gesture::new();
        for (decorations, has_shadow) in
            [(Decorations::Server, false), (Decorations::Client { tiling: Tiling::default() }, true)]
        {
            let viewport = size(px(800.0), px(600.0));
            let frame = inset_frame(viewport, client_frame_insets(decorations));
            let center = frame.center();
            let classify = |x, y| float_header_release(&gesture, point(x, y), frame);
            for (x, y) in [
                (frame.right() + px(2.0), center.y),
                (frame.left() - px(2.0), center.y),
                (center.x, frame.top() - px(2.0)),
            ] {
                assert_eq!(classify(x, y), Some(FloatHeaderRelease::Outside));
            }
            for (x, y) in [(viewport.width - px(2.0), center.y), (px(2.0), center.y), (center.x, px(2.0))] {
                assert_eq!(
                    classify(x, y),
                    Some(if has_shadow { FloatHeaderRelease::Outside } else { FloatHeaderRelease::Inside })
                );
            }
        }
    }

    #[test]
    fn float_header_release_after_cancellation_is_ignored() {
        // A late release must be ignored regardless of what caused cancellation:
        // Escape, loss of activation, or an invalidated capture.
        let gesture = Gesture::new();
        gesture.cancel();
        let frame = rect(0.0, 0.0, 800.0, 600.0);
        assert_eq!(float_header_release(&gesture, point(px(802.0), px(300.0)), frame), None);
    }

    #[test]
    fn float_header_release_without_a_usable_position_is_ignored() {
        let gesture = Gesture::new();
        let frame = rect(0.0, 0.0, 800.0, 600.0);
        for position in [point(px(f32::NAN), px(300.0)), point(px(400.0), px(f32::INFINITY))] {
            assert_eq!(float_header_release(&gesture, position, frame), None);
        }
    }

    fn assert_bounds(sample: Option<Geometry>, expected: [f64; 4], handle: Handle) {
        let Some(Geometry::BoundsFractions(got)) = sample else { panic!("missing resize for {handle:?}") };
        for (got, expected) in got.into_iter().zip(expected) {
            assert!((got - expected).abs() < 1e-12, "{handle:?}: expected {expected}, got {got}");
        }
    }

    #[test]
    fn float_handles_clamp_only_the_grabbed_edges() {
        let area = rect(20.0, 40.0, 1000.0, 500.0);
        let start = rect(220.0, 140.0, 400.0, 250.0);
        let bounds = [0.2, 0.2, 0.4, 0.5];
        for (handle, signs, minimum, maximum) in [
            (Left, (-1., 0.), [0.42, 0.2, 0.18, 0.5], [0., 0.2, 0.6, 0.5]),
            (Right, (1., 0.), [0.2, 0.2, 0.18, 0.5], [0.2, 0.2, 0.8, 0.5]),
            (Top, (0., -1.), [0.2, 0.48, 0.4, 0.22], [0.2, 0., 0.4, 0.7]),
            (Bottom, (0., 1.), [0.2, 0.2, 0.4, 0.22], [0.2, 0.2, 0.4, 0.8]),
            (TopLeft, (-1., -1.), [0.42, 0.48, 0.18, 0.22], [0., 0., 0.6, 0.7]),
            (TopRight, (1., -1.), [0.2, 0.48, 0.18, 0.22], [0.2, 0., 0.8, 0.7]),
            (BottomLeft, (-1., 1.), [0.42, 0.2, 0.18, 0.22], [0., 0.2, 0.6, 0.8]),
            (BottomRight, (1., 1.), [0.2, 0.2, 0.18, 0.22], [0.2, 0.2, 0.8, 0.8]),
        ] {
            let (x, y): (f32, f32) = signs;
            let grab =
                start.center() + point((start.size.width / 2.0 - px(2.0)) * x, (start.size.height / 2.0 - px(2.0)) * y);
            let sample = |dx, dy, started| {
                float_geometry(bounds, area, grab, grab + point(px(dx), px(dy)), FloatDrag::Resize(handle), started)
            };
            let across = |sign: f32| if sign == 0.0 { 100.0 } else { sign * 2000.0 };
            assert_eq!(sample(0.0, 0.0, false), None, "{handle:?}");
            assert_bounds(sample(-across(x), -across(y), false), minimum, handle);
            assert_bounds(sample(across(x), across(y), false), maximum, handle);
            assert_eq!(sample(0.0, 0.0, true), Some(Geometry::BoundsFractions(bounds)), "{handle:?}");
            if x == 0.0 || y == 0.0 {
                assert_eq!(sample((1.0 - x.abs()) * 100.0, (1.0 - y.abs()) * 100.0, false), None, "{handle:?}");
            }
        }
    }

    #[test]
    fn float_resize_preserves_the_fixed_corner_in_wire_fractions() {
        let area = rect(23.0, 47.0, 1247.0, 683.0);
        let start = [0.1637894321, 0.2072371234, 0.4119876543, 0.4701234567];
        let grab = point(px(227.25), px(188.5));
        let action = FloatDrag::Resize(TopLeft);
        let edges = |dx, dy| {
            let Some(Geometry::BoundsFractions([x, y, w, h])) =
                float_geometry(start, area, grab, grab + point(px(dx), px(dy)), action, false)
            else {
                panic!("expected a resize sample");
            };
            [x + w, y + h]
        };
        let [right, bottom] = [start[0] + start[2], start[1] + start[3]];
        for [x, y] in [edges(-23.0, -27.0), edges(41.5, 33.25), edges(2000.0, 2000.0), edges(-2000.0, -2000.0)] {
            assert!((x - right).abs() < 1e-12, "fixed right edge moved: {right} -> {x}");
            assert!((y - bottom).abs() < 1e-12, "fixed bottom edge moved: {bottom} -> {y}");
        }
    }

    #[test]
    fn moving_a_float_on_a_wide_stage_preserves_its_resized_width() {
        let area = rect(20.0, 40.0, 8000.0, 500.0);
        let start = [0.025, 0.2, 0.05, 0.5];
        let grab = point(px(220.0), px(140.0));
        let resized =
            float_geometry(start, area, grab, grab + point(px(800.0), px(0.0)), FloatDrag::Resize(Left), false);
        assert_bounds(resized, [0.0525, 0.2, 0.0225, 0.5], Left);
        let Some(Geometry::BoundsFractions(bounds)) = resized else { unreachable!() };
        for (delta, x, y) in [
            ((800.0, 0.0), bounds[0] + 0.1, bounds[1]),
            ((-2000.0, -2000.0), 0.0, 0.0),
            ((9000.0, 2000.0), 1.0 - bounds[2], 0.5),
        ] {
            assert_eq!(
                float_geometry(bounds, area, grab, grab + point(px(delta.0), px(delta.1)), FloatDrag::Move, false),
                Some(Geometry::BoundsFractions([x, y, bounds[2], bounds[3]])),
            );
        }
    }

    #[test]
    fn moving_an_undersized_float_inward_applies_the_full_pointer_delta() {
        let area = rect(20.0, 40.0, 1000.0, 500.0);
        let start = [0.9, 0.9, 0.1, 0.1];
        let grab = point(px(970.0), px(515.0));
        let sample = |at| float_geometry(start, area, grab, at, FloatDrag::Move, false);
        assert_eq!(sample(grab), None);
        let Some(Geometry::BoundsFractions(bounds)) = sample(grab - point(px(20.0), px(10.0))) else {
            panic!("expected a move sample");
        };
        for (actual, expected) in bounds.into_iter().zip([0.8, 0.76, 0.18, 0.22]) {
            assert!((actual - expected).abs() < 1e-12, "expected {expected}, got {actual}");
        }
    }

    #[test]
    fn float_resize_starts_at_a_valid_rectangle_even_with_bad_server_bounds() {
        let area = rect(20.0, 40.0, 1000.0, 500.0);
        let start = [-0.04, 1.12, 0.09, 0.1];
        let grab = point(px(-20.0), px(600.0));
        let action = FloatDrag::Resize(TopLeft);
        assert_eq!(float_geometry(start, area, grab, grab, action, false), None);
        assert_bounds(
            float_geometry(start, area, grab, grab - point(px(30.0), px(30.0)), action, false),
            [0.0, 0.72, 0.18, 0.28],
            TopLeft,
        );
        assert_bounds(float_geometry(start, area, grab, grab, action, true), [0.0, 0.78, 0.18, 0.22], TopLeft);
    }

    #[test]
    fn float_handles_fit_a_stage_smaller_than_the_minimum() {
        let area = rect(20.0, 40.0, 100.0, 80.0);
        let start = [0.3, 0.25, 0.3, 0.5];
        let grab = point(px(65.0), px(80.0));
        for handle in [Left, Right, Top, Bottom, TopLeft, TopRight, BottomLeft, BottomRight] {
            let sample = |at, started| float_geometry(start, area, grab, at, FloatDrag::Resize(handle), started);
            assert_eq!(sample(grab, false), None, "{handle:?}");
            for delta in [point(px(-200.0), px(-200.0)), point(px(200.0), px(200.0))] {
                assert_eq!(
                    sample(grab + delta, false),
                    Some(Geometry::BoundsFractions([0.0, 0.0, 1.0, 1.0])),
                    "{handle:?}"
                );
            }
        }
    }

    fn ratio(r: f64) -> Preview {
        Preview::new(Gesture::new(), Geometry::Ratio(r))
    }

    #[test]
    fn a_stationary_tap_does_not_sample_the_slop_pixel() {
        let bounds = Bounds { origin: point(px(210.0), px(20.0)), size: size(px(6.0), px(400.0)) };
        let divider = Divider {
            layer: "tile".into(),
            bounds,
            direction: "horizontal",
            before: "a".into(),
            after: "b".into(),
            start: 10.0,
            len: 406.0,
            ratio: 0.5,
        };
        let grab = point(px(209.0), px(200.0));
        assert_eq!(divider_geometry(&divider, grab, grab, 6.0, 60.0, false), None);
        assert_eq!(divider_geometry(&divider, grab, point(grab.x, px(211.0)), 6.0, 60.0, false), None);
        assert_eq!(
            divider_geometry(&divider, grab, point(px(238.0), grab.y), 6.0, 60.0, false),
            Some(Geometry::Ratio(f64::from(225.0_f32 / 400.0)))
        );
        let area = Bounds { origin: point(px(10.0), px(20.0)), size: size(px(800.0), px(600.0)) };
        let float = [0.25, 0.25, 0.5, 0.5];
        assert_eq!(float_geometry(float, area, grab, grab, FloatDrag::Move, false), None);
        let outside = point(px(1700.0), px(220.0));
        assert_bounds(
            float_geometry(float, area, grab, outside, FloatDrag::Resize(BottomRight), false),
            [0.25, 0.25, 0.75, 320.0 / 600.0],
            BottomRight,
        );
    }

    #[test]
    fn release_forces_an_exact_ratio_past_the_intermediate_threshold() {
        let mut preview = ratio(0.5);
        let gesture = preview.gesture.clone();
        preview.submitted(7, 1);
        preview.geometry = Geometry::Ratio(0.5005);
        assert!(!preview.should_submit(1));
        assert!(preview.acknowledge(&gesture, 7, 21));
        preview.released = true;
        assert!(preview.should_submit(1));
        assert!(!preview.ready(21));
        assert_eq!(preview.request_read(0), None);
        preview.submitted(8, 2);
        assert!(!preview.acknowledge(&gesture, 7, 21));
        assert!(!preview.ready(21));
        assert!(preview.acknowledge(&gesture, 8, 22));
        assert!(!preview.ready(21));
        assert_eq!(preview.request_read(21), Some((8, 22)));
        assert_eq!(preview.request_read(21), None);
        assert!(preview.ready(22));
    }

    #[test]
    fn an_identical_final_reuses_an_answered_no_op_unless_ordering_changed() {
        let geometry = Geometry::BoundsFractions([0.25, 0.25, 0.5, 0.5]);
        let gesture = Gesture::new();
        let mut preview = Preview::new(gesture.clone(), geometry);
        assert!(preview.should_submit(0));
        preview.submitted(1, 1);
        assert!(preview.acknowledge(&gesture, 1, 13));
        assert!(!preview.ready(13));
        assert_eq!(preview.request_read(12), None);
        preview.released = true;
        assert!(!preview.should_submit(1));
        assert!(preview.ready(13));
        assert_eq!(preview.request_read(13), None);
        assert!(preview.should_submit(2));
        preview.submitted(2, 3);
        assert!(!preview.ready(13));
    }

    #[test]
    fn a_view_first_can_cover_the_final_reply_even_after_a_later_edit() {
        let mut preview = ratio(0.55);
        let gesture = preview.gesture.clone();
        preview.submitted(1, 1);
        // Returning to the old shape must not match an earlier revision or reply.
        preview.geometry = Geometry::Ratio(0.5);
        preview.released = true;
        preview.submitted(2, 2);
        assert!(!preview.acknowledge(&gesture, 1, 17));
        assert!(!preview.ready(19));
        assert_eq!(preview.request_read(19), None);
        assert!(preview.acknowledge(&gesture, 2, 18));
        assert!(preview.ready(19));
        assert_eq!(preview.request_read(19), None);
    }

    #[test]
    fn regrabbing_does_not_claim_a_receipt_or_cancel_a_new_gesture() {
        let mut old = ratio(0.55);
        old.submitted(1, 1);
        old.released = true;
        let mut current = ratio(0.6);
        current.submitted(1, 2);
        current.released = true;
        let token = old.gesture.clone();
        token.cancel();
        assert_eq!(token, old.gesture);
        assert!(old.gesture.is_cancelled());
        assert!(!old.should_submit(2));
        assert_ne!(token, current.gesture);
        assert!(!current.gesture.is_cancelled());
        assert!(!current.acknowledge(&token, 1, 20));
        assert!(!current.ready(20));
    }

    #[test]
    fn resize_requests_carry_only_the_protocol_fields_for_the_target() {
        let mut update = DragUpdate {
            generation: 3,
            session: "session".into(),
            window: "tab".into(),
            target: Target::Layer("float".into()),
            gesture: Gesture::new(),
            sample: 9,
            geometry: Geometry::BoundsFractions([0.1, 0.2, 0.3, 0.4]),
        };
        assert_eq!(
            update.request(),
            (
                "session.resize_layer",
                json!({"session_id": "session", "layer_id": "float", "bounds": [0.1, 0.2, 0.3, 0.4]})
            )
        );
        update.target =
            Target::Split { layer: "float".into(), direction: "vertical", before: "a".into(), after: "b".into() };
        update.geometry = Geometry::Ratio(0.45);
        assert_eq!(
            update.request(),
            (
                "session.resize_pane",
                json!({"session_id": "session", "direction": "vertical", "before_block_id": "a", "after_block_id": "b", "ratio": 0.45})
            )
        );
    }
}
