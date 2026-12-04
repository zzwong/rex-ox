// Modified by the rex-ox project; see patches/README.md.

use super::*;
use Axis::{HorizontalScroll as H, VerticalScroll as V};
use TouchPhase::{Ended, Moved, Started};

fn finish(scroll: &mut PointerScroll) -> Vec<(TouchPhase, bool, bool, f32, f32)> {
    scroll
        .finish_frame(true)
        .into_iter()
        .map(|sample| {
            let d = sample.delta.pixel_delta(px(1.0));
            (sample.phase, sample.finger, sample.delta.precise(), d.x.as_f32(), d.y.as_f32())
        })
        .collect()
}

fn finger(scroll: &mut PointerScroll) {
    scroll.source(WEnum::Value(AxisSource::Finger));
}

#[test]
fn only_explicit_finger_motion_has_finger_provenance() {
    for (source, expected) in [
        (Some(WEnum::Value(AxisSource::Finger)), (Started, true, true, 0.0, 6.0)),
        (Some(WEnum::Value(AxisSource::Wheel)), (Moved, false, false, 0.0, 3.0)),
        (Some(WEnum::Value(AxisSource::WheelTilt)), (Moved, false, true, 0.0, 6.0)),
        (Some(WEnum::Value(AxisSource::Continuous)), (Moved, false, true, 0.0, 6.0)),
        (Some(WEnum::Unknown(99)), (Moved, false, false, 0.0, 3.0)),
        (None, (Moved, false, false, 0.0, 3.0)),
    ] {
        let mut scroll = PointerScroll::default();
        if let Some(source) = source {
            scroll.source(source);
        }
        if source != Some(WEnum::Value(AxisSource::Finger)) {
            scroll.detents(V, -1.0, false);
        }
        scroll.axis(V, -2.0, false);
        assert_eq!(finish(&mut scroll), [expected], "{source:?}");
        assert!(finish(&mut scroll).is_empty());
    }
}

#[test]
fn source_and_axis_order_does_not_change_conversion() {
    for source_first in [true, false] {
        let mut scroll = PointerScroll::default();
        if source_first {
            finger(&mut scroll);
        }
        scroll.axis(H, 1.25, false);
        scroll.axis(V, -4.0, false);
        if !source_first {
            finger(&mut scroll);
        }
        assert_eq!(finish(&mut scroll), [(Started, true, true, -3.75, 12.0)]);

        let wheel = WEnum::Value(AxisSource::Wheel);
        if source_first {
            scroll.source(wheel);
        }
        scroll.detents(V, 30.0 / 120.0, true);
        scroll.axis(V, 2.0, true);
        if !source_first {
            scroll.source(wheel);
        }
        assert_eq!(finish(&mut scroll), [(Moved, false, false, -0.75, 0.0)]);
        scroll.stop(V);
        assert!(finish(&mut scroll).is_empty());
    }
}

#[test]
fn partial_stop_does_not_end_diagonal_motion() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 2.0, false);
    scroll.axis(H, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, -3.0, -6.0)]);

    scroll.stop(V);
    assert!(finish(&mut scroll).is_empty());
    scroll.stop(V);
    finger(&mut scroll);
    scroll.axis(H, -1.0, false);
    assert_eq!(finish(&mut scroll), [(Moved, true, true, 3.0, 0.0)]);
    scroll.stop(H);
    assert_eq!(finish(&mut scroll), [(Ended, true, true, 0.0, 0.0)]);
    scroll.stop(H);
    assert!(finish(&mut scroll).is_empty());
}

#[test]
fn stopping_one_axis_while_another_starts_keeps_the_stream() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -3.0)]);
    scroll.stop(V);
    scroll.axis(H, 1.0, false);
    finger(&mut scroll);
    assert_eq!(finish(&mut scroll), [(Moved, true, true, -3.0, 0.0)]);
    scroll.stop(H);
    assert_eq!(finish(&mut scroll), [(Ended, true, true, 0.0, 0.0)]);
}

#[test]
fn final_motion_precedes_a_single_end_when_both_axes_stop() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 2.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -6.0)]);

    scroll.stop(H);
    scroll.axis(H, -0.5, false);
    scroll.stop(V);
    finger(&mut scroll);
    assert_eq!(finish(&mut scroll), [(Moved, true, true, 1.5, 0.0), (Ended, true, true, 0.0, 0.0)]);
    assert!(finish(&mut scroll).is_empty());
}

#[test]
fn zero_motion_with_a_stop_only_ends_an_existing_stream() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 0.0, false);
    scroll.stop(V);
    assert!(finish(&mut scroll).is_empty());
    finger(&mut scroll);
    scroll.axis(V, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -3.0)]);
    finger(&mut scroll);
    scroll.axis(V, 0.0, false);
    scroll.stop(V);
    assert_eq!(finish(&mut scroll), [(Ended, true, true, 0.0, 0.0)]);
}

#[test]
fn untagged_zero_axis_does_not_swallow_a_partial_or_final_stop() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 1.0, false);
    scroll.axis(H, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, -3.0, -3.0)]);

    scroll.axis(V, 0.0, false);
    scroll.stop(V);
    assert!(finish(&mut scroll).is_empty());
    finger(&mut scroll);
    scroll.axis(H, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Moved, true, true, -3.0, 0.0)]);

    scroll.axis(H, 0.0, false);
    scroll.stop(H);
    assert_eq!(finish(&mut scroll), [(Ended, true, true, 0.0, 0.0)]);
    scroll.stop(H);
    assert!(finish(&mut scroll).is_empty());
}

#[test]
fn blocked_frame_drops_the_active_stream_and_cannot_start_one() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(H, 2.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, -6.0, 0.0)]);

    finger(&mut scroll);
    scroll.axis(H, 2.0, false);
    assert!(scroll.finish_frame(false).is_empty());
    scroll.stop(H);
    assert!(finish(&mut scroll).is_empty());

    finger(&mut scroll);
    scroll.axis(H, 2.0, false);
    assert!(scroll.finish_frame(false).is_empty());
    finger(&mut scroll);
    scroll.axis(H, 3.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, -9.0, 0.0)]);
}

#[test]
fn blocked_wheel_frame_preserves_units_for_an_untagged_value120_frame() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -3.0)]);

    scroll.clear(); // Opening a modal blocks the pointer target.
    scroll.source(WEnum::Value(AxisSource::Wheel));
    scroll.detents(V, 30.0 / 120.0, false);
    scroll.axis(V, 2.5, false);
    assert!(scroll.finish_frame(false).is_empty());

    // The modal closed. The next wheel frame does not repeat its source.
    scroll.detents(V, 30.0 / 120.0, false);
    scroll.axis(V, 2.5, false);
    assert_eq!(finish(&mut scroll), [(Moved, false, false, 0.0, -0.75)]);
}

#[test]
fn keyboard_focus_loss_without_pointer_leave_keeps_deltas_not_the_lifecycle() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 2.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -6.0)]);
    finger(&mut scroll);
    scroll.axis(V, 1.0, false);
    scroll.keyboard_focus_lost();
    assert_eq!(finish(&mut scroll), [(Moved, false, true, 0.0, -3.0)]);
    scroll.stop(V);
    assert!(finish(&mut scroll).is_empty());

    scroll.axis(V, 2.0, false);
    assert_eq!(finish(&mut scroll), [(Moved, false, true, 0.0, -6.0)]);
    finger(&mut scroll);
    scroll.axis(V, 2.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -6.0)]);
    scroll.keyboard_focus_lost();
    finger(&mut scroll);
    scroll.axis(V, 2.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -6.0)]);
}

#[test]
fn shift_remaps_delta_but_stops_use_the_raw_axis() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 1.0, true);
    assert_eq!(finish(&mut scroll), [(Started, true, true, -3.0, 0.0)]);
    scroll.stop(H);
    assert!(finish(&mut scroll).is_empty());
    scroll.stop(V);
    assert_eq!(finish(&mut scroll), [(Ended, true, true, 0.0, 0.0)]);
}

#[test]
fn source_switch_clears_axes_without_losing_untagged_motion() {
    for source in [None, Some(WEnum::Unknown(99)), Some(WEnum::Value(AxisSource::Continuous))] {
        let mut scroll = PointerScroll::default();
        finger(&mut scroll);
        scroll.axis(V, 1.0, false);
        assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -3.0)]);
        if let Some(source) = source {
            scroll.source(source);
        }
        scroll.axis(V, 1.0, false);
        assert_eq!(finish(&mut scroll), [(Moved, false, true, 0.0, -3.0)]);
        scroll.stop(V);
        assert!(finish(&mut scroll).is_empty());
        finger(&mut scroll);
        scroll.axis(V, 1.0, false);
        assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -3.0)]);
    }

    let mut scroll = PointerScroll::default();
    scroll.source(WEnum::Value(AxisSource::Wheel));
    scroll.detents(V, -2.0, false);
    assert_eq!(finish(&mut scroll), [(Moved, false, false, 0.0, 6.0)]);
    scroll.axis(V, -1.0, false);
    assert_eq!(finish(&mut scroll), [(Moved, false, true, 0.0, 3.0)]);
}

#[test]
fn focus_reset_discards_pending_motion_and_late_stops() {
    let mut scroll = PointerScroll::default();
    finger(&mut scroll);
    scroll.axis(V, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, 0.0, -3.0)]);
    finger(&mut scroll);
    scroll.axis(H, 1.0, false);
    scroll.clear();
    scroll.stop(V);
    assert!(finish(&mut scroll).is_empty());
    scroll.axis(H, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Moved, false, true, -3.0, 0.0)]);
    finger(&mut scroll);
    scroll.axis(H, 1.0, false);
    assert_eq!(finish(&mut scroll), [(Started, true, true, -3.0, 0.0)]);
}
