use std::{rc::Rc, time::Instant};

use gpui_kit::{Bounds, Decorations, Edges, MouseButton, Pixels, Point, Tiling, point, px, size};
use serde_json::json;

use super::{Area, Axis, Confirmed, Drop, Move, Replied, Scope, TabReorder, Target, Track};
use crate::{
    chrome::frame::{WINDOW_SHADOW, client_frame_insets, inset_frame},
    motion::{Feel, Spring, Style},
};

struct Lane {
    state: TabReorder,
    track: Rc<Track>,
    visible: Bounds<Pixels>,
}

impl Lane {
    fn new(axis: Axis) -> Self {
        Self::for_session("s", axis)
    }

    fn for_session(session: &str, axis: Axis) -> Self {
        let mut state = TabReorder::default();
        let track = state.track(session, axis);
        let origin = point(px(10.0), px(20.0));
        track.area.set(Area {
            origin: if axis == Axis::X { origin.x.as_f32() } else { origin.y.as_f32() },
            visible: Some(Bounds { origin, size: size(px(180.0), px(180.0)) }),
        });
        let visible = inset_frame(size(px(280.0), px(280.0)), Edges::all(px(0.0)));
        Self { state, track, visible }
    }

    fn press(&mut self, tab: &str, start: f32, press: (f32, f32)) {
        let (x, y) = press;
        self.state.arm(Some(scope()), self.track.clone(), tab.to_owned(), start, at(x, y));
    }

    fn moved(&mut self, pointer: Point<Pixels>) -> bool {
        self.state.moved(pointer, self.visible, Some(MouseButton::Left))
    }

    fn release(&mut self, pointer: Point<Pixels>, live: Option<&Scope>, eligible: bool) -> Option<Drop> {
        if self.state.scope_changed(live) {
            self.state.cancel();
        }
        self.state.release(pointer, self.visible, live.map_or("", |scope| scope.session.as_str()), |labels, source| {
            if eligible { labels.target_rect("host", source, pointer) } else { None }
        })
    }

    fn layout(&mut self, lengths: [f32; 3]) -> super::Layout {
        let ids = ["a", "b", "c"];
        self.state.layout(self.track.clone(), &ids, &lengths, 4.0, 0.0)
    }
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn scope() -> Scope {
    Scope { host: "host".into(), session: "s".into(), connection: 2, incarnation: 1, navigation: 3 }
}

fn order(layout: &super::Layout) -> Vec<usize> {
    layout.order(3).take(4).collect()
}

fn frame(lane: &Lane) -> &super::Frame {
    lane.state.drag.as_ref().and_then(|d| d.frame.as_ref()).expect("a frame drawn while dragging")
}

#[test]
fn unequal_slots_keep_their_boundaries_and_the_grab_offset() {
    let mut lane = Lane::new(Axis::X);
    lane.press("b", 24.0, (37.0, 30.0));
    lane.layout([20.0, 100.0, 40.0]);
    // Window-space edges, including the lane origin and half of each gap.
    for (x, slot) in [(31.9, 0), (32.0, 1), (135.9, 1), (136.0, 2)] {
        assert_eq!(frame(&lane).slot_at(point(px(x), px(30.0))), slot);
    }
    // Grab the wide pill by its near edge. Its center never enters A,
    // but moving the pointer into the narrower slot must swap the pills.
    assert!(lane.moved(at(19.0, 50.0)));
    let layout = lane.layout([20.0, 100.0, 40.0]);
    assert_eq!(order(&layout), [1, 0, 2]);
    let now = Instant::now();
    let mut moving = Spring::pixels(0.0, Feel::Move);
    assert_eq!(layout.step(1, 24.0, &mut moving, Style::Natural, now), (6.0, true));
    let mut sibling = Spring::pixels(0.0, Feel::Move);
    assert_eq!(layout.step(0, 0.0, &mut sibling, Style::Off, now), (104.0, false));
    assert_eq!(
        lane.release(point(px(19.0), px(50.0)), Some(&scope()), false),
        Some(Drop::Reorder { session: "s".into(), movement: Move { tab: "b".into(), before: Some("a".into()) } })
    );
    assert!(lane.release(point(px(19.), px(50.)), Some(&scope()), false).is_none());
}

#[test]
fn a_drop_uses_the_latest_ids_widths_and_scroll_under_the_pointer() {
    let mut lane = Lane::new(Axis::X);
    lane.press("b", 24.0, (37.0, 30.0));
    lane.layout([20.0, 100.0, 40.0]);
    assert!(lane.moved(at(23.0, 30.0)));
    lane.state.layout(lane.track.clone(), &["a", "b", "c"], &[10.0; 3], 0.0, 10.0);
    assert_eq!(frame(&lane).slot_at(at(23.0, 30.0)), 2);
    lane.state.layout(lane.track.clone(), &["d", "b", "c"], &[30.0; 3], 0.0, 0.0);
    assert_eq!(
        lane.release(at(23.0, 30.0), Some(&scope()), false),
        Some(Drop::Reorder { session: "s".into(), movement: Move { tab: "b".into(), before: Some("d".into()) } })
    );
}

#[test]
fn a_lane_that_moves_under_a_drag_leaves_the_lifted_tab_under_the_pointer() {
    let mut lane = Lane::new(Axis::Y);
    lane.press("b", 30.0, (30.0, 58.0));
    lane.layout([30.0; 3]);
    assert!(lane.moved(at(30.0, 70.0)));
    // A session above folds and the lane, with everything in it, rises.
    let mut area = lane.track.area.get();
    area.origin -= 40.0;
    lane.track.area.set(area);
    let now = Instant::now();
    let mut spring = Spring::pixels(0.0, Feel::Move);
    let layout = lane.state.layout(lane.track.clone(), &["a", "b", "c"], &[30.0; 3], 0.0, 0.0);
    let (position, lifted) = layout.step(1, 30.0, &mut spring, Style::Snappy, now);
    assert!(lifted);
    // 20 of lane origin, 30 of slot and 12 of pointer: the tab holds that
    // place on screen, so in the lane it has moved up by as much as the
    // lane did.
    assert_eq!(position + area.origin, 62.0);
}

#[test]
fn the_slot_extent_holds_while_a_chip_is_dragged_past_the_end() {
    let lengths = [20.0, 20.0, 20.0];
    let mut lane = Lane::new(Axis::X);
    lane.press("a", 0.0, (10.0, 30.0));
    let mut layout = lane.layout(lengths);
    assert_eq!(layout.extent(&lengths), Some(68.0));
    assert!(lane.moved(at(200.0, 30.0)));
    layout = lane.layout(lengths);
    // The chip is out at the pointer, but the lane it left still reaches
    // the same far end, so a strip sized to it stays put.
    assert_eq!(order(&layout), [1, 2, 0]);
    assert_eq!(layout.extent(&lengths), Some(68.0));
    assert_eq!(super::Layout::still().extent(&lengths), None);
}

#[test]
fn threshold_preserves_click_and_an_off_lane_release_lands_in_the_source_slot() {
    let mut lane = Lane::new(Axis::Y);
    let press = point(px(30.0), px(28.0));
    lane.press("a", 0.0, (30.0, 28.0));
    lane.layout([30.0; 3]);
    assert!(!lane.moved(at(31.0, 32.0)));
    assert!(!lane.moved(at(50.0, 28.0)), "cross-axis motion is not a reorder");
    assert!(lane.release(press, Some(&scope()), false).is_none());
    assert!(!lane.state.suppress_click);
    assert!(lane.state.landing.is_none());

    lane.press("a", 0.0, (30.0, 28.0));
    lane.layout([30.0; 3]);
    assert!(lane.moved(at(30.0, 105.0)));
    assert!(lane.release(at(220.0, 105.0), Some(&scope()), false).is_none());
    assert!(lane.state.suppress_click);
    let layout = lane.layout([30.0; 3]);
    assert_eq!(order(&layout), [0, 1, 2]);
    let now = Instant::now();
    let mut landing = Spring::pixels(0.0, Feel::Move);
    let (position, lifted) = layout.step(0, 0.0, &mut landing, Style::Snappy, now);
    assert!(lifted && position > 0.0 && position < 77.0);
    assert_eq!(layout.step(0, 0.0, &mut landing, Style::Off, now), (0.0, false));
    assert!(layout.has_landed(0, false));
}

#[test]
fn a_held_tab_only_transfers_on_release_and_never_also_reorders() {
    let mut lane = Lane::new(Axis::Y);
    let target = point(px(30.0), px(61.0));
    // Even with overlap during a fold, only the label may win this drop.
    let bounds = Bounds { origin: point(px(20.0), px(58.0)), size: size(px(90.0), px(20.0)) };
    lane.state.labels.record_rect("host".into(), "folded".into(), bounds, bounds);
    lane.press("a", 0.0, (30.0, 28.0));
    lane.state.layout(lane.track.clone(), &["a", "b"], &[30.0; 2], 0.0, 0.0);
    assert!(lane.moved(target));
    assert!(lane.state.carrying());
    assert!(!lane.state.any_pending());
    assert_eq!(
        lane.release(target, Some(&scope()), true),
        Some(Drop::Transfer {
            scope: Some(scope()),
            source: "s".into(),
            tab: "a".into(),
            target: Target { host: "host".into(), session: "folded".into(), before: None, slot: false }
        })
    );
    assert_eq!(lane.release(target, Some(&scope()), true), None);
}

#[test]
fn a_quick_release_uses_painted_labels_without_waiting_for_the_lift_to_paint() {
    let mut lane = Lane::new(Axis::Y);
    let bounds = Bounds { origin: point(px(20.0), px(220.0)), size: size(px(90.0), px(20.0)) };
    lane.state.labels.record_rect("host".into(), "folded".into(), bounds, bounds);
    lane.press("a", 0.0, (30.0, 28.0));
    let target = point(px(30.0), px(226.0));
    assert!(lane.moved(target));
    assert!(matches!(lane.release(target, Some(&scope()), true), Some(Drop::Transfer { .. })));
    assert!(lane.state.landing.is_none());
}

#[test]
fn a_two_tab_lane_still_reorders_when_transfers_are_disabled() {
    let mut lane = Lane::new(Axis::Y);
    let target = point(px(30.0), px(61.0));
    lane.press("a", 0.0, (30.0, 28.0));
    lane.state.layout(lane.track.clone(), &["a", "b"], &[30.0; 2], 0.0, 0.0);
    assert!(lane.moved(target));
    assert_eq!(
        lane.release(target, Some(&scope()), false),
        Some(Drop::Reorder { session: "s".into(), movement: Move { tab: "a".into(), before: None } })
    );
}

#[test]
fn a_target_under_an_ineligible_or_cancelled_drag_cannot_receive_a_tab() {
    let target = point(px(30.0), px(226.0));
    let bounds = Bounds { origin: point(px(20.0), px(220.0)), size: size(px(90.0), px(20.0)) };
    let gone_to_another_session = Scope { session: "other".into(), ..scope() };
    let navigated_and_returned = Scope { navigation: scope().navigation + 1, ..scope() };
    let reconnected = Scope { connection: scope().connection + 1, ..scope() };
    let switched_hosts = Scope { host: "other".into(), incarnation: scope().incarnation + 1, ..scope() };
    for (live, eligible, escape, disappears) in [
        (Some(scope()), false, false, false), // e.g. filtering
        (Some(scope()), true, true, false),
        (Some(scope()), true, false, true),
        (Some(gone_to_another_session), true, false, false),
        (Some(navigated_and_returned), true, false, false),
        (Some(reconnected), true, false, false),
        (Some(switched_hosts), true, false, false),
        (None, true, false, false),
    ] {
        let mut lane = Lane::new(Axis::Y);
        lane.state.labels.record_rect("host".into(), "folded".into(), bounds, bounds);
        lane.press("a", 0.0, (30.0, 28.0));
        lane.layout([30.0; 3]);
        assert!(lane.moved(target));
        if escape {
            assert!(lane.state.cancel());
        }
        if disappears {
            lane.state.labels.clear();
        }
        assert_eq!(lane.release(target, live.as_ref(), eligible), None);
        assert!(lane.state.suppress_click);
    }
}

#[test]
fn returning_from_a_cross_lane_excursion_cannot_reorder_or_transfer() {
    let label = Bounds { origin: at(20.0, 220.0), size: size(px(90.0), px(20.0)) };
    for target in [at(30.0, 28.0), at(30.0, 61.0), at(30.0, 226.0)] {
        let mut lane = Lane::new(Axis::Y);
        lane.state.labels.record_rect("host".into(), "folded".into(), label, label);
        lane.press("a", 0.0, (30.0, 28.0));
        lane.layout([30.0; 3]);
        assert!(lane.moved(at(-2.0, 29.0)));
        let layout = lane.layout([30.0; 3]);
        assert_eq!(order(&layout), [0, 1, 2]);
        let mut spring = Spring::pixels(0.0, Feel::Move);
        assert_eq!(layout.step(0, 0.0, &mut spring, Style::Off, Instant::now()), (0.0, true));
        lane.moved(target);
        assert_eq!(lane.release(target, Some(&scope()), true), None);
        assert!(lane.state.suppress_click);
    }
}

#[test]
fn outside_releases_need_no_painted_lift_and_consume_the_press_once() {
    for target in [at(-2.0, 28.0), at(30.0, -2.0), at(282.0, 28.0), at(30.0, 282.0)] {
        let mut lane = Lane::new(Axis::X);
        lane.press("a", 0.0, (30.0, 28.0));
        assert_eq!(
            lane.release(target, Some(&scope()), true),
            Some(Drop::Outside { scope: scope(), tab: "a".into(), position: target })
        );
        assert!(lane.state.suppress_click);
        assert_eq!(lane.release(target, Some(&scope()), true), None);
        assert!(!lane.state.any_pending());
    }
}

#[test]
fn an_outside_drop_lands_in_its_original_slot_even_without_a_window() {
    let mut lane = Lane::new(Axis::X);
    lane.press("b", 34.0, (49.0, 28.0));
    lane.layout([30.0; 3]);
    let target = at(282.0, 28.0);
    assert!(lane.moved(target));
    assert!(matches!(lane.release(target, Some(&scope()), true), Some(Drop::Outside { .. })));
    let layout = lane.layout([30.0; 3]);
    assert_eq!(order(&layout), [0, 1, 2]);
    let mut spring = Spring::pixels(270.0, Feel::Move);
    assert_eq!(layout.step(1, 34.0, &mut spring, Style::Natural, Instant::now()), (34.0, false));
    assert!(layout.has_landed(1, false));
    assert!(!lane.state.any_pending());
}

#[test]
fn two_pixels_past_the_visible_edge_is_outside_even_in_the_shadow() {
    for (decorations, inset) in
        [(Decorations::Server, 0.0), (Decorations::Client { tiling: Default::default() }, WINDOW_SHADOW)]
    {
        let mut lane = Lane::new(Axis::X);
        let target = at(lane.visible.size.width.as_f32() - inset + 2.0, 28.0);
        lane.visible = inset_frame(lane.visible.size, client_frame_insets(decorations));
        lane.press("a", 0.0, (30.0, 28.0));
        assert_eq!(
            lane.release(target, Some(&scope()), false),
            Some(Drop::Outside { scope: scope(), tab: "a".into(), position: target })
        );
    }
}

#[test]
fn a_tiled_edge_keeps_its_inner_pixels_but_an_untiled_shadow_is_outside() {
    let mut lane = Lane::new(Axis::X);
    let in_shadow = at(lane.visible.size.width.as_f32() - WINDOW_SHADOW + 2.0, 28.0);
    let left_half = Decorations::Client { tiling: Tiling { top: true, bottom: true, left: true, right: false } };
    lane.visible = inset_frame(lane.visible.size, client_frame_insets(left_half));
    lane.press("a", 0.0, (30.0, 28.0));
    assert!(!lane.moved(at(30.0, 2.0)));
    assert!(!lane.state.drag.as_ref().expect("press is still armed").excursion);
    assert!(!lane.state.suppress_click);

    assert_eq!(
        lane.release(in_shadow, Some(&scope()), false),
        Some(Drop::Outside { scope: scope(), tab: "a".into(), position: in_shadow })
    );
    assert!(lane.state.suppress_click);
}

#[test]
fn outside_drops_require_a_press_scope_and_the_shown_lane() {
    let live = scope();
    for (session, captured) in [("other", Some(live.clone())), ("s", None)] {
        let mut lane = Lane::for_session(session, Axis::X);
        lane.state.arm(captured, lane.track.clone(), "a".into(), 0.0, at(30.0, 28.0));
        assert_eq!(lane.state.release(at(30.0, -2.0), lane.visible, "s", |_, _| panic!("outside")), None);
        assert!(lane.state.suppress_click);
    }
}

#[test]
fn cancellation_consumes_the_drag_before_a_late_release() {
    let mut lane = Lane::new(Axis::X);
    lane.press("a", 0.0, (30.0, 28.0));
    assert!(!lane.state.cancel(), "an unstarted press does not consume Escape");
    assert!(lane.state.drag.is_none());
    assert_eq!(lane.release(at(30.0, 28.0), Some(&scope()), true), None);
    assert!(lane.state.suppress_click);

    for reason in ["escape", "lost activation", "missing button", "row disappeared", "scope changed"] {
        let mut lane = Lane::new(Axis::X);
        lane.press("a", 0.0, (30.0, 28.0));
        lane.layout([30.0; 3]);
        lane.state.end_frame(Instant::now());
        let outside = at(30.0, -2.0);
        assert!(lane.moved(outside));
        match reason {
            "missing button" => assert!(lane.state.moved(outside, lane.visible, None)),
            "row disappeared" => lane.state.end_frame(Instant::now()),
            "scope changed" => {
                let changed = Scope { connection: 42, ..scope() };
                assert!(lane.state.scope_changed(Some(&changed)));
                assert!(lane.state.cancel());
            }
            _ => assert!(lane.state.cancel()),
        }
        assert!(!lane.state.carrying(), "{reason}");
        assert_eq!(lane.release(outside, Some(&scope()), true), None, "{reason}");
        assert!(lane.state.suppress_click, "{reason}");
    }
}

fn display(state: &TabReorder, session: &str, mut ids: [&'static str; 3]) -> [&'static str; 3] {
    state.project(session, &mut ids, |s| s);
    ids
}

#[test]
fn projection_waits_for_ack_and_an_authoritative_revision_at_least_that_new() {
    let mut state = TabReorder::default();
    let token = state.submit("s".into(), Move { tab: "a".into(), before: None });
    let initial = ["a", "b", "c"];
    assert_eq!(display(&state, "s", initial), ["b", "c", "a"]);
    assert_eq!(display(&state, "other", initial), initial);
    state.observe("s", 11);
    assert!(state.awaiting("s", token));
    state.acknowledge("s", token, 11);
    state.observe("s", 10);
    assert_eq!(display(&state, "s", initial), ["b", "c", "a"]);
    // A later move by another client wins over the projection.
    let newer = ["c", "a", "b"];
    state.observe("s", 12);
    assert_eq!(display(&state, "s", newer), newer);
    assert!(!state.awaiting("s", token));
}

#[test]
fn failed_move_reveals_latest_server_order_and_its_reply_cannot_touch_the_next_move() {
    let mut state = TabReorder::default();
    let failed = state.submit("s".into(), Move { tab: "a".into(), before: None });
    let current = ["b", "a", "c"];
    assert_eq!(display(&state, "s", current), ["b", "c", "a"]);
    assert!(state.fail("s", failed));
    assert_eq!(display(&state, "s", current), current);
    let next = state.submit("s".into(), Move { tab: "c".into(), before: Some("b".into()) });
    state.acknowledge("s", failed, 10);
    assert!(!state.fail("s", failed));
    state.observe("s", 10);
    assert!(state.awaiting("s", next));
    assert_eq!(display(&state, "s", current), ["c", "b", "a"]);
}

#[test]
fn a_reply_from_a_connection_that_moved_on_leaves_the_wait_alone() {
    let mut state = TabReorder::default();
    let token = state.submit("s".into(), Move { tab: "a".into(), before: None });
    assert!(matches!(state.reply(false, "s", token, Ok(12)), Replied::Stale));
    assert!(state.awaiting("s", token));
    assert_eq!(display(&state, "s", ["a", "b", "c"]), ["b", "c", "a"]);
    assert!(matches!(state.reply(true, "s", token + 1, Ok(12)), Replied::Stale));
    assert!(matches!(state.reply(true, "s", token, Ok(12)), Replied::Moved));
    // The order arrived before the read that confirms it, so the read has
    // nothing left to change.
    state.observe("s", 12);
    assert!(matches!(state.reply(true, "s", token, Ok(12)), Replied::Stale));
    assert!(matches!(state.confirm(true, "s", token, None), Confirmed::Stale));
}

#[test]
fn a_read_that_brought_nothing_keeps_the_projection_until_the_order_arrives() {
    let mut state = TabReorder::default();
    let token = state.submit("s".into(), Move { tab: "a".into(), before: None });
    assert!(matches!(state.reply(true, "s", token, Ok(12)), Replied::Moved));
    // The move happened, so a read that failed is no reason to drop the
    // dropped order: it is not a failure of the move itself.
    assert!(matches!(state.confirm(true, "s", token, None), Confirmed::Refresh));
    assert_eq!(display(&state, "s", ["a", "b", "c"]), ["b", "c", "a"]);
    state.observe("s", 11);
    assert_eq!(display(&state, "s", ["a", "b", "c"]), ["b", "c", "a"]);
    // The ordinary read brings the move, and the projection goes with it.
    state.observe("s", 12);
    assert_eq!(display(&state, "s", ["b", "c", "a"]), ["b", "c", "a"]);
    assert!(matches!(state.confirm(true, "s", token, None), Confirmed::Stale));
}

#[test]
fn a_removed_sessions_reorder_no_longer_blocks_transfers() {
    let mut state = TabReorder::default();
    let movement = Move { tab: "a".into(), before: None };
    let token = state.submit("s".into(), movement.clone());
    state.acknowledge("s", token, 10);
    state.queue("s".into(), movement);
    assert!(state.any_pending());
    state.retain_pending(|session| session != "s");
    assert!(!state.any_pending());
    assert!(matches!(state.reply(true, "s", token, Ok(10)), Replied::Stale));
}

#[test]
fn a_confirmation_hands_the_view_back_to_the_window() {
    let mut state = TabReorder::default();
    let token = state.submit("s".into(), Move { tab: "a".into(), before: None });
    state.acknowledge("s", token, 13);
    let view = json!({"revision": 13, "session_id": "s"});
    assert!(matches!(state.confirm(true, "s", token, Some(view.clone())), Confirmed::View(read) if read == view));
    assert!(matches!(state.confirm(false, "s", token, Some(view)), Confirmed::Stale));
}

#[test]
fn a_drop_while_a_move_waits_is_shown_and_sent_once_after_it_resolves() {
    let mut state = TabReorder::default();
    let first = state.submit("s".into(), Move { tab: "a".into(), before: None });
    state.queue("s".into(), Move { tab: "c".into(), before: Some("b".into()) });
    let shown = ["a", "b", "c"];
    assert_eq!(display(&state, "s", shown), ["c", "b", "a"]);
    assert_eq!(state.take_queued("s"), Some(Move { tab: "c".into(), before: Some("b".into()) }));
    assert_eq!(state.take_queued("s"), None);
    // The first move still owns the projection until the server answers.
    assert_eq!(display(&state, "s", shown), ["b", "c", "a"]);
    assert!(state.awaiting("s", first));
    state.disconnect();
    assert!(!state.queued.contains_key("s"));
    assert_eq!(display(&state, "s", shown), shown);
}
