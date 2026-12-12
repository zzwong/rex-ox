use std::{
    io,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use notify::{Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::watch;

use super::{
    Attention,
    disk::{MemoryCache, update_at},
    edits::{Edit, Pending},
};

// Reconcile changes inotify cannot report, such as an ancestor directory
// being replaced or a write from another machine on a shared filesystem.
const RECONCILE: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(1);

/// The UI only shares memory with the writer, never its file lock or I/O.
pub(super) struct Profile {
    path: PathBuf,
    state: Mutex<State>,
    ready: Condvar,
    wake: mpsc::SyncSender<()>,
    pub(super) updates: watch::Sender<Update>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Update {
    pub(super) notice: u64,
}

#[derive(Default)]
struct State {
    memory: Attention,
    pending: Pending,
    in_flight: bool,
    failed: bool,
    warned: bool,
}

impl State {
    fn dirty(&self) -> bool {
        self.in_flight || !self.pending.edits.is_empty()
    }

    fn queue(&mut self, edit: Edit, explicit: bool) -> bool {
        if !self.pending.push(edit.clone(), explicit) {
            return false;
        }
        edit.apply(&mut self.memory);
        true
    }
}

impl Profile {
    // Seed the display before opening any window. All later disk access is on the worker.
    pub(super) fn open(path: PathBuf) -> Arc<Self> {
        let mut cache = MemoryCache::default();
        let memory = cache.refresh(&path).ok().flatten().unwrap_or_default();
        let (wake, rx) = mpsc::sync_channel(1);
        let profile = Arc::new(Self {
            path,
            state: Mutex::new(State { memory, ..State::default() }),
            ready: Condvar::new(),
            wake,
            updates: watch::Sender::new(Update::default()),
        });
        let weak = Arc::downgrade(&profile);
        if let Err(error) = thread::Builder::new().name("rex-attention".into()).spawn(move || run(weak, rx, cache)) {
            eprintln!("rex-gui: could not start attention writer: {error}");
        }
        profile
    }

    pub(super) fn read<T>(&self, read: impl FnOnce(&Attention) -> T) -> T {
        read(&self.state.lock().unwrap().memory)
    }

    pub(super) fn submit(&self, explicit: bool, edit: impl FnOnce(&Attention) -> Option<Edit>) -> bool {
        let mut s = self.state.lock().unwrap();
        let Some(edit) = edit(&s.memory) else { return true };
        if !s.queue(edit, explicit) {
            if explicit {
                self.warn(&mut s);
            }
            return false;
        }
        self.changed(&mut s);
        if explicit && s.failed {
            self.warn(&mut s);
        }
        true
    }

    pub(super) fn submit_acknowledgements(&self, edits: Vec<Edit>) {
        if edits.is_empty() {
            return;
        }
        let mut s = self.state.lock().unwrap();
        let mut queued = false;
        for edit in edits {
            queued |= s.queue(edit, false);
        }
        if queued {
            self.changed(&mut s);
        }
    }

    fn changed(&self, s: &mut State) {
        if self.wake.try_send(()) == Err(mpsc::TrySendError::Disconnected(())) {
            s.failed = true;
        }
        self.updates.send_modify(|_| {});
    }

    fn warn(&self, s: &mut State) {
        if !s.warned {
            s.warned = true;
            self.updates.send_modify(|update| update.notice = update.notice.wrapping_add(1));
        }
    }

    pub(super) fn flush(&self, timeout: Duration) -> bool {
        let s = self.state.lock().unwrap();
        let _ = self.wake.try_send(());
        let (s, _) = self.ready.wait_timeout_while(s, timeout, |s| s.dirty()).unwrap();
        !s.dirty()
    }

    #[cfg(test)]
    pub(super) fn queued(&self) -> usize {
        self.state.lock().unwrap().pending.edits.len()
    }

    fn sync(&self, cache: &mut MemoryCache, in_flight: &mut Pending) -> io::Result<()> {
        if !self.state.lock().unwrap().dirty() {
            if let Some(memory) = cache.refresh(&self.path)? {
                self.publish(memory);
            }
            return Ok(());
        }
        let memory = update_at(&self.path, |memory| {
            // Wait until the file has been read successfully before freezing a batch.
            // If a write failed, finish that batch before accepting a newer one.
            if in_flight.edits.is_empty() {
                let mut s = self.state.lock().unwrap();
                *in_flight = std::mem::take(&mut s.pending);
                s.in_flight = true;
            }
            for edit in &in_flight.edits {
                edit.apply(memory);
            }
        })?;
        *in_flight = Pending::default();
        *cache = MemoryCache::default();
        self.publish(memory);
        Ok(())
    }

    fn publish(&self, memory: Attention) {
        let mut s = self.state.lock().unwrap();
        s.in_flight = false;
        s.failed = false;
        // A newer edit has already updated the display. Leave it alone until
        // the writer lands that edit on top of the checked file as well.
        if !s.dirty() {
            s.warned = false;
            if memory != s.memory {
                s.memory = memory;
                self.updates.send_modify(|_| {});
            }
            self.ready.notify_all();
        }
    }
}

// Saves replace the file, so watch the directory. Use the same coalescing
// wake as local edits without keeping the writer alive after the last user.
fn watch_directory(profile: &Arc<Profile>, stale: Arc<AtomicBool>) -> Option<RecommendedWatcher> {
    let dir = profile.path.parent()?;
    let parent = dir.to_owned();
    let weak = Arc::downgrade(profile);
    let config = notify::Config::default().with_event_kinds(EventKindMask::CORE | EventKindMask::ACCESS_CLOSE);
    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<Event>| {
            let Some(profile) = weak.upgrade() else { return };
            if let Ok(event) = event
                && !event.need_rescan()
                && !event.paths.is_empty()
                && !event.paths.contains(&parent)
            {
                if !event.paths.contains(&profile.path) {
                    return;
                }
            } else {
                stale.store(true, Ordering::Release);
            }
            let _ = profile.wake.try_send(());
        },
        config,
    )
    .ok()?;
    watcher.watch(dir, RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

fn run(weak: Weak<Profile>, rx: mpsc::Receiver<()>, mut cache: MemoryCache) {
    let mut in_flight = Pending::default();
    let mut retrying = false;
    let mut watcher: Option<((u64, u64), RecommendedWatcher)> = None;
    let stale = Arc::new(AtomicBool::new(false));
    let mut next = Instant::now();
    loop {
        if rx.recv_timeout(next.saturating_duration_since(Instant::now())) == Err(mpsc::RecvTimeoutError::Disconnected)
        {
            return;
        }
        if retrying && Instant::now() < next {
            continue;
        }
        let Some(profile) = weak.upgrade() else { return };
        // Install before the read so a concurrent replacement cannot fall
        // between the initial snapshot and the start of observation.
        // An ancestor rename can leave a live watch on the old directory.
        let dir =
            profile.path.parent().and_then(|p| p.metadata().ok()).filter(|m| m.is_dir()).map(|m| (m.dev(), m.ino()));
        if stale.swap(false, Ordering::AcqRel) || watcher.as_ref().map(|(id, _)| *id) != dir {
            watcher = dir.and_then(|id| watch_directory(&profile, stale.clone()).map(|watch| (id, watch)));
        }
        let result = profile.sync(&mut cache, &mut in_flight);
        let report = {
            let mut s = profile.state.lock().unwrap();
            retrying = result.is_err() && s.dirty();
            let report = if retrying {
                let first_failure = !std::mem::replace(&mut s.failed, true);
                if in_flight.explicit || s.pending.explicit {
                    profile.warn(&mut s);
                }
                result.err().filter(|_| first_failure)
            } else {
                None
            };
            next = Instant::now()
                + if retrying {
                    RETRY
                } else if s.dirty() {
                    Duration::ZERO
                } else if watcher.is_some() {
                    RECONCILE
                } else {
                    RETRY
                };
            report
        };
        if let Some(error) = report {
            eprintln!("rex-gui: could not save attention state: {error}");
        }
    }
}
