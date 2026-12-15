//! One user-initiated check of the release listing. Offers live only in About.
//!
//! The check reads public release metadata. It downloads no package and runs
//! no script; the installer checks the release it installs. It shares the
//! profile's saved check with the daily one, so a recent answer is reused and
//! a wait the service asked for is honored.

use std::{
    fs::File,
    future::Future,
    io,
    time::{Duration, Instant, SystemTime},
};

use super::{
    latest::{self, REUSE},
    listing,
};

const OFFER_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// How long to wait for another process's check before asking separately.
const LOCK_WAIT: Duration = Duration::from_secs(15);
const RUNNING_VERSION: &str = env!("CARGO_PKG_VERSION");
const EXPIRED: &str = "This check has expired. Check again and confirm the version before installing.";
const UNAVAILABLE: &str = "Couldn't check for updates. Check your connection and try again.";
const CURRENT: &str = "You have the current version.";

pub(crate) enum Outcome {
    Saved(super::Candidate),
    Available {
        version: String,
        expires: Instant,
    },
    Current,
    Unavailable,
    /// The release service asked Rex Ox to wait until then.
    Limited {
        until: Instant,
    },
    Expired,
}

impl Outcome {
    pub(crate) fn expires_at(&self) -> Option<Instant> {
        match self {
            Self::Available { expires, .. } => Some(*expires),
            _ => None,
        }
    }

    /// The offered version, while the offer stands.
    pub(crate) fn offered(&self, now: Instant) -> Option<&str> {
        match self {
            Self::Saved(candidate) => Some(&candidate.version),
            Self::Available { version, expires } if now < *expires => Some(version),
            _ => None,
        }
    }

    /// The standing offer as About's card heads it: the offered version,
    /// then the running one.
    pub(crate) fn headline(&self, now: Instant) -> Option<(String, String)> {
        if let Self::Saved(candidate) = self {
            return Some((
                format!("Version {} is downloaded", candidate.version),
                "Rex Ox will check the saved files again before installing.".into(),
            ));
        }
        self.offered(now)
            .map(|version| (format!("Version {version} is available"), format!("You're running {RUNNING_VERSION}.")))
    }

    pub(crate) fn current(&self) -> bool {
        matches!(self, Self::Current)
    }

    pub(crate) fn failed(&self) -> bool {
        matches!(self, Self::Unavailable | Self::Limited { .. })
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Available { version, .. } if self.offered(Instant::now()).is_some() => {
                format!("You're running {RUNNING_VERSION}. Version {version} is available.")
            }
            Self::Available { .. } | Self::Expired => EXPIRED.into(),
            Self::Saved(candidate) => format!(
                "Version {} is downloaded. Rex Ox will check the saved files again before installing.",
                candidate.version
            ),
            Self::Current => CURRENT.into(),
            Self::Unavailable => UNAVAILABLE.into(),
            Self::Limited { until } => limited(until.saturating_duration_since(Instant::now())),
        }
    }

    /// An offer of `version` that expires after `lifetime`.
    #[cfg(test)]
    pub(crate) fn fixture_offer(version: &str, lifetime: Duration) -> Self {
        Self::Available { version: version.into(), expires: Instant::now() + lifetime }
    }
}

/// When to check again, rounded up so the user never retries too early.
fn limited(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    let when = if minutes < 90 {
        format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
    } else {
        let hours = minutes.div_ceil(60);
        format!("{hours} hours")
    };
    format!("GitHub asked Rex Ox to wait before checking for updates again. Try again in {when}.")
}

#[cfg(test)]
thread_local! {
    /// What `check` answers in tests, which never reach GitHub.
    pub(crate) static FIXTURE: std::cell::Cell<Option<fn() -> Outcome>> = const { std::cell::Cell::new(None) };
}

/// The check, to run off the main thread, where it blocks until the listing
/// answers or its deadline passes. Tests answer on the thread that asked.
pub(crate) fn check() -> impl FnOnce() -> Outcome + Send {
    #[cfg(test)]
    {
        let outcome = FIXTURE.get().map_or_else(|| Outcome::Unavailable, |fixture| fixture());
        move || outcome
    }
    #[cfg(not(test))]
    || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return Outcome::Unavailable;
        };
        runtime.block_on(manual(
            RUNNING_VERSION,
            || super::guard::acquire(super::notice::LOCK),
            listing::latest(RUNNING_VERSION, || true),
        ))
    }
}

fn now() -> u64 {
    latest::millis(SystemTime::now())
}

/// Waits for another check of this profile, then reuses its answer if it is
/// recent. Without the lock or the saved state, it asks on its own.
pub(super) async fn manual(
    running: &str,
    lock: impl Fn() -> io::Result<File>,
    request: impl Future<Output = listing::Reply>,
) -> Outcome {
    manual_with_clock(running, lock, request, now).await
}

async fn manual_with_clock(
    running: &str,
    lock: impl Fn() -> io::Result<File>,
    request: impl Future<Output = listing::Reply>,
    now: impl Fn() -> u64,
) -> Outcome {
    let Some(dir) = crate::last_session::state_dir() else {
        return outcome(running, request.await, OFFER_LIFETIME);
    };
    let baseline = latest::Baseline::read(&dir);
    let Some(_lock) = shared(lock).await else {
        return outcome(running, request.await, OFFER_LIFETIME);
    };
    let Ok((state, changed)) = latest::validated(&dir, now()) else {
        return outcome(running, request.await, OFFER_LIFETIME);
    };
    if changed {
        let _ = latest::save(&dir, &state);
    }
    if let Some(wait) = state.retry(now()) {
        return Outcome::Limited { until: Instant::now() + wait };
    }
    if let Some((reply, age)) = state.shared(now(), REUSE, baseline) {
        return outcome(running, reply, OFFER_LIFETIME.saturating_sub(age));
    }
    let reply = request.await;
    let state = state.record(&reply, now(), latest::jitter());
    let result = outcome(running, reply, OFFER_LIFETIME);
    let _ = latest::save(&dir, &state);
    result
}

async fn shared(lock: impl Fn() -> io::Result<File>) -> Option<File> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match lock() {
            Ok(lock) => return Some(lock),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(_) => return None,
        }
    }
}

fn outcome(running: &str, reply: listing::Reply, lifetime: Duration) -> Outcome {
    match reply {
        Ok(release) if listing::newer(&release, running) => {
            Outcome::Available { version: release.version, expires: Instant::now() + lifetime }
        }
        Ok(_) => Outcome::Current,
        Err(listing::Error::Limited(Some(wait))) if !wait.is_zero() => {
            Outcome::Limited { until: Instant::now() + wait.min(latest::MAX_RETRY) }
        }
        Err(_) => Outcome::Unavailable,
    }
}

#[cfg(test)]
mod tests;
