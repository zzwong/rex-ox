// Modified by the rex-ox project; see patches/README.md.

use std::{cell::Cell, thread::LocalKey};

use crate::{PlatformInput, ScrollEvent, ScrollSource};

thread_local! {
    static PENDING_FINGER: Cell<bool> = const { Cell::new(false) };
    static DISPATCHING_FINGER: Cell<bool> = const { Cell::new(false) };
}

/// Mark one native pointer scroll for the platform's synchronous input callback.
/// The callback consumes the marker before opening an application update.
pub fn with_finger_pointer_scroll<T>(dispatch: impl FnOnce() -> T) -> T {
    let _pending = Scope::set(&PENDING_FINGER, true);
    dispatch()
}

/// Whether the current pointer scroll dispatch came from a finger device.
pub fn current_scroll_is_finger() -> bool {
    DISPATCHING_FINGER.get()
}

pub(crate) fn take_native_finger_scroll(event: &PlatformInput) -> bool {
    PENDING_FINGER.replace(false)
        && matches!(
            event,
            PlatformInput::Scroll(ScrollEvent {
                source: ScrollSource::Pointer,
                ..
            })
        )
}

pub(crate) fn enter_dispatch(finger: bool) -> impl Drop {
    Scope::set(&DISPATCHING_FINGER, finger)
}

struct Scope(&'static LocalKey<Cell<bool>>, bool);

impl Scope {
    fn set(slot: &'static LocalKey<Cell<bool>>, value: bool) -> Self {
        Self(slot, slot.replace(value))
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}
