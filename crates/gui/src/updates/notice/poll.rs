//! The automatic release check. It shares the profile's saved check with every
//! other Rex Ox process and keeps it separate from install state.

use std::{
    fs::File,
    future::Future,
    io,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use super::{Available, NoticeMethod};
use crate::{
    last_session,
    settings::Settings,
    updates::{
        background, guard,
        install::RunningCopy,
        latest::{self, Baseline, INTERVAL, State},
        listing,
    },
};

pub(in crate::updates) const LOCK: &str = "release-listing";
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
    // The save owns the lock and its reserved file, so cancellation cannot release them early.
    lock: File,
    dir: PathBuf,
    reservation: tempfile::NamedTempFile,
    state: State,
    method: NoticeMethod,
    downloads: bool,
}

/// Why no request runs now.
enum Skip {
    Busy(Option<Baseline>),
    Done(Outcome),
}

impl Skip {
    fn wait(next: Duration) -> Self {
        Self::Done(Outcome { next, ..Outcome::default() })
    }
}

pub(super) async fn check() -> Outcome {
    run(RUNNING_VERSION, || guard::acquire(LOCK), install_method, listing::latest(RUNNING_VERSION, enabled_on_disk))
        .await
}

fn install_method() -> Option<NoticeMethod> {
    #[cfg(all(debug_assertions, feature = "terminal-bench"))]
    if option_env!("REX_OX_TEST_RELEASE_URL").is_some() {
        match option_env!("REX_OX_TEST_RELEASE_KIND") {
            Some("deb") => return Some(NoticeMethod::InstallerCommand),
            Some("unknown") => return Some(NoticeMethod::OriginalMethod),
            _ => (),
        }
    }
    RunningCopy::detect().notice_method()
}

fn now() -> u64 {
    latest::millis(SystemTime::now())
}

async fn run(
    running: &'static str,
    lock: impl Fn() -> io::Result<File> + Clone + Send + 'static,
    inspect: impl FnOnce() -> Option<NoticeMethod> + Clone + Send + 'static,
    request: impl Future<Output = listing::Reply>,
) -> Outcome {
    run_with(running, lock, inspect, request, finish, now).await
}

fn finish(lock: File, dir: PathBuf, reservation: tempfile::NamedTempFile, state: State) -> io::Result<()> {
    let _lock = lock;
    latest::commit(&dir, reservation, &state)
}

async fn run_with(
    running: &'static str,
    lock: impl Fn() -> io::Result<File> + Clone + Send + 'static,
    inspect: impl FnOnce() -> Option<NoticeMethod> + Clone + Send + 'static,
    request: impl Future<Output = listing::Reply>,
    save: impl FnOnce(File, PathBuf, tempfile::NamedTempFile, State) -> io::Result<()> + Send + 'static,
    clock: fn() -> u64,
) -> Outcome {
    // Keep the same baseline across retries. A new one could already include
    // the winner's answer, leaving no evidence it arrived during this check.
    let mut baseline = None;
    let ticket = loop {
        let (lock, inspect) = (lock.clone(), inspect.clone());
        let attempt = tokio::task::spawn_blocking(move || prepare(running, lock, inspect, baseline, clock));
        match attempt.await {
            Ok(Ok(ticket)) => break ticket,
            Ok(Err(Skip::Busy(start))) => {
                baseline = start;
                tokio::time::sleep(LOCK_RETRY).await;
            }
            Ok(Err(Skip::Done(outcome))) => return outcome,
            Err(_) => return Outcome::default(),
        }
    };
    let reply = request.await;
    if matches!(reply, Err(listing::Error::OptOut)) {
        return Outcome::default();
    }
    let Ticket { lock, dir, reservation, state, method, downloads } = ticket;
    // A completed check consumes its interval even for 403, 429 or an offline error.
    let state = state.record(&reply, clock(), latest::jitter());
    let next = state.automatic_wait(clock(), downloads);
    match tokio::task::spawn_blocking(move || save(lock, dir, reservation, state)).await {
        Ok(Ok(())) => (),
        Ok(Err(error)) => eprintln!("rex-gui: could not save the release check: {error}"),
        Err(error) => eprintln!("rex-gui: the release check save did not finish: {error}"),
    }
    match reply {
        Ok(release) => {
            let offer = listing::newer(&release, running).then_some(Available { release, method });
            Outcome { next, offer, replace_offer: true }
        }
        Err(_) => Outcome { next, ..Outcome::default() },
    }
}

fn enabled_on_disk() -> bool {
    Settings::read_committed().is_ok_and(|settings| settings.check_for_updates_automatically)
}

fn prepare(
    running: &str,
    lock: impl FnOnce() -> io::Result<File>,
    inspect: impl FnOnce() -> Option<NoticeMethod>,
    baseline: Option<Baseline>,
    clock: fn() -> u64,
) -> Result<Ticket, Skip> {
    if !enabled_on_disk() {
        return Err(Skip::wait(INTERVAL));
    }
    let dir = last_session::state_dir().ok_or(Skip::wait(INTERVAL))?;
    let baseline = baseline.or_else(|| Baseline::read(&dir));
    let lock = lock().map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock => Skip::Busy(baseline),
        _ => Skip::wait(INTERVAL),
    })?;
    let now = clock();
    let state = latest::load(&dir, now).map_err(|_| Skip::wait(INTERVAL))?;
    let downloads = background::target().is_some();
    let wait = state.automatic_wait(now, downloads);
    if !wait.is_zero() {
        let Some((Ok(release), _)) = state.shared(now, INTERVAL, baseline) else {
            return Err(Skip::wait(wait));
        };
        let offer = if listing::newer(&release, running) {
            Some(Available { release, method: inspect().ok_or(Skip::wait(wait))? })
        } else {
            None
        };
        return Err(Skip::Done(Outcome { next: wait, offer, replace_offer: true }));
    }
    let method = inspect().ok_or(Skip::wait(INTERVAL))?;
    // An independent Settings process can opt out while inspection runs.
    if !enabled_on_disk() {
        return Err(Skip::wait(INTERVAL));
    }
    // Without a writable file there is nowhere to record this check, so it must not ask.
    let reservation = latest::reserve(&dir).map_err(|_| Skip::wait(INTERVAL))?;
    Ok(Ticket { lock, dir, reservation, state, method, downloads })
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct Fixture {
    pub(super) address: std::net::SocketAddr,
    pub(super) method: NoticeMethod,
}

#[cfg(test)]
fn fixture_lock() -> io::Result<File> {
    let dir = last_session::state_dir().ok_or(io::ErrorKind::NotFound)?;
    std::fs::create_dir_all(&dir)?;
    guard::acquire_in(LOCK, &dir, rustix::process::getuid().as_raw())
}

#[cfg(test)]
pub(super) async fn check_fixture(fixture: Fixture) -> Outcome {
    run(
        RUNNING_VERSION,
        fixture_lock,
        move || Some(fixture.method),
        listing::latest_at(RUNNING_VERSION, fixture.address, enabled_on_disk),
    )
    .await
}

#[cfg(test)]
mod tests;
