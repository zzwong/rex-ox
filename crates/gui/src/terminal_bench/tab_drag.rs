//! Window-local input only. The lab owns the output stream and its lifetime.

use std::{cell::RefCell, io::Write};

use gpui_kit::{MouseButton, Pixels, Point, Window};
use serde_json::json;

const LIMIT: u32 = 4096;

#[derive(Clone, Copy)]
struct Sample {
    surface: u64,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
    outside: bool,
    button: Option<MouseButton>,
}

impl Sample {
    fn new(window: &Window, position: Point<Pixels>, button: Option<MouseButton>) -> Self {
        let size = window.viewport_size();
        Self {
            surface: window.window_handle().window_id().as_u64(),
            x: position.x.as_f32(),
            y: position.y.as_f32(),
            width: size.width.as_f32(),
            height: size.height.as_f32(),
            scale: window.scale_factor(),
            outside: !crate::chrome::visible_frame(window).contains(&position),
            button,
        }
    }
}

struct Press {
    source: u64,
    last: Sample,
    down: bool,
}

#[derive(Default)]
struct Trace {
    sequence: u32,
    gesture: u32,
    press: Option<Press>,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = RefCell::new(
        (std::env::var_os("REX_TAB_DRAG_TRACE").as_deref() == Some("1".as_ref())).then(Trace::default)
    );
}

impl Trace {
    fn emit(&mut self, kind: &'static str, sample: Sample) {
        if self.sequence >= LIMIT {
            if self.sequence == LIMIT {
                let _ = writeln!(std::io::stderr().lock(), "tab-drag {{\"event\":\"truncated\"}}");
                self.sequence += 1;
            }
            return;
        }
        self.sequence += 1;
        let entry = json!({
            "event": kind,
            "sequence": self.sequence,
            "gesture": self.gesture,
            "surface": sample.surface,
            "position": [sample.x, sample.y],
            "size": [sample.width, sample.height],
            "scale": sample.scale,
            "outside": sample.outside,
            "button": sample.button.map(|button| format!("{button:?}")),
        });
        // A closed evidence stream must not interfere with input dispatch.
        let _ = writeln!(std::io::stderr().lock(), "tab-drag {entry}");
    }
}

pub(crate) fn new_left_down() {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace
            && let Some(press) = trace.press.take().filter(|p| p.down)
        {
            trace.emit("superseded", press.last);
        }
    });
}

pub(crate) fn press(window: &Window, position: Point<Pixels>, lane: &'static str) -> Option<u32> {
    TRACE.with_borrow_mut(|trace| {
        let trace = trace.as_mut()?;
        let sample = Sample::new(window, position, Some(MouseButton::Left));
        trace.gesture += 1;
        trace.press = Some(Press { source: sample.surface, last: sample, down: true });
        trace.emit(lane, sample);
        Some(trace.gesture)
    })
}

pub(crate) fn motion(window: &Window, position: Point<Pixels>, button: Option<MouseButton>) {
    TRACE.with_borrow_mut(|trace| {
        let Some(trace) = trace else { return };
        let Some(press) = trace.press.as_mut().filter(|press| press.down) else { return };
        let sample = Sample::new(window, position, button);
        if sample.surface == press.source {
            press.last = sample;
        }
        trace.emit("motion", sample);
    });
}

pub(crate) fn release(window: &Window, position: Point<Pixels>) {
    TRACE.with_borrow_mut(|trace| {
        let Some(trace) = trace else { return };
        let Some(press) = trace.press.as_mut() else { return };
        let sample = Sample::new(window, position, Some(MouseButton::Left));
        press.down = false;
        if sample.surface == press.source {
            press.last = sample;
        }
        trace.emit("release", sample);
    });
}

pub(crate) fn while_held(window: &Window, event: &'static str) {
    TRACE.with_borrow_mut(|trace| {
        let Some(trace) = trace else { return };
        let Some(press) = trace.press.as_ref().filter(|p| p.down) else { return };
        let sample = Sample::new(window, window.mouse_position(), press.last.button);
        if sample.surface == press.source {
            trace.emit(event, sample);
        }
    });
}

pub(crate) fn cancel(gesture: Option<u32>) {
    TRACE.with_borrow_mut(|trace| {
        let Some(trace) = trace else { return };
        if gesture == Some(trace.gesture)
            && let Some(press) = &trace.press
        {
            trace.emit("cancel", press.last);
        }
    });
}
