// Modified by the rex-ox project; see patches/README.md.

use std::cell::Cell;
use std::time::{Duration, Instant};

use x11rb::protocol::Event;

pub(super) type RequestSequence = u64;

thread_local! {
    static INPUT_TIME: Cell<u32> = const { Cell::new(0) };
    static LATEST_PRESS_TIME: Cell<u32> = const { Cell::new(0) };
    static NEXT_WINDOW_TIME: Cell<Option<u32>> = const { Cell::new(None) };
}

fn scoped<T: Copy, R>(slot: &Cell<T>, value: T, f: impl FnOnce() -> R) -> R {
    struct Restore<'a, T: Copy>(&'a Cell<T>, T);
    impl<T: Copy> Drop for Restore<'_, T> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }
    let _restore = Restore(slot, slot.replace(value));
    f()
}

/// The X server timestamp of the key or button event being dispatched, if any.
pub fn x11_user_event_time() -> Option<u32> {
    let time = INPUT_TIME.get();
    (time != 0).then_some(time)
}

/// Opens one window with the given X11 user event time. Without a triggering
/// gesture, request no initial focus on X11. Other backends ignore the hint.
pub fn with_x11_window_activation<R>(event_time: Option<u32>, open: impl FnOnce() -> R) -> R {
    NEXT_WINDOW_TIME.with(|slot| scoped(slot, Some(event_time.unwrap_or(0)), open))
}

pub(super) fn with_input_time<R>(event: Event, dispatch: impl FnOnce(Event) -> R) -> R {
    let time = match &event {
        // The high bit marks SendEvent, not input from the X server.
        Event::KeyPress(e) if e.response_type & 0x80 == 0 => e.time,
        Event::KeyRelease(e) if e.response_type & 0x80 == 0 => e.time,
        Event::XinputButtonPress(e) if e.response_type & 0x80 == 0 => e.time,
        Event::XinputButtonRelease(e) if e.response_type & 0x80 == 0 => e.time,
        _ => 0,
    };
    // A release completes a gesture; it must not invalidate an action bound to its press.
    if time != 0 && matches!(event, Event::KeyPress(_) | Event::XinputButtonPress(_)) {
        // Presses arrive in server order, so the newest one always replaces the
        // last; comparing would wedge after a 2^31 ms gap reads as going back.
        LATEST_PRESS_TIME.set(time);
    }
    INPUT_TIME.with(|slot| scoped(slot, time, || dispatch(event)))
}

fn after(time: u32, earlier: u32) -> bool {
    // X11 times are wrapping millisecond counters, not ordinary integers.
    (time.wrapping_sub(earlier) as i32) > 0
}

pub(super) fn has_newer_input(time: u32) -> bool {
    let latest = LATEST_PRESS_TIME.get();
    time != 0 && latest != 0 && after(latest, time)
}

pub(super) fn take_window_time() -> Option<u32> {
    NEXT_WINDOW_TIME.take().map(|time| if has_newer_input(time) { 0 } else { time })
}

pub(super) struct PendingActivation {
    pub(super) time: u32,
    pub(super) first_request: Option<RequestSequence>,
    // A window manager may never signal readiness for the initial map.
    deadline: Instant,
}

impl PendingActivation {
    pub(super) fn new(time: u32) -> Option<Self> {
        (time != 0).then(|| Self { time, first_request: None, deadline: Instant::now() + Duration::from_secs(1) })
    }

    pub(super) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(super) fn can_request(&self, property_serial: Option<RequestSequence>) -> bool {
        // A queued WM_STATE event from before our first request is not new
        // evidence that the window is ready.
        self.first_request.is_none_or(|first| property_serial.is_some_and(|serial| serial >= first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xproto::KeyPressEvent;

    #[test]
    fn input_time_is_scoped_to_genuine_dispatch() {
        assert_eq!(x11_user_event_time(), None);
        let mut key = KeyPressEvent { response_type: 2, time: 123, ..Default::default() };
        with_input_time(Event::KeyPress(key), |_| assert_eq!(x11_user_event_time(), Some(123)));
        key.response_type |= 0x80;
        with_input_time(Event::KeyPress(key), |_| assert_eq!(x11_user_event_time(), None));
        assert_eq!(x11_user_event_time(), None);
    }

    #[test]
    fn window_hint_is_consumed_once_and_does_not_leak() {
        with_x11_window_activation(Some(123), || {
            assert_eq!(take_window_time(), Some(123));
            assert_eq!(take_window_time(), None);
        });
        with_x11_window_activation(None, || assert_eq!(take_window_time(), Some(0)));
        with_x11_window_activation(Some(234), || {});
        assert_eq!(take_window_time(), None);
    }

    #[test]
    fn newer_presses_invalidate_a_gesture_even_when_the_clock_wraps() {
        let mut key = KeyPressEvent { response_type: 2, time: u32::MAX, ..Default::default() };
        with_input_time(Event::KeyPress(key), |_| ());
        let gesture = key.time;
        key.time = 1;
        key.response_type = 3;
        with_input_time(Event::KeyRelease(key), |_| ());
        key.response_type = 0x82;
        with_input_time(Event::KeyPress(key), |_| ());
        assert!(!has_newer_input(gesture));
        with_x11_window_activation(Some(gesture), || assert_eq!(take_window_time(), Some(gesture)));

        key.response_type = 2;
        with_input_time(Event::KeyPress(key), |_| ());
        assert!(has_newer_input(gesture));
        assert!(!has_newer_input(1));
        with_x11_window_activation(Some(gesture), || assert_eq!(take_window_time(), Some(0)));

        // A press after a gap longer than half the clock still becomes the
        // newest, so a later gesture isn't taken for a stale one.
        key.time = 1 + (1 << 31) + 10;
        with_input_time(Event::KeyPress(key), |_| ());
        assert!(!has_newer_input(key.time));
    }

    #[test]
    fn followup_requires_a_new_wm_notification_across_wire_serial_wraps() {
        assert!(PendingActivation::new(0).is_none());
        let mut activation = PendingActivation::new(123).unwrap();
        assert!(activation.can_request(None));
        activation.first_request = Some(65_536);
        assert!(!activation.can_request(None));
        assert!(!activation.can_request(Some(0)));
        assert!(!activation.can_request(Some(65_535)));
        assert!(activation.can_request(Some(65_536)));
        assert!(activation.can_request(Some(131_072)));
    }
}
