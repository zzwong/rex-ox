//! Fixed write requests to the embedded generation installer.

use std::{fs::File, io, os::unix::fs::FileExt, sync::Arc, time::Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use serde::Deserialize;
use serde_json::json;

use super::{
    check::{self, Offer},
    install::{self, Action, NoReturn, Publication, Status},
    progress::Progress,
};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Installed { status: Box<Status> },
    Selected { status: Box<Status> },
    Changed,
    Expired,
    Canceled,
    Failed,
    Offline,
    RateLimited { retry_at: u64 },
    TimedOut,
    DownloadFailed,
    InsufficientSpace,
    Busy,
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    reply: Reply,
    publish_by_ns: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct CancelInstall(Arc<File>);

impl CancelInstall {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(File::from(memfd_create("rex-cancel-update", MemfdFlags::CLOEXEC)?))))
    }

    pub(crate) fn cancel(&self) {
        let _ = self.0.write_at(b"\x01", 0);
    }

    pub(crate) fn canceled(&self) -> bool {
        matches!(self.0.read_at(&mut [0], 0), Ok(1))
    }
}

pub(crate) struct Result {
    pub(crate) status: Option<Status>,
    pub(crate) message: String,
    pub(crate) refresh_required: bool,
    /// The helper refused before writing because the install no longer
    /// matched the request.
    pub(crate) changed: bool,
    request: Request,
    publication: Option<Publication>,
}

impl Result {
    /// An install that ended without a usable answer.
    pub(crate) fn lost() -> Self {
        refusal(Request::Install, None)
    }

    /// A version change that ended without a usable answer.
    pub(crate) fn lost_selection() -> Self {
        refusal(Request::Select, None)
    }

    pub(crate) fn publish(mut self, publish: impl FnOnce(Self)) -> bool {
        let Some(fence) = self.publication.take() else {
            publish(self);
            return true;
        };
        if !fence.in_time() {
            publish(refusal(self.request, None));
            return true;
        }
        publish(self);
        fence.acknowledge()
    }
}

/// Which request a result answers. Each has its own lines, because a refused
/// install and a refused version change leave different things to do.
#[derive(Clone, Copy)]
enum Request {
    Install,
    Select,
}

fn success(request: Request, status: Status, message: String) -> Result {
    Result { status: Some(status), message, refresh_required: false, changed: false, request, publication: None }
}

/// The result for a request the helper did not carry out. `None` is a helper
/// that gave no usable answer.
fn refusal(request: Request, reply: Option<Reply>) -> Result {
    use Reply as R;
    // Only a writer that stopped before the journal sends the kinds that need
    // no refresh. A success kind lands here when its status did not match the
    // request, which says as little about the install as no answer.
    let (message, refresh_required) = match request {
        Request::Install => match &reply {
            Some(R::Changed) => ("The release or this copy changed. Reopen About Rex Ox and check again.", true),
            Some(R::Expired) => ("This check expired. Check again before installing.", false),
            Some(R::Canceled) => ("Install canceled. Rex Ox didn't switch versions.", false),
            Some(R::Failed) => {
                ("Couldn't finish the update. Nothing was switched. Check again when you're ready.", false)
            }
            Some(R::Offline) => {
                ("Couldn't reach GitHub. Nothing was switched. Check your connection and try again.", false)
            }
            Some(R::RateLimited { .. }) => {
                ("GitHub is limiting downloads. Nothing was switched. Wait a few minutes, then check again.", false)
            }
            Some(R::TimedOut) => {
                ("The download stopped. Nothing was switched. Check your connection and try again.", false)
            }
            Some(R::DownloadFailed) => {
                ("Couldn't download the update. Nothing was switched. Check again later.", false)
            }
            Some(R::InsufficientSpace) => (
                "Not enough disk space for the update. Nothing was switched. Free some space, then check again.",
                false,
            ),
            Some(R::Busy) => (install::UPDATE_RUNNING, false),
            Some(R::Unknown | R::Installed { .. } | R::Selected { .. }) | None => (
                "Couldn't confirm whether the update finished. Reopen About Rex Ox to check. Don't try the install again yet.",
                true,
            ),
        },
        Request::Select => match &reply {
            Some(R::Changed) => ("This copy changed. Reopen About Rex Ox to see which version is installed.", true),
            Some(R::Failed) => ("Couldn't change the installed version. Nothing was switched.", false),
            // The helper takes the same locks for a version change as for an install.
            Some(R::Busy) => (install::UPDATE_RUNNING, false),
            // A version change downloads nothing, so the download kinds are
            // as unexpected here as no answer.
            Some(
                R::Unknown
                | R::Installed { .. }
                | R::Selected { .. }
                | R::Expired
                | R::Canceled
                | R::Offline
                | R::RateLimited { .. }
                | R::TimedOut
                | R::DownloadFailed
                | R::InsufficientSpace,
            )
            | None => ("Couldn't confirm whether the installed version changed. Reopen About Rex Ox to check.", true),
        },
    };
    let changed = matches!(reply, Some(R::Changed));
    Result { status: None, message: message.into(), refresh_required, changed, request, publication: None }
}

fn deliver_fenced(
    kind: Request,
    request: io::Result<(install::FencedHelper, install::FencedReply)>,
    decode: impl FnOnce(Reply) -> Result,
    deliver: impl FnOnce(Result),
) {
    let lost = || refusal(kind, None);
    let Ok((helper, reply)) = request else { return deliver(lost()) };
    let result = match serde_json::from_slice::<Envelope>(&reply.bytes) {
        Ok(Envelope { reply: report, publish_by_ns }) => {
            let mut result = decode(report);
            match (result.status.is_some(), publish_by_ns) {
                (true, Some(deadline)) => {
                    result.publication = Some(Publication::new(reply.publication, deadline));
                    result
                }
                (false, None) => result,
                _ => lost(),
            }
        }
        Err(_) => lost(),
    };
    deliver(result);
    helper.finish(None);
}

/// Runs on a background thread. `report` gets each progress record the helper sends.
pub(crate) fn apply(
    offer: Offer,
    cancel: CancelInstall,
    mut report: impl FnMut(Progress),
    deliver: impl FnOnce(Result),
) {
    let refuse = |reply| refusal(Request::Install, Some(reply));
    let Some(expected) = offer.install.check_identity() else { return deliver(refuse(Reply::Changed)) };
    let Some(left) = offer.expires.checked_duration_since(Instant::now()) else {
        return deliver(refuse(Reply::Expired));
    };
    let expires_ns = install::monotonic_ns() + left.as_nanos() as u64;
    let request = json!({"identity": expected, "offer": offer.release, "expires_ns": expires_ns});
    let Ok(cancel) = cancel.0.try_clone() else { return deliver(refuse(Reply::Failed)) };
    deliver_fenced(
        Request::Install,
        install::mutate("--apply-fd", request, expected, Some(cancel), Some(&mut report)),
        |reply| match reply {
            Reply::Installed { status } if status.matches_installed_offer(expected, &offer.release) => {
                success(Request::Install, *status, String::new())
            }
            Reply::RateLimited { retry_at } => {
                check::defer_checks(retry_at);
                refuse(reply)
            }
            reply => refuse(reply),
        },
        deliver,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Select {
    Keep,
    Previous,
    /// Finishes an interrupted update, whichever way its journal points.
    Finish,
}

impl Select {
    fn action(self) -> Action {
        match self {
            Self::Keep => Action::Confirm,
            Self::Previous => Action::Rollback,
            Self::Finish => Action::Recover,
        }
    }

    /// The line for a change that took the install from `before` to `after`.
    /// Empty when the new status has its own line in About, such as the one
    /// that asks for a restart.
    fn done(self, before: &Status, after: &Status) -> String {
        match self {
            Self::Keep => "This version is confirmed.".into(),
            Self::Previous => "The earlier version is installed.".into(),
            Self::Finish if after.needs_restart() || after.can_keep() => String::new(),
            Self::Finish => {
                let Some(version) = after.installed_version() else { return String::new() };
                let first_install =
                    before.interrupted().is_some_and(|update| update.no_return == Some(NoReturn::FirstInstall));
                // Finishing a recorded cancellation leaves the version that was
                // installed before the update began.
                if !first_install && before.installed_version() == Some(version) {
                    format!("The update was canceled. Version {version} is still installed.")
                } else {
                    format!("Version {version} is installed.")
                }
            }
        }
    }
}

pub(crate) fn select(status: Arc<Status>, selection: Select, deliver: impl FnOnce(Result)) {
    let Some(expected) = status.identity() else { return deliver(refusal(Request::Select, Some(Reply::Changed))) };
    let request = json!({"identity": expected, "action": selection.action().flag()});
    deliver_fenced(
        Request::Select,
        install::mutate("--select-fd", request, expected, None, None),
        |reply| match reply {
            Reply::Selected { status: after } if after.valid(expected.running) && after.identity().is_some() => {
                let message = selection.done(&status, &after);
                success(Request::Select, *after, message)
            }
            reply => refusal(Request::Select, Some(reply)),
        },
        deliver,
    );
}

#[cfg(test)]
impl Result {
    /// The result of a request the helper answered with `reply`, as JSON.
    pub(crate) fn fixture_refusal(reply: &str) -> Self {
        refusal(Request::Install, Some(serde_json::from_str(reply).unwrap()))
    }

    pub(crate) fn fixture_installed(status: Status) -> Self {
        success(Request::Install, status, String::new())
    }

    /// `selection` took the install from `before` to `after`.
    pub(crate) fn fixture_selected(selection: Select, before: &Status, after: Status) -> Self {
        let message = selection.done(before, &after);
        success(Request::Select, after, message)
    }

    /// A version change the helper refused before it switched anything.
    pub(crate) fn fixture_refused_selection() -> Self {
        refusal(Request::Select, Some(Reply::Failed))
    }

    /// An answer whose helper has stopped waiting for the acknowledgement.
    pub(crate) fn fixture_unacknowledged(status: Status) -> Self {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(theirs);
        let deadline = install::monotonic_ns() + 60_000_000_000;
        Self { publication: Some(Publication::new(ours, deadline)), ..Self::fixture_installed(status) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(json: &str) -> Reply {
        serde_json::from_str(json).unwrap()
    }

    /// Every kind `release_apply_update.apply` returns without a status.
    const INSTALL_LINES: [(&str, &str, bool); 11] = [
        (r#"{"kind": "changed"}"#, "The release or this copy changed. Reopen About Rex Ox and check again.", true),
        (r#"{"kind": "expired"}"#, "This check expired. Check again before installing.", false),
        (r#"{"kind": "canceled"}"#, "Install canceled. Rex Ox didn't switch versions.", false),
        (
            r#"{"kind": "failed"}"#,
            "Couldn't finish the update. Nothing was switched. Check again when you're ready.",
            false,
        ),
        (
            r#"{"kind": "offline"}"#,
            "Couldn't reach GitHub. Nothing was switched. Check your connection and try again.",
            false,
        ),
        (
            r#"{"kind": "rate_limited", "retry_at": 1900000000}"#,
            "GitHub is limiting downloads. Nothing was switched. Wait a few minutes, then check again.",
            false,
        ),
        (
            r#"{"kind": "timed_out"}"#,
            "The download stopped. Nothing was switched. Check your connection and try again.",
            false,
        ),
        (
            r#"{"kind": "download_failed"}"#,
            "Couldn't download the update. Nothing was switched. Check again later.",
            false,
        ),
        (
            r#"{"kind": "insufficient_space"}"#,
            "Not enough disk space for the update. Nothing was switched. Free some space, then check again.",
            false,
        ),
        (r#"{"kind": "busy"}"#, "Another update is running. Try again when it finishes.", false),
        (
            r#"{"kind": "unknown"}"#,
            "Couldn't confirm whether the update finished. Reopen About Rex Ox to check. Don't try the install again yet.",
            true,
        ),
    ];

    #[test]
    fn every_install_refusal_has_its_own_line() {
        let mut lines = std::collections::HashSet::new();
        for (json, line, refresh) in INSTALL_LINES {
            let result = refusal(Request::Install, Some(reply(json)));
            assert_eq!((result.message.as_str(), result.refresh_required), (line, refresh), "{json}");
            assert!(result.status.is_none());
            assert_eq!(result.changed, json.contains("changed"), "{json}");
            assert!(lines.insert(line), "{json} shares its line with another reason");
        }
        // No answer, and a success whose status did not match, are unknown outcomes.
        let unknown = INSTALL_LINES[10].1;
        let status = || Box::new(crate::updates::fixture_status());
        for lost in [None, Some(Reply::Installed { status: status() }), Some(Reply::Selected { status: status() })] {
            let result = refusal(Request::Install, lost);
            assert_eq!((result.message.as_str(), result.refresh_required), (unknown, true));
        }
        assert_eq!(Result::lost().message, unknown);
    }

    /// The double-quoted words that follow each `prefix` in `source`.
    fn quoted_after<'a>(source: &'a str, prefix: &str) -> Vec<&'a str> {
        source.match_indices(prefix).filter_map(|(at, _)| source[at + prefix.len()..].split('"').next()).collect()
    }

    #[test]
    fn the_helper_has_no_install_reply_without_a_line() {
        let source = &install::tests::embedded_module("release_apply_update");
        let apply = &source[source.find("\ndef apply(").unwrap()..source.find("\nRESTART_PROTOCOL").unwrap()];
        let feed = source.lines().find(|line| line.starts_with("FEED_FAILURES = ")).unwrap();
        let mut kinds = quoted_after(apply, "\"kind\": \"");
        kinds.extend(quoted_after(source, "Stop(\""));
        kinds.extend(quoted_after(feed, ", \""));
        kinds.extend(quoted_after(feed, "{\""));
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(
            kinds,
            [
                "busy",
                "canceled",
                "changed",
                "download_failed",
                "expired",
                "failed",
                "installed",
                "insufficient_space",
                "offline",
                "rate_limited",
                "timed_out",
                "unknown"
            ],
            "a new helper reply needs its own line in `refusal` and in INSTALL_LINES"
        );
        for kind in kinds.iter().filter(|kind| **kind != "installed") {
            assert!(INSTALL_LINES.iter().any(|(json, ..)| json.contains(&format!("\"{kind}\""))), "{kind} has no line");
        }
    }

    #[test]
    fn malformed_replies_do_not_parse() {
        for bad in
            [r#"{"kind": "rate_limited"}"#, r#"{"kind": "rate_limited", "retry_at": -1}"#, r#"{"kind": "stalled"}"#]
        {
            assert!(serde_json::from_str::<Reply>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_refused_version_change_has_its_own_lines() {
        let changed = refusal(Request::Select, Some(Reply::Changed));
        assert_eq!(changed.message, "This copy changed. Reopen About Rex Ox to see which version is installed.");
        assert!(changed.refresh_required && changed.changed);
        let failed = refusal(Request::Select, Some(Reply::Failed));
        assert_eq!(failed.message, "Couldn't change the installed version. Nothing was switched.");
        assert!(!failed.refresh_required && !failed.changed);
        let busy = refusal(Request::Select, Some(Reply::Busy));
        assert_eq!(busy.message, "Another update is running. Try again when it finishes.");
        assert!(!busy.refresh_required && !busy.changed, "nothing ran, so the status still holds");
        let unknown = "Couldn't confirm whether the installed version changed. Reopen About Rex Ox to check.";
        // A version change downloads nothing, so a download kind is no answer either.
        for lost in [None, Some(Reply::Unknown), Some(Reply::Canceled), Some(Reply::Offline), Some(Reply::Expired)] {
            let result = refusal(Request::Select, lost);
            assert_eq!((result.message.as_str(), result.refresh_required, result.changed), (unknown, true, false));
        }
        assert_eq!(Result::lost_selection().message, unknown);
    }

    #[test]
    fn a_finished_version_change_names_what_is_installed() {
        use crate::updates::{
            fixture_first_install_status, fixture_interrupted_status, fixture_restart_status, fixture_status,
            fixture_unconfirmed_status,
        };
        let interrupted = fixture_interrupted_status(&["--recover", "--rollback"]);
        assert_eq!(
            Select::Keep.done(&fixture_unconfirmed_status(true), &fixture_status()),
            "This version is confirmed."
        );
        assert_eq!(
            Select::Previous.done(&fixture_unconfirmed_status(true), &fixture_status()),
            "The earlier version is installed."
        );
        // A finished update that waits for a restart, or for the user to keep
        // it, shows that state's own line.
        assert_eq!(Select::Finish.done(&interrupted, &fixture_restart_status()), "");
        assert_eq!(Select::Finish.done(&interrupted, &fixture_unconfirmed_status(true)), "");
        // The interrupted fixture has 1.2.3 installed. Finishing it left
        // 1.2.3 installed, so what finished was its cancellation.
        assert_eq!(
            Select::Finish.done(&interrupted, &fixture_status()),
            "The update was canceled. Version 1.2.3 is still installed."
        );
        // A first install has no earlier version to stay on.
        assert_eq!(
            Select::Finish.done(&fixture_first_install_status(), &fixture_status()),
            "Version 1.2.3 is installed."
        );
        // The line names the installed version, which this client may not run.
        let mut newer = install::tests::report();
        newer["reason"] = json!("stale_running_generation");
        newer["recovery"] = json!("unverified");
        newer["capabilities"]["update"] = json!(false);
        newer["identity"]["selected_object"] = json!("b".repeat(32));
        newer["selected_version"] = json!("1.2.4");
        let identity = newer["identity"].as_object_mut().unwrap();
        for record in ["enrollment", "enrollment_sha256", "selected_admission_sha256", "effective_floor"] {
            identity.remove(record);
        }
        let newer = install::tests::decode(newer.to_string().as_bytes()).unwrap();
        assert!(!newer.needs_restart() && newer.running_version() == Some("1.2.3"));
        assert_eq!(Select::Finish.done(&interrupted, &newer), "Version 1.2.4 is installed.");
        assert_eq!(
            [Select::Keep, Select::Previous, Select::Finish].map(|selection| selection.action().flag()),
            ["--confirm", "--rollback", "--recover"]
        );
    }

    #[test]
    fn a_result_the_helper_stopped_waiting_for_is_not_acknowledged() {
        let mut published = false;
        assert!(Result::fixture_installed(crate::updates::fixture_status()).publish(|_| published = true));
        assert!(published, "a result with no fence publishes as it is");
        let mut status = None;
        let unacknowledged = Result::fixture_unacknowledged(crate::updates::fixture_restart_status());
        assert!(!unacknowledged.publish(|result| status = result.status), "the helper's end is closed");
        assert!(status.is_some(), "the caller sees the result and must drop it");
    }
}
