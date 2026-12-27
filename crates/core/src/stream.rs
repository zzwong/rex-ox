//! Keeps one block's terminal stream flowing. A dropped connection is
//! resumed where it stopped, and a stream the server ends early is started
//! over, so a pane shows an error only when its stream is really gone.

use std::{future::Future, time::Duration};

use anyhow::{Context, Result};
use serde_json::json;
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until, timeout_at},
};

use crate::{
    control::Control,
    data::{DataConn, End, Rejected, TERMINAL_SUBPROTOCOL},
};

pub enum DataMsg {
    /// A new stream began. Its first bytes are a snapshot, so whatever the
    /// pane showed before is replaced.
    Open {
        block: String,
        nonce: u64,
    },
    Chunk {
        block: String,
        bytes: Vec<u8>,
    },
    Closed {
        block: String,
        why: String,
    },
}

/// A message from one subscription, across its transport resumes and fresh snapshots.
pub struct QueuedData {
    pub generation: u64,
    pub message: DataMsg,
}

const MAX_QUEUED_CHUNK: usize = 16 * 1024;
const QUEUE_CAPACITY: usize = 128;

/// The shared inbox holds at most 2 MiB of terminal payload. A stream can also
/// hold the one WebSocket message it is delivering to the inbox.
pub fn bounded_channel() -> (mpsc::Sender<QueuedData>, mpsc::Receiver<QueuedData>) {
    mpsc::channel(QUEUE_CAPACITY)
}

/// Decisions made by a terminal stream supervisor. Peer data never enters the observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPhase {
    TransportSilent,
    LinkDropped,
    ResumeAttempted,
    Resumed,
    ResumeRefused,
    ResumeWindowElapsed,
    SnapshotOpened,
    GuestOpened,
    GuestFallback,
    SnapshotRefused,
    RestartRequested,
    WaitingForControl,
    RetryScheduled { delay_ms: u16 },
    Ended,
}

pub type Observer = Box<dyn Fn(StreamPhase) + Send + Sync>;

/// Fresh starts allowed without any output in between, so a block whose
/// stream fails at once doesn't spin.
const MAX_RESTARTS: u32 = 5;

/// Dropping the returned sender ends the stream.
pub fn spawn(
    ctl: Control,
    server: String,
    session: String,
    block: String,
    tx: mpsc::UnboundedSender<DataMsg>,
) -> watch::Sender<()> {
    spawn_observed(ctl, server, session, block, tx, None)
}

/// Like `spawn`, with a synchronous observer for lifecycle decisions only.
pub fn spawn_observed(
    ctl: Control,
    server: String,
    session: String,
    block: String,
    tx: mpsc::UnboundedSender<DataMsg>,
    observer: Option<Observer>,
) -> watch::Sender<()> {
    spawn_with_sink(ctl, server, session, block, move |msg| tx.send(msg).ok(), observer)
}

/// Lets a caller attach its own stream identity to each message. Returning
/// `None` from the sink stops delivery.
pub fn spawn_with_sink(
    ctl: Control,
    server: String,
    session: String,
    block: String,
    sink: impl Fn(DataMsg) -> Option<()> + Send + Sync + 'static,
    observer: Option<Observer>,
) -> watch::Sender<()> {
    spawn_routed(ctl, server, session, block, sink, observer, None)
}

/// A single admission attempt for this block, returning its control epoch and upgraded socket.
pub type GuestDial = std::pin::Pin<Box<dyn Future<Output = Option<(u64, tokio::net::UnixStream)>> + Send>>;

pub fn spawn_routed(
    ctl: Control,
    server: String,
    session: String,
    block: String,
    sink: impl Fn(DataMsg) -> Option<()> + Send + Sync + 'static,
    observer: Option<Observer>,
    guest: Option<GuestDial>,
) -> watch::Sender<()> {
    start(ctl, server, session, block, Delivery::Sink(Box::new(sink)), observer, guest)
}

/// Follows a pane with backpressure on its data socket while the inbox is full.
/// Dropping the returned sender cancels the stream even while it waits for space.
pub fn spawn_bounded(
    ctl: Control,
    server: String,
    session: String,
    block: String,
    generation: u64,
    tx: mpsc::Sender<QueuedData>,
) -> watch::Sender<()> {
    start(ctl, server, session, block, Delivery::Bounded { generation, tx }, None, None)
}

enum Delivery {
    Sink(Box<dyn Fn(DataMsg) -> Option<()> + Send + Sync>),
    Bounded { generation: u64, tx: mpsc::Sender<QueuedData> },
}

fn start(
    ctl: Control,
    server: String,
    session: String,
    block: String,
    delivery: Delivery,
    observer: Option<Observer>,
    guest: Option<GuestDial>,
) -> watch::Sender<()> {
    let (cancel_tx, cancel) = watch::channel(());
    tokio::spawn(async move {
        let mut s = Stream { ctl, server, session, block, delivery, cancel, observer };
        if let Some(why) = s.follow(guest).await {
            s.observe(StreamPhase::Ended);
            let _ = s.send(DataMsg::Closed { block: s.block.clone(), why }).await;
        }
    });
    cancel_tx
}

struct Stream {
    ctl: Control,
    server: String,
    session: String,
    block: String,
    delivery: Delivery,
    cancel: watch::Receiver<()>,
    observer: Option<Observer>,
}

impl Stream {
    /// Runs until the stream ends for good. Returns why, or `None` when it
    /// was cancelled.
    async fn follow(&mut self, mut guest: Option<GuestDial>) -> Option<String> {
        let mut restarts = 0;
        loop {
            let (mut dc, direct) = match self.until_cancelled(self.open(guest.take())).await? {
                Ok(dc) => dc,
                Err(e) => {
                    if e.downcast_ref::<Rejected>().is_some() {
                        self.observe(StreamPhase::SnapshotRefused);
                    }
                    // A ticket comes over the control connection, so nothing can
                    // start while it's down, and waiting isn't a failed start.
                    if !self.ctl.is_up() {
                        self.observe(StreamPhase::WaitingForControl);
                        self.until_cancelled(self.ctl.wait_up()).await?;
                        continue;
                    }
                    restarts += 1;
                    if restarts > MAX_RESTARTS {
                        return Some(format!("{e:#}"));
                    }
                    self.retry(backoff(restarts)).await?;
                    continue;
                }
            };
            self.observe(if direct.is_some() { StreamPhase::GuestOpened } else { StreamPhase::SnapshotOpened });
            let nonce = dc.welcome.nonce;
            if self.deliver(&mut dc, DataMsg::Open { block: self.block.clone(), nonce }).await.is_none() {
                dc.close().await;
                return None;
            }
            // The resume count covers this stream only, across its connections.
            let mut received: u64 = 0;
            let end = loop {
                let next = if let Some(epoch) = direct {
                    tokio::select! {
                        biased;
                        _ = self.ctl.wait_for_client_replacement(epoch) => {
                            self.observe(StreamPhase::GuestFallback);
                            dc.close().await;
                            break "guest admission ended".to_owned();
                        }
                        chunk = self.until_cancelled(dc.next_chunk()) => chunk,
                    }
                } else {
                    self.until_cancelled(dc.next_chunk()).await
                };
                let Some(next) = next else {
                    dc.close().await;
                    return None;
                };
                match next {
                    Ok(bytes) => {
                        restarts = 0;
                        let len = bytes.len() as u64;
                        if self.deliver(&mut dc, DataMsg::Chunk { block: self.block.clone(), bytes }).await.is_none() {
                            dc.close().await;
                            return None;
                        }
                        received += len;
                    }
                    Err(end @ (End::Silent | End::Dropped(_))) => {
                        self.observe(if end == End::Silent {
                            StreamPhase::TransportSilent
                        } else {
                            StreamPhase::LinkDropped
                        });
                        // A guest resume token must never go to the workspace endpoint.
                        if direct.is_some() {
                            self.observe(StreamPhase::GuestFallback);
                            break end.reason();
                        }
                        let (token, window) = (dc.welcome.token, dc.welcome.resume_window_ms);
                        match self.until_cancelled(self.resume(token, received, window)).await? {
                            Some(resumed) => dc = resumed,
                            None => break end.reason(),
                        }
                    }
                    Err(End::Restart(why)) => {
                        self.observe(StreamPhase::RestartRequested);
                        break why;
                    }
                    Err(End::Complete) => return Some("stream ended".into()),
                    Err(End::Finished(why)) => return Some(why),
                }
            };
            restarts += 1;
            if restarts > MAX_RESTARTS {
                return Some(end);
            }
            self.retry(backoff(restarts)).await?;
        }
    }

    async fn open(&self, guest: Option<GuestDial>) -> Result<(DataConn, Option<u64>)> {
        if let Some(dial) = guest {
            let connect = async {
                let (epoch, socket) = dial.await?;
                let ws = crate::server::guest_terminal(socket).await.ok()?;
                Some((epoch, ws))
            };
            if let Ok(Some((epoch, ws))) = tokio::time::timeout(Duration::from_secs(5), connect).await {
                let ticket = self
                    .ctl
                    .call_on_connection(epoch, "data.connect", ticket_request(&self.session, &self.block))
                    .await?;
                let ticket = ticket["ticket"].as_str().context("data.connect returned no ticket")?;
                if self.ctl.info_on_connection(epoch).is_ok()
                    && let Ok(dc) = DataConn::guest(ws, ticket).await
                    && self.ctl.info_on_connection(epoch).is_ok()
                {
                    return Ok((dc, Some(epoch)));
                }
            }
            self.observe(StreamPhase::GuestFallback);
        }
        // The guest may already have consumed its ticket, even on a failed handshake.
        let ticket = self.ctl.call("data.connect", ticket_request(&self.session, &self.block)).await?;
        let ticket = ticket["ticket"].as_str().context("data.connect returned no ticket")?;
        Ok((DataConn::open_at(self.ctl.data_endpoint(&self.server), ticket, TERMINAL_SUBPROTOCOL).await?, None))
    }

    /// Tries RESUME until the server's resume window runs out. `None` means
    /// start over.
    async fn resume(&self, token: [u8; 16], received: u64, window_ms: u32) -> Option<DataConn> {
        let deadline = Instant::now() + Duration::from_millis(window_ms.into());
        let mut attempt = 0;
        while Instant::now() < deadline {
            self.observe(StreamPhase::ResumeAttempted);
            let endpoint = self.ctl.data_endpoint(&self.server);
            match timeout_at(deadline, DataConn::resume_at(endpoint, &token, received)).await {
                Err(_) => break,
                Ok(Ok(dc)) => {
                    self.observe(StreamPhase::Resumed);
                    return Some(dc);
                }
                // A refusal is final for this token; only a new ticket helps.
                Ok(Err(e)) if e.downcast_ref::<Rejected>().is_some() => {
                    self.observe(StreamPhase::ResumeRefused);
                    return None;
                }
                Ok(Err(_)) => {
                    attempt += 1;
                    let delay = backoff(attempt);
                    let retry_at = Instant::now() + delay;
                    if retry_at < deadline {
                        self.observe_retry(delay);
                    }
                    sleep_until(retry_at.min(deadline)).await;
                }
            }
        }
        if window_ms > 0 {
            self.observe(StreamPhase::ResumeWindowElapsed);
        }
        None
    }

    fn observe(&self, phase: StreamPhase) {
        if let Some(observer) = &self.observer {
            observer(phase);
        }
    }

    fn observe_retry(&self, delay: Duration) {
        // All delays come from backoff and are at most five seconds.
        self.observe(StreamPhase::RetryScheduled { delay_ms: delay.as_millis() as u16 });
    }

    async fn retry(&self, delay: Duration) -> Option<()> {
        self.observe_retry(delay);
        self.until_cancelled(tokio::time::sleep(delay)).await
    }

    async fn deliver(&self, dc: &mut DataConn, msg: DataMsg) -> Option<()> {
        let started = matches!(self.delivery, Delivery::Bounded { .. }).then(Instant::now);
        self.send(msg).await?;
        if let Some(started) = started {
            dc.defer_silence_check(started.elapsed());
        }
        Some(())
    }

    async fn send(&self, msg: DataMsg) -> Option<()> {
        let (generation, tx) = match &self.delivery {
            Delivery::Sink(sink) => return sink(msg),
            Delivery::Bounded { generation, tx } => (*generation, tx),
        };
        let send = |message| tx.send(QueuedData { generation, message });
        let mut cancel = self.cancel.clone();
        tokio::select! {
            biased;
            _ = cancel.changed() => None,
            result = async {
                match msg {
                    DataMsg::Chunk { block, bytes } if bytes.len() > MAX_QUEUED_CHUNK => {
                        for part in bytes.chunks(MAX_QUEUED_CHUNK) {
                            send(DataMsg::Chunk { block: block.clone(), bytes: part.to_vec() }).await.ok()?;
                        }
                        Some(())
                    }
                    msg => send(msg).await.ok(),
                }
            } => result,
        }
    }

    async fn until_cancelled<F: Future>(&self, f: F) -> Option<F::Output> {
        let mut cancel = self.cancel.clone();
        tokio::select! {
            v = f => Some(v),
            // Errs once the sender is dropped, which is the only signal sent.
            _ = cancel.changed() => None,
        }
    }
}

fn ticket_request(session: &str, block: &str) -> serde_json::Value {
    json!({"session_id":session,"block_id":block,"data_ref_id":"terminal","subprotocol":TERMINAL_SUBPROTOCOL})
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(250u64 << attempt.min(5)).min(Duration::from_secs(5))
}

#[cfg(test)]
mod tests;
