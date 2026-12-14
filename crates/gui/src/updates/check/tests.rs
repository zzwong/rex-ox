use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::{
    last_session,
    settings::Settings,
    updates::{guard, notice::LOCK},
};

const RUNNING: &str = "1.4.0";
const NOW: u64 = 1_800_000_000_000;

fn private_profile(name: &str) -> bool {
    crate::workspace::tests::test_workspace_child(module_path!(), name, |_, _| {})
}

fn lock() -> io::Result<File> {
    let dir = last_session::state_dir().unwrap();
    std::fs::create_dir_all(&dir)?;
    guard::acquire_in(LOCK, &dir, rustix::process::getuid().as_raw())
}

fn release(version: &str) -> listing::Release {
    listing::Release {
        version: version.into(),
        url: format!("https://github.com/zzwong/rex-ox/releases/tag/v{version}"),
    }
}

async fn ask(asked: &AtomicUsize, reply: listing::Reply) -> listing::Reply {
    asked.fetch_add(1, Ordering::SeqCst);
    reply
}

fn left(outcome: &Outcome) -> Duration {
    outcome.expires_at().unwrap().saturating_duration_since(Instant::now())
}

#[test]
fn a_listing_offers_a_newer_version_for_a_while() {
    let offer = outcome(RUNNING, Ok(release("99.0.1")), OFFER_LIFETIME);
    assert_eq!(offer.offered(Instant::now()), Some("99.0.1"));
    assert_eq!(offer.message(), format!("You're running {RUNNING_VERSION}. Version 99.0.1 is available."));
    assert_eq!(offer.offered(Instant::now() + OFFER_LIFETIME), None);
    assert!(outcome(RUNNING, Ok(release(RUNNING)), OFFER_LIFETIME).current());
    assert!(outcome(RUNNING, Ok(release("1.3.9")), OFFER_LIFETIME).current(), "an older release is not offered");
    assert_eq!(outcome(RUNNING, Ok(release(RUNNING)), OFFER_LIFETIME).message(), "You have the current version.");
    let failed = outcome(RUNNING, Err(listing::Error::Unavailable), OFFER_LIFETIME);
    assert!(failed.failed());
    assert_eq!(failed.message(), UNAVAILABLE);
    let (title, detail) = offer.headline(Instant::now()).unwrap();
    assert_eq!((title.as_str(), detail), ("Version 99.0.1 is available", format!("You're running {RUNNING_VERSION}.")));
}

#[test]
fn a_retry_deadline_says_when_to_check_again() {
    let line = |seconds| limited(Duration::from_secs(seconds));
    let ask = "GitHub asked Rex Ox to wait before checking for updates again.";
    assert_eq!(line(1), format!("{ask} Try again in 1 minute."));
    assert_eq!(line(150), format!("{ask} Try again in 3 minutes."));
    assert_eq!(line(3600), format!("{ask} Try again in 60 minutes."));
    assert_eq!(line(5 * 3600), format!("{ask} Try again in 5 hours."));
    let outcome = Outcome::Limited { until: Instant::now() + Duration::from_secs(150) };
    assert!(outcome.failed() && outcome.offered(Instant::now()).is_none());
}

#[test]
fn a_manual_check_reuses_a_recent_answer_and_honors_a_retry_deadline() {
    if !private_profile("a_manual_check_reuses_a_recent_answer_and_honors_a_retry_deadline") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let asked = AtomicUsize::new(0);
        let asks = || asked.load(Ordering::SeqCst);
        let first = manual(RUNNING, lock, ask(&asked, Ok(release("1.4.1")))).await;
        assert_eq!((first.offered(Instant::now()), asks()), (Some("1.4.1"), 1));

        // Within five minutes the answer is reused, and its offer keeps the
        // expiry it would have had.
        latest::age(&dir, Duration::from_secs(4 * 60));
        let again = manual(RUNNING, lock, ask(&asked, Err(listing::Error::Unavailable))).await;
        assert_eq!((again.offered(Instant::now()), asks()), (Some("1.4.1"), 1));
        assert!(left(&again) <= Duration::from_secs(60) && left(&again) > Duration::from_secs(50));
        // Another copy compares the same answer with its own version.
        let ahead = manual("1.5.0", lock, ask(&asked, Err(listing::Error::Unavailable))).await;
        assert!(ahead.current() && asks() == 1);

        latest::age(&dir, REUSE);
        let hour = Duration::from_secs(3600);
        let refused = manual(RUNNING, lock, ask(&asked, Err(listing::Error::Limited(Some(hour))))).await;
        assert_eq!(asks(), 2);
        assert!(matches!(refused, Outcome::Limited { .. }));
        assert!(refused.message().ends_with("Try again in 60 minutes."), "{}", refused.message());

        // Manual checks stay available with automatic checks off, but still
        // wait for the service's deadline.
        Settings::update_committed(|settings| settings.check_for_updates_automatically = false).unwrap();
        let waiting = manual(RUNNING, lock, ask(&asked, Ok(release("1.4.1")))).await;
        assert!(matches!(waiting, Outcome::Limited { .. }) && asks() == 2);
        latest::age(&dir, hour);
        let after = manual(RUNNING, lock, ask(&asked, Ok(release("1.4.1")))).await;
        assert_eq!((after.offered(Instant::now()), asks()), (Some("1.4.1"), 3));
    });
}

#[test]
fn concurrent_manual_checks_in_one_process_make_one_request() {
    if !private_profile("concurrent_manual_checks_in_one_process_make_one_request") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let asked = AtomicUsize::new(0);
        let slow = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            ask(&asked, Ok(release("1.4.1"))).await
        };
        let (first, second) =
            tokio::join!(manual(RUNNING, lock, slow), manual("1.4.1", lock, ask(&asked, Ok(release("1.4.1")))));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(first.offered(Instant::now()), Some("1.4.1"));
        assert!(second.current(), "the second copy compares the answer with its own version");
    });
}

#[test]
fn an_independent_check_reports_a_capped_retry_time() {
    if !private_profile("an_independent_check_reports_a_capped_retry_time") {
        return;
    }
    let denied = || Err(io::ErrorKind::PermissionDenied.into());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let check = |wait| {
        let refused = async { Err(listing::Error::Limited(wait)) };
        rt.block_on(manual_with_clock(RUNNING, denied, refused, || NOW))
    };
    for (wait, expected) in [(Duration::from_secs(3600), "60 minutes"), (Duration::MAX, "168 hours")] {
        let result = check(Some(wait));
        assert!(matches!(result, Outcome::Limited { .. }), "{}", result.message());
        assert!(result.message().ends_with(&format!("Try again in {expected}.")));
    }
    assert!(matches!(check(None), Outcome::Unavailable));
    assert!(matches!(check(Some(Duration::ZERO)), Outcome::Unavailable));
}

#[test]
fn a_failed_baseline_read_does_not_suppress_a_deliberate_retry() {
    if !private_profile("a_failed_baseline_read_does_not_suppress_a_deliberate_retry") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    let offline = Err(listing::Error::Unavailable);
    latest::save(&dir, &latest::State::default().record(&offline, NOW, Duration::ZERO)).unwrap();
    let asked = AtomicUsize::new(0);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    latest::fail_next_read();
    let result = rt.block_on(manual_with_clock(RUNNING, lock, ask(&asked, Ok(release(RUNNING))), || NOW));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert!(result.current());
}

#[test]
fn a_readable_deadline_survives_a_failed_repair_write() {
    use std::os::unix::fs::PermissionsExt;

    if !private_profile("a_readable_deadline_survives_a_failed_repair_write") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    drop(lock().unwrap());
    let refusal = Err(listing::Error::Limited(Some(latest::INTERVAL * 2)));
    let state = latest::State::default().record(&refusal, NOW + 60_000, Duration::ZERO);
    latest::save(&dir, &state).unwrap();
    let permissions = std::fs::metadata(&dir).unwrap().permissions();
    let asked = AtomicUsize::new(0);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let automatic = latest::load(&dir, NOW);
    let result = rt.block_on(manual_with_clock(RUNNING, lock, ask(&asked, Ok(release(RUNNING))), || NOW));
    std::fs::set_permissions(&dir, permissions).unwrap();
    assert_eq!(automatic.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert!(matches!(result, Outcome::Limited { .. }));
    assert!(result.message().ends_with("Try again in 48 hours."));
}

fn published_while_waiting(minutes_old: u64) -> (Outcome, usize) {
    let dir = last_session::state_dir().unwrap();
    let owner = std::cell::Cell::new(Some(lock().unwrap()));
    let observed = NOW - minutes_old * 60_000;
    let pending = latest::State::default().record(&Ok(release("1.4.1")), observed, Duration::ZERO);
    let contend = || {
        if let Some(_owner) = owner.take() {
            let busy = lock().unwrap_err();
            assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
            latest::save(&dir, &pending).unwrap();
            return Err(busy);
        }
        lock()
    };
    let asked = AtomicUsize::new(0);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let result = rt.block_on(manual_with_clock(RUNNING, contend, ask(&asked, Ok(release(RUNNING))), || NOW));
    (result, asked.load(Ordering::SeqCst))
}

#[test]
fn delayed_publication_does_not_revive_an_expired_answer() {
    if !private_profile("delayed_publication_does_not_revive_an_expired_answer") {
        return;
    }
    let (result, requests) = published_while_waiting(6);
    assert_eq!(requests, 1);
    assert!(result.current());
}

#[test]
fn delayed_publication_leaves_only_the_unused_offer_lifetime() {
    if !private_profile("delayed_publication_leaves_only_the_unused_offer_lifetime") {
        return;
    }
    let (result, requests) = published_while_waiting(4);
    assert_eq!(requests, 0);
    assert_eq!(result.offered(Instant::now()), Some("1.4.1"));
    let remaining = left(&result);
    assert!((Duration::from_secs(50)..=Duration::from_secs(60)).contains(&remaining), "{remaining:?}");
}

#[test]
fn a_waiter_shares_a_success_when_the_clock_steps_back_after_save() {
    if !private_profile("a_waiter_shares_a_success_when_the_clock_steps_back_after_save") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    let asked = AtomicUsize::new(0);
    let clock = std::cell::Cell::new(NOW);
    let waiting = tokio::sync::Notify::new();
    let waiter_lock = || {
        if !dir.join(latest::FILE).exists() {
            let busy = lock().unwrap_err();
            assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
            waiting.notify_one();
            return Err(busy);
        }
        clock.set(NOW - 60_000);
        lock()
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let owner = async {
            waiting.notified().await;
            ask(&asked, Ok(release("1.4.1"))).await
        };
        let fallback = ask(&asked, Err(listing::Error::Unavailable));
        let (first, second) = tokio::join!(
            biased;
            manual_with_clock("1.5.0", lock, owner, || NOW),
            manual_with_clock(RUNNING, waiter_lock, fallback, || clock.get()),
        );
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(first.current());
        assert_eq!(second.offered(Instant::now()), Some("1.4.1"));
        assert!(left(&second) <= OFFER_LIFETIME - Duration::from_millis(200));

        // A later caller with the same baseline cannot prove the observation's age.
        let later = manual_with_clock(RUNNING, lock, ask(&asked, Ok(release(RUNNING))), || clock.get()).await;
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        assert!(later.current());
    });
}

#[test]
fn a_waiter_shares_a_new_failure_across_a_clock_correction() {
    if !private_profile("a_waiter_shares_a_new_failure_across_a_clock_correction") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    let offline = Err(listing::Error::Unavailable);
    let previous = latest::State::default().record(&offline, NOW - 120_000, Duration::ZERO);
    latest::save(&dir, &previous).unwrap();
    let clock = std::cell::Cell::new(NOW);
    let contend = || {
        if clock.get() == NOW {
            clock.set(NOW - 60_000);
            let _owner = lock()?;
            latest::save(&dir, &previous.record(&offline, clock.get(), Duration::ZERO))?;
            return Err(io::ErrorKind::WouldBlock.into());
        }
        lock()
    };
    let asked = AtomicUsize::new(0);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let result = rt.block_on(manual_with_clock(RUNNING, contend, ask(&asked, Ok(release(RUNNING))), || clock.get()));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert!(matches!(result, Outcome::Unavailable));
}

#[test]
fn a_clock_repair_is_not_a_new_failure_on_a_deliberate_retry() {
    if !private_profile("a_clock_repair_is_not_a_new_failure_on_a_deliberate_retry") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    let offline = Err(listing::Error::Unavailable);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    for checked in [NOW + 60_000, NOW] {
        latest::save(&dir, &latest::State::default().record(&offline, checked, Duration::ZERO)).unwrap();
        let asked = AtomicUsize::new(0);
        let result = rt.block_on(manual_with_clock(RUNNING, lock, ask(&asked, Ok(release(RUNNING))), || NOW));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(result.current());
    }
}

#[test]
fn a_waiter_shares_a_failure_that_finished_while_it_waited() {
    if !private_profile("a_waiter_shares_a_failure_that_finished_while_it_waited") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let asked = AtomicUsize::new(0);
        let slow_failure = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            ask(&asked, Err(listing::Error::Unavailable)).await
        };
        let (first, second) =
            tokio::join!(manual(RUNNING, lock, slow_failure), manual(RUNNING, lock, ask(&asked, Ok(release("1.4.1")))));
        assert_eq!(asked.load(Ordering::SeqCst), 1, "the waiter shares the failed request");
        assert!(first.failed(), "the first check sees the failure");
        assert!(second.failed(), "the waiter sees the same failure");

        // A later explicit retry still asks.
        let retry = manual(RUNNING, lock, ask(&asked, Ok(release("1.4.1")))).await;
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        assert_eq!(retry.offered(Instant::now()), Some("1.4.1"));
    });
}
