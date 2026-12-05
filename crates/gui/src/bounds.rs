//! Where the window puts the controls a lab has to click.
//!
//! Off unless [`BOUNDS_ENV`] names a file. Then every control that reports
//! itself appends its bounds there, one JSON line each time they change, or
//! one saying it is gone when it stops being drawn. The lab's smoke test
//! finds controls by these IDs instead of by fixed coordinates, which move
//! whenever the layout changes; see `tools/lab/smoke.py`.
//!
//! An element reports the bounds it is laid out at, and a painted control,
//! such as a pane header's buttons, the rectangle it paints. Coordinates are
//! window pixels, so a test adds the window's place on the screen.
//!
//! Control IDs can repeat across windows. Each report names its GPUI window.

use std::{cell::RefCell, collections::HashMap, fs::File, io::Write, path::PathBuf};

use gpui_kit::{base::ElementExt as _, *};

/// Set to a file path, the window appends the bounds of its controls there.
pub const BOUNDS_ENV: &str = "REX_GUI_BOUNDS";

/// A control's place in the window, rounded to whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// One line of the bounds file: a control and its rectangle, or that it is
/// no longer drawn.
fn line(window: u64, id: &str, rect: Option<Rect>) -> String {
    match rect {
        Some(Rect { x, y, w, h }) => {
            serde_json::json!({"window": window, "id": id, "x": x, "y": y, "w": w, "h": h}).to_string()
        }
        None => serde_json::json!({"window": window, "id": id, "gone": true}).to_string(),
    }
}

/// The window rectangle at `scale`, from its top left corner and its size.
fn rect(origin: (f32, f32), size: (f32, f32), scale: f32) -> Rect {
    let round = |v: f32| (v * scale).round() as i32;
    Rect { x: round(origin.0), y: round(origin.1), w: round(size.0), h: round(size.1) }
}

fn of(bounds: Bounds<Pixels>, scale: f32) -> Rect {
    rect(
        (bounds.origin.x.as_f32(), bounds.origin.y.as_f32()),
        (bounds.size.width.as_f32(), bounds.size.height.as_f32()),
        scale,
    )
}

struct Written {
    out: File,
    /// The last rectangle told for each control, so a control that stops
    /// being drawn can be retracted.
    windows: HashMap<u64, Frame>,
}

#[derive(Default)]
struct Frame {
    controls: HashMap<SharedString, Rect>,
    seen: HashMap<SharedString, Rect>,
}

enum Log {
    Off,
    On(Written),
}

thread_local! {
    static LOG: RefCell<Log> = RefCell::new(open());
}

fn open() -> Log {
    let Some(path) = std::env::var_os(BOUNDS_ENV) else { return Log::Off };
    let path = PathBuf::from(path);
    match File::create(&path) {
        Ok(out) => Log::On(Written { out, windows: HashMap::new() }),
        Err(error) => {
            eprintln!("{}: cannot write {}: {error}", BOUNDS_ENV, path.display());
            Log::Off
        }
    }
}

/// Whether the window reports its controls' bounds. Callers check it before
/// building an ID, so a run without the variable makes none.
pub fn enabled() -> bool {
    LOG.with(|log| matches!(&*log.borrow(), Log::On(_)))
}

fn write(out: &mut File, window: u64, id: &SharedString, rect: Option<Rect>) {
    let _ = writeln!(out, "{}", line(window, id, rect));
}

fn record(id: &SharedString, bounds: Bounds<Pixels>, window: &Window) {
    let bounds = of(bounds, window.scale_factor());
    let window = window.window_handle().window_id().as_u64();
    LOG.with(|log| {
        let Log::On(written) = &mut *log.borrow_mut() else { return };
        let frame = written.windows.entry(window).or_default();
        frame.seen.insert(id.clone(), bounds);
        if frame.controls.get(id) != Some(&bounds) {
            write(&mut written.out, window, id, Some(bounds));
            frame.controls.insert(id.clone(), bounds);
        }
    });
}

/// Reports `element`'s own bounds under `id`, alongside whatever it draws.
pub fn watching<T: ParentElement>(element: T, id: impl Into<SharedString>) -> T {
    if !enabled() {
        return element;
    }
    let id = id.into();
    element.on_prepaint(move |bounds, window, _| record(&id, bounds, window))
}

/// Ends each frame's report once everything inside `element` is drawn, so a
/// control that is no longer drawn can be retracted. Attach to a window's
/// root: the canvas it adds is the last child, so it paints after the panes.
pub fn frames<T: ParentElement>(element: T) -> T {
    if !enabled() {
        return element;
    }
    element.child(
        canvas(|_, _, _| {}, |_, _, window, _| end_frame(window.window_handle().window_id().as_u64()))
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
    )
}

/// A control drawn rather than built from elements, such as a pane header's
/// buttons: `bounds` is the rectangle it paints. Reported when it changes,
/// and retracted like the others, since a frame ends after the painting.
pub fn painted(id: impl Into<SharedString>, bounds: Bounds<Pixels>, window: &Window) {
    let id = id.into();
    record(&id, bounds, window);
}

/// Ends a frame: the controls not reported this time are no longer drawn, so
/// a test reading the file sees them go. Attach to the window's root.
fn end_frame(window: u64) {
    LOG.with(|log| {
        let Log::On(written) = &mut *log.borrow_mut() else { return };
        let frame = written.windows.entry(window).or_default();
        let gone: Vec<SharedString> =
            frame.controls.keys().filter(|id| !frame.seen.contains_key(*id)).cloned().collect();
        for id in &gone {
            write(&mut written.out, window, id, None);
            frame.controls.remove(id);
        }
        frame.seen.clear();
    });
}

/// Retracts the controls owned by a window that can no longer draw a frame.
pub fn close_window(window: u64) {
    LOG.with(|log| {
        let Log::On(written) = &mut *log.borrow_mut() else { return };
        if let Some(frame) = written.windows.remove(&window) {
            for id in frame.controls.keys() {
                write(&mut written.out, window, id, None);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_line_names_the_control_and_its_pixels() {
        let rect = Rect { x: 12, y: 34, w: 24, h: 25 };
        assert_eq!(
            line(7, "sidebar-new-session", Some(rect)),
            r#"{"window":7,"id":"sidebar-new-session","x":12,"y":34,"w":24,"h":25}"#
        );
        assert_eq!(line(8, "w:window:1", None), r#"{"window":8,"id":"w:window:1","gone":true}"#);
    }

    #[::core::prelude::v1::test]
    fn an_id_that_needs_escaping_stays_one_line() {
        assert_eq!(line(7, "odd\"id", None), r#"{"window":7,"id":"odd\"id","gone":true}"#);
    }

    #[::core::prelude::v1::test]
    fn a_rectangle_is_rounded_at_the_window_scale() {
        assert_eq!(rect((10.4, 20.6), (4.2, 6.8), 1.0), Rect { x: 10, y: 21, w: 4, h: 7 });
        assert_eq!(rect((10.0, 20.0), (4.0, 6.0), 1.5), Rect { x: 15, y: 30, w: 6, h: 9 });
    }

    #[::core::prelude::v1::test]
    fn a_bounds_becomes_the_window_rectangle() {
        let bounds = Bounds { origin: point(px(3.0), px(4.0)), size: size(px(5.0), px(6.0)) };
        assert_eq!(of(bounds, 1.0), Rect { x: 3, y: 4, w: 5, h: 6 });
    }
}
