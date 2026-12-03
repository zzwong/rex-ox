//! Retry timing is per host and outlives individual visible sidebars.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Mutex,
    time::{Duration, Instant},
};

use rex_core::control::ProbeError;
use tokio::{sync::Notify, time};

use super::{HostStatus, RetryDelay};

const FIRST: Duration = Duration::from_secs(15);
const OFFLINE_AFTER: Duration = Duration::from_secs(45);
const FAST_WINDOW: Duration = Duration::from_secs(90);
const MAX_RETRY: Duration = Duration::from_secs(240);

#[derive(Debug)]
pub(super) struct State {
    pub(super) backoff: Mutex<Backoff>,
    deadline_changed: Notify,
}

impl State {
    pub(super) fn for_host(canonical: &str) -> Self {
        Self { backoff: Mutex::new(Backoff::for_host(canonical)), deadline_changed: Notify::new() }
    }

    pub(super) fn note_connection_left(&self, connected: Instant, left: Instant) {
        if self.backoff.lock().unwrap().left_working(connected, left) {
            self.deadline_changed.notify_waiters();
        }
    }

    pub(super) async fn wait_until_due(&self) {
        loop {
            // Subscribe before reading the deadline so an active loss cannot leave us on an old timer.
            let changed = self.deadline_changed.notified();
            let Some(deadline) = self.backoff.lock().unwrap().deadline() else { return };
            tokio::select! {
                biased;
                () = changed => {}
                () = time::sleep_until(deadline.into()) => return,
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct Backoff {
    pub(super) hints: super::recovery_hint::Cooldown,
    outage: Option<Instant>,
    recovered_at: Option<Instant>,
    next_delay: Duration,
    deadline: Option<Instant>,
    failure: Option<(HostStatus, RetryDelay)>,
    spread: Duration,
}

impl Backoff {
    pub(super) fn for_host(canonical: &str) -> Self {
        let mut hash = DefaultHasher::new();
        canonical.hash(&mut hash);
        Self::new(Duration::from_millis(hash.finish() % 1001))
    }

    pub(super) fn new(spread: Duration) -> Self {
        Self {
            hints: Default::default(),
            outage: None,
            recovered_at: None,
            next_delay: FIRST,
            deadline: None,
            failure: None,
            spread,
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn failure_state(&self, now: Instant) -> Option<(HostStatus, Option<RetryDelay>)> {
        self.failure.map(|(status, delay)| (status, self.deadline.filter(|&deadline| deadline > now).map(|_| delay)))
    }

    pub(super) fn recovered(&mut self, at: Instant) {
        if self.outage.is_none_or(|start| at > start) && self.recovered_at.is_none_or(|previous| at > previous) {
            self.recovered_at = Some(at);
            self.outage = None;
            self.hints.recovered();
            self.retry_now();
        }
    }

    /// Other windows can report a later loss of a connection from the same
    /// outage. Only a connection established after that loss starts a new one.
    pub(super) fn left_working(&mut self, connected: Instant, left: Instant) -> bool {
        if self.outage.is_none_or(|start| connected > start) && self.recovered_at.is_none_or(|at| left >= at) {
            self.outage = Some(left);
            self.next_delay = FIRST * 2;
            self.deadline = None;
            self.failure = None;
            return true;
        }
        false
    }

    pub(super) fn retry_now(&mut self) {
        self.deadline = None;
        self.failure = None;
        if self.outage.is_none() {
            self.next_delay = FIRST;
        }
    }

    pub(super) fn failure(&mut self, now: Instant, error: ProbeError) -> (HostStatus, RetryDelay) {
        let age = self.outage.map(|start| now.saturating_duration_since(start));
        let (delay, base) = if age.is_some_and(|age| age < FAST_WINDOW) {
            (FIRST + self.spread, FIRST)
        } else {
            let delay = self.next_delay;
            self.next_delay = (delay * 2).min(MAX_RETRY);
            (delay, delay)
        };
        self.deadline = Some(now + delay);
        let status = if age.map_or(delay <= FIRST * 2, |age| age < OFFLINE_AFTER) {
            HostStatus::Reconnecting(error)
        } else {
            HostStatus::Offline(error)
        };
        let failure = (status, RetryDelay::from_base(base));
        self.failure = Some(failure);
        failure
    }

    pub(super) fn hint_failure(&mut self, now: Instant, error: ProbeError) -> (HostStatus, Option<RetryDelay>) {
        // An extra attempt leaves the scheduled retry and its rung intact.
        // A workspace may have independently changed the outage meanwhile.
        self.failure_state(now).unwrap_or_else(|| {
            let (status, delay) = self.failure(now, error);
            (status, Some(delay))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: ProbeError = ProbeError::ConnectionRefused;

    #[test]
    fn short_recovery_and_tail_follow_outage_age() {
        let started = Instant::now();
        let mut retry = Backoff::new(Duration::ZERO);
        retry.left_working(started - Duration::from_secs(3600), started);
        for (failed, next) in [
            (0, 15),
            (15, 30),
            (30, 45),
            (45, 60),
            (60, 75),
            (75, 90),
            (90, 120),
            (120, 180),
            (180, 300),
            (300, 540),
            (540, 780),
            (780, 1020),
        ] {
            let expected = if failed < 45 { HostStatus::Reconnecting(REFUSED) } else { HostStatus::Offline(REFUSED) };
            assert_eq!(retry.failure(started + Duration::from_secs(failed), REFUSED).0, expected);
            assert_eq!(retry.deadline(), Some(started + Duration::from_secs(next)));
        }
    }

    #[test]
    fn slow_failures_use_elapsed_time_and_remain_spaced_after_failure() {
        let started = Instant::now();
        let spread = Duration::from_millis(750);
        let mut retry = Backoff::new(spread);
        retry.left_working(started, started);
        for (failed, delay, expected) in [
            (5, FIRST + spread, HostStatus::Reconnecting(REFUSED)),
            (26, FIRST + spread, HostStatus::Reconnecting(REFUSED)),
            (47, FIRST + spread, HostStatus::Offline(REFUSED)),
            (68, FIRST + spread, HostStatus::Offline(REFUSED)),
            (89, FIRST + spread, HostStatus::Offline(REFUSED)),
            (110, FIRST * 2, HostStatus::Offline(REFUSED)),
        ] {
            let failed = started + Duration::from_secs(failed);
            assert_eq!(retry.failure(failed, REFUSED).0, expected);
            assert_eq!(retry.deadline(), Some(failed + delay));
        }
    }

    #[test]
    fn handoff_and_retry_cannot_extend_an_outage_but_recovery_rearms_it() {
        let started = Instant::now();
        let connected = started - Duration::from_secs(1);
        let late = started + Duration::from_secs(600);
        let mut retry = Backoff::new(Duration::ZERO);
        retry.left_working(connected, started);
        assert_eq!(retry.failure(late, REFUSED).0, HostStatus::Offline(REFUSED));
        retry.left_working(connected, late);
        retry.left_working(started, late);
        assert_eq!(retry.deadline(), Some(late + FIRST * 2));
        retry.retry_now();
        assert_eq!(retry.deadline(), None);
        assert_eq!(retry.failure(late, REFUSED).0, HostStatus::Offline(REFUSED));
        assert_eq!(retry.deadline(), Some(late + FIRST * 4));

        retry.recovered(late);
        retry.left_working(connected, started);
        assert_eq!(retry.deadline(), None);
        let lost_again = late + Duration::from_secs(600);
        retry.left_working(late, lost_again);
        assert_eq!(retry.failure(lost_again, REFUSED).0, HostStatus::Reconnecting(REFUSED));
        assert_eq!(retry.deadline(), Some(lost_again + FIRST));
    }

    #[test]
    fn cold_retry_starts_at_the_first_delay() {
        let now = Instant::now();
        let mut retry = Backoff::new(Duration::from_millis(300));
        for (seconds, expected) in [
            (15, HostStatus::Reconnecting(REFUSED)),
            (30, HostStatus::Reconnecting(REFUSED)),
            (60, HostStatus::Offline(REFUSED)),
            (120, HostStatus::Offline(REFUSED)),
            (240, HostStatus::Offline(REFUSED)),
            (240, HostStatus::Offline(REFUSED)),
        ] {
            let scheduled = Duration::from_secs(seconds);
            let (status, delay) = retry.failure(now, REFUSED);
            assert_eq!(status, expected);
            assert_eq!(delay.seconds(), seconds as u16);
            assert_eq!(retry.deadline(), Some(now + scheduled));
            assert_eq!(retry.failure_state(now), Some((expected, Some(delay))));
            assert_eq!(retry.failure_state(now + scheduled), Some((expected, None)));
        }
        retry.retry_now();
        assert_eq!(retry.failure_state(now), None);
        assert_eq!(retry.failure(now, REFUSED), (HostStatus::Reconnecting(REFUSED), RetryDelay::Seconds15));
        assert_eq!(retry.deadline(), Some(now + FIRST));
    }

    #[test]
    fn failed_hint_keeps_the_scheduled_deadline_and_rung() {
        let mut retry = Backoff::new(Duration::ZERO);
        let start = Instant::now();
        retry.failure(start, REFUSED);
        let deadline = retry.deadline().unwrap();
        assert_eq!(
            retry.hint_failure(start + Duration::from_secs(2), ProbeError::TimedOut),
            (HostStatus::Reconnecting(REFUSED), Some(RetryDelay::Seconds15))
        );
        assert_eq!(retry.deadline(), Some(deadline));
        assert_eq!(retry.hint_failure(deadline, ProbeError::TimedOut), (HostStatus::Reconnecting(REFUSED), None));
        assert_eq!(retry.deadline(), Some(deadline));
        retry.failure(deadline, REFUSED);
        assert_eq!(retry.deadline(), Some(deadline + FIRST * 2));
    }
}
