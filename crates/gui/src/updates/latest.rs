//! The last release check for this profile, shared by every Rex Ox process
//! that uses the profile: when the next automatic request may run, any wait
//! the service asked for, and the latest stable release the last successful
//! request found. Each process compares that release with its own version.

use std::{
    fs::File,
    hash::BuildHasher,
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};

use super::listing::{self, Release};

pub(super) const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const DOWNLOAD_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
/// A manual check this soon after a successful request reuses its answer.
pub(super) const REUSE: Duration = Duration::from_secs(5 * 60);
/// Spreads requests after a rate limit, so copies that hit it together don't
/// return together.
pub(super) const JITTER: Duration = Duration::from_secs(15 * 60);
/// The longest wait a reply can impose. A longer one is treated as malformed.
pub(super) const MAX_RETRY: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub(super) const FILE: &str = "release-check.json";
const LEGACY: &str = "last-release-check";
const MAX_FILE: u64 = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct State {
    /// Only a completed request advances this counter, never a clock repair.
    #[serde(default)]
    completion: u64,
    /// When the last request finished, in milliseconds since the epoch.
    checked: u64,
    /// The earliest time for the next automatic request.
    next: u64,
    // Relative to checked so clock repairs and policy changes keep the same jitter.
    #[serde(default)]
    download_delay: Option<u64>,
    /// The service asked every check, manual ones included, to wait until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry: Option<u64>,
    /// The latest stable release the last successful request found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    latest: Option<Latest>,
    /// The last request failed, so `latest` may be out of date.
    #[serde(default)]
    failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Latest {
    version: String,
    url: String,
    /// When a request found it.
    observed: u64,
}

impl Latest {
    fn release(&self) -> Release {
        Release { version: self.version.clone(), url: self.url.clone() }
    }
}

pub(super) fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

fn after(now: u64, wait: Duration) -> u64 {
    now.saturating_add(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX))
}

fn until(now: u64, deadline: u64) -> Duration {
    Duration::from_millis(deadline.saturating_sub(now))
}

/// A random wait up to `JITTER`.
pub(super) fn jitter() -> Duration {
    let seed = std::collections::hash_map::RandomState::new().hash_one(SystemTime::now());
    spread(seed)
}

fn spread(seed: u64) -> Duration {
    Duration::from_millis(seed % (u64::try_from(JITTER.as_millis()).unwrap() + 1))
}

impl State {
    /// After an older client's timestamp at `checked`.
    fn imported(checked: u64) -> Self {
        Self { checked, next: after(checked, INTERVAL), ..Self::default() }
    }

    /// Unreadable state waits one interval rather than risk a request on every start.
    fn unreadable(now: u64) -> Self {
        Self { checked: now, next: after(now, INTERVAL), ..Self::default() }
    }

    /// Repairs times a clock correction or a damaged file left behind.
    /// Returns whether anything changed.
    fn sanitize(&mut self, now: u64) -> bool {
        let before = self.clone();
        if self.checked > now {
            // A backward clock change moves the record back by the amount it was
            // ahead, so a deadline keeps the wait it already recorded.
            let back = self.checked - now;
            self.checked = now;
            self.next = self.next.saturating_sub(back);
            self.retry = self.retry.map(|retry| retry.saturating_sub(back));
        }
        let limit = after(after(self.checked, MAX_RETRY), JITTER);
        self.next = self.next.min(limit);
        self.retry = self.retry.filter(|retry| *retry > now).map(|retry| retry.min(limit));
        // An inconsistent record must not schedule before the interval it just
        // completed or before the deadline the service asked for.
        if self.checked > 0 {
            self.next = self.next.max(after(self.checked, INTERVAL));
        }
        if let Some(retry) = self.retry {
            self.next = self.next.max(retry);
        }
        // Keep the original observation for other waiters. Only a waiter that
        // saw the counter advance can use an observation ahead of the repair.
        self.latest = self.latest.take().filter(|latest| listing::valid(&latest.version, &latest.url));
        *self != before
    }

    /// How long until the next automatic request may run.
    pub(super) fn wait(&self, now: u64) -> Duration {
        until(now, self.next)
    }

    pub(super) fn automatic_wait(&self, now: u64, downloads: bool) -> Duration {
        if !downloads || self.checked == 0 {
            return self.wait(now);
        }
        let earliest = after(self.checked, DOWNLOAD_INTERVAL).max(self.retry.unwrap_or_default());
        let deadline = self.download_delay.map_or(earliest, |delay| self.checked.saturating_add(delay));
        until(now, deadline.max(earliest).min(after(self.checked, MAX_RETRY + JITTER)))
    }

    pub(super) fn download_observation(&self, version: &str, now: u64) -> Option<u64> {
        // A damaged deadline or a server backoff can delay the next request,
        // but cannot extend permission to install a cached release.
        let (reply, _) = self.shared(now, DOWNLOAD_INTERVAL + JITTER, None)?;
        (reply.ok()?.version == version && !self.automatic_wait(now, true).is_zero()).then_some(self.completion)
    }

    /// How long the service asked every check to wait.
    pub(super) fn retry(&self, now: u64) -> Option<Duration> {
        self.retry.filter(|retry| *retry > now).map(|retry| until(now, retry))
    }

    /// The state after a request finished at `now` with `reply`. Any finished
    /// request consumes the interval, even an offline one. A rate limit waits
    /// at least the interval, longer if the service asks, plus `jitter`.
    pub(super) fn record(&self, reply: &listing::Reply, now: u64, jitter: Duration) -> Self {
        let completion = self.completion.wrapping_add(1);
        let download_delay = |wait: Duration| Some(after(0, wait.max(DOWNLOAD_INTERVAL) + jitter));
        match reply {
            Ok(release) => Self {
                completion,
                checked: now,
                next: after(now, INTERVAL),
                download_delay: download_delay(Duration::ZERO),
                retry: None,
                latest: Some(Latest { version: release.version.clone(), url: release.url.clone(), observed: now }),
                failed: false,
            },
            Err(listing::Error::Limited(asked)) => {
                let asked = asked.map(|wait| wait.min(MAX_RETRY));
                Self {
                    completion,
                    checked: now,
                    next: after(now, asked.unwrap_or_default().max(INTERVAL) + jitter),
                    download_delay: download_delay(asked.unwrap_or_default()),
                    retry: asked.map(|wait| after(now, wait)).filter(|retry| *retry > now),
                    latest: self.latest.clone(),
                    failed: true,
                }
            }
            Err(_) => Self {
                completion,
                checked: now,
                next: after(now, INTERVAL),
                download_delay: download_delay(Duration::ZERO),
                retry: self.retry.filter(|retry| *retry > now),
                latest: self.latest.clone(),
                failed: true,
            },
        }
    }

    /// A recent success can answer another check. Only a waiter shares a failure
    /// or an observation ahead of the corrected clock.
    pub(super) fn shared(
        &self,
        now: u64,
        within: Duration,
        baseline: Option<Baseline>,
    ) -> Option<(listing::Reply, Duration)> {
        let waited = baseline.filter(|start| start.completion != self.completion).map(|start| start.started.elapsed());
        if self.failed {
            let age = waited.filter(|elapsed| *elapsed < REUSE)?;
            return Some((Err(listing::Error::Unavailable), age));
        }
        let latest = self.latest.as_ref()?;
        if latest.observed > self.checked.min(now) && waited.is_none_or(|elapsed| elapsed >= REUSE) {
            return None;
        }
        // The counter dates publication, not observation. A delayed save must
        // not extend the offer, nor may a backward step erase the wait.
        let age = until(latest.observed, now).max(waited.unwrap_or_default());
        (age < within).then(|| (Ok(latest.release()), age))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Baseline {
    completion: u64,
    started: Instant,
}

impl Baseline {
    /// Atomic replacement lets a waiter take a baseline before trying the lock.
    /// Only the locked read may authorize a request or repair the record.
    pub(super) fn read(dir: &Path) -> Option<Self> {
        let started = Instant::now();
        let completion = match read(&dir.join(FILE)).ok()? {
            Some(bytes) => serde_json::from_slice::<State>(&bytes).ok()?.completion,
            None => 0,
        };
        Some(Self { completion, started })
    }
}

/// Reads the profile's state under the release-listing lock, importing an
/// older client's timestamp and saving any repair.
pub(super) fn load(dir: &Path, now: u64) -> io::Result<State> {
    let (state, changed) = validated(dir, now)?;
    if changed {
        save(dir, &state)?;
    }
    Ok(state)
}

/// A manual check can still honor a deadline when it cannot persist a repair.
pub(super) fn validated(dir: &Path, now: u64) -> io::Result<(State, bool)> {
    let (mut state, mut changed) = match read(&dir.join(FILE))? {
        Some(bytes) => {
            serde_json::from_slice::<State>(&bytes).map_or_else(|_| (State::unreadable(now), true), |s| (s, false))
        }
        None => match read(&dir.join(LEGACY))? {
            Some(bytes) => {
                let stamp = std::str::from_utf8(&bytes).ok().and_then(|text| text.trim().parse().ok());
                (stamp.map_or_else(|| State::unreadable(now), State::imported), true)
            }
            None => (State::default(), false),
        },
    };
    changed |= state.sanitize(now);
    Ok((state, changed))
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let fd = match open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid release check state"));
    }
    #[cfg(test)]
    let file = tests::reader(file);
    // Only malformed content warrants replacement. An I/O error may hide a live deadline.
    let mut bytes = Vec::new();
    file.take(MAX_FILE).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Reserves a writable file in the state directory before a request starts.
pub(super) fn reserve(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    std::fs::create_dir_all(dir)?;
    tempfile::NamedTempFile::new_in(dir)
}

/// Replaces the state in one step using a file reserved before the request.
pub(super) fn commit(dir: &Path, mut reserved: tempfile::NamedTempFile, state: &State) -> io::Result<()> {
    serde_json::to_writer(&mut reserved, state)?;
    reserved.write_all(b"\n")?;
    reserved.persist(dir.join(FILE))?;
    Ok(())
}

/// Replaces the state in one step, still under the lock.
pub(super) fn save(dir: &Path, state: &State) -> io::Result<()> {
    commit(dir, reserve(dir)?, state)
}

/// Makes the saved check look older by `by`, as if that much time had passed.
#[cfg(test)]
pub(super) fn age(dir: &Path, by: Duration) {
    let path = dir.join(FILE);
    let mut state: State = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let back = |time: u64| time.saturating_sub(u64::try_from(by.as_millis()).unwrap());
    state.checked = back(state.checked);
    state.next = back(state.next);
    state.retry = state.retry.map(back);
    if let Some(latest) = &mut state.latest {
        latest.observed = back(latest.observed);
    }
    save(dir, &state).unwrap();
}

#[cfg(test)]
pub(super) use tests::fail_next_read;
#[cfg(test)]
mod tests;
