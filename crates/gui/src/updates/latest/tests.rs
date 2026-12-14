use super::*;

thread_local! {
    static FAIL_NEXT_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(in crate::updates) fn fail_next_read() {
    FAIL_NEXT_READ.set(true);
}

pub(super) fn reader(file: File) -> Box<dyn Read> {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("injected state read failure"))
        }
    }
    if FAIL_NEXT_READ.replace(false) { Box::new(Broken) } else { Box::new(file) }
}

const MINUTE: Duration = Duration::from_secs(60);
const NOW: u64 = 1_800_000_000_000;
const RUNNING: &str = "1.4.0";

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap()
}

fn release(version: &str) -> Release {
    Release { version: version.into(), url: format!("https://github.com/zzwong/rex-ox/releases/tag/v{version}") }
}

fn found(version: &str) -> listing::Reply {
    Ok(release(version))
}

#[test]
fn every_finished_request_consumes_the_interval_even_offline() {
    let start = State::default();
    assert_eq!(start.wait(NOW), Duration::ZERO, "a profile that never checked is due");
    for reply in [found("1.4.1"), Err(listing::Error::Unavailable)] {
        let state = start.record(&reply, NOW, Duration::ZERO);
        assert_eq!(state.wait(NOW), INTERVAL);
        assert_eq!(state.wait(NOW + ms(INTERVAL) - 1), Duration::from_millis(1));
        assert_eq!(state.wait(NOW + ms(INTERVAL)), Duration::ZERO);
        assert_eq!(state.retry(NOW), None);
    }
}

#[test]
fn a_rate_limit_waits_for_the_later_of_the_interval_and_the_reply_plus_jitter() {
    let jitter = 7 * MINUTE;
    let limited = |asked| State::default().record(&Err(listing::Error::Limited(asked)), NOW, jitter);
    let without = limited(None);
    assert_eq!(without.wait(NOW), INTERVAL + jitter);
    assert_eq!(without.retry(NOW), None, "a refusal without a deadline does not block manual checks");

    let short = limited(Some(30 * MINUTE));
    assert_eq!(short.wait(NOW), INTERVAL + jitter, "the interval wins over a shorter deadline");
    assert_eq!(short.retry(NOW), Some(30 * MINUTE));

    let long = limited(Some(INTERVAL * 2));
    assert_eq!(long.wait(NOW), INTERVAL * 2 + jitter, "a longer deadline wins");
    assert_eq!(long.retry(NOW), Some(INTERVAL * 2));

    let absurd = limited(Some(INTERVAL * 365));
    assert_eq!(absurd.wait(NOW), MAX_RETRY + jitter);
    assert_eq!(absurd.retry(NOW), Some(MAX_RETRY));

    // An offline failure afterwards keeps the service's deadline.
    let later = NOW + ms(10 * MINUTE);
    let offline = long.record(&Err(listing::Error::Unavailable), later, Duration::ZERO);
    assert_eq!(offline.retry(later), Some(INTERVAL * 2 - 10 * MINUTE));
    // A success clears it.
    assert_eq!(offline.record(&found("1.4.1"), later, Duration::ZERO).retry(later), None);
}

#[test]
fn download_policy_reuses_the_elapsed_interval_jitter_and_server_deadline() {
    let dir = profile();
    let jitter = MINUTE * 7;
    for reply in [found("1.4.1"), Err(listing::Error::Unavailable)] {
        let state = State::default().record(&reply, NOW, jitter);
        save(dir.path(), &state).unwrap();
        let elapsed = DOWNLOAD_INTERVAL / 2;
        let now = NOW + ms(elapsed);
        let loaded = load(dir.path(), now).unwrap();
        assert_eq!(loaded.automatic_wait(now, true), elapsed + jitter);
        assert_eq!(loaded.automatic_wait(now, false), INTERVAL - elapsed);
        assert_eq!(loaded.download_observation("1.4.1", now).is_some(), reply.is_ok());
        assert_eq!(loaded.download_observation("1.4.1", NOW + ms(DOWNLOAD_INTERVAL + jitter)), None);
    }
    let limited = State::default().record(&Err(listing::Error::Limited(Some(INTERVAL / 2))), NOW, jitter);
    assert_eq!(limited.automatic_wait(NOW, true), INTERVAL / 2 + jitter);
    assert_eq!(limited.automatic_wait(NOW, false), INTERVAL + jitter);
}

#[test]
fn automatic_install_cannot_borrow_extra_time_from_a_delayed_check() {
    let mut state = State::default().record(&found("1.4.1"), NOW, JITTER);
    state.download_delay = Some(ms(INTERVAL));
    let late = NOW + ms(DOWNLOAD_INTERVAL + JITTER);
    assert!(!state.automatic_wait(late, true).is_zero());
    assert_eq!(state.download_observation("1.4.1", late), None);
}

#[test]
fn jitter_stays_within_its_bounds() {
    assert_eq!(spread(0), Duration::ZERO);
    assert_eq!(spread(ms(JITTER)), JITTER);
    assert_eq!(spread(ms(JITTER) + 1), Duration::ZERO);
    assert!(spread(u64::MAX) <= JITTER);
    let samples: Vec<_> = (0..64).map(|_| jitter()).collect();
    assert!(samples.iter().all(|wait| *wait <= JITTER));
    assert!(samples.iter().any(|wait| *wait != samples[0]), "jitter varies");
}

#[test]
fn only_an_answer_no_failure_contradicts_stands_in_for_a_request() {
    let state = State::default().record(&found("1.4.1"), NOW, Duration::ZERO);
    let shared = state.shared(NOW + ms(MINUTE), REUSE, None).unwrap();
    assert_eq!(shared, (found("1.4.1"), MINUTE));
    assert!(state.shared(NOW + ms(REUSE), REUSE, None).is_none(), "a manual check after five minutes asks again");
    assert!(state.shared(NOW + ms(INTERVAL), INTERVAL, None).is_none());
    // A later failure makes the saved release stale for every use.
    let failed = state.record(&Err(listing::Error::Unavailable), NOW + ms(MINUTE), Duration::ZERO);
    assert!(failed.shared(NOW + ms(MINUTE), INTERVAL, None).is_none());
    assert_eq!(failed.latest, state.latest, "the release is kept for a later success to replace");
}

#[test]
fn each_copy_compares_the_shared_release_with_its_own_version() {
    let state = State::default().record(&found("1.4.1"), NOW, Duration::ZERO);
    let (reply, _) = state.shared(NOW, INTERVAL, None).unwrap();
    let shared = reply.unwrap();
    assert!(listing::newer(&shared, RUNNING));
    assert!(!listing::newer(&shared, "1.4.1"));
    assert!(!listing::newer(&shared, "1.5.0"));
}

fn profile() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn saved(dir: &Path) -> State {
    serde_json::from_str(&std::fs::read_to_string(dir.join(FILE)).unwrap()).unwrap()
}

#[test]
fn an_older_clients_timestamp_is_imported() {
    let dir = profile();
    assert_eq!(load(dir.path(), NOW).unwrap(), State::default());
    std::fs::write(dir.path().join(LEGACY), format!("{}\n", NOW - ms(INTERVAL / 2))).unwrap();
    assert_eq!(load(dir.path(), NOW).unwrap().wait(NOW), INTERVAL / 2);
    // Once saved, the new state is what counts.
    save(dir.path(), &State::default().record(&found("1.4.1"), NOW, Duration::ZERO)).unwrap();
    assert_eq!(load(dir.path(), NOW).unwrap().wait(NOW), INTERVAL);
}

#[test]
fn a_failed_locked_read_preserves_the_saved_refusal() {
    let dir = profile();
    let refusal = Err(listing::Error::Limited(Some(INTERVAL * 2)));
    let state = State::default().record(&refusal, NOW, Duration::ZERO);
    save(dir.path(), &state).unwrap();
    fail_next_read();
    let result = load(dir.path(), NOW);
    assert_eq!(saved(dir.path()), state);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Other);
    assert_eq!(load(dir.path(), NOW).unwrap().retry(NOW), Some(INTERVAL * 2));
}

#[test]
fn damaged_state_waits_one_interval_instead_of_checking_at_once() {
    let dir = profile();
    for damaged in ["{", "", "null", r#"{"checked":"soon"}"#, "\u{0}\u{1}"] {
        std::fs::write(dir.path().join(FILE), damaged).unwrap();
        let state = load(dir.path(), NOW).unwrap();
        assert_eq!(state.wait(NOW), INTERVAL, "{damaged:?}");
        assert_eq!(saved(dir.path()), state, "the repair is saved");
    }
    std::fs::write(dir.path().join(FILE), [0xff, 0xfe]).unwrap();
    assert_eq!(load(dir.path(), NOW).unwrap().wait(NOW), INTERVAL);
    assert_eq!(saved(dir.path()).wait(NOW), INTERVAL);
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    std::fs::write(dir.path().join(LEGACY), "not a time").unwrap();
    assert_eq!(load(dir.path(), NOW).unwrap().wait(NOW), INTERVAL);

    // Neither a link nor a directory is read as state.
    let other = dir.path().join("elsewhere");
    std::fs::write(&other, "{}").unwrap();
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    std::os::unix::fs::symlink(&other, dir.path().join(FILE)).unwrap();
    assert!(load(dir.path(), NOW).is_err());
}

#[test]
fn a_backward_clock_change_keeps_one_interval_from_now() {
    let dir = profile();
    let ahead = NOW + ms(INTERVAL * 4);
    save(dir.path(), &State::default().record(&found("1.4.1"), ahead, Duration::ZERO)).unwrap();
    let state = load(dir.path(), NOW).unwrap();
    assert_eq!(state.wait(NOW), INTERVAL);
    assert_eq!(saved(dir.path()), state);
    // Even when the clock catches up, the repaired record cannot prove freshness.
    let baseline = |completion, wait| Some(Baseline { completion, started: Instant::now() - wait });
    for within in [REUSE, INTERVAL] {
        assert!(state.shared(NOW, within, None).is_none());
        assert!(state.shared(ahead, within, None).is_none());
        assert!(state.shared(NOW, within, baseline(0, REUSE)).is_none());
        assert!(state.shared(NOW, within, baseline(state.completion, MINUTE)).is_none());
        let (reply, age) = state.shared(NOW, within, baseline(0, REUSE - MINUTE)).unwrap();
        assert_eq!(reply, found("1.4.1"));
        assert!(age >= REUSE - MINUTE);
    }

    // A forward correction makes the check due once, not once per missed day.
    let jumped = NOW + ms(INTERVAL * 30);
    assert_eq!(state.wait(jumped), Duration::ZERO);
    assert_eq!(state.record(&found("1.4.1"), jumped, Duration::ZERO).wait(jumped), INTERVAL);
}

#[test]
fn a_backward_clock_change_keeps_a_live_retry_deadline() {
    let dir = profile();
    let ahead = NOW + ms(Duration::from_secs(1));
    let jitter = 7 * MINUTE;
    let state = State::default().record(&Err(listing::Error::Limited(Some(INTERVAL * 2))), ahead, jitter);
    assert_eq!(state.retry(ahead), Some(INTERVAL * 2));
    save(dir.path(), &state).unwrap();

    let loaded = load(dir.path(), NOW).unwrap();
    assert_eq!(loaded.retry(NOW), Some(INTERVAL * 2), "the service's deadline survives a backward clock change");
    assert_eq!(loaded.wait(NOW), INTERVAL * 2 + jitter, "the automatic check keeps the same wait");
    assert_eq!(saved(dir.path()), loaded);
}

#[test]
fn an_inconsistent_next_cannot_run_before_a_valid_deadline() {
    let dir = profile();

    let mut completed = State::default().record(&found("1.4.1"), NOW, Duration::ZERO);
    completed.next = 0;
    save(dir.path(), &completed).unwrap();
    assert_eq!(load(dir.path(), NOW).unwrap().wait(NOW), INTERVAL, "the completed interval is a lower bound");

    let mut limited = State::default().record(&found("1.4.1"), NOW, Duration::ZERO);
    limited.next = 0;
    limited.failed = true;
    limited.retry = Some(NOW + ms(INTERVAL * 2));
    save(dir.path(), &limited).unwrap();
    let loaded = load(dir.path(), NOW).unwrap();
    assert_eq!(loaded.wait(NOW), INTERVAL * 2, "the service's deadline is a lower bound");
    assert_eq!(loaded.retry(NOW), Some(INTERVAL * 2));
}

#[test]
fn saved_deadlines_and_releases_are_checked_before_use() {
    let dir = profile();
    let mut state = State::default().record(&found("1.4.1"), NOW, Duration::ZERO);
    state.next = NOW + ms(INTERVAL * 365);
    state.retry = Some(NOW + ms(INTERVAL * 365));
    save(dir.path(), &state).unwrap();
    let loaded = load(dir.path(), NOW).unwrap();
    assert_eq!(loaded.wait(NOW), MAX_RETRY + JITTER);
    assert_eq!(loaded.retry(NOW), Some(MAX_RETRY + JITTER));

    for (version, url) in [
        ("1.4.1-rc.1", "https://github.com/zzwong/rex-ox/releases/tag/v1.4.1-rc.1"),
        ("1.4.1", "https://example.invalid/releases/tag/v1.4.1"),
        ("v1.4.1", "https://github.com/zzwong/rex-ox/releases/tag/v1.4.1"),
    ] {
        let mut state = State::default().record(&found("1.4.1"), NOW, Duration::ZERO);
        state.latest = Some(Latest { version: version.into(), url: url.into(), observed: NOW });
        save(dir.path(), &state).unwrap();
        assert!(load(dir.path(), NOW).unwrap().latest.is_none(), "kept {version} {url}");
    }
}
