//! The accepted handshake belongs to this endpoint and its control handle.
//! A live welcome, an accepted session view and a successful paint are separate milestones.

use rex_core::{
    control::Control,
    view::{Announced, SessionView, refresh},
};
use serde_json::Value;

pub(super) struct AcceptedAttachment {
    endpoint: String,
    control: Control,
    generation: u64,
    offline: Option<String>,
    session: String,
    view: Value,
    view_connection: Option<u64>,
    announced: Announced,
    refresh: refresh::Refresh,
    reopen_failed: bool,
    closed: bool,
}

#[derive(PartialEq, Eq)]
pub(super) enum Recovery {
    Closed,
    RefreshView,
    Reattach,
}

pub(super) enum ViewDecision {
    Ignore,
    Deferred,
    Apply(ViewUpdate),
}

/// A checked incoming view. App consumes this in the same dispatch, after
/// retiring targets against the incoming layout but before any new effects.
pub(super) struct ViewUpdate {
    connection: u64,
    view: Value,
    recovered: bool,
    layout_changed: bool,
    reread: bool,
}

impl ViewUpdate {
    pub(super) fn raw_view(&self) -> &Value {
        &self.view
    }

    pub(super) fn layout_changed(&self) -> bool {
        self.layout_changed
    }
}

pub(super) struct ViewEffects {
    pub(super) recovered: bool,
    pub(super) reread: bool,
}

pub(super) struct PreviousSession {
    pub(super) id: String,
    pub(super) closed: bool,
}

impl AcceptedAttachment {
    pub(super) fn from_attached(
        endpoint: String,
        control: Control,
        session: String,
        (generation, view): (u64, Value),
    ) -> Self {
        Self {
            endpoint,
            control,
            generation,
            offline: None,
            session,
            view,
            view_connection: Some(generation),
            announced: Announced::default(),
            refresh: Default::default(),
            reopen_failed: false,
            closed: false,
        }
    }

    pub(super) fn session(&self) -> &str {
        &self.session
    }

    pub(super) fn raw_view(&self) -> &Value {
        &self.view
    }

    pub(super) fn view(&self) -> SessionView<'_> {
        SessionView::of(&self.view)
    }

    pub(super) fn revision(&self) -> u64 {
        self.view().revision()
    }

    pub(super) fn accepted_on(&self, generation: u64) -> bool {
        self.view_connection == Some(generation)
    }

    pub(super) fn has_view_stamp(&self) -> bool {
        self.view_connection.is_some()
    }

    pub(super) fn live_view_connection(&self) -> Option<u64> {
        self.view_connection.filter(|&generation| self.accepts(generation))
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(super) fn reopen_failed(&self) -> bool {
        self.reopen_failed
    }

    pub(super) fn newer_announced(&self, session: &str, revision: u64) -> bool {
        self.announced.newer_than(session, revision)
    }

    pub(super) fn shown_has_newer_announcement(&self) -> bool {
        self.newer_announced(self.session(), self.revision())
    }

    pub(super) fn announced(&self) -> &Announced {
        &self.announced
    }

    /// Returns whether the shown session needs a refresh for this event.
    pub(super) fn note_change(&mut self, connection: u64, session: &str, revision: u64) -> bool {
        self.announced.note(session, revision);
        session == self.session && !self.closed && (!self.accepted_on(connection) || revision > self.revision())
    }

    pub(super) fn begin_refresh(&mut self) -> Option<refresh::Read> {
        self.refresh.begin(&self.session, &self.announced)
    }

    pub(super) fn finish_refresh(&mut self, reply: refresh::Reply) -> refresh::Outcome {
        self.refresh.finish(reply, &self.session, &self.announced)
    }

    pub(super) fn retry_stalled(&mut self) -> bool {
        self.refresh.retry_stalled()
    }

    pub(super) fn refresh_stalled(&self) -> bool {
        self.refresh.stalled()
    }

    pub(super) fn forget_destroyed(&mut self, session: &str) {
        self.announced.forget(session);
    }

    pub(super) fn view_reply_failed(&mut self, connection: u64) -> bool {
        if self.accepted_on(connection) {
            return false;
        }
        self.reopen_failed = true;
        true
    }

    pub(super) fn consider_view(&mut self, connection: u64, view: Value, navigation_pending: bool) -> ViewDecision {
        let arriving = SessionView::of(&view);
        let revision = self.revision();
        // A focus-history request can move server focus before it confirms the landing.
        if navigation_pending {
            if arriving.supersedes(&self.session, revision) {
                self.announced.note(&self.session, arriving.revision());
                return ViewDecision::Deferred;
            }
            return ViewDecision::Ignore;
        }
        let recovered = !self.accepted_on(connection);
        if !arriving.supersedes(&self.session, if recovered { 0 } else { revision }) {
            return ViewDecision::Ignore;
        }
        ViewDecision::Apply(ViewUpdate {
            connection,
            layout_changed: recovered || arriving.revision() != revision,
            reread: self.newer_announced(&self.session, arriving.revision()),
            recovered,
            view,
        })
    }

    pub(super) fn apply_view(&mut self, update: ViewUpdate) -> ViewEffects {
        let ViewUpdate { connection, view, recovered, reread, .. } = update;
        if !reread {
            self.refresh = Default::default();
        }
        self.view = view;
        self.view_connection = Some(connection);
        self.reopen_failed = false;
        ViewEffects { recovered, reread }
    }

    pub(super) fn show_opened(&mut self, connection: u64, session: String, view: Value) -> PreviousSession {
        self.refresh = Default::default();
        let id = std::mem::replace(&mut self.session, session);
        let closed = std::mem::take(&mut self.closed);
        self.view = view;
        self.view_connection = Some(connection);
        self.reopen_failed = false;
        PreviousSession { id, closed }
    }

    pub(super) fn close_shown(&mut self) {
        self.refresh = Default::default();
        self.closed = true;
        self.announced.forget(&self.session);
        self.view = Value::Null;
        self.view_connection = None;
    }

    pub(super) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(super) fn control(&self) -> &Control {
        &self.control
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn offline_reason(&self) -> Option<&str> {
        self.offline.as_deref()
    }

    pub(super) fn accepts(&self, generation: u64) -> bool {
        self.offline.is_none() && self.generation == generation && self.is_live(generation)
    }

    pub(super) fn lost(&mut self, why: String) {
        self.refresh = Default::default();
        self.offline = Some(why);
        self.view_connection = None;
        self.reopen_failed = false;
        self.announced = Announced::default();
    }

    fn recovery_for_back(&self, generation: u64, resumed: bool) -> Option<Recovery> {
        if !self.is_live(generation) {
            return None;
        }
        // A resume can belong to a fresh client whose first Back we skipped.
        Some(if self.closed {
            Recovery::Closed
        } else if resumed && self.control.same_client_on_connection(self.generation, generation) {
            Recovery::RefreshView
        } else {
            Recovery::Reattach
        })
    }

    fn is_live(&self, generation: u64) -> bool {
        self.control.connection() == generation && self.control.is_up()
    }
}

impl super::App {
    pub(super) fn accept_control_back(&mut self, generation: u64, resumed: bool) -> Option<Recovery> {
        let recovery = self.attachment.recovery_for_back(generation, resumed)?;
        // Forward retirement still needs the previously accepted generation.
        self.prepare_control_back(generation);
        self.attachment.generation = generation;
        self.attachment.offline = None;
        self.pane_hosts.reset(Some(generation));
        Some(recovery)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{
        test_peer::Peer,
        tests::{no_request, recovery_fixture},
        *,
    };

    // A Unix socket makes the fake server eligible for transfer cleanup.
    type UnixPeer = tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>;

    async fn accept_unix(listener: &tokio::net::UnixListener, resumed: bool) -> UnixPeer {
        use futures_util::SinkExt;
        use tokio_tungstenite::{
            accept_hdr_async,
            tungstenite::{
                Message,
                handshake::server::{Request, Response},
            },
        };
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut peer = accept_hdr_async(stream, |_: &Request, mut response: Response| {
            response.headers_mut().insert("Sec-WebSocket-Protocol", control::CONTROL_SUBPROTOCOL.parse().unwrap());
            Ok(response)
        })
        .await
        .unwrap();
        assert_eq!(next_unix(&mut peer).await["type"], "hello");
        peer.send(Message::text(
            json!({
                "type":"welcome", "protocol":control::CONTROL_SUBPROTOCOL,
                "api_revision":27, "api_server_revision":27,
                "client":{"id":"fixture", "resumed":resumed, "reconnect_token":"fixture-token"},
                "limits":{"max_message_bytes":1048576}
            })
            .to_string(),
        ))
        .await
        .unwrap();
        peer
    }

    async fn next_unix(peer: &mut UnixPeer) -> Value {
        use futures_util::StreamExt;
        let message = peer.next().await.unwrap().unwrap();
        serde_json::from_str(message.to_text().unwrap()).unwrap()
    }

    async fn answer_unix(peer: &mut UnixPeer, request: &Value, payload: Value) {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        peer.send(Message::text(json!({"type":"response", "id":request["id"], "payload":payload}).to_string()))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn transfer_cleanup_waits_for_an_accepted_view_not_just_a_live_transport_or_back() {
        use rex_core::fs_transfer::{self, FLAVOR, Target, TransferCommit};
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("rt-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let scratch = Scratch(dir);
        tokio::time::timeout(Duration::from_secs(5), async {
            let socket = scratch.0.join("s");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let endpoint = socket.to_str().unwrap();
            let (connected, mut first) = tokio::join!(Control::connect(endpoint), accept_unix(&listener, false));
            let (ctl, mut events) = connected.unwrap();
            let (data, _) = stream::bounded_channel();
            let (tx, mut msgs) = mpsc::unbounded_channel();
            let mut app =
                App::new(endpoint.into(), ctl.clone(), "s".into(), (1, json!({"revision":4})), (80, 24), data, tx);
            let commit = std::sync::Arc::<TransferCommit>::default();
            let job = tokio::spawn({
                let (commit, ctl, dir) = (commit.clone(), ctl.clone(), scratch.0.clone());
                async move {
                    fs_transfer::download_with_commit(
                        Target { ctl: &ctl, connection: 1, server: "", session: "s", working_dir: "/fixture" },
                        &["fixture".into()],
                        &dir,
                        "bundle",
                        commit,
                        |_| {},
                    )
                    .await
                }
            });
            for (method, payload) in [
                ("block_creator.list", json!({"creators":[{"flavors":[{"flavor":FLAVOR}]}]})),
                ("server.status", json!({"instance_id":"fixture-instance"})),
                ("session.new_block", json!({"block_id":"transfer"})),
            ] {
                let request = next_unix(&mut first).await;
                assert_eq!(request["method"], method);
                answer_unix(&mut first, &request, payload).await;
            }
            let begin = next_unix(&mut first).await;
            assert_eq!(begin["method"], "com.superlogical.fs.download_begin");
            drop(first);
            let mut second = accept_unix(&listener, true).await;
            assert!(job.await.unwrap().is_err());
            commit.block_cleanup().unwrap().wait().await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            let Some(control::Event::Back { connection: 2, resumed: true }) = events.recv().await else {
                panic!("expected Back");
            };
            let quiet = |result: Result<Value, tokio::time::error::Elapsed>| {
                assert!(result.is_err(), "cleanup before view acceptance: {result:?}");
            };
            quiet(tokio::time::timeout(Duration::from_millis(50), next_unix(&mut second)).await);
            app.on_lost(why);
            app.on_back(2, true);
            let view = next_unix(&mut second).await;
            assert_eq!(view["method"], "session.view");
            assert_eq!(view["payload"], json!({"session_id":"s"}));
            quiet(tokio::time::timeout(Duration::from_millis(50), next_unix(&mut second)).await);
            answer_unix(&mut second, &view, json!({"revision":4})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.display.displayed(), None);
            for (method, payload, reply) in [
                ("server.status", json!({}), json!({"instance_id":"fixture-instance"})),
                (
                    "session.list_blocks",
                    json!({"session_id":"s"}),
                    json!({"blocks":[{"block_id":"transfer", "flavor":FLAVOR, "placement":"detached"}]}),
                ),
                ("block.close", json!({"session_id":"s", "block_id":"transfer"}), json!({})),
            ] {
                let request = next_unix(&mut second).await;
                assert_eq!(request["method"], method);
                assert_eq!(request["payload"], payload);
                answer_unix(&mut second, &request, reply).await;
            }
            assert!(tokio::time::timeout(Duration::from_millis(50), next_unix(&mut second)).await.is_err());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn live_welcome_does_not_accept_actions_until_back() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut app, _, first, listener, mut events) = recovery_fixture().await;
            assert!(app.accepts(1));
            drop(first);
            let mut next = Peer::accept(&listener, 27, true).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            let Some(control::Event::Back { connection: 2, resumed: true }) = events.recv().await else {
                panic!("expected continuous resume");
            };
            assert_eq!(app.attachment.control().connection(), 2);
            assert!(app.attachment.control().is_up());
            for connection in [1, 2] {
                assert!(!app.accepts(connection));
                app.render_to(&mut Vec::new()).unwrap();
                app.submit_prompt(
                    PromptKind::NewSession { picker: 1, connection },
                    "premature".into(),
                    crate::input::InputTarget::NewSessionPrompt { picker: 1, connection },
                );
            }
            no_request(&mut next).await;

            app.on_lost(why);
            assert!(app.attachment.offline_reason().is_some());
            app.on_back(2, true);
            assert!(app.attachment.offline_reason().is_none());
            assert!(!app.accepts(1));
            assert!(app.accepts(2));
            assert!(!app.attachment.has_view_stamp());
            let request = next.next().await;
            assert_eq!(request["method"], "session.view");
            assert_eq!(request["payload"]["session_id"], "s");
            no_request(&mut next).await;
        })
        .await
        .unwrap();
    }
}
