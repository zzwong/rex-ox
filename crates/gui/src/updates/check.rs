//! One user-initiated check for the running executable. Offers live only in About.

use std::{
    fs::File,
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{
    guard,
    install::{self, Policy, Publication, Status, hex, version},
};

const OFFER_LIFETIME: Duration = Duration::from_secs(5 * 60);

// Retry-After is in memory only. The file lock covers the helper across processes.
static RETRY_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Default)]
pub(crate) struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }

    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl Drop for Cancellation {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    status: Status,
    result: ResultKind,
    publish_by_ns: Option<u64>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ResultKind {
    Available { offer: Box<Release> },
    Current { tag: String },
    Busy,
    Changed,
    Conflict,
    Incompatible,
    Ineligible,
    NoPackage,
    Offline,
    Older,
    RateLimited { retry_at: u64 },
    Replay,
    TimedOut,
    Unavailable,
    VerificationFailed,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub(super) tag: String,
    pub(super) commit: String,
    pub(super) arch: String,
    pub(super) manifest_sha256: String,
    asset_name: String,
    pub(super) tarball_sha256: String,
    min_glibc: String,
    policy: Policy,
}

pub(crate) struct Offer {
    pub(super) release: Box<Release>,
    pub(super) install: Arc<Status>,
    pub(super) expires: Instant,
}

impl Offer {
    pub(crate) fn version<'a>(&'a self, current: &Status, now: Instant) -> Option<&'a str> {
        if now >= self.expires || self.install.check_identity() != current.check_identity() {
            return None;
        }
        self.release.tag.strip_prefix('v')
    }
}

pub(crate) enum Outcome {
    Available(Offer),
    Current { tag: String, install: Arc<Status> },
    Message(String),
}

impl Outcome {
    pub(crate) fn expires_at(&self) -> Option<Instant> {
        match self {
            Self::Available(offer) => Some(offer.expires),
            _ => None,
        }
    }

    pub(crate) fn expired() -> Self {
        Self::text(EXPIRED)
    }

    pub(crate) fn message(&self, status: &Status) -> String {
        match self {
            Self::Available(offer) if offer.install.check_identity() != status.check_identity() => CHANGED.into(),
            Self::Available(offer) => offer.version(status, Instant::now()).map_or_else(
                || EXPIRED.into(),
                |version| match status.running_version() {
                    Some(current) => format!("You're running {current}. Version {version} is ready to install."),
                    None => format!("Version {version} is available."),
                },
            ),
            Self::Current { tag, install }
                if install.check_identity() == status.check_identity() && status.is_current_tag(tag) =>
            {
                "You have the current version.".into()
            }
            Self::Current { .. } => CHANGED.into(),
            Self::Message(message) => message.clone(),
        }
    }

    pub(crate) fn text(message: &'static str) -> Self {
        Self::Message(message.into())
    }
}

const CHANGED: &str = "This copy changed. Check again when it's ready.";
const EXPIRED: &str = "This check has expired. Check again for a newer release.";
const BUSY: &str = "An update check is already running.";
const UNAVAILABLE: &str = "Couldn't check for updates. Reopen About Rex Ox and try again.";
const FAILED: &str = "Couldn't verify this release. Nothing was installed.";
const TIMED_OUT: &str = "The check took too long. Try again.";

/// Hold the next check until the feed's retry time, as a limited check would.
/// A check holds this lock for at most its own deadline, so waiting is short.
pub(super) fn defer_checks(retry_at: u64) {
    hold(&mut RETRY_UNTIL.lock().unwrap_or_else(PoisonError::into_inner), retry_at);
}

/// Never shortens a hold another limited request already set.
fn hold(retry_until: &mut Option<Instant>, retry_at: u64) {
    let until = Instant::now().checked_add(retry_delay(retry_at));
    *retry_until = (*retry_until).max(until);
}

/// A longer hold than this means a bad clock or reply; GitHub's own limits reset hourly.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60 * 60);

fn retry_delay(retry_at: u64) -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    Duration::from_secs(retry_at.saturating_sub(now).max(1)).min(MAX_RETRY_DELAY)
}

fn wait_message(delay: Duration) -> Outcome {
    let seconds = delay.as_secs().max(1);
    let (amount, unit) = if seconds < 60 {
        (seconds, "second")
    } else if seconds < 3600 {
        (seconds.div_ceil(60), "minute")
    } else if seconds < 86400 {
        (seconds.div_ceil(3600), "hour")
    } else {
        (seconds.div_ceil(86400), "day")
    };
    let plural = if amount == 1 { "" } else { "s" };
    Outcome::Message(format!("GitHub is limiting update checks. Try again in {amount} {unit}{plural}."))
}

fn valid_release(release: &Release, status: &Status) -> bool {
    let Some(id) = status.check_identity() else { return false };
    let Some(tag) = release.tag.strip_prefix('v') else { return false };
    id.matches_target(&release.arch, &release.policy)
        && version(tag).zip(id.floor_version().and_then(version)).is_some_and(|(next, floor)| next > floor)
        && hex(&release.commit, 40)
        && hex(&release.manifest_sha256, 64)
        && hex(&release.tarball_sha256, 64)
        && release.asset_name == format!("rex-ox-{tag}-linux-{}.tar.gz", release.arch)
        && (2..=3).contains(&release.min_glibc.split('.').count())
        && release.min_glibc.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) struct Checked {
    status: Option<Status>,
    outcome: Outcome,
    publication: Option<Publication>,
}

impl Checked {
    fn without_status(outcome: Outcome) -> Self {
        Self { status: None, outcome, publication: None }
    }

    fn text(message: &'static str) -> Self {
        Self::without_status(Outcome::text(message))
    }

    // A false return means the caller must discard the tentative update before
    // returning to the event loop: the fence expired during the state update.
    pub(crate) fn publish(self, publish: impl FnOnce(Option<Status>, Outcome)) -> bool {
        let Self { status, outcome, publication } = self;
        if let Some(fence) = publication {
            if !fence.in_time() {
                publish(None, Outcome::expired());
                return true;
            }
            publish(status, outcome);
            fence.acknowledge()
        } else {
            publish(status, outcome);
            true
        }
    }
}

pub(crate) fn check(expected: Arc<Status>, cancelled: &AtomicBool, deliver: impl FnOnce(Checked)) {
    let mut helper = None;
    let checked = check_with(expected, cancelled, |identity, cancelled, lock| {
        let (child, reply) = install::query(identity, cancelled, lock)?;
        helper = Some(child);
        Ok(reply)
    });
    deliver(checked);
    if let Some(helper) = helper {
        helper.finish(Some(cancelled));
    }
}

fn check_with(
    expected: Arc<Status>,
    cancelled: &AtomicBool,
    query: impl FnOnce(&install::Identity, &AtomicBool, &File) -> io::Result<install::FencedReply>,
) -> Checked {
    let Some(identity) = expected.check_identity() else {
        return Checked::text("This copy can't check for updates.");
    };
    let lock = match guard::acquire(&identity.install_key()) {
        Ok(lock) => lock,
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Checked::text(BUSY),
        Err(_) => return Checked::text(UNAVAILABLE),
    };
    let Ok(mut retry_until) = RETRY_UNTIL.try_lock() else {
        return Checked::text(BUSY);
    };
    let now = Instant::now();
    if let Some(delay) = retry_until.and_then(|until| until.checked_duration_since(now)) {
        return Checked::without_status(wait_message(delay));
    }
    let reply = match query(identity, cancelled, &lock) {
        Ok(reply) => reply,
        Err(err) => {
            let message = match err.kind() {
                io::ErrorKind::Interrupted => "Check canceled.",
                io::ErrorKind::TimedOut => TIMED_OUT,
                _ => UNAVAILABLE,
            };
            return Checked::text(message);
        }
    };
    if cancelled.load(Ordering::Relaxed) {
        return Checked::text("Check canceled.");
    }
    checked_reply(expected, reply, &mut retry_until)
}

fn checked_reply(expected: Arc<Status>, reply: install::FencedReply, retry_until: &mut Option<Instant>) -> Checked {
    let Ok(Reply { status, result, publish_by_ns }) = serde_json::from_slice(&reply.bytes) else {
        return Checked::text(FAILED);
    };
    if !status.valid(reply.file_id) {
        return Checked::text(FAILED);
    }
    let outcome = match result {
        ResultKind::Busy => Outcome::text(install::UPDATE_RUNNING),
        // The helper could not read a copy that another installer has locked.
        ResultKind::Ineligible | ResultKind::Changed if status.busy() => Outcome::text(install::UPDATE_RUNNING),
        ResultKind::Ineligible | ResultKind::Changed => Outcome::text(CHANGED),
        _ if status.check_identity() != expected.check_identity() => Outcome::text(CHANGED),
        ResultKind::Available { offer } if valid_release(&offer, &status) => {
            Outcome::Available(Offer { release: offer, install: expected, expires: Instant::now() + OFFER_LIFETIME })
        }
        ResultKind::Current { tag } if status.is_current_tag(&tag) => Outcome::Current { tag, install: expected },
        ResultKind::Older => Outcome::text("GitHub lists an older release. Keep this copy and try again later."),
        ResultKind::Conflict => {
            Outcome::text("The release files don't match the ones Rex Ox already verified. Nothing was installed.")
        }
        ResultKind::Replay => {
            Outcome::text("Rex Ox already verified this release. Keep this copy and check again later.")
        }
        ResultKind::NoPackage => Outcome::text("This release has no Linux package for this computer."),
        ResultKind::Incompatible => {
            Outcome::text("This release needs a newer version of glibc. Update Linux before trying again.")
        }
        ResultKind::Unavailable => Outcome::text("Couldn't find a published release. Try again later."),
        ResultKind::Offline => Outcome::text("Couldn't reach GitHub. Check your connection and try again."),
        ResultKind::TimedOut => Outcome::text(TIMED_OUT),
        ResultKind::RateLimited { retry_at } => {
            let delay = retry_delay(retry_at);
            *retry_until = Instant::now().checked_add(delay);
            wait_message(delay)
        }
        ResultKind::VerificationFailed | ResultKind::Available { .. } | ResultKind::Current { .. } => {
            Outcome::text(FAILED)
        }
    };
    let publication = if matches!(outcome, Outcome::Available(_) | Outcome::Current { .. }) {
        let Some(deadline_ns) = publish_by_ns else { return Checked::text(FAILED) };
        Some(Publication::new(reply.publication, deadline_ns))
    } else {
        None
    };
    Checked { status: Some(status), outcome, publication }
}

#[cfg(test)]
pub(crate) fn fixture_offer(install: Arc<Status>, lifetime: Duration) -> Outcome {
    let release = serde_json::from_value(fixture_release()).unwrap();
    Outcome::Available(Offer { release, install, expires: Instant::now() + lifetime })
}

#[cfg(test)]
fn fixture_release() -> serde_json::Value {
    serde_json::json!({
        "tag": "v1.2.5", "commit": "c".repeat(40), "arch": "x86_64", "manifest_sha256": "e".repeat(64),
        "asset_name": "rex-ox-1.2.5-linux-x86_64.tar.gz", "tarball_sha256": "f".repeat(64),
        "min_glibc": "2.17", "policy": install::tests::report()["identity"]["enrollment"]["discovery"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_shorter_retry_never_replaces_a_longer_hold() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let mut retry_until = None;
        hold(&mut retry_until, now + 600);
        let long = retry_until.unwrap();
        hold(&mut retry_until, now + 5);
        assert_eq!(retry_until, Some(long));
        hold(&mut retry_until, now + 1200);
        assert!(retry_until.unwrap() > long);
    }

    #[test]
    fn retry_hold_is_at_least_a_second_and_at_most_an_hour() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(retry_delay(0), Duration::from_secs(1));
        assert_eq!(retry_delay(u64::MAX), MAX_RETRY_DELAY);
        assert_eq!(retry_delay(now + 10 * 24 * 60 * 60), MAX_RETRY_DELAY);
        let soon = retry_delay(now + 120);
        assert!((Duration::from_secs(118)..=Duration::from_secs(120)).contains(&soon), "{soon:?}");
    }
    use std::{
        fs,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::unix::{
            fs::{MetadataExt, PermissionsExt, symlink},
            net::UnixStream,
        },
        path::Path,
        process::Command,
        thread,
    };

    fn report_in(root: &Path) -> serde_json::Value {
        let mut report = install::tests::report();
        report["identity"]["effective_floor"]["version"] = json!("1.2.3");
        for name in ["bin", "data"] {
            let path = root.join(name);
            let meta = path.metadata().unwrap();
            report["identity"][name] = json!(path);
            report["identity"]["roots"][name] = json!({"device": meta.dev(), "inode": meta.ino()});
            report["identity"]["enrollment"]["roots"][name] =
                json!({"path": path, "dev": meta.dev(), "ino": meta.ino()});
            if name == "bin" {
                report["identity"]["selector"]["device"] = json!(meta.dev());
            }
        }
        report
    }

    fn fixture_roots() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in ["bin", "data"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        dir
    }

    #[test]
    fn another_running_update_answers_the_check() {
        let mut busy = install::tests::report();
        for (key, value) in [
            ("reason", json!("install_busy")),
            ("pending", json!("busy")),
            ("recovery", json!("unverified")),
            ("capabilities", json!({"recover": false, "update": false})),
            ("guidance", json!("Another update is running. Wait for it to finish, then reopen About Rex Ox.")),
        ] {
            busy[key] = value;
        }
        for key in ["identity", "running_version", "selected_version", "path_shadowed"] {
            busy[key] = serde_json::Value::Null;
        }
        let (publication, _peer) = UnixStream::pair().unwrap();
        let reply = install::FencedReply {
            bytes: serde_json::to_vec(&json!({"status": busy, "result": {"kind": "busy"}, "publish_by_ns": null}))
                .unwrap(),
            file_id: install::FileId { device: 1, inode: 4 },
            publication,
        };
        let expected = Arc::new(crate::updates::fixture_status());
        let mut published = None;
        assert!(checked_reply(expected, reply, &mut None).publish(|status, outcome| {
            published = status.map(|status| outcome.message(&status));
        }));
        assert_eq!(published.as_deref(), Some("Another update is running. Try again when it finishes."));
    }

    #[test]
    fn selector_switch_waits_for_publication_of_current_and_available() {
        use install::tests::{decode, publication_reply};
        use rustix::fs::{FlockOperation::NonBlockingLockExclusive, flock};

        for (result, message) in [
            (json!({"kind": "current", "tag": "v1.2.3"}), "You have the current version."),
            (
                json!({"kind": "available", "offer": fixture_release()}),
                "You're running 1.2.3. Version 1.2.5 is ready to install.",
            ),
        ] {
            let dir = fixture_roots();
            let bin = dir.path().join("bin");
            let current = bin.join("current");
            symlink("first", &current).unwrap();
            symlink("second", bin.join("next")).unwrap();
            let mut checked = report_in(dir.path());
            checked["identity"]["selector"]["inode"] = json!(current.symlink_metadata().unwrap().ino());
            let expected = Arc::new(decode(checked.to_string().as_bytes()).unwrap());
            let cancelled = AtomicBool::new(false);
            let (helper, reply) = publication_reply(&json!({"status": checked, "result": result}), &cancelled);
            let handoff = checked_reply(expected, reply, &mut None);
            let switch = || {
                let roots = [File::open(&bin).unwrap(), File::open(dir.path().join("data")).unwrap()];
                for root in &roots {
                    flock(root, NonBlockingLockExclusive)?;
                }
                fs::rename(bin.join("next"), &current).unwrap();
                Ok::<_, rustix::io::Errno>(())
            };
            // Try to replace the selector after the final read, before About takes the result.
            assert_eq!(switch(), Err(rustix::io::Errno::WOULDBLOCK));
            assert_eq!(fs::read_link(&current).unwrap(), Path::new("first"));
            assert!(handoff.publish(|status, outcome| {
                assert_eq!(switch(), Err(rustix::io::Errno::WOULDBLOCK));
                for root in [&bin, &dir.path().join("data")] {
                    assert_eq!(
                        flock(File::open(root).unwrap(), NonBlockingLockExclusive),
                        Err(rustix::io::Errno::WOULDBLOCK)
                    );
                }
                assert_eq!(outcome.message(&status.unwrap()), message);
            }));
            helper.finish(Some(&cancelled));
            crate::updates::after_lock_closes(|| switch().map_err(io::Error::from)).unwrap();
            assert_eq!(fs::read_link(&current).unwrap(), Path::new("second"));
        }
    }

    #[test]
    fn delayed_gui_result_releases_installer_locks_and_is_discarded() {
        use install::tests::{decode, publication_reply};
        use rustix::fs::{FlockOperation::NonBlockingLockExclusive, flock};

        let cancelled = AtomicBool::new(false);
        let cases =
            [json!({"kind": "current", "tag": "v1.2.3"}), json!({"kind": "available", "offer": fixture_release()})];
        let handoffs = cases.map(|result| {
            let dir = fixture_roots();
            let checked = report_in(dir.path());
            let expected = Arc::new(decode(checked.to_string().as_bytes()).unwrap());
            let (helper, reply) = publication_reply(&json!({"status": checked, "result": result}), &cancelled);
            let handoff = checked_reply(expected.clone(), reply, &mut None);
            (dir, expected, handoff, helper)
        });
        thread::sleep(Duration::from_millis(2200));
        for (dir, expected, handoff, helper) in handoffs {
            let locks = ["bin", "data"].map(|name| File::open(dir.path().join(name)).unwrap());
            let exclusive = locks.each_ref().map(|root| flock(root, NonBlockingLockExclusive));
            helper.finish(Some(&cancelled));
            assert_eq!(exclusive, [Ok(()), Ok(())], "the helper released both roots without the GUI");
            assert!(handoff.publish(|status, outcome| {
                assert!(status.is_none());
                assert!(outcome.message(&expected).contains("Check again"));
            }));
        }
    }

    #[test]
    fn final_status_with_different_selector_cannot_publish_current_or_available() {
        let checked = install::tests::report();
        let mut changed = checked.clone();
        changed["identity"]["selector"]["inode"] = json!(6);
        for result in
            [json!({"kind": "current", "tag": "v1.2.3"}), json!({"kind": "available", "offer": fixture_release()})]
        {
            let expected = Arc::new(install::tests::decode(checked.to_string().as_bytes()).unwrap());
            let reply = install::FencedReply {
                bytes: json!({"status": changed, "result": result, "publish_by_ns": u64::MAX}).to_string().into_bytes(),
                file_id: install::FileId { device: 1, inode: 4 },
                publication: UnixStream::pair().unwrap().0,
            };
            assert!(checked_reply(expected, reply, &mut None).publish(|status, outcome| {
                assert_eq!(outcome.message(&status.unwrap()), CHANGED);
            }));
        }
    }

    fn reply_for(status: &serde_json::Value, result: serde_json::Value) -> install::FencedReply {
        install::FencedReply {
            bytes: json!({"status": status, "result": result, "publish_by_ns": u64::MAX}).to_string().into_bytes(),
            file_id: install::FileId { device: 1, inode: 4 },
            publication: UnixStream::pair().unwrap().0,
        }
    }

    /// The line About shows for `result`, checked from a copy whose status is `status`.
    fn line_for(status: &serde_json::Value, result: serde_json::Value) -> String {
        let mut expected = install::tests::report();
        if let Some(floor) = status["identity"]["effective_floor"]["version"].as_str() {
            expected["identity"]["effective_floor"]["version"] = json!(floor);
        }
        let expected = Arc::new(install::tests::decode(expected.to_string().as_bytes()).unwrap());
        let mut line = None;
        let checked = checked_reply(expected, reply_for(status, result), &mut None);
        // The fence has no peer here, so only the line is of interest.
        checked.publish(|status, outcome| line = Some(outcome.message(&status.unwrap())));
        line.unwrap()
    }

    #[test]
    fn every_check_result_has_its_line() {
        let status = install::tests::report();
        // The fixture's floor is 1.2.4. A copy is current only at its own floor.
        let mut at_floor = status.clone();
        at_floor["identity"]["effective_floor"]["version"] = json!("1.2.3");
        let mut stale_offer = fixture_release();
        stale_offer["tag"] = json!("v1.2.4");
        let mut lines = std::collections::HashSet::new();
        for (status, result, line) in [
            (
                &status,
                json!({"kind": "available", "offer": fixture_release()}),
                "You're running 1.2.3. Version 1.2.5 is ready to install.",
            ),
            (&at_floor, json!({"kind": "current", "tag": "v1.2.3"}), "You have the current version."),
            (&status, json!({"kind": "older"}), "GitHub lists an older release. Keep this copy and try again later."),
            (
                &status,
                json!({"kind": "conflict"}),
                "The release files don't match the ones Rex Ox already verified. Nothing was installed.",
            ),
            (
                &status,
                json!({"kind": "replay"}),
                "Rex Ox already verified this release. Keep this copy and check again later.",
            ),
            (&status, json!({"kind": "no_package"}), "This release has no Linux package for this computer."),
            (
                &status,
                json!({"kind": "incompatible"}),
                "This release needs a newer version of glibc. Update Linux before trying again.",
            ),
            (&status, json!({"kind": "unavailable"}), "Couldn't find a published release. Try again later."),
            (&status, json!({"kind": "offline"}), "Couldn't reach GitHub. Check your connection and try again."),
            (&status, json!({"kind": "timed_out"}), "The check took too long. Try again."),
            (&status, json!({"kind": "verification_failed"}), "Couldn't verify this release. Nothing was installed."),
            (&status, json!({"kind": "changed"}), "This copy changed. Check again when it's ready."),
            (&status, json!({"kind": "busy"}), "Another update is running. Try again when it finishes."),
            (
                &status,
                json!({"kind": "rate_limited", "retry_at": 0}),
                "GitHub is limiting update checks. Try again in 1 second.",
            ),
        ] {
            assert_eq!(line_for(status, result.clone()), line, "{result}");
            assert!(lines.insert(line), "{result} shares its line with another reason");
        }
        // A copy that stopped being eligible changed, as far as the user can tell.
        assert_eq!(line_for(&status, json!({"kind": "ineligible"})), CHANGED);
        // A success the reply does not bear out is not a release Rex Ox verified.
        for unproven in
            [json!({"kind": "current", "tag": "v9.9.9"}), json!({"kind": "available", "offer": stale_offer})]
        {
            assert_eq!(line_for(&status, unproven.clone()), FAILED, "{unproven}");
        }
    }

    #[test]
    fn the_helper_has_no_check_result_without_a_line() {
        fn quoted_after<'a>(source: &'a str, prefix: &str) -> Vec<&'a str> {
            source.match_indices(prefix).filter_map(|(at, _)| source[at + prefix.len()..].split('"').next()).collect()
        }
        // The feed's own failures and results, then what comparing a verified
        // release with the install can return.
        let feed = &install::tests::embedded_module("release_update_feed");
        let status = &install::tests::embedded_module("release_install_status");
        let compare = &status[status.find("\ndef compare_discovered(").unwrap()..];
        let compare = &compare[..compare[1..].find("\ndef ").unwrap()];
        let mut kinds = quoted_after(feed, "FeedError(\"");
        kinds.extend(quoted_after(feed, "\"kind\": \""));
        kinds.extend(quoted_after(compare, "return \""));
        kinds.sort_unstable();
        kinds.dedup();
        // `reserved_conflict` reaches the GUI as `conflict`.
        let named: Vec<ResultKind> = kinds
            .iter()
            .filter(|kind| **kind != "reserved_conflict")
            .map(|kind| {
                let reply = match *kind {
                    "available" => json!({"kind": kind, "offer": fixture_release()}),
                    "current" => json!({"kind": kind, "tag": "v1.2.3"}),
                    "rate_limited" => json!({"kind": kind, "retry_at": 0}),
                    _ => json!({"kind": kind}),
                };
                serde_json::from_value(reply).unwrap_or_else(|_| panic!("{kind} has no ResultKind, so no line"))
            })
            .collect();
        assert_eq!(named.len(), 15, "{kinds:?}");
    }

    #[test]
    fn a_copy_locked_by_another_installer_says_an_install_is_running() {
        let mut busy = install::tests::report();
        busy["reason"] = json!("install_busy");
        busy["pending"] = json!("busy");
        busy["recovery"] = json!("unverified");
        busy["capabilities"]["update"] = json!(false);
        for field in ["identity", "path_shadowed", "running_version", "selected_version"] {
            busy[field] = serde_json::Value::Null;
        }
        for result in [json!({"kind": "busy"}), json!({"kind": "ineligible"}), json!({"kind": "changed"})] {
            assert_eq!(line_for(&busy, result), "Another update is running. Try again when it finishes.");
        }
        // Without the lock, the same results mean the copy itself changed.
        assert_eq!(line_for(&install::tests::report(), json!({"kind": "ineligible"})), CHANGED);
    }

    #[test]
    fn cancel_or_nonpublication_outcome_does_not_hold_install_locks() {
        use install::tests::publication_reply;
        use rustix::fs::{FlockOperation::NonBlockingLockExclusive, flock};

        for result in [json!({"kind": "offline"}), json!({"kind": "available", "offer": fixture_release()})] {
            let dir = fixture_roots();
            let cancelled = AtomicBool::new(false);
            let report = json!({"status": report_in(dir.path()), "result": result});
            let (helper, reply) = publication_reply(&report, &cancelled);
            let locks = ["bin", "data"].map(|name| File::open(dir.path().join(name)).unwrap());
            if result["kind"] == "available" {
                assert_eq!(flock(&locks[0], NonBlockingLockExclusive), Err(rustix::io::Errno::WOULDBLOCK));
                cancelled.store(true, Ordering::Relaxed);
                helper.finish(Some(&cancelled));
            } else {
                // No GUI acknowledgement or helper reap is needed for an offline result.
                assert_eq!(locks.each_ref().map(|root| flock(root, NonBlockingLockExclusive)), [Ok(()), Ok(())]);
                helper.finish(Some(&cancelled));
            }
            assert_eq!(locks.each_ref().map(|root| flock(root, NonBlockingLockExclusive)), [Ok(()), Ok(())]);
            drop(reply);
        }
    }

    #[test]
    fn concurrent_checks_from_mixed_runtime_environments_request_one_listing() {
        const TEST: &str =
            "updates::check::tests::concurrent_checks_from_mixed_runtime_environments_request_one_listing";
        const CHILD: &str = "REX_TEST_CHECK_PROCESS";
        const SCRATCH: &str = "REX_TEST_CHECK_SCRATCH";
        const FEED: &str = "REX_TEST_CHECK_FEED";
        const LISTING: &[u8] = b"GET /repos/zzwong/rex-ox/releases/latest HTTP/1.1\r\nHost: localhost\r\n\r\n";
        if let Some(role) = std::env::var_os(CHILD) {
            let dir = std::env::var_os(SCRATCH).unwrap();
            let dir = Path::new(&dir);
            let status = Arc::new(install::tests::decode(report_in(dir).to_string().as_bytes()).unwrap());
            let checked = check_with(status.clone(), &AtomicBool::new(false), |_, _, _| {
                TcpStream::connect(std::env::var(FEED).unwrap()).unwrap().write_all(LISTING).unwrap();
                if role == "holder" {
                    fs::write(dir.join("held"), b"").unwrap();
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while !dir.join("release").exists() && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(10));
                    }
                    assert!(dir.join("release").exists());
                }
                Err(io::ErrorKind::Interrupted.into())
            });
            let expected = if role == "contender" { "An update check is already running." } else { "Check canceled." };
            checked.publish(|fresh, outcome| {
                assert!(fresh.is_none());
                assert_eq!(outcome.message(&status), expected);
            });
            return;
        }
        let dir = fixture_roots();
        let runtime = || {
            let dir = tempfile::tempdir().unwrap();
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            dir
        };
        let first_runtime = runtime();
        let other_runtime = runtime();
        let feed = TcpListener::bind("127.0.0.1:0").unwrap();
        feed.set_nonblocking(true).unwrap();
        let child = |role: &str, runtime: Option<&Path>| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", TEST])
                .env(CHILD, role)
                .env(SCRATCH, dir.path())
                .env(FEED, feed.local_addr().unwrap().to_string());
            match runtime {
                Some(path) => command.env("XDG_RUNTIME_DIR", path),
                None => command.env_remove("XDG_RUNTIME_DIR"),
            };
            command
        };
        let mut first = child("holder", Some(first_runtime.path())).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir.path().join("held").exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let entered = dir.path().join("held").exists();
        let contenders = [Some(first_runtime.path()), None, Some(other_runtime.path())]
            .map(|runtime| child("contender", runtime).output());
        fs::write(dir.path().join("release"), b"").unwrap();
        assert!(first.wait().unwrap().success());
        assert!(entered);
        let listings = || {
            let mut count = 0;
            loop {
                let mut stream = match feed.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) => panic!("{error}"),
                };
                let mut request = Vec::new();
                stream.read_to_end(&mut request).unwrap();
                assert_eq!(request, LISTING);
                count += 1;
            }
            count
        };
        let concurrent_listings = listings();
        let after = child("after", None).output();
        let subsequent_listings = listings();
        // Only this test knew the temporary install roots, and all its children have exited.
        let status = install::tests::decode(report_in(dir.path()).to_string().as_bytes()).unwrap();
        let key = status.check_identity().unwrap().install_key();
        let lock = guard::lock_path(&key).unwrap();
        fs::remove_file(lock).unwrap();
        assert_eq!(concurrent_listings, 1);
        for output in contenders.into_iter().chain([after]) {
            let output = output.unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        }
        assert_eq!(subsequent_listings, 1);
    }
}
