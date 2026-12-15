//! The background worker publishes a download. Only the idle monitor can
//! bring that exact download to the writer without a manual request.

use super::{
    Candidate, RunningCopy, cache::Cache, coordinator, install::Tarball, latest, runner::Ended, transaction::Journal,
};
use crate::{last_session, settings::Settings};
use std::{io, time::SystemTime};

pub(super) fn target() -> Option<Tarball> {
    let settings = Settings::read_committed().ok()?;
    if !settings.check_for_updates_automatically || settings.download_updates_automatically == Some(false) {
        return None;
    }
    let copy = RunningCopy::detect().download_target()?;
    settings.download_updates_automatically.unwrap_or_else(|| copy.fresh()).then_some(copy)
}

pub(super) fn installs_enabled(copy: &Tarball) -> bool {
    Settings::read_committed().is_ok_and(|settings| {
        settings.install_updates_automatically
            && settings.check_for_updates_automatically
            && settings.download_updates_automatically.unwrap_or_else(|| copy.fresh())
    })
}

pub(super) fn discard_if_disabled() {
    if let Some(copy) = RunningCopy::detect().download_target()
        && target().is_none()
        // A manual writer can already be inspecting the selection for a pinned install.
        && let Ok(_journal) = Journal::open(&copy.data)
        && let Ok(cache) = Cache::open(&copy)
    {
        let _ = cache.discard_background();
    }
}

pub(super) fn observation(version: &str) -> Option<u64> {
    let now = latest::millis(SystemTime::now());
    let (state, _) = latest::validated(&last_session::state_dir()?, now).ok()?;
    state.download_observation(version, now)
}

pub(super) enum Result {
    Ready(Candidate),
    Manual,
    Busy,
    Cancelled,
}

pub(super) fn prepare(copy: &Tarball, version: &str, cancelled: impl Fn() -> bool) -> Result {
    let allowed = || !cancelled() && target().as_ref() == Some(copy) && observation(version).is_some();
    if !allowed() {
        return Result::Cancelled;
    }
    let result = download(copy, version, &allowed);
    if !allowed() {
        discard_if_disabled();
        return Result::Cancelled;
    }
    match result {
        Ok(Some(candidate)) => Result::Ready(candidate),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Result::Busy,
        _ => Result::Manual,
    }
}

fn download(copy: &Tarball, version: &str, allowed: &dyn Fn() -> bool) -> io::Result<Option<Candidate>> {
    let journal = Journal::open(&copy.data)?;
    let before = journal.inspect(copy)?;
    let cache = Cache::open(copy)?;
    let saved = cache.lookup(&before)?;
    if !allowed() || journal.suppressed(version)? {
        return Ok(None);
    }
    if let Some(candidate) = saved {
        if candidate.version == version {
            return Ok(Some(candidate));
        }
        cache.clear()?;
    }
    // A restart or another window can reuse this listing. Neither should
    // repeat a failed transfer before a new observation. Manual retries bypass it.
    let failure = "download-failure.json";
    let Some(completion) = observation(version) else { return Ok(None) };
    let attempt = (version.to_owned(), completion);
    if cache.0.read::<(String, u64)>(failure)?.as_ref() == Some(&attempt) {
        return Ok(None);
    }
    match coordinator::prepare(copy, &journal, &cache, &before, version, &mut |_| {}, Some(allowed)) {
        Ok(candidate) => Ok(Some(candidate)),
        Err(error) => {
            if allowed() && matches!(error, Ended::Refused(_)) {
                cache.0.save(failure, &attempt)?;
            }
            // A timed-out worker may still hold its inherited cache lock.
            if !matches!(error, Ended::Unknown) {
                cache.discard_background()?;
            }
            Ok(None)
        }
    }
}

#[test]
fn symlinked_home_allows_background_download_and_manual_install() {
    use crate::updates::coordinator::tests::{offline_with, publish_newer};
    use std::{env, path::PathBuf};

    offline_with(&["--symlinked-home"], |copy, _| {
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        assert!(home.is_symlink());
        assert!(env::var_os("XDG_CACHE_HOME").is_none());
        assert_eq!(copy.data, home.canonicalize().unwrap().join(".local/share"));
        assert!(copy.fresh());

        let installed = |version: &str| Ended::Done { version: Some(version.into()), unchanged: false };
        assert_eq!(coordinator::install(&copy, "9.0.2", None, None, |_| {}), installed("9.0.2"));
        let copy = copy.reread().unwrap();

        let offered = "9.0.3";
        publish_newer(&last_session::state_dir().unwrap());
        let saved = download(&copy, offered, &|| true).unwrap().unwrap();
        assert!(saved.background);
        let snapshot = coordinator::inspect(&copy).unwrap();
        assert_eq!(snapshot.version, "9.0.2");
        assert_eq!(snapshot.ready.as_ref(), Some(&saved));
        assert_eq!(coordinator::install(&copy, offered, Some(&saved), None, |_| {}), installed(offered));
        assert_eq!(coordinator::inspect(&copy.reread().unwrap()).unwrap().version, offered);
    });
}
