//! An activation scope covers one desktop and profile. A release selector can serve many.

use std::{
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rustix::fs::{
    FlockOperation::{NonBlockingLockExclusive as EXCLUSIVE, NonBlockingLockShared as SHARED},
    flock,
};

use super::{RunningCopy, guard::Directory, restart::Blocked};

mod peers;
#[cfg(test)]
mod tests;

#[derive(Clone, Default)]
pub(crate) struct Presence {
    lease: Option<Arc<Lease>>,
    // Without the entry lock we can still block a restart, never authorize one.
    _passive: Option<Arc<File>>,
}
impl gpui_kit::Global for Presence {}

struct Lease {
    data: PathBuf,
    file: File,
    exclusive: AtomicBool,
}

const DIRECTORY: &str = ".rex-ox-update-v1";
const ENTRY_LIMIT: Duration = Duration::from_secs(30);

fn directory(data: &Path) -> io::Result<Directory> {
    Directory::open(data, false)?.child(DIRECTORY, true)
}

struct EntryLock(File);

impl Drop for EntryLock {
    fn drop(&mut self) {
        // A child between fork and exec can still hold the CLOEXEC descriptor.
        // Only the presence lock needs to survive a handoff.
        let _ = self.0.unlock();
    }
}

// Open a separate description each time, including for concurrent checks in this process.
fn coordinate(data: &Path) -> io::Result<(EntryLock, File)> {
    let directory = directory(data)?;
    let mutex = directory.lock_file("entry")?;
    flock(&mutex, EXCLUSIVE)?;
    Ok((EntryLock(mutex), directory.lock_file("presence")?))
}

fn same_file(a: &File, b: &File) -> io::Result<bool> {
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

pub(super) fn wait<T>(limit: Duration, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + limit;
    loop {
        match attempt() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

impl Presence {
    pub(crate) fn register(inherited: Option<File>) -> anyhow::Result<Self> {
        Self::register_with(inherited, RunningCopy::detect)
    }

    fn register_with(inherited: Option<File>, mut detect: impl FnMut() -> RunningCopy) -> anyhow::Result<Self> {
        let copy = detect();
        let Some(tarball) = copy.tarball() else {
            anyhow::ensure!(inherited.is_none(), "restart install changed");
            return Ok(Self::default());
        };
        let started = Instant::now();
        let presence = Self::enter(&tarball.data, inherited.as_ref()).or_else(|error| {
            if inherited.is_some() || error.kind() == io::ErrorKind::WouldBlock {
                return Err(error);
            }
            // A read-only install can still have a live reservation. If we can
            // open its lock, join as a reader and keep that claim until exit.
            let Ok(file) =
                Directory::open(&tarball.data.join(DIRECTORY), true).and_then(|dir| dir.existing_lock("presence"))
            else {
                return Ok(Self::default());
            };
            wait(ENTRY_LIMIT.saturating_sub(started.elapsed()), || Ok(flock(&file, SHARED)?))?;
            Ok(Self { lease: None, _passive: Some(Arc::new(file)) })
        });
        if let Err(error) = &presence
            && error.kind() == io::ErrorKind::WouldBlock
        {
            anyhow::bail!("Rex Ox is restarting. Try opening it again shortly.");
        }
        let presence = presence?;
        // exec may have followed the public link before the reservation was taken.
        anyhow::ensure!(
            matches!(detect(), RunningCopy::SelectedTarball(now)
                if now.data == tarball.data && now.bin == tarball.bin && now.selected == tarball.release),
            "The installed version changed. Open Rex Ox again from your launcher."
        );
        Ok(presence)
    }

    pub(crate) fn enter(data: &Path, inherited: Option<&File>) -> io::Result<Self> {
        // Keep the registration visible across retries. While the supervisor
        // owns exclusive presence, no ordinary holder can publish a window.
        let file = match inherited {
            Some(file) => file.try_clone()?,
            None => directory(data)?.lock_file("presence")?,
        };
        wait(ENTRY_LIMIT, || {
            let (_mutex, expected) = coordinate(data)?;
            if !same_file(&file, &expected)? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(flock(&file, if inherited.is_some() { EXCLUSIVE } else { SHARED })?)
        })?;
        let lease = Lease { data: data.to_owned(), file, exclusive: AtomicBool::new(inherited.is_some()) };
        Ok(Self { lease: Some(Arc::new(lease)), _passive: None })
    }

    pub(crate) fn blocker(&self) -> Option<Blocked> {
        let Some(lease) = &self.lease else { return Some(Blocked::Ownership) };
        lease.check(false).err()
    }

    pub(crate) fn reserve(&self, data: &Path) -> Result<Reservation, Blocked> {
        let lease = self.lease.as_ref().filter(|l| l.data == data).ok_or(Blocked::Ownership)?;
        lease.check(true)?;
        Ok(Reservation::new(lease))
    }

    pub(super) fn reclaim(data: &Path, file: &File) -> Result<(), Blocked> {
        // The failed receiver may have downgraded its copy. Don't wait for
        // a contender and then assume the handoff was uninterrupted.
        let (mutex, expected) =
            wait(Duration::from_millis(250), || coordinate(data)).map_err(|_| Blocked::Ownership)?;
        if !same_file(file, &expected).unwrap_or(false) {
            return Err(Blocked::Ownership);
        }
        flock(file, EXCLUSIVE).map_err(|_| Blocked::Peer)?;
        drop(mutex);
        peers::check_handoff(data, file)
    }

    pub(super) fn startup_reservation(&self) -> Option<Reservation> {
        let lease = self.lease.as_ref()?;
        lease.exclusive.load(Ordering::Acquire).then(|| Reservation::new(lease))
    }
}

impl Lease {
    fn check(self: &Arc<Self>, reserve: bool) -> Result<(), Blocked> {
        self.convert(reserve).map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock => Blocked::Peer,
            _ => Blocked::Ownership,
        })?;
        if let Err(reason) = peers::check(&self.data) {
            if reserve {
                self.share();
            }
            return Err(reason);
        }
        Ok(())
    }

    fn convert(&self, reserve: bool) -> io::Result<()> {
        let (_mutex, current) = coordinate(&self.data)?;
        if !same_file(&self.file, &current)? || self.exclusive.load(Ordering::Acquire) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Linux can remove the shared lock even when a nonblocking upgrade fails.
        // No entrant or second upgrader may see that gap.
        let result = flock(&self.file, EXCLUSIVE);
        if reserve && result.is_ok() {
            self.exclusive.store(true, Ordering::Release);
        } else {
            flock(&self.file, SHARED)?;
        }
        Ok(result?)
    }

    fn try_share(&self) -> io::Result<()> {
        let (_mutex, _) = coordinate(&self.data)?;
        flock(&self.file, SHARED)?;
        self.exclusive.store(false, Ordering::Release);
        Ok(())
    }

    fn share(self: &Arc<Self>) {
        let Err(error) = self.try_share() else { return };
        eprintln!("rex-gui: cannot release the restart reservation yet: {error}; retrying");
        // Quit refusal and readiness can both drop the guard on the UI thread.
        // Keep trying while the desktop lives, without keeping its claim alive.
        let lease = Arc::downgrade(self);
        let retry = std::thread::Builder::new().name("rex-restart-release".into()).spawn(move || {
            let mut delay = Duration::from_millis(25);
            loop {
                std::thread::sleep(delay);
                let Some(lease) = lease.upgrade() else { break };
                if lease.try_share().is_ok() {
                    break;
                }
                delay = (delay * 2).min(Duration::from_secs(1));
            }
        });
        if let Err(error) = retry {
            eprintln!("rex-gui: cannot retry releasing the restart reservation: {error}. Close and reopen Rex Ox.");
        }
    }
}

/// A refused quit or failed preflight must leave the running desktop registered.
pub(crate) struct Reservation {
    lease: Arc<Lease>,
    transferred: bool,
}

impl Reservation {
    fn new(lease: &Arc<Lease>) -> Self {
        Self { lease: lease.clone(), transferred: false }
    }

    pub(super) fn covers(&self, data: &Path) -> bool {
        self.lease.data == data
            && directory(data)
                .and_then(|dir| dir.lock_file("presence"))
                .and_then(|file| same_file(&self.lease.file, &file))
                .unwrap_or(false)
    }

    pub(super) fn recheck(&self) -> Result<(), Blocked> {
        peers::check(&self.lease.data)
    }

    pub(super) fn handoff(mut self) -> io::Result<File> {
        let file = self.lease.file.try_clone()?;
        self.transferred = true;
        Ok(file)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.transferred {
            self.lease.share();
        }
    }
}
