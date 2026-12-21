use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};
use tokio_tungstenite::tungstenite::{Message, protocol::CloseFrame};

use super::{
    AttachedEndpoint, ConnectionInfo, ConnectionPeer, DevicePolicyStop, Disconnect, Event, Outgoing, Pending,
    PendingAnswer, ProgramResumeAnswer,
    error::{RpcFailure, is_missing_method_code},
    handshake::{CompatibilityError, Role, handshake},
};
use crate::{
    program_resume,
    server::{self, Ws},
};

/// The server pings every 120 seconds, but waits minutes to give up on a
/// silent client. Pinging more often lets this side notice a dead network
/// while the server still holds the client for a reconnect.
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENT_LIMIT: Duration = Duration::from_secs(50);

/// A local server that stays unreachable this long has stopped, rather than
/// restarting, and won't be back for this client.
pub(crate) const LOCAL_GIVE_UP: Duration = Duration::from_secs(60);

fn describe(frame: Option<&CloseFrame>) -> String {
    match frame {
        Some(f) if !f.reason.is_empty() => format!("{} ({})", f.reason, u16::from(f.code)),
        Some(f) => format!("status {}", u16::from(f.code)),
        None => "no close status".into(),
    }
}

pub(super) enum Ended {
    /// This side closed the connection.
    Closed,
    /// The connection broke, or the server closed it in a way that asks for
    /// a reconnect.
    Dropped(String),
    /// The server closed the connection for a reason a reconnect won't fix.
    Final(String),
    /// Policy revoked this connection, so retrying cannot resume it.
    DevicePolicy,
}

pub(super) fn classify_close(frame: Option<&CloseFrame>) -> Ended {
    if DevicePolicyStop::matches(frame) {
        return Ended::DevicePolicy;
    }
    match frame.map(|f| u16::from(f.code)) {
        // Reconnecting can recover transport failures, restarts and event backlogs.
        None | Some(1001 | 1006 | 1008 | 1011 | 1012 | 1013) => Ended::Dropped(describe(frame)),
        Some(_) => Ended::Final(describe(frame)),
    }
}

pub(super) struct Supervisor {
    pub(super) role: Role,
    pub(super) endpoint: Arc<AttachedEndpoint>,
    pub(super) name: String,
    pub(super) label: Option<String>,
    pub(super) token: Option<String>,
    pub(super) info: watch::Sender<ConnectionInfo>,
    pub(super) peer: watch::Sender<(u64, ConnectionPeer)>,
    pub(super) out: mpsc::UnboundedReceiver<Outgoing>,
    pub(super) pending: Pending,
    pub(super) events: mpsc::UnboundedSender<Event>,
    pub(super) up: watch::Sender<bool>,
    pub(super) connections: Arc<AtomicU64>,
    pub(super) program_resume: program_resume::Model,
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.out.close();
        self.up.send_if_modified(std::mem::take);
        self.disconnect_pending();
        self.program_resume.retire();
    }
}

impl Supervisor {
    fn disconnect_pending(&self) {
        for (_, pending) in self.pending.lock().unwrap().drain() {
            pending.disconnect();
        }
    }

    fn finish(&mut self, reason: Disconnect) {
        // A submitter may already have passed the live check.
        self.out.close();
        self.disconnect_pending();
        let _ = self.events.send(Event::Gone(reason));
    }

    pub(super) async fn run(mut self, mut ws: Ws) {
        loop {
            let ended = self.serve(ws).await;
            self.up.send_replace(false);
            self.program_resume.disconnect();
            let why = match ended {
                Ended::Closed => return,
                Ended::Final(why) => {
                    self.finish(format!("the Rex server closed the connection: {why}").into());
                    return;
                }
                Ended::DevicePolicy => {
                    self.finish(Disconnect::DevicePolicy);
                    return;
                }
                Ended::Dropped(why) => why,
            };
            if self.role == Role::App && self.peer.borrow().1.client_id.is_empty() && self.token.is_none() {
                // A connection without an identity cannot resume its attachments.
                self.finish("Lost the connection to Rex. Open the session again.".into());
                return;
            }
            self.disconnect_pending();
            let _ = self.events.send(Event::Lost(why));
            if self.role == Role::Observer {
                return;
            }
            match self.reconnect().await {
                Some(next) => ws = next,
                None => return,
            }
        }
    }

    async fn serve(&mut self, ws: Ws) -> Ended {
        let connection = self.connections.load(Ordering::Acquire);
        let (mut sink, mut stream) = ws.split();
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                m = self.out.recv() => match m {
                    None | Some(Outgoing::Close) => {
                        let _ = sink.send(Message::Close(None)).await;
                        return Ended::Closed;
                    }
                    Some(Outgoing::Request { id, message, connection: expected, dispatched }) => {
                        // The byte limit was checked for this generation, which can change before dispatch.
                        if expected != connection {
                            if let Some(pending) = self.pending.lock().unwrap().remove(&id) {
                                pending.disconnect();
                            }
                        } else {
                            if let Some(pending) = self.pending.lock().unwrap().get_mut(&id) {
                                pending.unsent = false;
                            }
                            if let Err(e) = sink.send(message).await {
                                return Ended::Dropped(e.to_string());
                            }
                            if let Some(receipt) = dispatched {
                                let _ = receipt.send(());
                            }
                        }
                    }
                },
                m = stream.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        heard = Instant::now();
                        self.dispatch(connection, t.as_str());
                    }
                    Some(Ok(Message::Close(f))) => return classify_close(f.as_ref()),
                    Some(Ok(_)) => heard = Instant::now(),
                    Some(Err(e)) => return Ended::Dropped(e.to_string()),
                    None => return Ended::Dropped("the connection closed".into()),
                },
                _ = ping.tick() => {
                    // After a laptop sleeps, this is the first thing to run,
                    // and the silence spans the whole sleep.
                    if heard.elapsed() > SILENT_LIMIT {
                        return Ended::Dropped("the server stopped answering".into());
                    }
                    if let Err(e) = sink.send(Message::Ping(Default::default())).await {
                        return Ended::Dropped(e.to_string());
                    }
                }
            }
        }
    }

    fn dispatch(&self, connection: u64, text: &str) {
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return };
        match v["type"].as_str() {
            Some("response") => {
                let id = v["id"].as_str().unwrap_or_default();
                let waiter = self.pending.lock().unwrap().remove(id);
                if let Some(w) = waiter {
                    let error = v.get("error").filter(|e| !e.is_null());
                    match w.answer {
                        PendingAnswer::Generic(sender) => {
                            let reply = match error {
                                Some(err) => Err(RpcFailure::parse(err).into()),
                                None => {
                                    let mut payload = v["payload"].take();
                                    crate::block_view::stamp_rows(&mut payload, self.info.borrow().revision);
                                    Ok((payload, v["seq"].as_u64().unwrap_or(0)))
                                }
                            };
                            let _ = sender.send(reply);
                        }
                        PendingAnswer::ProgramResume { revision, sender } => {
                            let reply = match error {
                                Some(err) if is_missing_method_code(err["code"].as_str()) => {
                                    ProgramResumeAnswer::MethodUnavailable
                                }
                                Some(_) => ProgramResumeAnswer::Unavailable,
                                None => program_resume::Details::decode(&v["payload"], revision)
                                    .map_or(ProgramResumeAnswer::Unavailable, ProgramResumeAnswer::Details),
                            };
                            drop(v);
                            let _ = sender.send(reply);
                        }
                    }
                }
            }
            Some("event") => {
                let seq = v["seq"].as_u64();
                let mut event = v["payload"].take();
                crate::block_view::stamp_rows(&mut event, self.info.borrow().revision);
                // Project at the shared ingress, before active-session and
                // observer handling can diverge. Views and terminal bytes do
                // not carry this state, even during attach or reconnect.
                if !self.program_resume.observe(connection, seq, &event) {
                    let _ = self.events.send(Event::Server {
                        connection,
                        seq: seq.unwrap_or(0),
                        event,
                        received_at: std::time::Instant::now(),
                    });
                }
            }
            _ => {}
        }
    }

    /// Connects again until it works. `None` means stop: this side closed,
    /// or a local server is gone.
    async fn reconnect(&mut self) -> Option<Ws> {
        let local = server::is_local(&self.endpoint.address);
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let wake = Instant::now() + backoff(attempt);
            let reconnect = async {
                tokio::time::sleep_until(wake).await;
                let endpoint = self.endpoint.dial();
                handshake(endpoint, &self.name, self.label.as_deref(), self.token.as_deref(), self.role).await
            };
            let closing = async {
                // Requests sent just before the loss cannot cross into the new connection.
                while let Some(Outgoing::Request { id, .. }) = self.out.recv().await {
                    if let Some(pending) = self.pending.lock().unwrap().remove(&id) {
                        pending.disconnect();
                    }
                }
            };
            let result = tokio::select! {
                biased;
                _ = closing => return None,
                result = reconnect => result,
            };
            match result {
                Ok((ws, welcome, mut peer, _)) => {
                    let connection = self.connections.fetch_add(1, Ordering::AcqRel) + 1;
                    {
                        let (_, previous) = &*self.peer.borrow();
                        let resumed =
                            welcome.resumed && !peer.client_id.is_empty() && previous.client_id == peer.client_id;
                        peer.server_client_since = if resumed { previous.server_client_since } else { connection };
                        let changed_pid = previous.local_pid.zip(peer.local_pid).is_some_and(|(a, b)| a != b);
                        peer.client_since = if resumed && self.token.is_some() && !changed_pid {
                            previous.client_since
                        } else {
                            connection
                        };
                    }
                    // Each welcome's token replaces the last, which stops working.
                    self.token = welcome.token;
                    self.info.send_replace(welcome.info);
                    self.peer.send_replace((connection, peer));
                    self.program_resume.connect(connection, welcome.info.revision);
                    let _ = self.up.send(true);
                    let _ = self.events.send(Event::Back { resumed: welcome.resumed, connection });
                    return Some(ws);
                }
                Err(e) if e.is::<DevicePolicyStop>() => {
                    self.finish(Disconnect::DevicePolicy);
                    return None;
                }
                Err(e) if e.is::<CompatibilityError>() => {
                    self.finish(e.to_string().into());
                    return None;
                }
                Err(e) if local && started.elapsed() > LOCAL_GIVE_UP => {
                    self.finish(format!("lost the Rex server: {e:#}").into());
                    return None;
                }
                Err(_) => attempt += 1,
            }
        }
    }
}

pub(super) fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(250 << attempt.min(5)).min(Duration::from_secs(5))
}
