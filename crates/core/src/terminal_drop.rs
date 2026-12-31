//! Dropping files and folders on a terminal: Rex copies them to the terminal's machine, then types their paths.
//!
//! `com.superlogical.terminal.drop` names every item and gets back one data ref for each. Every ref takes one tar and
//! an empty end message. Rex types the paths, all in one paste, once it has every item. If a stream is cut before its
//! end message, Rex discards the whole drop, so nothing is typed until the last end message has gone out.

use std::{
    ffi::OsStr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt, stream};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    control::{self, Control},
    data::{BYTES_SUBPROTOCOL, DataConn, ssh_data_endpoint},
    fs_transfer::{
        Closed, Counts, EndedEarly, FINISH_TIMEOUT, Limits, MESSAGE, Phase, Progress, TransferCommit, UploadPlan,
        next_close, send_content, tar::Kind,
    },
};

pub(crate) mod text;

const DROP: &str = "com.superlogical.terminal.drop";
const BROWSER_DROP: &str = "com.superlogical.fs.drop";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Terminal,
    Browser,
}
/// Rex keeps at most 1 GiB for a running program, and refuses a larger folder only after all of it has been sent.
pub const LIMITS: Limits = Limits { content: 1 << 30, entries: 25_000, tar: u64::MAX };
pub const MAX_ITEMS: usize = 256;
/// The server's notes suggest this many streams at once.
const AT_ONCE: usize = 8;
/// Room for the number Rex adds to a name that is taken.
const LONGEST_NAME: usize = 250;

/// The control and format characters that Rex refuses in an item's name. It takes both zero-width joiners.
const REFUSED: [(char, char); 22] = [
    ('\0', '\u{1f}'),
    ('\u{7f}', '\u{9f}'),
    ('\u{ad}', '\u{ad}'),
    ('\u{600}', '\u{605}'),
    ('\u{61c}', '\u{61c}'),
    ('\u{6dd}', '\u{6dd}'),
    ('\u{70f}', '\u{70f}'),
    ('\u{890}', '\u{891}'),
    ('\u{8e2}', '\u{8e2}'),
    ('\u{180e}', '\u{180e}'),
    ('\u{200b}', '\u{200b}'),
    ('\u{200e}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2060}', '\u{206f}'),
    ('\u{feff}', '\u{feff}'),
    ('\u{fff9}', '\u{fffb}'),
    ('\u{110bd}', '\u{110bd}'),
    ('\u{110cd}', '\u{110cd}'),
    ('\u{13430}', '\u{1343f}'),
    ('\u{1bca0}', '\u{1bca3}'),
    ('\u{1d173}', '\u{1d17a}'),
    ('\u{e0001}', '\u{e007f}'),
];

/// Whether a drop can carry an item of this name. An upload cleans such a name instead.
pub fn takes_name(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.len() <= LONGEST_NAME
            && !name.chars().any(|c| REFUSED.iter().any(|&(first, last)| first <= c && c <= last))
    })
}

/// What a drop will send, read before the server hears of it.
pub struct DropPlan {
    items: Vec<UploadPlan>,
    /// File content in bytes.
    pub size: u64,
    /// Links and special files left out of the folders.
    pub skipped: u64,
}

impl DropPlan {
    pub fn new(paths: &[PathBuf]) -> Result<Self> {
        let mut used = Counts::default();
        let mut skipped = 0;
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let item = UploadPlan::dropped(path, used, LIMITS)?;
            used.entries += item.counts.entries;
            used.size += item.counts.size;
            skipped += item.skipped;
            items.push(item);
        }
        Ok(Self { items, size: used.size, skipped })
    }

    fn describe(&self) -> Vec<Value> {
        self.items
            .iter()
            .map(|item| {
                let root = item.root();
                match root.kind {
                    Kind::Dir => json!({"kind": "directory", "name": root.path}),
                    Kind::File => json!({"kind": "file", "name": root.path, "size": root.size}),
                }
            })
            .collect()
    }
}

/// Why a drop didn't succeed. Except after [`Failure::Unknown`], no path was typed and Rex keeps no copy.
#[derive(Debug)]
pub enum Failure {
    /// Rex refused the drop before any content was sent, with its own reason.
    Refused(String),
    /// Rex's answer was lost, or didn't ask for each item once.
    BadReply,
    PaneClosed,
    /// Rex ended the drop without a reason to show.
    Stopped,
    /// A local file, the connection or a cancellation stopped it here.
    Local(anyhow::Error),
    /// Everything was sent, but Rex didn't say whether it typed the paths.
    Unknown(String),
}

/// The terminal a drop is for, on the connection it was made on.
pub struct Terminal<'a> {
    pub ctl: &'a Control,
    pub connection: u64,
    pub server: &'a str,
    pub session: &'a str,
    pub block: &'a str,
}

/// Queues the request before this returns, in the same turn as the caller's check of the terminal. Nothing moves to a
/// replacement connection.
pub fn send_on_connection(
    t: Terminal<'_>,
    plan: DropPlan,
    commit: Arc<TransferCommit>,
    progress: watch::Sender<Progress>,
) -> impl Future<Output = Result<(), Failure>> + Send + use<> {
    send_to_on_connection(t, Destination::Terminal, plan, commit, progress)
}

/// A pathless copy goes to the addressed shell or the browser's open folder, never a selected row.
pub fn send_to_on_connection(
    t: Terminal<'_>,
    destination: Destination,
    plan: DropPlan,
    commit: Arc<TransferCommit>,
    progress: watch::Sender<Progress>,
) -> impl Future<Output = Result<(), Failure>> + Send + use<> {
    let at = json!({"session_id": t.session, "block_id": t.block});
    let asked = ssh_data_endpoint(t.ctl, t.connection, t.server).and_then(|forward| {
        let method = match destination {
            Destination::Terminal => DROP,
            // Browsers publish each item independently, so only one can have a single commit point.
            Destination::Browser if plan.items.len() == 1 => BROWSER_DROP,
            Destination::Browser => bail!("drop one item at a time on a file browser"),
        };
        let mut payload = at.clone();
        payload["args"] = json!({"items": plan.describe()});
        let endpoint = forward.unwrap_or_else(|| t.server.to_owned());
        Ok((endpoint, t.ctl.request_on_connection(t.connection, method, payload)))
    });
    let (ctl, connection) = (t.ctl.clone(), t.connection);
    async move {
        let (endpoint, reply) = asked.map_err(Failure::Local)?;
        let reply = reply.await.map_err(|e| match control::rpc_error_details(&e) {
            Some((_, _, message)) => Failure::Refused(message.to_owned()),
            None => Failure::BadReply,
        })?;
        let refs = refs(&reply, plan.items.len()).ok_or(Failure::BadReply)?;
        let (unsent, committed) = (AtomicUsize::new(refs.len()), Notify::new());
        let sending = Sending { ctl, connection, endpoint, at, commit, progress, unsent, committed };
        sending.all(&plan, &refs).await
    }
}

/// The ref for each item, if the server asked for every item exactly once.
fn refs(reply: &Value, items: usize) -> Option<Vec<String>> {
    let sends = reply["send"].as_array().filter(|sends| sends.len() == items)?;
    // An empty slot also makes a blank ref a repeated one.
    let mut refs = vec![String::new(); items];
    for send in sends {
        let reference = send["ref"].as_str().filter(|r| !refs.iter().any(|seen| seen == r))?;
        let slot = refs.get_mut(usize::try_from(send["item"].as_u64()?).ok()?).filter(|slot| slot.is_empty())?;
        *slot = reference.to_owned();
    }
    Some(refs)
}

struct Sending {
    ctl: Control,
    connection: u64,
    endpoint: String,
    /// The payload fields that name the terminal.
    at: Value,
    commit: Arc<TransferCommit>,
    progress: watch::Sender<Progress>,
    /// Items whose end message hasn't been released. Releasing the last one commits the drop.
    unsent: AtomicUsize,
    committed: Notify,
}

impl Sending {
    async fn all(&self, plan: &DropPlan, refs: &[String]) -> Result<(), Failure> {
        self.progress.send_modify(|p| p.phase = Phase::Copying);
        let items: Vec<_> = plan.items.iter().zip(refs).map(|(item, reference)| self.item(item, reference)).collect();
        let mut items = stream::iter(items).buffer_unordered(AT_ONCE);
        let mut unknown = None;
        loop {
            // Rex takes items in turn, so before the commit a stream can wait for as long as the others need.
            let silent = async {
                if !self.commit.started() {
                    self.committed.notified().await;
                }
                tokio::time::sleep(FINISH_TIMEOUT).await;
            };
            let ended = tokio::select! {
                ended = items.next() => ended,
                () = silent => return Err(Failure::Unknown(no_answer(FINISH_TIMEOUT))),
            };
            match ended {
                None => return unknown.map_or(Ok(()), Err),
                Some(Ok(())) => {}
                // Another stream can still say that Rex discarded the drop.
                Some(Err(e @ Failure::Unknown(_))) => _ = unknown.get_or_insert(e),
                Some(Err(e)) => return Err(e),
            }
        }
    }

    async fn item(&self, item: &UploadPlan, reference: &str) -> Result<(), Failure> {
        let conn = connect(&self.ctl, self.connection, &self.endpoint, self.at.clone(), reference)
            .await
            .map_err(Failure::Local)?;
        let mut counted = 0;
        let sent = send_content(conn, item, |content| {
            let more = content - counted;
            counted = content;
            if more > 0 {
                self.progress.send_modify(|p| p.done += more);
            }
        });
        let (mut tx, mut rx) = sent.await.map_err(|e| match e.downcast::<EndedEarly>() {
            Ok(EndedEarly(closed)) => self.ended(closed),
            Err(e) => Failure::Local(e),
        })?;
        // Waiting here for the other streams to close would deadlock: Rex holds them until it has this item.
        if self.unsent.fetch_sub(1, Ordering::Relaxed) == 1 {
            if !self.commit.begin() {
                return Err(Failure::Local(anyhow!("cancelled before the last end message")));
            }
            self.committed.notify_one();
            self.progress.send_modify(|p| p.phase = Phase::Finishing);
        }
        let closed = tokio::select! {
            sent = tx.send(Message::binary(Vec::new())) => match sent {
                Ok(()) => next_close(&mut rx).await,
                Err(e) => Closed::Lost(None, e.to_string()),
            },
            closed = next_close(&mut rx) => closed,
        };
        match closed {
            Closed::Normal => Ok(()),
            closed => Err(self.ended(closed)),
        }
    }

    /// What a close other than success says about the whole drop.
    fn ended(&self, closed: Closed) -> Failure {
        let code = match &closed {
            Closed::Normal => None,
            Closed::Failed(code, _) => Some(*code),
            Closed::Lost(code, _) => *code,
        };
        match code {
            // Rex broke the drop off itself, whatever had been sent.
            Some(4006) => Failure::Stopped,
            _ if self.commit.started() => Failure::Unknown(closed.to_string()),
            Some(4000) => Failure::PaneClosed,
            _ => Failure::Stopped,
        }
    }
}

async fn connect(
    ctl: &Control,
    connection: u64,
    endpoint: &str,
    mut payload: Value,
    reference: &str,
) -> Result<DataConn> {
    payload["data_ref_id"] = json!(reference);
    payload["subprotocol"] = json!(BYTES_SUBPROTOCOL);
    let reply = ctl.call_on_connection(connection, "data.connect", payload).await?;
    let Some(ticket) = reply["ticket"].as_str() else { bail!("data.connect returned no ticket") };
    DataConn::open_limited_at(ctl.data_endpoint(endpoint), ticket, BYTES_SUBPROTOCOL, MESSAGE).await
}

fn no_answer(within: Duration) -> String {
    format!("no answer within {}s", within.as_secs())
}

#[cfg(test)]
mod tests;
