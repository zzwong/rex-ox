use std::{sync::atomic::Ordering, time::Duration};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::{sync::oneshot, time::Instant};
use tokio_tungstenite::tungstenite::Message;

use super::{
    Control, Outgoing, Pending, PendingAnswer, PendingReply, ProgramResumeAnswer, Reply,
    error::{CreationRefused, NotSubmitted, ReplyLost, RequestTooLarge, RpcFailure, Unanswered},
};
use crate::program_resume;

/// How long a request waits for its answer unless [`SLOW_METHODS`] names
/// it. A server that has stopped answering is found by the keepalive, but
/// one that ignores a single request would otherwise hold its caller
/// forever. The slowest of the remaining methods by the server's own
/// limits is `server.tailscale.*`, which fails when Tailscale doesn't
/// accept it within 10 s; the rest answer once their work is done.
pub(super) const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// Methods the server may legitimately take longer than [`ANSWER_WITHIN`]
/// to answer, and how long to wait for each.
const SLOW_METHODS: &[(&str, Duration)] = &[
    // An init.lua action runs for up to 30 s, not counting the time a
    // rex.ui question it asks waits for its answer, which is up to an hour.
    // This allows one question, and the default's margin on top.
    ("client.action", Duration::from_secs(30 + 3600 + ANSWER_WITHIN.as_secs())),
    // server.pairing.open can spend up to 30 s bringing pairing online, so it
    // gets that time plus the default's margin.
    ("server.pairing.open", Duration::from_secs(30 + ANSWER_WITHIN.as_secs())),
];

/// Only the original response proves when an undoable close finished. An
/// unrelated read can overtake it, even on the same control connection.
pub struct LateClose {
    _waiter: Waiter,
    reply: oneshot::Receiver<Result<Reply>>,
}

impl LateClose {
    /// A disconnect leaves the outcome unknown, not refused.
    pub async fn accepted(self) -> Option<bool> {
        self.reply.await.ok().map(|result| result.is_ok())
    }
}

struct Waiter {
    id: String,
    pending: Pending,
}

impl Waiter {
    fn withdraw(&self) -> bool {
        self.pending.lock().unwrap().remove(&self.id).is_some()
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        // Dropping interest in a reply cannot take the request off the wire.
        self.withdraw();
    }
}

impl Control {
    /// Starts one deliberate, connection-pinned lookup. There is no lookup on
    /// older revisions and no retry. Only decoded details can leave ingress.
    pub fn request_program_resume(
        &self,
        connection: u64,
        session: &str,
        block: &str,
    ) -> Option<impl Future<Output = Option<program_resume::Details>> + Send + use<>> {
        let revision = self.info_on_connection(connection).ok()?.revision;
        if revision < program_resume::MIN_REVISION || self.program_resume_details_refused(connection) {
            return None;
        }
        let method = program_resume::METHOD;
        let deadline = Instant::now() + self.deadline(method);
        let (sender, receiver) = oneshot::channel();
        let waiter = self
            .start(
                method,
                json!({"session_id": session, "block_id": block, "args": {}}),
                Some(PendingAnswer::ProgramResume { revision, sender }),
                Some(connection),
                None,
            )
            .map(|id| Waiter { id, pending: self.pending.clone() });
        let model = self.program_resume.clone();
        Some(async move {
            let _waiter = waiter.ok()?;
            let result = tokio::time::timeout_at(deadline, receiver).await.ok()?.ok()?;
            // A ready response can win a timeout poll after the deadline.
            if Instant::now() >= deadline {
                return None;
            }
            match result {
                ProgramResumeAnswer::Details(details) => Some(details),
                ProgramResumeAnswer::MethodUnavailable => {
                    // Other refusals can apply to just this pane.
                    model.refuse_details(connection);
                    None
                }
                ProgramResumeAnswer::Unavailable => None,
            }
        })
    }

    /// Calls `method` and waits for its answer up to the method's deadline.
    /// Past it the call fails with [`Unanswered`]. It isn't sent again,
    /// because it may still take effect.
    pub async fn call(&self, method: &str, payload: Value) -> Result<Value> {
        Ok(self.call_seq(method, payload).await?.0)
    }

    /// Like `call`, but never sends on a different connection generation.
    /// Use this when a mutation relies on state established on that socket.
    pub async fn call_on_connection(&self, connection: u64, method: &str, payload: Value) -> Result<Value> {
        Ok(self.call_seq_on_connection(connection, method, payload).await?.0)
    }

    pub(crate) fn request_creation(
        &self,
        connection: u64,
        method: &'static str,
        mut payload: Value,
        key: Option<String>,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        let reply: Result<_> = (|| {
            let info = self.info_on_connection(connection)?;
            if info.revision >= 26 {
                payload["idempotency_key"] = key.context("missing creation key")?.into();
            }
            Ok(self.request_on_connection(connection, method, payload))
        })();
        async move {
            reply?.await.map_err(|error| match error.downcast::<RpcFailure>() {
                Ok(failure) => CreationRefused(failure).into(),
                Err(error) => error,
            })
        }
    }

    /// Like `call_on_connection`, with the response's event sequence number.
    pub async fn call_seq_on_connection(&self, connection: u64, method: &str, payload: Value) -> Result<(Value, u64)> {
        self.call_seq_on_connection_within(connection, method, payload, self.deadline(method)).await
    }

    /// Like `call_seq_on_connection`, with a caller-supplied deadline.
    pub async fn call_seq_on_connection_within(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
        within: Duration,
    ) -> Result<(Value, u64)> {
        self.answer(method, payload, within, Some(connection), None).await
    }

    /// Like `call`, waiting up to `within` instead of the method's deadline.
    pub async fn call_within(&self, method: &str, payload: Value, within: Duration) -> Result<Value> {
        Ok(self.answer(method, payload, within, None, None).await?.0)
    }

    /// Like `call`, with the response's `seq`: events at or below it are
    /// already in the result.
    pub async fn call_seq(&self, method: &str, payload: Value) -> Result<(Value, u64)> {
        self.answer(method, payload, self.deadline(method), None, None).await
    }

    /// Like `call`, but the request is sent before this returns, so it
    /// keeps its place among requests sent after it; only the answer is
    /// awaited.
    pub fn request(&self, method: &str, payload: Value) -> impl Future<Output = Result<Value>> + Send + use<> {
        let reply = self.answer(method, payload, self.deadline(method), None, None);
        async move { Ok(reply.await?.0) }
    }

    /// Like `request`, but never sends on a different connection generation.
    pub fn request_on_connection(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        self.request_on_connection_with_dispatch(connection, method, payload, None)
    }

    /// Report the ordinary deadline to the caller, but let it keep observing
    /// the same close for undo expiry without blocking other workspace work.
    pub fn request_undoable_close(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
    ) -> impl Future<Output = (Result<Value>, Option<LateClose>)> + Send + use<> {
        let (tx, mut rx) = oneshot::channel();
        let waiter = self
            .start(method, payload, Some(PendingAnswer::Generic(tx)), Some(connection), None)
            .map(|id| Waiter { id, pending: self.pending.clone() });
        let method = method.to_owned();
        let within = self.deadline(&method);
        async move {
            let waiter = match waiter {
                Ok(waiter) => waiter,
                Err(error) => return (Err(error), None),
            };
            match tokio::time::timeout(within, &mut rx).await {
                Ok(Ok(reply)) => (reply.map(|(value, _)| value), None),
                Ok(Err(_)) => (Err(ReplyLost { method }.into()), None),
                Err(_) => (Err(Unanswered { waited: within }.into()), Some(LateClose { _waiter: waiter, reply: rx })),
            }
        }
    }

    /// Notify the caller only after the request has been written to the socket.
    pub(crate) fn request_on_connection_with_dispatch(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        let reply = self.answer(method, payload, self.deadline(method), Some(connection), dispatched);
        async move { Ok(reply.await?.0) }
    }

    fn deadline(&self, method: &str) -> Duration {
        SLOW_METHODS.iter().find(|(m, _)| *m == method).map_or(self.answer_within, |&(_, d)| d)
    }

    /// Sends the request at once and returns the wait for its answer.
    fn answer(
        &self,
        method: &str,
        payload: Value,
        within: Duration,
        connection: Option<u64>,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> impl Future<Output = Result<Reply>> + Send + use<> {
        let (tx, mut rx) = oneshot::channel();
        let waiter = self
            .start(method, payload, Some(PendingAnswer::Generic(tx)), connection, dispatched)
            .map(|id| Waiter { id, pending: self.pending.clone() });
        let method = method.to_owned();
        async move {
            let waiter = waiter?;
            let lost = || anyhow::Error::new(ReplyLost { method });
            if let Ok(reply) = tokio::time::timeout(within, &mut rx).await {
                return reply.map_err(|_| lost())?;
            }
            // With its waiter gone, a late answer is dropped like one for an id
            // this side never sent.
            if !waiter.withdraw() {
                // The supervisor took it as time ran out, with its answer or
                // with the connection.
                return rx.await.map_err(|_| lost())?;
            }
            Err(Unanswered { waited: within }.into())
        }
    }

    /// Sends a request whose result nobody waits for, in send order with
    /// other requests on this connection.
    pub fn send(&self, method: &str, payload: Value) {
        // With no waiter registered, its answer is dropped on arrival, and
        // one that never comes leaves nothing behind.
        let _ = self.start(method, payload, None, None, None);
    }

    pub(crate) fn send_on_connection(&self, connection: u64, method: &str, payload: Value) {
        let _ = self.start(method, payload, None, Some(connection), None);
    }

    fn start(
        &self,
        method: &str,
        payload: Value,
        waiter: Option<PendingAnswer>,
        connection: Option<u64>,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> Result<String> {
        if program_resume::is_details_request(method, &payload)
            && !(method == program_resume::METHOD && matches!(waiter, Some(PendingAnswer::ProgramResume { .. })))
        {
            return Err(NotSubmitted(program_resume::LOOKUP_REFUSAL.into()).into());
        }
        // A request queued while disconnected would run after the client
        // has read the state again, against a state it never saw.
        let target = {
            // Reconnect publishes the generation and its limit while `up` is false.
            let up = self.up.borrow();
            if !*up {
                return Err(NotSubmitted(format!("{method}: not connected to the Rex server")).into());
            }
            let current = self.connection();
            if connection.is_some_and(|expected| expected != current) {
                return Err(NotSubmitted(format!("{method}: connection changed")).into());
            }
            (current, self.info.borrow().max_message_bytes)
        };
        self.enqueue(target, method, payload, waiter, dispatched)
    }

    pub(super) fn enqueue(
        &self,
        (connection, limit): (u64, usize),
        method: &str,
        payload: Value,
        waiter: Option<PendingAnswer>,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> Result<String> {
        let id = format!("req-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let message = encode_request(&id, method, payload, limit)?;
        if let Some(tx) = waiter {
            self.pending.lock().unwrap().insert(id.clone(), PendingReply { answer: tx, unsent: true });
        }
        if self.out.send(Outgoing::Request { id: id.clone(), message, connection, dispatched }).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(NotSubmitted("control connection closed".into()).into());
        }
        Ok(id)
    }
}

pub(super) fn encode_request(id: &str, method: &str, payload: Value, limit: usize) -> Result<Message, RequestTooLarge> {
    let text = json!({"type": "request", "id": id, "method": method, "payload": payload}).to_string();
    let bytes = text.len();
    if bytes > limit {
        return Err(RequestTooLarge { bytes, limit });
    }
    Ok(Message::text(text))
}
