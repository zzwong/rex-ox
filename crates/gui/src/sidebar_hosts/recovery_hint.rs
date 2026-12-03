//! Admission for early, read-only attempts during the normal retry wait.

use std::{
    future::{Future, pending},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use tokio::{
    sync::{Mutex, Semaphore, SemaphorePermit, watch},
    time::{self, Instant},
};

const QUIET: Duration = Duration::from_millis(500);
const MAX_COALESCE: Duration = Duration::from_secs(1);
const MAX_AGE: Duration = Duration::from_secs(5);
const START_INTERVAL: Duration = Duration::from_millis(250);
const FIRST_COOLDOWN: Duration = Duration::from_secs(15);
const MAX_COOLDOWN: Duration = Duration::from_secs(240);

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub(super) struct Hint {
    generation: u64,
    at: Instant,
}

pub(super) type Signal = watch::Receiver<Option<Hint>>;

pub(super) fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

pub(super) fn publish(tx: &watch::Sender<Option<Hint>>) {
    tx.send_modify(|latest| {
        *latest = Some(Hint { generation: GENERATION.fetch_add(1, Ordering::SeqCst) + 1, at: Instant::now() });
    });
}

#[derive(Debug, Default)]
pub(super) struct Cooldown {
    last_start: Option<Instant>,
    delay: Option<Duration>,
}

impl Cooldown {
    pub(super) fn until(&self) -> Option<Instant> {
        self.last_start.map(|last| last + self.delay.unwrap_or(FIRST_COOLDOWN))
    }

    pub(super) fn started(&mut self, now: Instant) {
        self.delay = Some(self.delay.map_or(FIRST_COOLDOWN, |last| (last * 2).min(MAX_COOLDOWN)));
        self.last_start = Some(now);
    }

    pub(super) fn recovered(&mut self) {
        self.delay = None;
    }
}

#[derive(Default)]
pub(super) struct Admission {
    next_start: Mutex<Option<Instant>>,
}

impl Admission {
    pub(super) const fn new() -> Self {
        Self { next_start: Mutex::const_new(None) }
    }

    pub(super) async fn wait_for_retry<'a>(
        &self,
        due: impl Future<Output = ()>,
        signal: Option<&mut Signal>,
        after: u64,
        cooldown: Option<Instant>,
        handshakes: &'a Semaphore,
    ) -> Option<SemaphorePermit<'a>> {
        tokio::select! {
            biased;
            () = due => None,
            permit = self.wait(signal, after, cooldown, handshakes) => Some(permit),
        }
    }

    async fn wait<'a>(
        &self,
        signal: Option<&mut Signal>,
        mut after: u64,
        cooldown: Option<Instant>,
        handshakes: &'a Semaphore,
    ) -> SemaphorePermit<'a> {
        let Some(signal) = signal else { return pending().await };
        loop {
            let latest = coalesce(signal, after, cooldown).await;
            after = latest.generation;
            let expires = latest.at + MAX_AGE;
            // The same FIFO limits scheduled and ambient handshakes. Drop the
            // queued acquire if the scheduled timer wins or the hint expires.
            let admitted = time::timeout_at(expires, async {
                let permit = handshakes.acquire().await.expect("handshake queue stays open");
                let mut next_start = self.next_start.lock().await;
                if let Some(next) = *next_start {
                    time::sleep_until(next).await;
                }
                let now = Instant::now();
                (now < expires && signal.borrow().is_some()).then(|| {
                    *next_start = Some(now + START_INTERVAL);
                    permit
                })
            })
            .await;
            if let Ok(Some(permit)) = admitted {
                return permit;
            }
        }
    }
}

async fn coalesce(signal: &mut Signal, after: u64, cooldown: Option<Instant>) -> Hint {
    'receive: loop {
        let latest = *signal.borrow_and_update();
        if let Some(mut latest) = latest.filter(|hint| {
            hint.generation > after
                && cooldown.is_none_or(|until| hint.at >= until)
                && Instant::now() < hint.at + MAX_AGE
        }) {
            let flush = latest.at + MAX_COALESCE;
            loop {
                tokio::select! {
                    biased;
                    () = time::sleep_until((latest.at + QUIET).min(flush)) => {
                        if let Some(hint) = *signal.borrow_and_update() {
                            return hint;
                        }
                        continue 'receive;
                    }
                    Ok(()) = signal.changed() => {
                        if let Some(hint) = *signal.borrow_and_update() {
                            latest = hint;
                        } else {
                            continue 'receive;
                        }
                    }
                }
            }
        }
        if signal.changed().await.is_err() {
            return pending().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn old_hints_are_ignored_and_bursts_flush() {
        let (tx, mut signal) = watch::channel(None);
        publish(&tx);
        let cutoff = generation();
        let emit = async {
            for _ in 0..10 {
                time::sleep(Duration::from_millis(150)).await;
                publish(&tx);
            }
        };
        let wait = coalesce(&mut signal, cutoff, None);
        tokio::pin!(emit, wait);
        assert!(time::timeout(Duration::from_millis(30), &mut wait).await.is_err());
        tokio::select! {
            hint = &mut wait => assert!(hint.generation > cutoff),
            () = &mut emit => panic!("a continuous burst must flush before the sender stops"),
        }
    }

    #[test]
    fn cooldown_only_grows_on_ambient_attempts() {
        let mut cooldown = Cooldown::default();
        let mut now = Instant::now();
        assert_eq!(cooldown.until(), None);
        for seconds in [15, 30, 60, 120, 240, 240] {
            cooldown.started(now);
            assert_eq!(cooldown.until(), Some(now + Duration::from_secs(seconds)));
            now = cooldown.until().unwrap();
        }
    }

    #[test]
    fn brief_recovery_resets_growth_but_keeps_the_minimum_spacing() {
        let mut cooldown = Cooldown::default();
        let first = Instant::now();
        cooldown.started(first);
        let second = first + FIRST_COOLDOWN;
        cooldown.started(second);
        cooldown.recovered();
        assert_eq!(cooldown.until(), Some(second + FIRST_COOLDOWN));
        cooldown.started(second + FIRST_COOLDOWN);
        assert_eq!(cooldown.until(), Some(second + FIRST_COOLDOWN * 2));
    }

    #[tokio::test]
    async fn simultaneous_hosts_share_the_start_rate_and_handshake_budget() {
        let admission = Admission::new();
        let handshakes = Semaphore::new(4);
        let arrivals = futures::future::join_all((0..6).map(|_| async {
            let (tx, mut rx) = watch::channel(None);
            publish(&tx);
            let _permit = admission.wait(Some(&mut rx), 0, None, &handshakes).await;
            let started = Instant::now();
            assert!(handshakes.available_permits() < 4);
            started
        }));
        let mut starts = time::timeout(Duration::from_secs(5), arrivals).await.unwrap();
        starts.sort_unstable();
        for pair in starts.windows(2) {
            assert!(pair[1] - pair[0] + Duration::from_millis(1) >= START_INTERVAL);
        }
        assert_eq!(handshakes.available_permits(), 4);
    }

    #[tokio::test]
    async fn due_timer_cancels_admission_even_with_a_ready_hint() {
        let admission = Admission::new();
        let handshakes = Semaphore::new(1);
        let now = Instant::now();
        let (_tx, mut rx) = watch::channel(Some(Hint { generation: 1, at: now - QUIET }));
        assert!(admission.wait_for_retry(std::future::ready(()), Some(&mut rx), 0, None, &handshakes).await.is_none());
        assert_eq!(handshakes.available_permits(), 1);
        assert!(admission.next_start.lock().await.is_none());

        let occupied = handshakes.acquire().await.unwrap();
        let mut wait = std::pin::pin!(admission.wait_for_retry(
            time::sleep(Duration::from_millis(20)),
            Some(&mut rx),
            0,
            None,
            &handshakes,
        ));
        assert!(futures::poll!(&mut wait).is_pending());
        assert!(wait.await.is_none());
        drop(occupied);
        assert_eq!(handshakes.available_permits(), 1);
        assert!(admission.next_start.lock().await.is_none());
    }
}
