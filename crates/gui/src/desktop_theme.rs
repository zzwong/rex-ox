//! Follow the local Ghostty source once for all windows, including standalone Settings.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

use gpui_kit::{App, Global};
use notify::{
    Event, EventKind, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode},
};
use tokio::sync::watch;

use crate::{
    ghostty_config::source::follow::{self, Palettes, Resolution, Slot},
    settings::Settings,
    theme::Theme,
    themes,
};

const QUIET: Duration = Duration::from_millis(150);
const MAX_BURST: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);
// Theme switchers can delete their colors before they write the next ones.
const REMOVED: Duration = Duration::from_secs(2);

// Setting actions also ask for the slot names without a GPUI context. They
// share the same immutable pair as the windows, including on a name-only edit.
static CURRENT: OnceLock<watch::Receiver<Arc<Palettes>>> = OnceLock::new();

impl Default for Palettes {
    fn default() -> Self {
        let slot = |theme: Theme| Slot { label: theme.name.clone(), theme, direct_colors: false, from_config: false };
        Self { light: slot(Theme::paper()), dark: slot(Theme::kiln()) }
    }
}

impl Palettes {
    fn same_colors(&self, other: &Self) -> bool {
        self.light.theme.same_colors(&other.light.theme, true) && self.dark.theme.same_colors(&other.dark.theme, true)
    }

    fn same_presentation(&self, other: &Self) -> bool {
        self.same_colors(other)
            && [false, true].into_iter().all(|dark| {
                let (a, b) = (self.slot(dark), other.slot(dark));
                a.theme.name == b.theme.name
                    && a.label == b.label
                    && a.direct_colors == b.direct_colors
                    && a.from_config == b.from_config
            })
    }

    pub(crate) fn slot(&self, dark: bool) -> &Slot {
        if dark { &self.dark } else { &self.light }
    }
}

pub(crate) struct Choices<'a> {
    settings: &'a Settings,
    base: Arc<Palettes>,
}

impl<'a> Choices<'a> {
    pub(crate) fn new(settings: &'a Settings) -> Self {
        Self { settings, base: snapshot() }
    }

    pub(crate) fn followed(&self, dark: bool) -> Option<&Slot> {
        self.settings.explicit_theme(dark).is_none().then(|| self.base.slot(dark))
    }

    pub(crate) fn name(&self, dark: bool) -> &str {
        self.settings.explicit_theme(dark).unwrap_or(&self.base.slot(dark).theme.name)
    }

    pub(crate) fn theme(&self, dark: bool) -> Theme {
        match self.settings.explicit_theme(dark) {
            Some(name) => themes::load(name).unwrap_or_else(|| Theme::for_appearance(dark)),
            None => self.base.slot(dark).theme.clone(),
        }
    }
}

pub(crate) fn snapshot() -> Arc<Palettes> {
    CURRENT.get().map(|rx| rx.borrow().clone()).unwrap_or_default()
}

pub(crate) struct DesktopTheme;
impl Global for DesktopTheme {}

pub(crate) struct Observer {
    wake: Arc<Wake>,
    worker: Option<thread::JoinHandle<()>>,
}

pub(crate) struct Updates {
    first_scan: mpsc::Receiver<()>,
    palettes: watch::Receiver<Arc<Palettes>>,
    notices: tokio::sync::mpsc::Receiver<&'static str>,
}

pub(crate) fn start() -> (Observer, Updates) {
    let roots = themes::config_home()
        .into_iter()
        .flat_map(|dir| ["config.ghostty", "config"].map(|name| dir.join("ghostty").join(name)))
        .collect::<Vec<_>>();
    let dirs = themes::theme_dirs();
    let cwd = std::env::current_dir().unwrap_or_default();
    let home = crate::ghostty_config::home_dir();
    let (send, palettes) = watch::channel(Arc::default());
    let (status, notices) = tokio::sync::mpsc::channel(1);
    let wake = Arc::<Wake>::default();
    let signal = wake.clone();
    let (ready, first_scan) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        observe(
            move || follow::resolve(&roots, &dirs, &cwd, home.as_deref()),
            &signal,
            &send,
            Some(ready),
            |message| {
                let _ = status.try_send(message);
            },
        );
    });
    (Observer { wake, worker: Some(worker) }, Updates { first_scan, palettes, notices })
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.wake.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Updates {
    pub(crate) fn install(mut self, cx: &mut App) {
        // Let GPUI connect to the display during the scan, but seed the palette
        // before any window can draw or send terminal defaults.
        let _ = self.first_scan.recv();
        install(self.palettes, cx);
        cx.spawn(async move |cx| {
            while let Some(message) = self.notices.recv().await {
                cx.update(|cx| {
                    for window in cx.active_window().into_iter().chain(cx.windows()) {
                        if let Some(settings) = window.downcast::<crate::settings_window::SettingsWindow>() {
                            let _ = settings.update(cx, |sw, _, cx| sw.toast(message, cx));
                            break;
                        }
                        if let Some(workspace) = window.downcast::<crate::workspace::Workspace>() {
                            let _ = workspace.update(cx, |ws, _, cx| {
                                ws.toast(message, false);
                                cx.notify();
                            });
                            break;
                        }
                    }
                });
            }
        })
        .detach();
    }
}

pub(crate) fn install(mut updates: watch::Receiver<Arc<Palettes>>, cx: &mut App) {
    let _ = CURRENT.set(updates.clone());
    cx.spawn(async move |cx| {
        while updates.changed().await.is_ok() {
            cx.update(|cx| cx.set_global(DesktopTheme));
        }
    })
    .detach();
}

#[derive(Default)]
struct Pending {
    burst: Option<(Instant, Instant)>,
    rebuild: bool,
    stopped: bool,
}

impl Pending {
    fn event(&mut self, now: Instant, rebuild: bool) {
        self.burst.get_or_insert((now, now)).1 = now;
        self.rebuild |= rebuild;
    }

    fn deadline(&self) -> Option<Instant> {
        self.burst.map(|(first, last)| (first + MAX_BURST).min(last + QUIET))
    }

    fn current(&self) -> bool {
        !self.stopped && self.burst.is_none()
    }
}

#[derive(Default)]
struct Wake {
    pending: Mutex<Pending>,
    changed: Condvar,
}

impl Wake {
    fn stop(&self) {
        self.pending.lock().unwrap().stopped = true;
        self.changed.notify_one();
    }

    fn event(&self, rebuild: bool) {
        self.pending.lock().unwrap().event(Instant::now(), rebuild);
        self.changed.notify_one();
    }

    fn next(&self, retry: Option<Instant>) -> Option<bool> {
        let mut state = self.pending.lock().unwrap();
        while !state.stopped {
            match state.deadline().into_iter().chain(retry).min() {
                None => state = self.changed.wait(state).unwrap(),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        state.burst = None;
                        return Some(std::mem::take(&mut state.rebuild) || retry.is_some_and(|t| now >= t));
                    }
                    state = self.changed.wait_timeout(state, deadline - now).unwrap().0;
                }
            }
        }
        None
    }
}

#[derive(PartialEq, Eq)]
struct WatchSet {
    paths: BTreeSet<PathBuf>,
    // A directory can be replaced at the same spelling. Its watch belongs to the old inode.
    dirs: BTreeMap<PathBuf, (u64, u64)>,
}

impl WatchSet {
    fn new(paths: BTreeSet<PathBuf>) -> Self {
        let mut dirs = BTreeMap::new();
        for path in &paths {
            for parent in path.ancestors().skip(1) {
                if let Ok(meta) = fs::metadata(parent)
                    && meta.is_dir()
                    && let Ok(dir) = fs::canonicalize(parent)
                {
                    dirs.insert(dir, (meta.dev(), meta.ino()));
                    break;
                }
            }
        }
        Self { dirs, paths }
    }

    fn install(&self, wake: Arc<Wake>) -> notify::Result<RecommendedWatcher> {
        let paths = self.paths.clone();
        // Parent watches can cover busy directories. Don't wake on opens
        // when only writes and changes to the path can affect the palette.
        let config = notify::Config::default().with_event_kinds(EventKindMask::CORE | EventKindMask::ACCESS_CLOSE);
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<Event>| match event {
                Ok(event) if event.need_rescan() => wake.event(true),
                Ok(event) => {
                    let relevant = match event.kind {
                        EventKind::Access(access) => access == AccessKind::Close(AccessMode::Write),
                        _ => true,
                    };
                    if relevant && event.paths.iter().any(|p| paths.contains(p)) {
                        wake.event(false);
                    }
                }
                Err(_) => wake.event(true),
            },
            config,
        )?;
        for dir in self.dirs.keys() {
            watcher.watch(dir, RecursiveMode::NonRecursive)?;
        }
        Ok(watcher)
    }
}

pub(crate) fn removal_palette(
    now: Instant,
    due: Instant,
    previous: &Palettes,
    config_missing: bool,
) -> Option<Palettes> {
    if now >= due {
        return Some(Palettes::default());
    }
    // The grace period keeps colors during a swap, but a missing config can't offer a Follow tile.
    let unavailable = |slot: &Slot| Slot { from_config: false, ..slot.clone() };
    (config_missing && (previous.light.from_config || previous.dark.from_config))
        .then(|| Palettes { light: unavailable(&previous.light), dark: unavailable(&previous.dark) })
}

fn observe(
    mut resolve: impl FnMut() -> Resolution,
    wake: &Arc<Wake>,
    send: &watch::Sender<Arc<Palettes>>,
    mut ready: Option<mpsc::SyncSender<()>>,
    notice: impl Fn(&'static str),
) {
    let mut watching = None;
    let mut rebuild = true;
    let mut backoff = MAX_BURST;
    let mut retry = None;
    let mut had_palette = false;
    let mut invalid = false;
    let mut removed: Option<Instant> = None;
    loop {
        let result = resolve();
        let wanted = WatchSet::new(result.dependencies);
        let mut confirm = false;
        let initial = watching.is_none();
        if retry.is_none_or(|time| Instant::now() >= time)
            && (rebuild || watching.as_ref().is_none_or(|(set, _)| *set != wanted))
        {
            match wanted.install(wake.clone()) {
                Ok(watcher) => {
                    watching = Some((wanted, watcher));
                    retry = None;
                    backoff = MAX_BURST;
                    confirm = true;
                }
                Err(err) => {
                    if retry.is_none() {
                        notice("Desktop theme watching is unavailable. Retrying…");
                        eprintln!("rex-gui: could not watch the desktop theme, retrying: {err}");
                    }
                    retry = Some(Instant::now() + backoff);
                    backoff = (backoff * 2).min(MAX_RETRY);
                }
            }
        }
        let pending = wake.pending.lock().unwrap();
        if pending.stopped {
            return;
        }
        if pending.current() && !confirm {
            if !matches!(result.palettes, Ok(None)) {
                removed = None;
            }
            let now = Instant::now();
            let palettes = match result.palettes {
                Ok(None) if had_palette => {
                    let due = *removed.get_or_insert(now + REMOVED);
                    Ok(removal_palette(now, due, &send.borrow(), result.config_missing))
                }
                palettes => palettes,
            };
            match palettes {
                Ok(Some(pair)) => {
                    had_palette = removed.take_if(|due| now >= *due).is_none();
                    let recovered = std::mem::replace(&mut invalid, false);
                    send.send_if_modified(|old| {
                        let changed = recovered || !old.same_presentation(&pair);
                        *old = Arc::new(pair);
                        changed
                    });
                }
                Err(err) if !invalid => {
                    invalid = true;
                    notice("Desktop theme source is invalid. Keeping the current colors.");
                    let detail: String = err.escape_debug().take(240).collect();
                    eprintln!("rex-gui: keeping the current desktop palette: {detail}");
                }
                _ => {}
            }
        }
        drop(pending);
        // A changing dependency graph can require more confirmation scans. Let
        // startup use the current pair after the first confirmation attempt.
        if (!initial || !confirm)
            && let Some(ready) = ready.take()
        {
            let _ = ready.send(());
        }
        if confirm {
            // Events from previously unwatched inputs could have preceded installation.
            rebuild = false;
            continue;
        }
        let Some(again) = wake.next(retry.into_iter().chain(removed).min()) else { return };
        rebuild = again;
    }
}

#[cfg(test)]
mod tests;
