//! Local window geometry, independent of the session visible in the window.

use std::{cell::Cell, collections::HashMap, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use gpui_kit::{App, Bounds, Context, Global, Pixels, Size, Task, Window, WindowBounds, WindowId, px, size};
use serde_json::Value;

mod persistence;
mod sidebar;
pub(crate) mod x11;

use persistence::{Lease, Profile};
pub(super) use sidebar::SidebarWindow;

pub(super) const MIN_FRAME_WIDTH: f32 = 720.;

const SETTLE: Duration = Duration::from_millis(350);
const DEFAULT_SIZE: [f32; 2] = [1280., 820.];

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    normal: [f32; 2],
    maximized: bool,
    fullscreen: bool,
}

impl Record {
    const fn normal(normal: [f32; 2]) -> Self {
        Self { normal, maximized: false, fullscreen: false }
    }

    pub(crate) fn valid(self) -> bool {
        self.normal.iter().all(|v| v.is_finite() && (1.0..=65535.).contains(v))
    }

    pub(crate) fn capture(ws: &super::Workspace, window: &Window, cx: &App) -> Self {
        let size = window.window_bounds().get_bounds().size;
        let width = ws.sidebar_restore_width(size.width.as_f32(), cx.background_executor().now());
        let mut record = Self::normal([width, size.height.into()]);
        if cx.compositor_name() == "X11" {
            // X11 reports the outer frame while maximized, not the restore size.
            if window.is_maximized() || window.is_fullscreen() {
                return cx
                    .try_global::<State>()
                    .and_then(|s| s.windows.get(&window.window_handle().window_id())?.normal)
                    .unwrap_or(Self::normal(DEFAULT_SIZE));
            }
        } else {
            record.maximized = window.is_maximized();
            record.fullscreen = window.is_fullscreen();
        }
        record
    }

    fn parse(raw: &Value) -> Option<Self> {
        let normal: [f32; 2] = serde_json::from_value(raw.get("normal")?.clone()).ok()?;
        let (maximized, fullscreen) = match raw.get("mode").and_then(Value::as_str) {
            Some("normal") => (false, false),
            Some("maximized") => (true, false),
            Some("fullscreen") => (false, true),
            Some(_) => return None,
            None => (raw.get("maximized")?.as_bool()?, raw.get("fullscreen")?.as_bool()?),
        };
        normal.iter().all(|v| v.is_finite() && *v > 0.).then_some(Self { normal, maximized, fullscreen })
    }
}

fn path() -> Option<PathBuf> {
    Some(crate::last_session::state_dir()?.join("workspace-window.json"))
}

fn fit(normal: [f32; 2], minimum: Size<Pixels>, display: Size<Pixels>) -> Size<Pixels> {
    size(px(normal[0]), px(normal[1])).max(&minimum).min(&display)
}

pub(super) struct Launch {
    pub bounds: WindowBounds,
    fullscreen: bool,
    maximize_first: bool,
    fit_on_enter: bool,
    fit_x11: bool,
}

impl Launch {
    pub fn new(cx: &App, minimum: Size<Pixels>, restart: Option<Record>) -> Self {
        // An ordinary source window can itself be in an update and unreadable.
        let first_ordinary = super::workspace_windows(cx)
            .iter()
            .all(|handle| handle.read(cx).is_ok_and(|workspace| workspace.is_quick_terminal()));
        let record = restart.or_else(|| first_ordinary.then(|| Profile::load(&path()?)?.record).flatten());
        let displays = cx.displays();
        let display = cx.primary_display().or_else(|| (displays.len() == 1).then(|| displays[0].clone()));
        let maximum = display.map_or(size(px(f32::MAX), px(f32::MAX)), |d| d.visible_bounds().size);
        let normal = fit(record.map_or(DEFAULT_SIZE, |r| r.normal), minimum, maximum);
        let bounds = Bounds::centered(None, normal, cx);
        let wayland = cx.compositor_name() == "Wayland";
        let maximized = wayland && record.is_some_and(|r| r.maximized);
        let fullscreen = wayland && record.is_some_and(|r| r.fullscreen);
        Self {
            bounds: if maximized && !fullscreen {
                WindowBounds::Maximized(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            },
            fullscreen,
            maximize_first: maximized && fullscreen,
            fit_on_enter: wayland && displays.len() != 1 && record.is_some(),
            fit_x11: cx.compositor_name() == "X11" && record.is_some(),
        }
    }

    pub fn apply(self, window: &mut Window, cx: &Context<super::Workspace>) {
        if self.fit_x11 {
            window.on_next_frame(fit_x11_on_map);
        }
        if self.fit_on_enter {
            let pending = Rc::new(Cell::new(None));
            let fitting = pending.clone();
            window
                .observe_window_display(move |window, cx| {
                    if let Some(display) = window.display(cx) {
                        fit_on_output(window, &fitting, display.visible_bounds().size);
                    }
                })
                .detach();
            cx.observe_window_bounds(window, move |_, window, cx| {
                // A maximized launch's normal bounds are only writable after unmaximize.
                if let Some(Some(output)) =
                    pending.get().or_else(|| window.display(cx).map(|d| Some(d.visible_bounds().size)))
                {
                    fit_on_output(window, &pending, output);
                }
            })
            .detach();
        }
        if self.fullscreen {
            // The compositor needs a mapped frame before it can remember the
            // geometry to return to, and a maximized frame if both modes were saved.
            let maximize = self.maximize_first;
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |window, _| {
                    if maximize && !window.is_maximized() {
                        window.zoom_window();
                        fullscreen_after_maximize(window, std::time::Instant::now() + Duration::from_secs(1));
                    } else if !window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                })
            });
        }
    }
}

fn fit_x11_on_map(window: &mut Window, cx: &mut App) {
    let Some(xid) = x11::window_id(window) else { return };
    let initial = window.bounds().size;
    let scale = window.scale_factor();
    let handle = window.window_handle();
    let executor = cx.background_executor().clone();
    let monitor = executor.clone().spawn(async move {
        // A window manager can finish mapping after GPUI's first frame.
        let deadline = std::time::Instant::now() + SETTLE;
        loop {
            match x11::mapped_monitor(xid, scale) {
                Some(x11::Placement::Mapped(output)) => return Some(output),
                Some(x11::Placement::Mapping) if std::time::Instant::now() < deadline => {
                    executor.timer(Duration::from_millis(25)).await;
                }
                _ => return None,
            }
        }
    });
    cx.spawn(async move |cx| {
        if let Some(output) = monitor.await {
            let _ = handle.update(cx, |_, window, _| {
                let target = initial.min(&output);
                if window.bounds().size == initial
                    && !window.is_maximized()
                    && !window.is_fullscreen()
                    && target != initial
                {
                    window.resize(target);
                }
            });
        }
    })
    .detach();
}

fn fit_on_output(window: &mut Window, pending: &Cell<Option<Option<Size<Pixels>>>>, output: Size<Pixels>) {
    if pending.get() == Some(None) {
        return;
    }
    if window.is_maximized() || window.is_fullscreen() {
        pending.set(Some(Some(output)));
        return;
    }
    pending.set(Some(None));
    let current = window.bounds().size;
    let target = current.min(&output);
    if target != current {
        window.resize(target);
    }
}

fn fullscreen_after_maximize(window: &Window, deadline: std::time::Instant) {
    window.on_next_frame(move |window, _| {
        if window.is_maximized() || std::time::Instant::now() >= deadline {
            window.on_next_frame(|window, _| {
                if !window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
            });
        } else {
            fullscreen_after_maximize(window, deadline);
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sample {
    Wayland(Record),
    X11 { xid: u32, size: [f32; 2], scale: f32, cached_special: bool, restore_width: f32 },
}

impl Sample {
    fn xid(self) -> Option<u32> {
        if let Self::X11 { xid, .. } = self { Some(xid) } else { None }
    }
}

#[derive(Default)]
struct X11Size {
    normal: Option<Record>,
    special_size: Option<[u16; 2]>,
}

impl X11Size {
    /// Without a server reading, GPUI's cached flags stand in for the window
    /// manager's, which is what the size was saved from before the reading existed.
    fn settle(&mut self, sample: Sample, frame: Option<x11::Frame>) -> Option<Record> {
        if let Sample::X11 { size, scale, cached_special, restore_width, .. } = sample {
            let frame = frame.unwrap_or_else(|| x11::Frame {
                device_size: size.map(|v| (v * scale).round().clamp(0., f32::from(u16::MAX)) as u16),
                special: cached_special,
            });
            if frame.special {
                self.special_size = Some(frame.device_size);
            } else if self.special_size != Some(frame.device_size)
                && (!cached_special || self.special_size.is_some())
                && frame.device_size.map(f32::from) == size.map(|v| (v * scale).round())
            {
                // A flag can clear before the WM restores the normal frame.
                // Only a matching, non-special frame can replace the record.
                self.special_size = None;
                self.normal = Some(Record::normal([restore_width, size[1]]));
            }
        }
        self.normal
    }
}

#[derive(Default)]
struct State {
    last: Option<(WindowId, Sample)>,
    lease: Option<Arc<Lease>>,
    claim: Option<Task<()>>,
    timer: Option<Task<()>>,
    closing: Option<Task<()>>,
    windows: HashMap<WindowId, X11Size>,
    activation_order: Vec<WindowId>,
}
impl Global for State {}

impl State {
    fn record(&mut self, frame: Option<x11::Frame>) -> Option<Record> {
        let (id, sample) = self.last?;
        resolve(sample, self.windows.entry(id).or_default(), frame)
    }
}

fn resolve(sample: Sample, x11: &mut X11Size, frame: Option<x11::Frame>) -> Option<Record> {
    match sample {
        Sample::Wayland(record) => Some(record),
        Sample::X11 { .. } => x11.settle(sample, frame),
    }
}

fn flush_on_close(cx: &mut App) {
    let executor = cx.background_executor().clone();
    let state = cx.global_mut::<State>();
    state.timer = None;
    state.claim = None;
    if let (Some((id, sample)), Some(lease), Some(path)) = (state.last, state.lease.clone(), path()) {
        let version = lease.next_sample();
        lease.blur();
        // The window may be gone by the time the server is asked; settle then
        // falls back to the cached flags. Reading it here would block the UI
        // thread on a new X connection.
        let mut x11 = state.windows.remove(&id).unwrap_or_default();
        let retry = executor.clone();
        state.closing = Some(executor.spawn(async move {
            let frame = sample.xid().and_then(x11::frame);
            let write = resolve(sample, &mut x11, frame).map(|record| (version, record));
            lease.retry(path, write, retry).await;
        }));
    }
    state.last = None;
}

pub(super) fn install(cx: &mut App) {
    if cx.has_global::<State>() {
        return;
    }
    cx.set_global(State::default());
    cx.on_window_closed(|cx, id| {
        if cx.global::<State>().last.is_some_and(|(owner, _)| owner == id) {
            flush_on_close(cx);
        }
        cx.global_mut::<State>().windows.remove(&id);
        cx.global_mut::<State>().activation_order.retain(|w| *w != id);
    })
    .detach();
    cx.on_app_quit(|cx| {
        if cx.global::<State>().last.is_some() {
            flush_on_close(cx);
        }
        let pending = cx.global_mut::<State>().closing.take();
        let deadline = cx.background_executor().timer(Duration::from_millis(150));
        async move {
            if let Some(pending) = pending {
                // Stay within GPUI's quit budget if another writer holds the lock.
                futures::future::select(pending, deadline).await;
            }
        }
    })
    .detach();
}

// X11 starts out Hidden before MapNotify. Wayland only reports Hidden after suspension.
pub(crate) fn mapped(window: &Window, cx: &App) -> bool {
    cx.compositor_name() != "X11" || x11::window_id(window).is_some_and(x11::mapped)
}

pub(crate) fn activation_order(id: WindowId, cx: &App) -> Option<usize> {
    cx.try_global::<State>()?.activation_order.iter().position(|w| *w == id)
}

pub(super) fn blur(window: &Window, cx: &mut App) {
    if let Some(state) = cx.try_global::<State>()
        && state.last.is_some_and(|(id, _)| id == window.window_handle().window_id())
        && let Some(lease) = &state.lease
    {
        lease.blur();
    }
}

pub(super) fn observe(ws: &super::Workspace, window: &Window, cx: &mut App, activation: bool) {
    if !cx.has_global::<State>() || !window.is_window_active() {
        return;
    }
    if activation {
        let id = window.window_handle().window_id();
        let order = &mut cx.global_mut::<State>().activation_order;
        order.retain(|w| *w != id);
        order.push(id);
    }
    let Some(path) = path() else { return };
    let bounds = window.window_bounds().get_bounds().size;
    let size = [f32::from(bounds.width), f32::from(bounds.height)];
    if !size.iter().all(|v| v.is_finite() && *v > 0.) {
        return;
    }
    let cached_special = window.is_fullscreen() || window.is_maximized();
    let restore_width = ws.sidebar_restore_width(size[0], cx.background_executor().now());
    let sample = match cx.compositor_name() {
        "Wayland" => Sample::Wayland(Record {
            normal: [restore_width, size[1]],
            maximized: window.is_maximized(),
            fullscreen: window.is_fullscreen(),
        }),
        "X11" => {
            let Some(xid) = x11::window_id(window) else { return };
            // The WM confirms the actual frame, not the width we'll use on launch.
            Sample::X11 { xid, size, scale: window.scale_factor(), cached_special, restore_width }
        }
        _ => return,
    };
    let id = window.window_handle().window_id();
    let executor = cx.background_executor().clone();
    let state = cx.global_mut::<State>();
    if activation {
        // A closed workspace's final write must still land. Its lease already
        // refuses to overwrite a newer owner.
        if let Some(old) = state.lease.as_ref().filter(|_| state.last.is_some()) {
            old.cancel();
        }
        let lease = Lease::new(&path, sample);
        state.claim = Some(executor.spawn(lease.clone().retry(path.clone(), None, executor.clone())));
        state.lease = Some(lease);
    } else if state.last.is_none_or(|(owner, previous)| owner != id || previous == sample) {
        return;
    }
    let Some(lease) = state.lease.clone() else { return };
    state.last = Some((id, sample));
    let version = lease.next_sample();
    let timer = executor.timer(SETTLE);
    cx.global_mut::<State>().timer = Some(cx.spawn(async move |cx| {
        timer.await;
        let frame = executor.spawn(async move { sample.xid().and_then(x11::frame) }).await;
        if let Some(record) = cx.update(|cx| cx.global_mut::<State>().record(frame)) {
            executor.spawn(lease.retry(path, Some((version, record)), executor.clone())).await;
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_display_and_minimum_in_logical_pixels() {
        let minimum = size(px(760.), px(564.));
        let screen = size(px(1600.), px(1000.));
        assert_eq!(fit([100., 900.], minimum, screen), size(px(760.), px(900.)));
        assert_eq!(fit([1000., 700.], minimum, screen), size(px(1000.), px(700.)));
        let screen = size(px(800.), px(500.));
        assert_eq!(fit([1000., 700.], minimum, screen), screen);
        assert_eq!(fit([770., 490.], minimum, screen), size(px(770.), px(500.)));
    }

    #[test]
    fn invalid_or_missing_record_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        assert!(Profile::load(&path).is_none());
        for text in [
            "[",
            r#"{"normal":[0,800],"mode":"normal"}"#,
            r#"{"normal":[1e99,800],"mode":"normal"}"#,
            r#"{"normal":[900,800],"mode":"unknown"}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(Profile::load(&path).and_then(|p| p.record), None, "{text}");
        }
        let normal = [900., 620.];
        assert_eq!(
            Record::parse(&serde_json::json!({"normal":normal, "maximized":true, "fullscreen":true})),
            Some(Record { normal, maximized: true, fullscreen: true })
        );
    }

    fn x11_sample(size: [f32; 2], scale: f32, cached_special: bool) -> Sample {
        Sample::X11 { xid: 1, size, scale, cached_special, restore_width: size[0] }
    }

    fn settle(state: &mut X11Size, size: [u16; 2], cache: bool, server: bool) -> Option<Record> {
        state
            .settle(x11_sample(size.map(f32::from), 1., cache), Some(x11::Frame { device_size: size, special: server }))
    }

    #[test]
    fn x11_late_notification_is_distinguishable_from_a_genuine_normal_resize() {
        for server_already_maximized in [false, true] {
            let mut state = X11Size::default();
            let normal = [900, 620];
            let large = [1540, 940];
            settle(&mut state, normal, false, false);
            let expected = Some(Record::normal(if server_already_maximized { normal } else { large }.map(f32::from)));
            assert_eq!(settle(&mut state, large, false, server_already_maximized), expected);
            assert_eq!(settle(&mut state, large, true, true), expected);
            assert_eq!(settle(&mut state, [1600, 1000], true, true), expected);
            assert_eq!(settle(&mut state, large, true, true), expected);
        }
    }

    #[test]
    fn x11_a_frame_that_is_no_longer_current_cannot_replace_the_normal_size() {
        let mut state = X11Size::default();
        let expected = settle(&mut state, [900, 620], false, false);
        let sample = x11_sample([1100., 700.], 1., false);
        assert_eq!(state.settle(sample, Some(x11::Frame { device_size: [1200, 800], special: false })), expected);
        let cached = x11_sample([1100., 700.], 1., true);
        assert_eq!(state.settle(cached, None), expected);
    }

    #[test]
    fn x11_checks_the_hidden_frame_before_saving_the_open_width() {
        let mut state = X11Size::default();
        let sample =
            Sample::X11 { xid: 1, size: [968., 700.], scale: 1.5, cached_special: false, restore_width: 1200. };
        let frame = |width| Some(x11::Frame { device_size: [width, 1050], special: false });
        assert_eq!(state.settle(sample, frame(1800)), None);
        assert_eq!(state.settle(sample, frame(1452)), Some(Record::normal([1200., 700.])));
    }

    #[test]
    fn x11_without_a_server_reading_falls_back_to_the_cached_flags() {
        let mut state = X11Size::default();
        assert_eq!(state.settle(x11_sample([600., 400.], 1.5, false), None), Some(Record::normal([600., 400.])));
        assert_eq!(state.settle(x11_sample([900., 700.], 1.5, true), None), Some(Record::normal([600., 400.])));
    }

    #[test]
    fn x11_restored_geometry_wins_in_both_exit_orders() {
        for cached_special in [false, true] {
            let mut state = X11Size::default();
            settle(&mut state, [900, 620], false, false);
            settle(&mut state, [1540, 940], true, true);
            assert_eq!(settle(&mut state, [1540, 940], false, false), Some(Record::normal([900., 620.])));
            assert_eq!(settle(&mut state, [930, 650], cached_special, false), Some(Record::normal([930., 650.])));
        }
    }
}
