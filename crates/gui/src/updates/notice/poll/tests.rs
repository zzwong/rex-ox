use std::{
    io::{BufRead, BufReader, Write as _},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use super::*;
use crate::updates::{check, latest::FILE};

const RUNNING: &str = "1.4.0";

fn private_profile(name: &str) -> bool {
    crate::workspace::tests::test_workspace_child(module_path!(), name, |_, _| {})
}

fn lock() -> io::Result<File> {
    fixture_lock()
}

fn release(version: &str) -> listing::Release {
    listing::Release {
        version: version.into(),
        url: format!("https://github.com/zzwong/rex-ox/releases/tag/v{version}"),
    }
}

fn saved() -> State {
    latest::load(&last_session::state_dir().unwrap(), now()).unwrap()
}

fn offered(outcome: &Outcome) -> Option<&str> {
    outcome.offer.as_ref().map(|offer| offer.release.version.as_str())
}

#[test]
fn only_one_check_can_hold_the_ticket_and_even_a_failure_consumes_the_interval() {
    if !private_profile("only_one_check_can_hold_the_ticket_and_even_a_failure_consumes_the_interval") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let attempt = prepare(RUNNING, lock, || Some(NoticeMethod::OriginalMethod), None, now).ok().unwrap();
        let blocked = prepare(RUNNING, lock, || panic!("a contender must not inspect"), None, now);
        assert!(matches!(blocked, Err(Skip::Busy(_))));
        drop(attempt);
        let failed =
            run(RUNNING, lock, || Some(NoticeMethod::OriginalMethod), async { Err(listing::Error::Unavailable) }).await;
        assert!(failed.offer.is_none() && !failed.replace_offer);
        let delay = saved().wait(now());
        assert!(delay > INTERVAL - Duration::from_secs(5) && delay <= INTERVAL);
        let throttled = run(RUNNING, lock, || panic!("a failed check has nothing to offer"), async {
            panic!("a recent check must not start a request");
        })
        .await;
        assert!(throttled.next > INTERVAL - Duration::from_secs(5) && throttled.next <= INTERVAL);
        assert!(throttled.offer.is_none() && !throttled.replace_offer);
    });
}

fn race_across_clock_step(winner: &'static str, waiter: &'static str) {
    const SAVED: u64 = 1_800_000_000_000;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
    rt.block_on(async {
        let method = || Some(NoticeMethod::InApp);
        let checking = tokio::sync::Notify::new();
        let busy = Arc::new(tokio::sync::Notify::new());
        let request = async {
            checking.notify_one();
            busy.notified().await;
            Ok(release("1.4.1"))
        };
        let retry = async {
            checking.notified().await;
            let busy = busy.clone();
            let contend = move || {
                let result = lock();
                if result.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock) {
                    busy.notify_one();
                }
                result
            };
            let started = tokio::time::Instant::now();
            let unexpected = async { panic!("the winner already asked") };
            let result = run_with(waiter, contend, method, unexpected, finish, || SAVED - 60_000).await;
            assert!(started.elapsed() >= LOCK_RETRY);
            result
        };
        let (first, second) = tokio::join!(run_with(winner, lock, method, request, finish, || SAVED), retry);
        for (version, result) in [(winner, first), (waiter, second)] {
            let expected = (version == RUNNING).then_some("1.4.1");
            assert_eq!((offered(&result), result.replace_offer), (expected, true), "running {version}");
            assert_eq!(result.next, INTERVAL);
        }
    });
}

#[test]
fn automatic_retry_after_clock_step_offers_the_release_to_the_older_waiter() {
    if private_profile("automatic_retry_after_clock_step_offers_the_release_to_the_older_waiter") {
        race_across_clock_step("1.5.0", RUNNING);
    }
}

#[test]
fn automatic_retry_after_clock_step_retracts_the_newer_waiters_notice() {
    if private_profile("automatic_retry_after_clock_step_retracts_the_newer_waiters_notice") {
        race_across_clock_step(RUNNING, "1.5.0");
    }
}

#[test]
fn a_later_copy_offers_a_recent_answer_by_its_own_version_until_a_failure() {
    if !private_profile("a_later_copy_offers_a_recent_answer_by_its_own_version_until_a_failure") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let method = || Some(NoticeMethod::InstallerCommand);
        let first = run(RUNNING, lock, method, async { Ok(release("1.4.1")) }).await;
        assert_eq!(offered(&first), Some("1.4.1"));
        let no_request = || async { panic!("a recent check must not start a request") };
        let older = run("1.3.0", lock, method, no_request()).await;
        assert_eq!((offered(&older), older.replace_offer), (Some("1.4.1"), true));
        assert_eq!(older.offer.unwrap().method, NoticeMethod::InstallerCommand);
        let newer = run("1.4.1", lock, || panic!("nothing to offer"), no_request()).await;
        assert_eq!((offered(&newer), newer.replace_offer), (None, true), "a current copy retracts its notice");

        latest::age(&last_session::state_dir().unwrap(), INTERVAL);
        let failed = run(RUNNING, lock, method, async { Err(listing::Error::Unavailable) }).await;
        assert!(failed.offer.is_none() && !failed.replace_offer);
        let stale = run("1.3.0", lock, || panic!("a stale answer offers nothing"), no_request()).await;
        assert!(stale.offer.is_none() && !stale.replace_offer, "a stale answer neither offers nor retracts");
    });
}

#[test]
fn a_rate_limit_postpones_the_next_check_beyond_the_interval() {
    if !private_profile("a_rate_limit_postpones_the_next_check_beyond_the_interval") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let method = || Some(NoticeMethod::OriginalMethod);
        let asked = Some(INTERVAL * 2);
        let limited = run(RUNNING, lock, method, async { Err(listing::Error::Limited(asked)) }).await;
        assert!(limited.next > INTERVAL * 2 - Duration::from_secs(5));
        assert!(limited.next <= INTERVAL * 2 + latest::JITTER);
        // A restart one day later still waits.
        latest::age(&last_session::state_dir().unwrap(), INTERVAL);
        let restarted = run(RUNNING, lock, || panic!("no inspection"), async {
            panic!("the service's deadline outlasts a restart")
        })
        .await;
        assert!(restarted.next > INTERVAL - Duration::from_secs(5));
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
        RUNNING,
        move || {
            lock_visited_in_prepare.store(true, Ordering::Relaxed);
            lock()
        },
        || Some(NoticeMethod::OriginalMethod),
        async { panic!("a saved opt-out must prevent the request") },
    ));

    assert!(!lock_visited.load(Ordering::Relaxed), "a saved opt-out must skip the release check lock");
    assert!(!last_session::state_dir().unwrap().join(FILE).try_exists().unwrap());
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
            RUNNING,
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
        let state = last_session::state_dir().unwrap().join(FILE);
        assert!(!state.exists());
        Settings::update_committed(|settings| settings.check_for_updates_automatically = true).unwrap();
        let skipped =
            run(RUNNING, lock, || Some(NoticeMethod::OriginalMethod), async { Err(listing::Error::OptOut) }).await;
        assert!(!skipped.replace_offer && !state.exists(), "a late opt-out is not a completed check");
    });
}

#[test]
fn a_daily_and_a_manual_check_in_one_process_make_one_request() {
    if !private_profile("a_daily_and_a_manual_check_in_one_process_make_one_request") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let asked = AtomicUsize::new(0);
        let ask = || async {
            asked.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(release("1.4.1"))
        };
        let (daily, manual) =
            tokio::join!(run(RUNNING, lock, || Some(NoticeMethod::InApp), ask()), check::manual(RUNNING, lock, ask()));
        assert_eq!(manual.offered(std::time::Instant::now()), Some("1.4.1"));
        assert_eq!(offered(&daily), Some("1.4.1"));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    });
}

const RACE: &str = "updates::notice::poll::tests::two_processes_racing_for_a_due_check_make_one_request";
const RACE_FEED: &str = "REX_TEST_RELEASE_RACE_FEED";
const RACE_RUNNING: &str = "REX_TEST_RELEASE_RACE_RUNNING";

/// Serves the listing slowly enough that both copies want it at once.
fn race_feed() -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = requests.clone();
    std::thread::spawn(move || {
        for mut client in listener.incoming().flatten() {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(client.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                line.clear();
            }
            std::thread::sleep(Duration::from_millis(1500));
            let body = serde_json::json!({
                "tag_name": "v1.4.1", "html_url": "https://github.com/zzwong/rex-ox/releases/tag/v1.4.1",
                "draft": false, "prerelease": false,
            })
            .to_string();
            let _ =
                write!(client, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    (address, requests)
}

#[test]
fn two_processes_racing_for_a_due_check_make_one_request() {
    if let (Ok(feed), Ok(running)) = (std::env::var(RACE_FEED), std::env::var(RACE_RUNNING)) {
        let running: &'static str = Box::leak(running.into_boxed_str());
        let address = feed.parse().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let request = listing::latest_at(running, address, enabled_on_disk);
        let outcome = rt.block_on(run(running, lock, || Some(NoticeMethod::InstallerCommand), request));
        println!("OFFER={}", offered(&outcome).unwrap_or("none"));
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let (address, requests) = race_feed();
    let children: Vec<_> = ["1.4.0", "1.5.0"]
        .into_iter()
        .map(|running| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", RACE, "--nocapture"])
                .env(RACE_FEED, address.to_string())
                .env(RACE_RUNNING, running)
                .env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path().join("config"))
                .env("XDG_STATE_HOME", home.path().join("state"))
                .env("XDG_RUNTIME_DIR", home.path())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let offers: Vec<String> = children
        .into_iter()
        .map(|child| {
            let output = child.wait_with_output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            assert!(output.status.success(), "{stdout}");
            stdout.lines().find_map(|line| line.strip_prefix("OFFER=")).unwrap().to_owned()
        })
        .collect();
    assert_eq!(requests.load(Ordering::SeqCst), 1, "both copies share one request");
    assert_eq!(offers, ["1.4.1", "none"], "each copy compares the answer with its own version");
}

#[test]
fn an_unwritable_profile_reserves_state_before_asking() {
    use std::os::unix::fs::PermissionsExt;

    if !private_profile("an_unwritable_profile_reserves_state_before_asking") {
        return;
    }
    let dir = last_session::state_dir().unwrap();
    let _lock = lock().unwrap();
    drop(_lock);
    let original = std::fs::metadata(&dir).unwrap().permissions().mode();
    struct Restore(std::path::PathBuf, u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(self.1));
        }
    }
    let _restore = Restore(dir.clone(), original);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let asked = AtomicUsize::new(0);
        let ask = || async {
            asked.fetch_add(1, Ordering::SeqCst);
            Err(listing::Error::Limited(Some(INTERVAL * 2)))
        };
        let mut outcomes = Vec::new();
        for _ in 0..2 {
            outcomes.push(run(RUNNING, lock, || Some(NoticeMethod::OriginalMethod), ask()).await);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 0, "no request without a writable record");
        for outcome in outcomes {
            assert_eq!(outcome.next, INTERVAL, "the daily path waits without asking");
        }
    });
}

#[test]
fn canceling_the_worker_keeps_the_lock_until_the_save_finishes() {
    if !private_profile("canceling_the_worker_keeps_the_lock_until_the_save_finishes") {
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let save = move |lock: File, dir: std::path::PathBuf, reservation: tempfile::NamedTempFile, state: State| {
            let _lock = lock;
            started_tx.send(()).ok();
            release_rx.recv().ok();
            latest::commit(&dir, reservation, &state)
        };
        let worker = tokio::spawn(run_with(
            RUNNING,
            lock,
            || Some(NoticeMethod::OriginalMethod),
            async { Err(listing::Error::Unavailable) },
            save,
            now,
        ));
        started_rx.await.unwrap();
        worker.abort();
        match worker.await {
            Ok(_) => panic!("the worker should have been cancelled"),
            Err(error) => assert!(error.is_cancelled()),
        }
        assert_eq!(lock().unwrap_err().kind(), io::ErrorKind::WouldBlock, "the blocking save still holds the lock");

        release_tx.send(()).ok();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match lock() {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                result => {
                    drop(result.unwrap());
                    break;
                }
            }
        }
    });
}
