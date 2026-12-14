//! Lab-only trace of terminal scene construction, not GPU presentation.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
};

use gpui_kit::{Bounds, KeyDownEvent, Modifiers, Pixels, WindowId};
#[cfg(feature = "terminal-bench-atlas")]
use gpui_linux::AtlasFrameStats;
use rustix::time::{ClockId, clock_gettime};

pub(crate) mod tab_drag;

pub(crate) enum PresenterKey {
    Open,
    OpenInactive,
    Restore,
}

impl PresenterKey {
    pub(crate) fn from_event(event: &KeyDownEvent) -> Option<Self> {
        thread_local! {
            static ENABLED: bool = std::env::var_os("REX_LAB_PRESENTER").is_some_and(|v| v == "1");
            static INACTIVE: bool = std::env::var_os("REX_LAB_PRESENTER_INACTIVE").is_some_and(|v| v == "1");
        }
        if !ENABLED.with(|enabled| *enabled)
            || event.keystroke.modifiers != (Modifiers { control: true, shift: true, ..Default::default() })
        {
            return None;
        }
        match event.keystroke.key.as_str() {
            "f7" if INACTIVE.with(|enabled| *enabled) => Some(Self::OpenInactive),
            "f8" => Some(Self::Open),
            "f9" => Some(Self::Restore),
            _ => None,
        }
    }
}

pub(crate) fn workspace_visibility(window: WindowId, visible: bool) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            writeln!(t.file, "{} workspace-visible {} {visible}", now_ns(), window.as_u64()).unwrap();
            t.file.flush().unwrap();
        }
    });
}

pub(crate) fn presenter_frame(window: WindowId, suspended: bool) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            let state = if suspended { "reconnecting" } else { "ready" };
            writeln!(t.file, "{} presenter-frame {} {state}", now_ns(), window.as_u64()).unwrap();
            t.file.flush().unwrap();
        }
    });
}

pub(crate) fn tab_drop_placement(requested: Option<Bounds<Pixels>>) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            write_tab_drop_placement(&mut t.file, now_ns(), requested).unwrap();
            t.file.flush().unwrap();
        }
    });
}

fn write_tab_drop_placement(file: &mut impl Write, ns: i64, requested: Option<Bounds<Pixels>>) -> std::io::Result<()> {
    writeln!(file, "{ns} tab-drop-placement {}", requested.is_some())?;
    if let Some(bounds) = requested {
        // Keep the capability marker stable for existing readers. The rectangle
        // is the app's logical-pixel request, not the WM's mapped geometry.
        writeln!(
            file,
            "{ns} tab-drop-requested-bounds {} {} {} {}",
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tab_drop_tests {
    use super::*;
    use gpui_kit::{point, px, size};

    #[test]
    fn requested_bounds_preserve_logical_coordinates_and_the_capability_marker() {
        let mut log = Vec::new();
        let bounds = Bounds::new(point(px(-120.5), px(38.4)), size(px(640.8), px(480.0)));
        write_tab_drop_placement(&mut log, 123, Some(bounds)).unwrap();
        assert_eq!(
            String::from_utf8(log).unwrap(),
            "123 tab-drop-placement true\n123 tab-drop-requested-bounds -120.5 38.4 640.8 480\n",
        );
    }

    #[test]
    fn size_only_placement_does_not_claim_a_requested_origin() {
        let mut log = Vec::new();
        write_tab_drop_placement(&mut log, 456, None).unwrap();
        assert_eq!(String::from_utf8(log).unwrap(), "456 tab-drop-placement false\n");
    }
}

pub(crate) fn presenter_sizes() -> bool {
    thread_local! {
        static ENABLED: bool = std::env::var_os("REX_LAB_PRESENTER_SIZES").is_some_and(|v| v == "1");
    }
    ENABLED.with(|enabled| *enabled)
}

pub(crate) fn presenter_size_event(event: &str, window: WindowId, block: &str, detail: std::fmt::Arguments<'_>) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            writeln!(t.file, "{} size-{event} {} {block} {detail}", now_ns(), window.as_u64()).unwrap();
            t.file.flush().unwrap();
        }
    });
}

struct Trace {
    file: BufWriter<File>,
    markers: Vec<[u8; 8]>,
    phases: [u64; 3],
    sidebar: Rows,
    rendered: Rows,
}

type Rows = BTreeMap<(&'static str, &'static str, usize), &'static str>;

thread_local! {
    static TRACE: RefCell<Option<Trace>> = RefCell::new(std::env::var_os("REX_TERM_BENCH_LOG").map(|path| Trace {
        file: BufWriter::new(File::options().append(true).create(true).open(path).expect("open terminal bench log")),
        markers: Vec::new(),
        phases: [0; 3],
        sidebar: Rows::new(),
        rendered: Rows::new(),
    }));
}

fn now_ns() -> i64 {
    // The workload and the driver read this same clock in different processes.
    let t = clock_gettime(ClockId::Monotonic);
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

pub enum Phase {
    Feed,
    Refresh,
    Paint,
}

pub struct Timer(Phase, std::time::Instant);

impl Phase {
    pub fn start(self) -> Timer {
        Timer(self, std::time::Instant::now())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed().as_nanos() as u64;
        TRACE.with_borrow_mut(|trace| {
            if let Some(t) = trace {
                t.phases[match self.0 {
                    Phase::Feed => 0,
                    Phase::Refresh => 1,
                    Phase::Paint => 2,
                }] += elapsed;
            }
        });
    }
}

pub fn observe(text: &str) {
    for (at, prefix) in text.match_indices("RXBENCH") {
        let Some(tail) = text.as_bytes().get(at + prefix.len()..at + prefix.len() + 8) else { continue };
        if tail.iter().all(u8::is_ascii_digit) {
            TRACE.with_borrow_mut(|trace| {
                if let Some(t) = trace {
                    t.markers.push(tail.try_into().unwrap());
                }
            });
        }
    }
}

pub fn finish_frame(window: WindowId) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            let ns = now_ns();
            let [feed, refresh, paint] = std::mem::take(&mut t.phases);
            writeln!(t.file, "{ns} workspace-frame {}", window.as_u64()).unwrap();
            writeln!(t.file, "{ns} frame {feed} {refresh} {paint}").unwrap();
            for digits in t.markers.drain(..) {
                writeln!(t.file, "{ns} marker RXBENCH{}", str::from_utf8(&digits).unwrap()).unwrap();
            }
            t.file.flush().unwrap();
        }
    });
}

pub fn post_restore_admitted(window: WindowId) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            writeln!(t.file, "{} post-restore-admitted {}", now_ns(), window.as_u64()).unwrap();
            t.file.flush().unwrap();
        }
    });
}

pub fn finish_ui() {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            let ns = now_ns();
            let rendered = std::mem::take(&mut t.rendered);
            for ((kind, role, ordinal), value) in &rendered {
                if t.sidebar.get(&(*kind, *role, *ordinal)) != Some(value) {
                    writeln!(t.file, "{ns} ui {kind} {role} {ordinal} {value}").unwrap();
                }
            }
            for (kind, role, ordinal) in t.sidebar.keys().filter(|key| !rendered.contains_key(key)) {
                writeln!(t.file, "{ns} ui {kind} {role} {ordinal} gone").unwrap();
            }
            t.sidebar = rendered;
            t.file.flush().unwrap();
        }
    });
}

// Only fixture labels are recognizable. Never write a title or subtitle verbatim.
fn fixture_label(title: &str) -> &'static str {
    match title {
        "beacon" => "old",
        "q920-fresh-tab" => "fresh",
        "q920-control-tab" => "control-probe",
        "q920-soak-tab" => "soak-probe",
        _ => "other",
    }
}

fn row(kind: &'static str, local: bool, ordinal: usize, value: &'static str) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            t.rendered.insert((kind, if local { "local" } else { "remote" }, ordinal), value);
        }
    });
}

pub fn host(local: bool, current: bool, note: Option<&str>) {
    let value = match note {
        Some("Offline") => "offline",
        Some("Reconnecting…") => "reconnecting",
        Some("Connecting…") => "connecting",
        Some("Paused" | "Not connected") => "not-connected",
        Some(_) => "other",
        None => "online",
    };
    row(if current { "active-host" } else { "passive-host" }, local, 0, value);
}

pub fn tab(local: bool, ordinal: usize, title: &str, mark: Option<crate::activity::TabStatusMark>) {
    use crate::activity::TabStatusMark::*;
    row("tab-title", local, ordinal, fixture_label(title));
    let mark = match mark {
        Some(Blocked { .. }) => "blocked",
        Some(Error) => "error",
        Some(Progress(_)) => "progress",
        Some(Working) => "working",
        Some(Done) => "done",
        None => "none",
    };
    row("tab-mark", local, ordinal, mark);
}

pub fn anything(remote: bool, ordinal: usize, title: &str, stale: bool, selected: bool) {
    if selected {
        row("anything-title", !remote, ordinal, fixture_label(title));
        row("anything-note", !remote, ordinal, if stale { "stale" } else { "fresh" });
    }
}

pub fn front_activity(local: bool, ordinal: usize, state: crate::activity::State) {
    use crate::activity::State::*;
    row(
        "front-activity",
        local,
        ordinal,
        match state {
            Idle => "none",
            Working => "working",
            Blocked => "blocked",
            Error => "error",
            Done => "done",
        },
    );
}

#[cfg(feature = "terminal-bench-atlas")]
pub fn install_atlas_observer() {
    if std::env::var_os("REX_TERM_BENCH_LOG").is_some() {
        gpui_linux::set_atlas_frame_observer(atlas_frame);
    }
}

#[cfg(feature = "terminal-bench-atlas")]
fn atlas_frame(window: WindowId, presented: bool, stats: AtlasFrameStats) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            writeln!(
                t.file,
                "{} atlas {} {} {} {} {} {} {} {} {} {} {}",
                now_ns(),
                window.as_u64(),
                u8::from(presented),
                stats.workload_glyphs.hits,
                stats.workload_glyphs.misses,
                stats.other_glyphs.hits,
                stats.other_glyphs.misses,
                stats.non_glyphs.hits,
                stats.non_glyphs.misses,
                stats.uploads,
                stats.upload_bytes,
                stats.glyph_insertions,
            )
            .unwrap();
            t.file.flush().unwrap();
        }
    });
}

pub fn key(key: &str, window: WindowId) {
    // Only timestamp the latency probe, never record the user's input.
    if key != "x" {
        return;
    }
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            let ns = now_ns();
            writeln!(t.file, "{ns} workspace-key {}", window.as_u64()).unwrap();
            writeln!(t.file, "{ns} key x").unwrap();
            t.file.flush().unwrap();
        }
    });
}

pub fn handoff_input(queue: &'static str, kind: &'static str) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(t) = trace {
            writeln!(t.file, "{} handoff-input {queue} {kind}", now_ns()).unwrap();
            t.file.flush().unwrap();
        }
    });
}
