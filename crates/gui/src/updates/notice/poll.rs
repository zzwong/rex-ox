//! Keep the last completed listing check separate from install state.

use std::{
    fs::{self, File},
    future::Future,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rustix::fs::{Mode, OFlags, open};

use super::{Available, NoticeMethod};
use crate::{
    last_session,
    settings::Settings,
    updates::{
        guard, inspect,
        install::{RunningCopy, version},
        listing,
    },
};

const LOCK: &str = "release-listing";
const STAMP: &str = "last-release-check";
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const LOCK_RETRY: Duration = Duration::from_secs(5);
const RUNNING_VERSION: &str = env!("CARGO_PKG_VERSION");

pub(super) struct Outcome {
    pub(super) next: Duration,
    pub(super) offer: Option<Available>,
    pub(super) replace_offer: bool,
}

impl Default for Outcome {
    fn default() -> Self {
        Self { next: INTERVAL, offer: None, replace_offer: false }
    }
}

struct Ticket {
    // Keep contention and the timestamp check in the same critical section.
    _lock: File,
    tmp: tempfile::NamedTempFile,
    stamp: PathBuf,
    method: NoticeMethod,
}

pub(super) async fn check() -> Outcome {
    run(|| guard::acquire(LOCK), install_method, listing::latest(RUNNING_VERSION, enabled_on_disk)).await
}

fn install_method() -> Option<NoticeMethod> {
    #[cfg(all(debug_assertions, feature = "terminal-bench"))]
    if option_env!("REX_OX_TEST_RELEASE_URL").is_some() {
        match option_env!("REX_OX_TEST_RELEASE_KIND") {
            Some("deb") => return Some(NoticeMethod::InstallerCommand),
            Some("unknown") => return Some(NoticeMethod::OriginalMethod),
            Some("repository") => return Some(NoticeMethod::SystemUpdater { command: true }),
            _ => (),
        }
    }
    match RunningCopy::detect() {
        // Only the exact-tag install's own helper knows whether About can update it.
        RunningCopy::LegacyTarball { .. } => inspect()?.notice_method(),
        copy => copy.notice_method(),
    }
}

async fn run(
    lock: impl FnOnce() -> io::Result<File> + Send + 'static,
    inspect: impl FnOnce() -> Option<NoticeMethod> + Send + 'static,
    request: impl Future<Output = listing::Reply>,
) -> Outcome {
    let Ok(ticket) = tokio::task::spawn_blocking(move || prepare(lock, inspect)).await else {
        return Outcome::default();
    };
    let ticket = match ticket {
        Ok(ticket) => ticket,
        Err(next) => return Outcome { next, ..Outcome::default() },
    };
    let reply = request.await;
    if matches!(reply, Err(listing::Error::OptOut)) {
        return Outcome::default();
    }
    let method = ticket.method;
    // A completed check consumes its interval even for 403, 429 or an offline error.
    let _ = tokio::task::spawn_blocking(move || ticket.complete()).await;
    Outcome {
        next: INTERVAL,
        replace_offer: reply.is_ok(),
        offer: reply
            .ok()
            .flatten()
            .filter(|release| !waits_for_restart(method, &release.version))
            .map(|release| Available::new(release, method, SystemTime::now())),
    }
}

/// The listing is compared with the version this client was built as. A copy
/// that installed `offered` and has not restarted would be offered it again.
fn waits_for_restart(method: NoticeMethod, offered: &str) -> bool {
    matches!(method, NoticeMethod::FinishFirst { installed: Some(installed) } if version(offered) == Some(installed))
}

fn enabled_on_disk() -> bool {
    Settings::read_committed().is_ok_and(|settings| settings.check_for_updates_automatically)
}

fn prepare(
    lock: impl FnOnce() -> io::Result<File>,
    inspect: impl FnOnce() -> Option<NoticeMethod>,
) -> Result<Ticket, Duration> {
    if !enabled_on_disk() {
        return Err(INTERVAL);
    }
    let dir = last_session::state_dir().ok_or(INTERVAL)?;
    let lock = lock().map_err(|error| {
        // The other copy may exit or be ineligible, so look for its timestamp again soon.
        if error.kind() == io::ErrorKind::WouldBlock { LOCK_RETRY } else { INTERVAL }
    })?;
    let stamp = dir.join(STAMP);
    let delay = remaining(&stamp).map_err(|_| INTERVAL)?;
    if !delay.is_zero() {
        return Err(delay);
    }
    let method = inspect().ok_or(INTERVAL)?;
    fs::create_dir_all(&dir).map_err(|_| INTERVAL)?;
    let tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| INTERVAL)?;
    // An independent Settings process can opt out while inspection runs.
    if !enabled_on_disk() {
        return Err(INTERVAL);
    }
    Ok(Ticket { _lock: lock, tmp, stamp, method })
}

fn remaining(path: &Path) -> io::Result<Duration> {
    let fd = match open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(Duration::ZERO),
        Err(error) => return Err(error.into()),
    };
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid release check timestamp"));
    }
    let mut text = String::new();
    file.take(32).read_to_string(&mut text)?;
    let Some(last) = text.trim().parse().ok().and_then(|millis| UNIX_EPOCH.checked_add(Duration::from_millis(millis)))
    else {
        return Ok(Duration::ZERO);
    };
    match last.elapsed() {
        Ok(age) => Ok(INTERVAL.saturating_sub(age)),
        Err(_) => {
            // Keep the backoff after a backward clock correction without waiting for the old date.
            write_stamp(tempfile::NamedTempFile::new_in(path.parent().unwrap())?, path)?;
            Ok(INTERVAL)
        }
    }
}

fn write_stamp(mut tmp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    writeln!(tmp, "{}", now.as_millis())?;
    tmp.persist(path)?;
    Ok(())
}

impl Ticket {
    fn complete(self) -> io::Result<()> {
        write_stamp(self.tmp, &self.stamp)
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct Fixture {
    pub(super) address: std::net::SocketAddr,
    pub(super) method: NoticeMethod,
}

#[cfg(test)]
pub(super) async fn check_fixture(fixture: Fixture) -> Outcome {
    run(
        || {
            let dir = last_session::state_dir().ok_or(io::ErrorKind::NotFound)?;
            fs::create_dir_all(&dir)?;
            guard::acquire_in(LOCK, &dir, rustix::process::getuid().as_raw())
        },
        move || Some(fixture.method),
        listing::latest_at(RUNNING_VERSION, fixture.address, enabled_on_disk),
    )
    .await
}

#[cfg(test)]
mod tests;
