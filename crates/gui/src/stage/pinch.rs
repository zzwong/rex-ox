use gpui_kit::{PinchEvent, TouchPhase};

// A 20% change from the starting span filters out small finger adjustments
// without requiring a large movement.
const THRESHOLD: f32 = 0.20;

#[derive(Default)]
pub(crate) struct PinchZoom(Option<Pending>);

struct Pending {
    block: String,
    zoomed: bool,
    change: f32,
}

impl PinchZoom {
    pub(super) fn update(&mut self, event: &PinchEvent, pane: Option<(&str, bool)>) -> Option<String> {
        match event.phase {
            TouchPhase::Started => {
                self.0 = pane.map(|(block, zoomed)| Pending { block: block.to_owned(), zoomed, change: 0.0 });
            }
            TouchPhase::Moved => {
                let pending = self.0.as_mut()?;
                if pane != Some((pending.block.as_str(), pending.zoomed)) {
                    self.0 = None;
                    return None;
                }
                // Wayland and X11 both send differences of absolute scales.
                // Sum signed deltas so moving back toward the start undoes progress.
                pending.change += event.delta;
                let progress = if pending.zoomed { -pending.change } else { pending.change };
                if progress >= THRESHOLD {
                    return self.0.take().map(|pending| pending.block);
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => self.0 = None,
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TouchPhase::{Cancelled, Ended, Moved, Started};

    fn sample(pinch: &mut PinchZoom, phase: TouchPhase, delta: f32, pane: Option<(&str, bool)>) -> Option<String> {
        pinch.update(&PinchEvent { phase, delta, ..Default::default() }, pane)
    }

    #[test]
    fn spread_zooms_and_pinch_restores_once_each_across_multiple_updates() {
        let mut pinch = PinchZoom::default();
        for (zoomed, direction) in [(false, 1.0), (true, -1.0)] {
            let pane = Some(("pane", zoomed));
            assert_eq!(sample(&mut pinch, Started, 0.0, pane), None);
            assert_eq!(sample(&mut pinch, Moved, 0.10 * direction, pane), None);
            assert_eq!(sample(&mut pinch, Moved, 0.10 * direction, pane).as_deref(), Some("pane"));
            assert_eq!(sample(&mut pinch, Moved, direction, pane), None);
            assert_eq!(sample(&mut pinch, Moved, -direction, Some(("pane", !zoomed))), None);
            assert_eq!(sample(&mut pinch, Ended, 0.0, pane), None);
        }
    }

    #[test]
    fn reversal_and_wrong_direction_do_not_count_toward_the_threshold() {
        let mut pinch = PinchZoom::default();
        for (zoomed, direction) in [(false, 1.0), (true, -1.0)] {
            let pane = Some(("pane", zoomed));
            assert_eq!(sample(&mut pinch, Started, 0.0, pane), None);
            for delta in [0.15, -0.10, 0.08, -0.44] {
                assert_eq!(sample(&mut pinch, Moved, delta * direction, pane), None);
            }
            assert_eq!(sample(&mut pinch, Ended, 0.0, pane), None);
        }
    }

    #[test]
    fn requires_a_valid_start_and_stays_on_the_same_pane_in_the_same_zoom_state() {
        let mut pinch = PinchZoom::default();
        let pane = Some(("pane", false));
        assert_eq!(sample(&mut pinch, Started, 0.0, None), None);
        assert_eq!(sample(&mut pinch, Moved, 0.3, pane), None);
        for changed in [None, Some(("other", false)), Some(("pane", true))] {
            assert_eq!(sample(&mut pinch, Started, 0.0, pane), None);
            assert_eq!(sample(&mut pinch, Moved, 0.3, changed), None);
            assert_eq!(sample(&mut pinch, Moved, 0.3, pane), None);
        }
    }

    #[test]
    fn end_and_cancel_discard_partial_progress() {
        let mut pinch = PinchZoom::default();
        let pane = Some(("pane", false));
        for phase in [Ended, Cancelled] {
            assert_eq!(sample(&mut pinch, Started, 0.0, pane), None);
            assert_eq!(sample(&mut pinch, Moved, 0.15, pane), None);
            assert_eq!(sample(&mut pinch, phase, 0.0, None), None);
            assert_eq!(sample(&mut pinch, Moved, 0.3, pane), None);
            assert_eq!(sample(&mut pinch, Started, 0.0, pane), None);
            assert_eq!(sample(&mut pinch, Moved, 0.15, pane), None);
        }
    }
}
