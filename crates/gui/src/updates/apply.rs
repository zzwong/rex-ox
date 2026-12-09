//! Fixed write requests to the embedded generation installer.

use std::{fs::File, io, os::unix::fs::FileExt, sync::Arc, time::Instant};

use futures::channel::oneshot;
use gpui_kit::BackgroundExecutor;
use rustix::fs::{MemfdFlags, memfd_create};
use serde::Deserialize;
use serde_json::json;

use super::{
    check::Offer,
    install::{self, Action, Publication, Status},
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
    let refresh_required = status.is_none() && !matches!(reply, Some(Reply::Expired | Reply::Failed | Reply::Canceled));
    let message = if status.is_some() {
        success
    } else {
        match reply {
            Some(Reply::Changed) => "The release or this copy changed. Reopen About Rex Ox and check again.",
            Some(Reply::Expired) => "This check expired. Check again before installing.",
            Some(Reply::Canceled) => "Install canceled. Rex Ox didn't switch versions.",
            Some(Reply::Failed) => "Couldn't finish the update. Nothing was switched. Check again when you're ready.",
            _ => {
                "Couldn't confirm whether the update finished. Reopen About Rex Ox to check. Don't try the install again yet."
            }
        }
    };
    Result { status, message, refresh_required, publication: None }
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

pub(crate) const INSTALLING: &str = "Installing update…";
pub(crate) const START_FAILED: &str = "Couldn't start the install. Check again and try again.";
pub(crate) const CANCELING: &str = "Waiting for the install to stop or finish…";

pub(crate) type Delivery = Box<dyn FnOnce(Result) + Send>;

pub(crate) fn run(
    executor: &BackgroundExecutor,
    work: impl FnOnce(Delivery) + Send + 'static,
) -> oneshot::Receiver<Result> {
    let (send, receive) = oneshot::channel();
    // Closing the surface does not kill a writer that may already have switched versions.
    super::run_helper(executor, move || {
        work(Box::new(move |result| {
            let _ = send.send(result);
        }));
    });
    receive
}

pub(crate) fn begin(
    executor: &BackgroundExecutor,
    offer: Offer,
) -> io::Result<(CancelInstall, oneshot::Receiver<Result>)> {
    let cancel = CancelInstall::new()?;
    let request = cancel.clone();
    Ok((cancel, run(executor, move |deliver| apply(offer, request, deliver))))
}

fn apply(offer: Offer, cancel: CancelInstall, deliver: impl FnOnce(Result)) {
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
        install::mutate("--apply-fd", request, expected, Some(cancel)),
        |reply| match reply {
            Reply::Installed { status } if status.matches_installed_offer(expected, &offer.release) => {
                outcome(None, Some(*status), "")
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
        install::mutate("--select-fd", request, expected, None),
        |reply| match reply {
            Reply::Selected { status } if status.valid(expected.running) && status.identity().is_some() => {
                outcome(None, Some(*status), message)
            }
            reply => outcome(Some(reply), None, ""),
        },
        deliver,
    );
}
