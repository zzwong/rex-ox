//! Fixed write requests to the embedded generation installer.

use std::{fs::File, io, os::unix::fs::FileExt, sync::Arc, time::Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use serde::Deserialize;
use serde_json::json;

use super::{
    check::{self, Offer},
    install::{self, Action, Publication, Status},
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
    pub(crate) message: &'static str,
    pub(crate) refresh_required: bool,
    /// The helper refused before writing because the install no longer
    /// matched the request.
    pub(crate) changed: bool,
    publication: Option<Publication>,
}

impl Result {
    pub(crate) fn lost() -> Self {
        outcome(None, None, "")
    }

    pub(crate) fn publish(mut self, publish: impl FnOnce(Self)) -> bool {
        let Some(fence) = self.publication.take() else {
            publish(self);
            return true;
        };
        if !fence.in_time() {
            publish(Self::lost());
            return true;
        }
        publish(self);
        fence.acknowledge()
    }
}

fn outcome(reply: Option<Reply>, status: Option<Status>, success: &'static str) -> Result {
    // These replies come only from writers that stopped before the journal.
    let refresh_required = status.is_none()
        && !matches!(
            reply,
            Some(
                Reply::Expired
                    | Reply::Failed
                    | Reply::Canceled
                    | Reply::Offline
                    | Reply::RateLimited { .. }
                    | Reply::TimedOut
                    | Reply::DownloadFailed
                    | Reply::InsufficientSpace
                    | Reply::Busy
            )
        );
    let message = if status.is_some() {
        success
    } else {
        match reply {
            Some(Reply::Changed) => "The release or this copy changed. Reopen About Rex Ox and check again.",
            Some(Reply::Expired) => "This check expired. Check again before installing.",
            Some(Reply::Canceled) => "Install canceled. Rex Ox didn't switch versions.",
            Some(Reply::Failed) => "Couldn't finish the update. Nothing was switched. Check again when you're ready.",
            Some(Reply::Offline) => "Couldn't reach GitHub. Nothing was switched. Check your connection and try again.",
            Some(Reply::RateLimited { .. }) => {
                "GitHub is limiting downloads. Nothing was switched. Wait a few minutes, then check again."
            }
            Some(Reply::TimedOut) => "The download stopped. Nothing was switched. Check your connection and try again.",
            Some(Reply::DownloadFailed) => "Couldn't download the update. Nothing was switched. Check again later.",
            Some(Reply::InsufficientSpace) => {
                "Not enough disk space for the update. Nothing was switched. Free some space, then check again."
            }
            Some(Reply::Busy) => install::UPDATE_RUNNING,
            _ => {
                "Couldn't confirm whether the update finished. Reopen About Rex Ox to check. Don't try the install again yet."
            }
        }
    };
    let changed = status.is_none() && matches!(reply, Some(Reply::Changed));
    Result { status, message, refresh_required, changed, publication: None }
}

fn deliver_fenced(
    request: io::Result<(install::FencedHelper, install::FencedReply)>,
    decode: impl FnOnce(Reply) -> Result,
    deliver: impl FnOnce(Result),
) {
    let Ok((helper, reply)) = request else { return deliver(Result::lost()) };
    let result = match serde_json::from_slice::<Envelope>(&reply.bytes) {
        Ok(Envelope { reply: report, publish_by_ns }) => {
            let mut result = decode(report);
            match (result.status.is_some(), publish_by_ns) {
                (true, Some(deadline)) => {
                    result.publication = Some(Publication::new(reply.publication, deadline));
                    result
                }
                (false, None) => result,
                _ => Result::lost(),
            }
        }
        Err(_) => Result::lost(),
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
    let Some(expected) = offer.install.check_identity() else {
        return deliver(outcome(Some(Reply::Changed), None, ""));
    };
    let Some(left) = offer.expires.checked_duration_since(Instant::now()) else {
        return deliver(outcome(Some(Reply::Expired), None, ""));
    };
    let expires_ns = install::monotonic_ns() + left.as_nanos() as u64;
    let request = json!({"identity": expected, "offer": offer.release, "expires_ns": expires_ns});
    let Ok(cancel) = cancel.0.try_clone() else { return deliver(outcome(Some(Reply::Failed), None, "")) };
    deliver_fenced(
        install::mutate("--apply-fd", request, expected, Some(cancel), Some(&mut report)),
        |reply| match reply {
            Reply::Installed { status } if status.matches_installed_offer(expected, &offer.release) => {
                outcome(None, Some(*status), "")
            }
            Reply::RateLimited { retry_at } => {
                check::defer_checks(retry_at);
                outcome(Some(reply), None, "")
            }
            reply => outcome(Some(reply), None, ""),
        },
        deliver,
    );
}

#[derive(Clone, Copy)]
pub(crate) enum Select {
    Keep,
    Previous,
}

pub(crate) fn select(status: Arc<Status>, selection: Select, deliver: impl FnOnce(Result)) {
    let Some(expected) = status.identity() else { return deliver(outcome(Some(Reply::Changed), None, "")) };
    let (action, message) = match selection {
        Select::Keep => (Action::Confirm, "This version is confirmed."),
        Select::Previous => (Action::Rollback, "The earlier version is installed."),
    };
    let request = json!({"identity": expected, "action": action.flag()});
    deliver_fenced(
        install::mutate("--select-fd", request, expected, None, None),
        |reply| match reply {
            Reply::Selected { status } if status.valid(expected.running) && status.identity().is_some() => {
                outcome(None, Some(*status), message)
            }
            reply => outcome(Some(reply), None, ""),
        },
        deliver,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_failures_name_their_reason_and_need_no_refresh() {
        let failures = [
            (r#"{"kind": "offline"}"#, "Couldn't reach GitHub."),
            (r#"{"kind": "rate_limited", "retry_at": 1900000000}"#, "GitHub is limiting downloads."),
            (r#"{"kind": "timed_out"}"#, "The download stopped."),
            (r#"{"kind": "download_failed"}"#, "Couldn't download the update."),
            (r#"{"kind": "canceled"}"#, "Install canceled."),
        ];
        for (json, start) in failures {
            let result = outcome(Some(serde_json::from_str(json).unwrap()), None, "");
            assert!(result.message.starts_with(start), "{json}: {}", result.message);
            assert!(!result.refresh_required, "{json}");
        }
        for bad in
            [r#"{"kind": "rate_limited"}"#, r#"{"kind": "rate_limited", "retry_at": -1}"#, r#"{"kind": "stalled"}"#]
        {
            assert!(serde_json::from_str::<Reply>(bad).is_err(), "{bad}");
        }
        assert!(outcome(Some(Reply::Unknown), None, "").refresh_required);
    }

    #[test]
    fn another_running_update_is_its_own_reply_and_needs_no_refresh() {
        let reply: Reply = serde_json::from_str(r#"{"kind":"busy"}"#).expect("reply");
        let result = outcome(Some(reply), None, "");
        assert_eq!(result.message, install::UPDATE_RUNNING);
        assert!(!result.refresh_required);
        assert!(!result.changed);
    }

    #[test]
    fn insufficient_space_is_its_own_failure_and_needs_no_refresh() {
        let reply: Reply = serde_json::from_str(r#"{"kind":"insufficient_space"}"#).expect("reply");
        let result = outcome(Some(reply), None, "");
        assert!(result.message.starts_with("Not enough disk space"), "{}", result.message);
        assert!(!result.refresh_required);
        assert!(result.status.is_none());
    }
}
