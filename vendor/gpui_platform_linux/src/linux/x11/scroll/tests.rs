// Modified by the rex-ox project; see patches/README.md.

use super::*;
use gpui::{point, px};

const TARGET: ScrollTarget = ScrollTarget { device: 10, window: 100 };

fn position(x: f32) -> Point<Pixels> {
    point(px(x), px(20.0))
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn idle_deadline_tracks_the_last_scroll_and_ends_once() {
    let mut scroll = FingerScroll::default();
    let now = Instant::now();
    assert_eq!(scroll.sample(TARGET, position(10.0), 0, now), (false, TouchPhase::Started));
    let id = scroll.active().unwrap().id;
    assert!(scroll.expire(id, now + ms(119)).is_none());
    assert_eq!(scroll.sample(TARGET, position(11.0), 119, now + ms(119)), (false, TouchPhase::Moved));
    assert_eq!(scroll.active().unwrap().deadline, now + ms(239));
    // Pointer movement updates the end location, not its deadline.
    let latest = position(50.0);
    scroll.update_position(latest);
    assert!(scroll.expire(id, now + ms(120)).is_none());
    assert!(scroll.expire(id, now + ms(238)).is_none());
    let end = scroll.expire(id, now + ms(239)).unwrap();
    assert_eq!(end.position, latest);
    assert!(scroll.expire(id, now + ms(240)).is_none());
    assert_eq!(scroll.sample(TARGET, position(12.0), 250, now + ms(250)), (false, TouchPhase::Started));
    assert_ne!(scroll.active().unwrap().id, id);
}

#[test]
fn queued_xi_motion_splits_at_120_ms_across_timestamp_wrap() {
    let mut scroll = FingerScroll::default();
    let now = Instant::now();
    let near_wrap = u32::MAX - 31;
    assert_eq!(scroll.sample(TARGET, position(10.0), near_wrap, now), (false, TouchPhase::Started));
    assert_eq!(scroll.sample(TARGET, position(11.0), 87, now), (false, TouchPhase::Moved));
    let old = scroll.active().unwrap().id;
    assert_eq!(scroll.sample(TARGET, position(12.0), 207, now), (true, TouchPhase::Started));
    let new = scroll.active().unwrap().id;
    assert_ne!(old, new);
    assert!(scroll.expire(old, now + IDLE).is_none());
    assert!(scroll.expire(new, now + IDLE).is_some());
}

#[test]
fn expired_loop_deadline_is_checked_before_motion() {
    let mut scroll = FingerScroll::default();
    let now = Instant::now();
    scroll.sample(TARGET, position(1.0), 10, now);
    let old = scroll.active().unwrap().id;
    assert_eq!(scroll.sample(TARGET, position(2.0), 20, now + IDLE), (true, TouchPhase::Started));
    assert!(scroll.expire(old, now + IDLE * 2).is_none());
}

#[test]
fn devices_and_windows_do_not_inherit_each_others_burst() {
    let mut scroll = FingerScroll::default();
    let now = Instant::now();
    scroll.sample(TARGET, position(1.0), 0, now);
    let old = scroll.active().unwrap().id;
    let other_device = ScrollTarget { device: 11, ..TARGET };
    assert_eq!(scroll.sample(other_device, position(2.0), 121, now), (false, TouchPhase::Started));
    let device = scroll.active().unwrap().id;
    let other_window = ScrollTarget { window: 101, ..other_device };
    assert_eq!(scroll.sample(other_window, position(3.0), 122, now), (false, TouchPhase::Started));
    assert!(scroll.expire(old, now + IDLE).is_none());
    assert!(scroll.expire(device, now + IDLE).is_none());
    assert_eq!(scroll.active().unwrap().id.target, other_window);
}

#[test]
fn invalidation_and_return_to_same_target_leave_old_timer_stale() {
    let mut scroll = FingerScroll::default();
    let now = Instant::now();
    scroll.sample(TARGET, position(1.0), 0, now);
    let old = scroll.active().unwrap().id;
    scroll.clear();
    assert!(scroll.expire(old, now + IDLE).is_none());
    assert_eq!(scroll.sample(TARGET, position(2.0), 10, now), (false, TouchPhase::Started));
    assert!(scroll.expire(old, now + IDLE).is_none());
    let current = scroll.active().unwrap().id;
    assert!(scroll.expire(current, now + IDLE).is_some());
}

#[test]
fn ungrab_enter_restores_the_scroll_target_without_a_normal_enter() {
    let mut scroll = FingerScroll::default();
    let window = TARGET.window;
    let now = Instant::now();
    let master = 2;
    scroll.enter_window(master, window, xinput::NotifyMode::GRAB);
    assert!(!scroll.is_over(master, window));
    scroll.enter_window(master, window, xinput::NotifyMode::UNGRAB);
    assert!(scroll.is_over(master, window));
    assert_eq!(scroll.sample(TARGET, position(5.0), 1, now), (false, TouchPhase::Started));
    let burst = scroll.active().unwrap();
    scroll.enter_window(master, window, xinput::NotifyMode::NORMAL);
    scroll.leave_window(master, window + 1);
    assert!(scroll.is_over(master, window));
    assert!(scroll.expire(burst.id, now + IDLE).is_some());
    scroll.leave_window(master, window);
    assert!(!scroll.is_over(master, window));
}

#[test]
fn motion_confirms_a_grab_window_when_release_sends_no_enter() {
    let mut scroll = FingerScroll::default();
    let master = 2;
    let window = TARGET.window;
    scroll.enter_window(master, window, xinput::NotifyMode::GRAB);
    let mut motion = xinput::MotionEvent { deviceid: master, event: window, button_mask: vec![2], ..Default::default() };
    scroll.observe_motion(&motion);
    assert!(!scroll.is_over(master, window), "a drag may be delivered outside the window");

    motion.button_mask[0] = 0;
    scroll.observe_motion(&motion);
    assert!(scroll.is_over(master, window), "ordinary motion resumes without another crossing");
    scroll.enter_window(master, window, xinput::NotifyMode::GRAB);
    scroll.leave_window(master, window);
    scroll.observe_motion(&motion);
    assert!(!scroll.is_over(master, window), "leaving discards the unconfirmed target");
}

#[test]
fn independent_master_pointers_keep_their_own_scroll_windows() {
    let mut scroll = FingerScroll::default();
    let normal = xinput::NotifyMode::NORMAL;
    scroll.enter_window(2, 100, normal);
    scroll.enter_window(8, 101, normal);
    assert!(scroll.is_over(2, 100));
    assert!(scroll.is_over(8, 101));
    assert!(!scroll.is_over(2, 101));
    scroll.enter_window(8, 100, normal);
    scroll.leave_window(8, 100);
    assert!(scroll.is_over(2, 100));
    assert!(!scroll.is_over(8, 100));
    scroll.enter_window(8, 100, normal);
    scroll.forget_window(100);
    assert!(!scroll.is_over(2, 100));
    assert!(!scroll.is_over(8, 100));
    scroll.enter_window(2, 101, normal);
    scroll.forget_master(2);
    assert!(!scroll.is_over(2, 101));
}

#[test]
fn restacking_preserves_geometry_in_both_coordinate_spaces() {
    let mut geometry = ConfigureGeometry::new(10, 20, 100, 200);
    let window = TARGET.window;
    let mut event = xproto::ConfigureNotifyEvent {
        response_type: xproto::CONFIGURE_NOTIFY_EVENT,
        window,
        x: 10,
        y: 20,
        width: 100,
        height: 200,
        ..Default::default()
    };
    event.above_sibling = window + 1;
    assert!(!geometry.update(event).1, "initial restack must not cancel the burst");

    geometry.reparent(0, 24);
    let root = xproto::ConfigureNotifyEvent { response_type: event.response_type | 0x80, ..event };
    assert!(geometry.update(root).1, "root origin after reparenting was unknown");
    let native = xproto::ConfigureNotifyEvent { x: 0, y: 24, ..event };
    assert!(!geometry.update(native).1, "restacking must preserve the idle deadline");
    assert!(!geometry.update(root).1, "a synthetic restack notification must preserve it too");
    assert!(geometry.update(xproto::ConfigureNotifyEvent { x: 11, ..root }).1);
    assert!(geometry.update(xproto::ConfigureNotifyEvent { width: 110, ..native }).1);
    assert!(!geometry.update(xproto::ConfigureNotifyEvent { width: 110, ..native }).1);
    assert!(geometry.update(xproto::ConfigureNotifyEvent { x: 2, width: 110, ..native }).1);
}

#[test]
fn calloop_delivers_idle_deadline_without_another_input_event() {
    use calloop::{
        EventLoop,
        timer::{TimeoutAction, Timer},
    };

    let mut event_loop = EventLoop::try_new().unwrap();
    let mut scroll = FingerScroll::default();
    let now = Instant::now();
    scroll.sample(TARGET, position(5.0), 0, now);
    let burst = scroll.active().unwrap();
    event_loop
        .handle()
        .insert_source(Timer::from_deadline(burst.deadline), move |deadline, _, count| {
            assert_eq!(deadline, burst.deadline);
            assert!(scroll.expire(burst.id, Instant::now()).is_some());
            *count += 1;
            TimeoutAction::Drop
        })
        .unwrap();
    let limit = now + Duration::from_secs(2);
    let mut count = 0;
    while count == 0 && Instant::now() < limit {
        event_loop.dispatch(ms(200), &mut count).unwrap();
    }
    assert_eq!(count, 1);
    event_loop.dispatch(Duration::ZERO, &mut count).unwrap();
    assert_eq!(count, 1);
}
