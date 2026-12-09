use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::*;

fn private_profile(name: &str) -> bool {
    crate::workspace::tests::test_workspace_child(module_path!(), name, |_, _| {})
}

fn lock() -> io::Result<File> {
    let dir = last_session::state_dir().unwrap();
    fs::create_dir_all(&dir)?;
    guard::acquire_in(LOCK, &dir, rustix::process::getuid().as_raw())
}

#[test]
fn only_one_check_can_hold_the_ticket_and_even_a_failure_consumes_the_interval() {
    if !private_profile("only_one_check_can_hold_the_ticket_and_even_a_failure_consumes_the_interval") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let attempt = prepare(lock, || Some(NoticeMethod::OriginalMethod)).unwrap();
        let blocked = run(lock, || panic!("a contender must not inspect"), async {
            panic!("a contender must not start a request");
        })
        .await;
        assert_eq!(blocked.next, LOCK_RETRY);
        drop(attempt);
        let failed = run(lock, || Some(NoticeMethod::OriginalMethod), async { Err(listing::Error::Unavailable) }).await;
        assert!(failed.offer.is_none());
        let stamp = last_session::state_dir().unwrap().join(STAMP);
        let delay = remaining(&stamp).unwrap();
        assert!(delay > INTERVAL - Duration::from_secs(5) && delay <= INTERVAL);
        let throttled = run(lock, || panic!("a recent check must not inspect"), async {
            panic!("a recent check must not start a request");
        })
        .await;
        assert!(throttled.next > INTERVAL - Duration::from_secs(5) && throttled.next <= INTERVAL);
    });
}

#[test]
fn opt_out_before_prepare_skips_lock_and_request() {
    if !private_profile("opt_out_before_prepare_skips_lock_and_request") {
        return;
    }
    Settings::update_committed(|settings| settings.check_for_updates_automatically = false).unwrap();
    assert!(!Settings::read_committed().unwrap().check_for_updates_automatically);

    let lock_visited = Arc::new(AtomicBool::new(false));
    let lock_visited_in_prepare = Arc::clone(&lock_visited);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(run(
        move || {
            lock_visited_in_prepare.store(true, Ordering::Relaxed);
            lock()
        },
        || Some(NoticeMethod::OriginalMethod),
        async { panic!("a saved opt-out must prevent the request") },
    ));

    assert!(!lock_visited.load(Ordering::Relaxed), "a saved opt-out must skip the release check lock");
    let stamp = last_session::state_dir().unwrap().join(STAMP);
    assert!(!stamp.try_exists().unwrap());
}

#[test]
fn opt_out_during_inspection_prevents_the_request() {
    if !private_profile("opt_out_during_inspection_prevents_the_request") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        assert!(enabled_on_disk());
        let result = run(
            lock,
            || {
                Settings::update_committed(|settings| settings.check_for_updates_automatically = false).unwrap();
                Some(NoticeMethod::InstallerCommand)
            },
            async {
                panic!("a newly saved opt-out must prevent the request");
            },
        )
        .await;
        assert!(result.offer.is_none());
        let stamp = last_session::state_dir().unwrap().join(STAMP);
        assert!(!stamp.exists());
        Settings::update_committed(|settings| settings.check_for_updates_automatically = true).unwrap();
        let skipped = run(lock, || Some(NoticeMethod::OriginalMethod), async { Err(listing::Error::OptOut) }).await;
        assert!(!skipped.replace_offer && !stamp.exists(), "a late opt-out is not a completed check");
    });
}

#[test]
fn a_backward_clock_change_retains_one_interval_of_backoff() {
    if !private_profile("a_backward_clock_change_retains_one_interval_of_backoff") {
        return;
    }
    let _lock = lock().unwrap();
    let stamp = last_session::state_dir().unwrap().join(STAMP);
    let future = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + INTERVAL * 4;
    fs::write(&stamp, future.as_millis().to_string()).unwrap();
    assert_eq!(remaining(&stamp).unwrap(), INTERVAL);
    let normalized = remaining(&stamp).unwrap();
    assert!(normalized > INTERVAL - Duration::from_secs(5) && normalized <= INTERVAL);
}
