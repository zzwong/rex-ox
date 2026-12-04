//! Local window geometry, independent of the session visible in the window.

use std::{
    cell::Cell,
    collections::HashMap,
    fs,
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::{App, Bounds, Context, Global, Pixels, Size, Task, Window, WindowBounds, WindowId, px, size};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rustix::fs::{FileType, Mode as Permissions, OFlags, fstat, open};
use serde_json::{Value, json};

const SETTLE: Duration = Duration::from_millis(350);
const DEFAULT_SIZE: [f32; 2] = [1280., 820.];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Record {
    normal: [f32; 2],
    maximized: bool,
    fullscreen: bool,
}

impl Record {
    fn normal(normal: [f32; 2]) -> Self {
        Self { normal, maximized: false, fullscreen: false }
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

#[derive(Default)]
struct Profile {
    owner: u64,
    record: Option<Record>,
}

impl Profile {
    fn load(path: &Path) -> Option<Self> {
        use std::io::Read as _;
        let fd = open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Permissions::empty()).ok()?;
        if FileType::from_raw_mode(fstat(&fd).ok()?.st_mode) != FileType::RegularFile {
            return None;
        }
        let raw: Value = serde_json::from_reader(fs::File::from(fd).take(1024)).ok()?;
        Some(Self { owner: raw.get("owner").and_then(Value::as_u64).unwrap_or_default(), record: Record::parse(&raw) })
    }

    fn write(
        path: &Path,
        owner: Option<u64>,
        record: Option<Record>,
        allowed: impl FnOnce() -> bool,
    ) -> anyhow::Result<Option<u64>> {
        let dir = path.parent().expect("window state directory");
        fs::create_dir_all(dir)?;
        // A timer or close in an older process must not take ownership back.
        let _lock = crate::settings::lock_sibling(path, "workspace window state is being saved")?;
        if !allowed() {
            return Ok(None);
        }
        let profile = Self::load(path).unwrap_or_default();
        let owner = if let Some(owner) = owner {
            if owner != profile.owner || record == profile.record {
                return Ok(Some(owner));
            }
            owner
        } else {
            profile.owner.checked_add(1).ok_or_else(|| anyhow::anyhow!("workspace window owner overflow"))?
        };
        let mut raw = json!({"owner": owner});
        if let Some(record) = record.or(profile.record) {
            raw["normal"] = json!(record.normal);
            raw["maximized"] = json!(record.maximized);
            raw["fullscreen"] = json!(record.fullscreen);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &raw)?;
        tmp.persist(path)?;
        Ok(Some(owner))
    }
}

fn path() -> Option<std::path::PathBuf> {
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
}

impl Launch {
    pub fn new(cx: &App, minimum: Size<Pixels>) -> Self {
        let record = super::workspace_windows(cx).is_empty().then(|| Profile::load(&path()?)?.record).flatten();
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
        }
    }

    pub fn apply(self, window: &mut Window, cx: &Context<super::Workspace>) {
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
    X11Normal([f32; 2]),
    X11Special([f32; 2]),
}

#[derive(Default)]
struct X11Size {
    normal: Option<[f32; 2]>,
    previous: Option<[f32; 2]>,
    special: Option<SpecialSize>,
}

struct SpecialSize {
    current: [f32; 2],
    candidate: Option<[f32; 2]>,
    changed: bool,
}

impl X11Size {
    fn observe(&mut self, sample: Sample, last: Option<Sample>) {
        if let Sample::X11Special(current) = sample {
            if let Some(special) = &mut self.special {
                if special.current != current {
                    special.current = current;
                    special.changed = true;
                    // A resize in a special mode does not prove the pre-flag
                    // size was normal; it can be the preceding special frame.
                    if let Some(candidate) = special.candidate.take()
                        && self.normal.is_none()
                    {
                        self.remember(candidate);
                    }
                }
            } else {
                let before = match last {
                    Some(Sample::X11Normal(before)) => Some(before),
                    _ => self.normal,
                };
                if let Some(before) = before.filter(|before| *before != current) {
                    self.remember(before);
                }
                self.special = Some(SpecialSize {
                    current,
                    candidate: before.filter(|before| *before == current),
                    changed: false,
                });
            }
        } else if let Sample::X11Normal(current) = sample
            && self.special.as_ref().is_some_and(|special| special.changed || special.current != current)
        {
            self.special = None;
        }
    }

    fn remember(&mut self, normal: [f32; 2]) {
        if self.normal != Some(normal) {
            self.previous = self.normal.replace(normal);
        }
    }

    fn settle(&mut self, sample: Sample, closing: bool) -> Option<Record> {
        if let Some(special) = &self.special {
            // Until another geometry event arrives, the flag alone cannot tell
            // us which size came first. Never publish a rollback while waiting.
            if let Some(candidate) = special.candidate {
                return closing
                    .then(|| self.normal.filter(|n| *n != candidate).or(self.previous))
                    .flatten()
                    .map(Record::normal);
            }
        } else if let Sample::X11Normal(current) = sample {
            self.remember(current);
        }
        self.normal.map(Record::normal)
    }
}

#[derive(Default)]
struct State {
    last: Option<(WindowId, Sample)>,
    owner: Option<u64>,
    claim: Option<Claim>,
    timer: Option<Task<()>>,
    windows: HashMap<WindowId, X11Size>,
}
impl Global for State {}

struct Claim {
    id: WindowId,
    canceled: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Release);
    }
}

fn x11_focused(xid: u32) -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let Ok((connection, _)) = x11rb::connect(None) else { return false };
    connection.get_input_focus().ok().and_then(|reply| reply.reply().ok()).is_some_and(|r| r.focus == xid)
}

fn claim(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let state = cx.global_mut::<State>();
    state.owner = None;
    state.claim = None;
    state.timer = None;
    let Some(path) = path() else { return };
    let xid = if cx.compositor_name() == "X11" {
        match HasWindowHandle::window_handle(window).ok().map(|handle| handle.as_raw()) {
            Some(RawWindowHandle::Xcb(handle)) => Some(handle.window.get()),
            Some(RawWindowHandle::Xlib(handle)) => u32::try_from(handle.window).ok(),
            _ => return,
        }
    } else {
        None
    };
    let canceled = Arc::new(AtomicBool::new(false));
    let job = canceled.clone();
    let executor = cx.background_executor().clone();
    let task = cx.spawn(async move |cx| {
        while !job.load(Ordering::Acquire) {
            let (path, canceled) = (path.clone(), job.clone());
            let result = executor
                .spawn(async move {
                    Profile::write(&path, None, None, || {
                        !canceled.load(Ordering::Acquire)
                            && xid.is_none_or(x11_focused)
                            && !canceled.load(Ordering::Acquire)
                    })
                })
                .await;
            match result {
                Ok(Some(owner)) => cx.update(|cx| {
                    let state = cx.global_mut::<State>();
                    if !job.load(Ordering::Acquire) {
                        state.owner = Some(owner);
                        if state.timer.is_none() {
                            state.flush(false);
                        }
                    }
                }),
                Err(err)
                    if err
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock) =>
                {
                    executor.timer(Duration::from_millis(100)).await;
                    continue;
                }
                Err(err) => eprintln!("rex-gui: could not record the active workspace: {err}"),
                Ok(None) => {}
            }
            break;
        }
    });
    cx.global_mut::<State>().claim = Some(Claim { id, canceled, _task: task });
}

pub(super) fn blur(window: &Window, cx: &mut App) {
    if let Some(state) = cx.try_global::<State>()
        && state.claim.as_ref().is_some_and(|claim| claim.id == window.window_handle().window_id())
    {
        cx.global_mut::<State>().claim = None;
    }
}

impl State {
    fn update(&mut self, id: WindowId, active: bool, sample: Sample) -> bool {
        if !active || self.last == Some((id, sample)) {
            return false;
        }
        if !matches!(sample, Sample::Wayland(_)) {
            let last = self.last.filter(|(owner, _)| *owner == id).map(|(_, sample)| sample);
            self.windows.entry(id).or_default().observe(sample, last);
        }
        self.last = Some((id, sample));
        true
    }

    fn record(&mut self, closing: bool) -> Option<Record> {
        let (id, sample) = self.last?;
        match sample {
            Sample::Wayland(record) => Some(record),
            sample => self.windows.entry(id).or_default().settle(sample, closing),
        }
    }

    fn flush(&mut self, closing: bool) {
        if let (Some(path), Some(owner), Some(record)) = (path(), self.owner, self.record(closing))
            && let Err(err) = Profile::write(&path, Some(owner), Some(record), || true)
        {
            eprintln!("rex-gui: could not save workspace window size: {err}");
        }
    }
}

pub(super) fn install(cx: &mut App) {
    if cx.has_global::<State>() {
        return;
    }
    cx.set_global(State::default());
    cx.on_window_closed(|cx, id| {
        let state = cx.global_mut::<State>();
        if state.last.is_some_and(|(owner, _)| owner == id) {
            state.flush(true);
            state.timer = None;
            state.claim = None;
            state.last = None;
            state.owner = None;
        }
        state.windows.remove(&id);
    })
    .detach();
    cx.on_app_quit(|cx| {
        let state = cx.global_mut::<State>();
        state.claim = None;
        state.flush(true);
        std::future::ready(())
    })
    .detach();
}

pub(super) fn observe(window: &Window, cx: &mut App, activation: bool) {
    if !cx.has_global::<State>() || !window.is_window_active() {
        return;
    }
    let bounds = window.window_bounds();
    let size = bounds.get_bounds().size;
    let normal = [f32::from(size.width), f32::from(size.height)];
    if !normal.iter().all(|v| v.is_finite() && *v > 0.) {
        return;
    }
    let sample = match cx.compositor_name() {
        "Wayland" => {
            Sample::Wayland(Record { normal, maximized: window.is_maximized(), fullscreen: window.is_fullscreen() })
        }
        "X11" if window.is_fullscreen() || window.is_maximized() => Sample::X11Special(normal),
        "X11" => Sample::X11Normal(normal),
        _ => return,
    };
    if activation {
        claim(window, cx);
    }
    let changed = cx.global_mut::<State>().update(window.window_handle().window_id(), true, sample);
    if changed || activation {
        let timer = cx.background_executor().timer(SETTLE);
        let task = cx.spawn(async move |cx| {
            timer.await;
            cx.update(|cx| {
                let state = cx.global_mut::<State>();
                state.flush(false);
                state.timer = None;
            });
        });
        cx.global_mut::<State>().timer = Some(task);
    }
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
        // The same physical output now has twice the scale.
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
            fs::write(&path, text).unwrap();
            assert_eq!(Profile::load(&path).and_then(|p| p.record), None, "{text}");
        }
        let record = Record { normal: [900., 620.], maximized: true, fullscreen: true };
        Profile::write(&path, None, Some(record), || true).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, Some(record));
    }

    #[test]
    fn only_an_active_workspace_can_become_owner() {
        let mut state = State::default();
        let first = WindowId::from(1);
        let second = WindowId::from(2);
        let a = Record::normal([900., 620.]);
        let b = Record { maximized: true, ..Record::normal([1000., 700.]) };
        assert!(state.update(first, true, Sample::Wayland(a)));
        assert!(!state.update(second, false, Sample::Wayland(b)));
        assert_eq!(state.record(false), Some(a));
        assert!(!state.update(first, true, Sample::Wayland(a)));
        assert!(state.update(second, true, Sample::Wayland(b)));
        assert!(!state.update(first, false, Sample::Wayland(a)));
        assert_eq!(state.record(false), Some(b));
    }

    #[test]
    fn x11_flag_alone_does_not_roll_back_a_settled_normal_size() {
        let mut state = X11Size::default();
        let normal = [900., 620.];
        let at_flag = Sample::X11Special(normal);
        let at_resize = Sample::X11Special([1540., 940.]);
        state.settle(Sample::X11Normal([980., 680.]), false);
        state.settle(Sample::X11Normal(normal), false);
        state.observe(at_flag, Some(Sample::X11Normal(normal)));
        assert_eq!(state.settle(at_flag, false), None);
        state.observe(at_resize, Some(at_flag));
        assert_eq!(state.settle(at_resize, true), Some(Record::normal(normal)));
    }

    #[test]
    fn x11_resize_before_flag_uses_earlier_size_on_close() {
        let mut state = X11Size::default();
        let normal = [900., 620.];
        let large = [1540., 940.];
        let expected = Some(Record::normal(normal));
        assert_eq!(state.settle(Sample::X11Normal(normal), false), expected);
        state.settle(Sample::X11Normal(large), false);
        state.observe(Sample::X11Special(large), Some(Sample::X11Normal(large)));
        assert_eq!(state.settle(Sample::X11Special(large), false), None);
        assert_eq!(state.settle(Sample::X11Special(large), true), expected);
        state.observe(Sample::X11Normal(normal), Some(Sample::X11Special(large)));
        assert_eq!(state.settle(Sample::X11Normal(normal), false), expected);
    }

    #[test]
    fn x11_nested_special_geometry_keeps_the_last_settled_normal_size() {
        let mut state = State::default();
        let id = WindowId::from(1);
        let normal = [900., 620.];
        let maximized = [1540., 940.];
        let fullscreen = [1600., 1000.];
        let expected = Some(Record::normal(normal));

        assert!(state.update(id, true, Sample::X11Normal(normal)));
        assert_eq!(state.record(false), expected);
        // X11 can deliver Configure before the maximized flag.
        assert!(state.update(id, true, Sample::X11Normal(maximized)));
        assert!(state.update(id, true, Sample::X11Special(maximized)));
        assert_eq!(state.record(false), None);
        assert!(state.update(id, true, Sample::X11Special(fullscreen)));
        assert_eq!(state.record(false), expected);
        assert_eq!(state.record(true), expected);

        assert!(state.update(id, true, Sample::X11Special(maximized)));
        assert_eq!(state.record(false), expected);
        assert_eq!(state.record(true), expected);
    }

    #[test]
    fn restored_x11_geometry_wins_in_both_exit_orders() {
        let normal = Sample::X11Normal([900., 620.]);
        let large = Sample::X11Normal([1540., 940.]);
        let maximized = Sample::X11Special([1540., 940.]);
        for before_flag in [false, true] {
            let mut state = X11Size::default();
            state.settle(normal, false);
            state.observe(maximized, Some(large));
            let first = if before_flag { Sample::X11Special([900., 620.]) } else { large };
            state.observe(first, Some(maximized));
            state.settle(first, false);
            state.observe(normal, Some(first));
            assert_eq!(state.settle(normal, true), Some(Record::normal([900., 620.])));
        }
    }

    #[test]
    fn an_old_process_cannot_overwrite_the_current_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let a = Record::normal([900., 620.]);
        let b = Record::normal([1050., 730.]);
        let first = Profile::write(&path, None, Some(a), || true).unwrap();
        let second = Profile::write(&path, None, Some(b), || true).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, Some(b));
        assert_eq!(Profile::write(&path, None, Some(a), || false).unwrap(), None);
        assert_eq!(Profile::load(&path).unwrap().owner, second.unwrap());
        let third = Profile::write(&path, None, None, || true).unwrap();
        Profile::write(&path, third, Some(a), || true).unwrap();
        Profile::write(&path, second, Some(b), || true).unwrap();
        Profile::write(&path, first, Some(b), || true).unwrap();
        assert_eq!(Profile::load(&path).unwrap().record, Some(a));
    }
}
