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
pub(crate) struct Presence(Option<Arc<Lease>>);
impl gpui_kit::Global for Presence {}

struct Lease {
    data: PathBuf,
    file: File,
    exclusive: AtomicBool,
}

fn directory(data: &Path) -> io::Result<Directory> {
    Directory::open(data, false)?.child(".rex-ox-update-v1", true)
}

// Open a separate description each time, including for concurrent checks in this process.
fn coordinate(data: &Path) -> io::Result<(File, File)> {
    let directory = directory(data)?;
    let mutex = directory.lock_file("entry")?;
    flock(&mutex, EXCLUSIVE)?;
    Ok((mutex, directory.lock_file("presence")?))
}

fn same_file(a: &File, b: &File) -> io::Result<bool> {
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

fn wait<T>(limit: Duration, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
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
        let presence = match Self::enter(&tarball.data, inherited.as_ref()) {
            Ok(presence) => presence,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                anyhow::bail!("Rex Ox is restarting. Try opening it again shortly.");
            }
            Err(e) if inherited.is_some() => return Err(e.into()),
            // A read-only install should still be usable, but cannot authorize a restart.
            Err(_) => Self::default(),
        };
        // exec may have followed the public link before the reservation was taken.
        anyhow::ensure!(
            matches!(detect(), RunningCopy::SelectedTarball(now)
                if now.data == tarball.data && now.bin == tarball.bin && now.selected == tarball.release),
            "The installed version changed. Open Rex Ox again from your launcher."
        );
        Ok(presence)
    }

    pub(crate) fn enter(data: &Path, inherited: Option<&File>) -> io::Result<Self> {
        let file = wait(Duration::from_secs(30), || {
            let (_mutex, expected) = coordinate(data)?;
            if let Some(file) = inherited {
                if !same_file(file, &expected)? {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                flock(file, EXCLUSIVE)?;
                Ok(file.try_clone()?)
            } else {
                flock(&expected, SHARED)?;
                Ok(expected)
            }
        })?;
        Ok(Self(Some(Arc::new(Lease { data: data.to_owned(), file, exclusive: AtomicBool::new(inherited.is_some()) }))))
    }

    pub(crate) fn blocker(&self) -> Option<Blocked> {
        let Some(lease) = &self.0 else { return Some(Blocked::Ownership) };
        lease.check(false).err()
    }

    pub(crate) fn reserve(&self, data: &Path) -> Result<Reservation, Blocked> {
        let lease = self.0.as_ref().filter(|l| l.data == data).ok_or(Blocked::Ownership)?;
        lease.check(true)?;
        Ok(Reservation { lease: lease.clone(), transferred: false })
    }

    pub(super) fn ready(&self) {
        if let Some(lease) = &self.0 {
            lease.share();
        }
    }
}

impl Lease {
    fn check(&self, reserve: bool) -> Result<(), Blocked> {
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

    fn share(&self) {
        if self.exclusive.load(Ordering::Acquire)
            && let Ok(_guard) = wait(Duration::from_millis(250), || coordinate(&self.data))
            && flock(&self.file, SHARED).is_ok()
        {
            self.exclusive.store(false, Ordering::Release);
        }
    }
}

/// A refused quit or failed preflight must leave the running desktop registered.
pub(crate) struct Reservation {
    lease: Arc<Lease>,
    transferred: bool,
}

impl Reservation {
    pub(super) fn covers(&self, data: &Path) -> bool {
        self.lease.data == data
            && directory(data)
                .and_then(|dir| dir.lock_file("presence"))
                .and_then(|file| same_file(&self.lease.file, &file))
                .unwrap_or(false)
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
