//! Program copies are scoped to the pane on screen. User copies use the
//! same output path without a program source.

use std::{future::Future, pin::Pin};

use rex_core::clipboard::{Chunk, Read, Write};
use serde_json::Value;

use super::App;

#[derive(Default)]
pub(super) struct Clipboard {
    pub(super) painted_block: Option<String>,
    closed_block: Option<String>,
    generation: u64,
    pending: Option<Pending>,
}

struct Source {
    workspace: u64,
    connection: u64,
    session: String,
    block: String,
    generation: u64,
    host_focus_losses: u64,
}

struct Pending {
    source: Source,
    read: Read,
    reply: Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send>>,
}

impl Clipboard {
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(super) fn clear_view(&mut self) {
        self.cancel();
        self.painted_block = None;
        self.closed_block = None;
    }

    // Closing a pane revokes clipboard access immediately. It remains the
    // last visible input destination until the replacement frame is drawn.
    pub(super) fn last_visible_block(&self) -> Option<&str> {
        self.painted_block.as_deref().or(self.closed_block.as_deref())
    }

    pub(super) fn close_block(&mut self, block: &str) {
        if self.painted_block.as_deref() == Some(block) {
            self.closed_block = self.painted_block.take();
            self.cancel();
        }
    }

    pub(super) fn reopen_block(&mut self, block: &str) {
        if self.closed_block.as_deref() == Some(block) {
            // Undo can reuse the ID. Wait for the new stream to be painted before accepting copies.
            self.closed_block = None;
            self.painted_block.take_if(|painted| painted == block);
        }
    }

    pub(super) async fn next(&mut self) -> (u64, Option<Value>) {
        match &mut self.pending {
            Some(Pending { source, reply, .. }) => (source.generation, reply.await.ok()),
            None => std::future::pending().await,
        }
    }
}

impl App {
    fn clipboard_target(&self, connection: u64, block: &str) -> bool {
        self.accepts(connection)
            && self.attachment.accepted_on(connection)
            && self.display.displayed() == Some(connection)
            && self.clipboard.painted_block.as_deref() == Some(block)
            && self.clipboard.closed_block.as_deref() != Some(block)
            && self.active_window().and_then(|win| win["focused_block_id"].as_str()) == Some(block)
            && !self.attachment.shown_has_newer_announcement()
            && self.overlay.is_none()
            && self.host_picker.is_none()
            && self.copy_mode.is_none()
            && self.script_questions.open_stamp().is_none()
            && self.is_terminal(block)
    }

    fn clipboard_current(&self, source: &Source) -> bool {
        self.display.workspace() == source.workspace
            && self.attachment.session() == source.session
            && self.clipboard.generation == source.generation
            && self.clipboard_target(source.connection, &source.block)
            && self.display.clipboard_focus() == Some(source.host_focus_losses)
    }

    pub(super) fn cancel_ineligible_clipboard(&mut self) {
        if self.clipboard.pending.as_ref().is_some_and(|p| !self.clipboard_current(&p.source)) {
            self.clipboard.cancel();
        }
    }

    pub(super) fn on_clipboard_written<'a>(&mut self, connection: u64, event: &'a Value) -> Option<&'a str> {
        let block = event["block_id"].as_str()?;
        if !self.clipboard_target(connection, block) {
            return None;
        }
        let host_focus_losses = self.display.clipboard_focus()?;
        self.clipboard.cancel();
        self.clipboard.generation += 1;
        match Write::parse(&event["payload"])? {
            Write::Inline(text) => Some(text),
            Write::Read(read) => {
                let source = Source {
                    workspace: self.display.workspace(),
                    connection,
                    session: self.attachment.session().to_owned(),
                    block: block.to_owned(),
                    generation: self.clipboard.generation,
                    host_focus_losses,
                };
                self.request_clipboard_chunk(source, read);
                None
            }
        }
    }

    fn request_clipboard_chunk(&mut self, source: Source, read: Read) {
        let reply = self.attachment.control().request_on_connection(
            source.connection,
            "block.method",
            read.request(&source.session, &source.block),
        );
        self.clipboard.pending = Some(Pending { source, read, reply: Box::pin(reply) });
    }

    pub(super) fn on_clipboard_chunk(&mut self, generation: u64, reply: Option<Value>) -> Option<String> {
        // A queued control event can revoke this copy or start a newer one
        // between receiving the reply and processing it on the app task.
        if self.clipboard.pending.as_ref()?.source.generation != generation {
            return None;
        }
        let Pending { source, read, .. } = self.clipboard.pending.take()?;
        if !self.clipboard_current(&source) {
            return None;
        }
        match read.append(&reply?)? {
            Chunk::More(read) => {
                self.request_clipboard_chunk(source, read);
                None
            }
            Chunk::Complete(text) => Some(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write as _, time::Duration};

    use crossterm::event::Event;
    use rex_core::{
        control::{self, Control},
        stream::{self, DataMsg, QueuedData},
    };
    use serde_json::json;
    use tokio::{
        net::TcpListener,
        sync::{mpsc, watch},
        time::timeout,
    };

    use super::*;
    use crate::{
        app::{
            test_peer::Peer,
            tests::{answer_program_status, host_reader, no_request},
        },
        input::Input,
    };

    async fn fixture() -> (App, Peer, TcpListener, mpsc::UnboundedReceiver<control::Event>) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) =
            tokio::join!(Control::connect_as(&endpoint, "rex-tui"), Peer::accept(&listener, 27, false));
        let (ctl, events) = connected.unwrap();
        let (data_tx, _) = stream::bounded_channel();
        let (msg_tx, _) = mpsc::unbounded_channel();
        let view = json!({
            "session_id": "shown", "revision": 1, "active_window_id": "w",
            "windows": [{"window_id": "w", "focused_block_id": "front", "layers": [{
                "kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "front"}, "after": {"block_id": "back"}}}, "blocks": [
                    {"block_id": "front", "flavor": "com.superlogical.terminal.shell", "owner": "fixture"},
                    {"block_id": "back", "flavor": "com.superlogical.terminal.shell", "owner": "fixture"}
                ]
            }]}]
        });
        let mut app = App::new(endpoint, ctl, "shown".into(), (1, view), (80, 24), data_tx, msg_tx);
        for block in ["front", "back"] {
            app.terminals.ensure_terminal(block, true, |_| watch::channel(()).0);
        }
        app.render_to(&mut Vec::new()).unwrap();
        for block in ["front", "back"] {
            let resize = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(resize["method"], "block.method");
            assert_eq!(resize["payload"]["method"], "resize");
            assert_eq!(resize["payload"]["block_id"], block);
            peer.answer(&resize, json!({})).await;
        }
        (app, peer, listener, events)
    }

    fn write(block: &str, fields: Value) -> Value {
        json!({"name":"clipboard_written", "block_id":block, "payload":fields})
    }

    #[tokio::test]
    async fn a_restored_pane_can_copy_after_its_new_stream_is_painted() {
        let (mut app, _peer, _, _) = fixture().await;
        let copy = write("front", json!({"text":"copy", "bytes":4}));
        app.forget_pane("front");
        app.render_to(&mut Vec::new()).unwrap();

        assert!(app.terminals.matches("front", 3));
        let opened =
            |stream| QueuedData { generation: stream, message: DataMsg::Open { block: "front".into(), nonce: 1 } };
        app.on_data(opened(1));
        assert_eq!(app.on_clipboard_written(1, &copy), None);
        app.on_data(opened(3));
        assert_eq!(app.on_clipboard_written(1, &copy), None);
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.on_clipboard_written(1, &copy), Some("copy"));
    }

    async fn request(peer: &mut Peer, id: u64, offset: usize) -> Value {
        let request = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], "block.method");
        assert_eq!(
            request["payload"],
            json!({"session_id":"shown", "block_id":"front", "method":"clipboard_read", "args":{"id":id, "offset":offset}})
        );
        request
    }

    async fn reply(app: &mut App, peer: &mut Peer, req: &Value, data: Value) -> (u64, Option<Value>) {
        peer.answer(req, data).await;
        timeout(Duration::from_secs(2), app.clipboard.next()).await.unwrap()
    }

    #[tokio::test]
    async fn only_the_painted_and_focused_terminal_can_copy() {
        let (mut app, mut peer, _, mut events) = fixture().await;
        let front = write("front", json!({"text":"é", "bytes":2}));
        assert_eq!(app.on_clipboard_written(1, &front), Some("é"));
        assert_eq!(app.on_clipboard_written(1, &write("back", json!({"text":"background"}))), None);

        // A session or pane not on screen must never start a large read.
        peer.send(json!({"type":"event", "seq":1, "payload":{
            "type":"session_event", "payload":{"session_id":"elsewhere", "event":{
                "type":"block_event", "payload":write("front", json!({"id":1, "bytes":8}))
            }}
        }}))
        .await;
        assert!(app.on_control(events.recv().await.unwrap()).is_none());
        app.on_clipboard_written(1, &write("back", json!({"id":2, "bytes":8})));

        app.on_view(1, focused_on(&app, "back"));
        answer_program_status(&mut peer, "shown", &["front", "back"]).await;
        assert_eq!(app.on_clipboard_written(1, &front), None);
        assert_eq!(app.on_clipboard_written(1, &write("back", json!({"text":"waiting for paint"}))), None);
        no_request(&mut peer).await;
    }

    #[tokio::test]
    async fn host_reports_fence_copies_before_the_app_dispatches_input() {
        let (mut app, mut peer, _, _) = fixture().await;
        let (mut input, mut host) = host_reader(&mut app);

        let inline = write("front", json!({"text":"new copy"}));
        let large = write("front", json!({"id":7, "bytes":8}));
        app.on_clipboard_written(1, &large);
        let req = request(&mut peer, 7, 0).await;
        let (copy, chunk) = reply(&mut app, &mut peer, &req, json!({"data":"old text", "eof":true})).await;

        host.write_all(b"\x1b[O").unwrap();
        let lost = timeout(Duration::from_secs(2), input.recv()).await.unwrap().unwrap();
        assert!(matches!(lost.input, Input::Event(Event::FocusLost)));
        assert_eq!(app.on_clipboard_written(1, &inline), None);
        app.on_clipboard_written(1, &large);
        no_request(&mut peer).await;

        host.write_all(b"\x1b[I").unwrap();
        let gained = timeout(Duration::from_secs(2), input.recv()).await.unwrap().unwrap();
        assert!(matches!(gained.input, Input::Event(Event::FocusGained)));
        assert_eq!(app.on_clipboard_chunk(copy, chunk), None);
        assert_eq!(app.on_clipboard_written(1, &inline), Some("new copy"));
    }

    #[tokio::test]
    async fn read_requires_bounded_bytes_and_an_exact_end() {
        let (mut app, mut peer, _, _) = fixture().await;
        for fields in [
            json!({"id":1, "bytes":16 * 1024 * 1024 + 1}),
            json!({"id":1, "bytes":0}),
            json!({"id":1, "bytes":"8"}),
            json!({"bytes":8}),
            json!({"id":1, "bytes":3, "text":"é"}),
            json!({"id":1, "bytes":8, "text":false}),
        ] {
            assert_eq!(app.on_clipboard_written(1, &write("front", fields)), None);
        }
        no_request(&mut peer).await;

        let large = write("front", json!({"id":7, "bytes":8}));
        app.on_clipboard_written(1, &large);
        let first = request(&mut peer, 7, 0).await;
        let (copy, chunk) = reply(&mut app, &mut peer, &first, json!({"data":"é!", "eof":false})).await;
        assert_eq!(app.on_clipboard_chunk(copy, chunk), None);
        let second = request(&mut peer, 7, 3).await;
        let (copy, chunk) = reply(&mut app, &mut peer, &second, json!({"data":" okay", "eof":true})).await;
        assert_eq!(app.on_clipboard_chunk(copy, chunk).as_deref(), Some("é! okay"));

        for invalid in [
            json!({"data":"too large", "eof":true}),
            json!({"data":"short", "eof":true}),
            json!({"data":"12345678", "eof":false}),
            json!({"data":"", "eof":false}),
            json!({"data":"12345678"}),
            json!({"data":null, "eof":true}),
        ] {
            app.on_clipboard_written(1, &large);
            let req = request(&mut peer, 7, 0).await;
            let (copy, chunk) = reply(&mut app, &mut peer, &req, invalid).await;
            assert_eq!(app.on_clipboard_chunk(copy, chunk), None);
            assert!(app.clipboard.pending.is_none());
        }
        no_request(&mut peer).await;
    }

    fn focused_on(app: &App, block: &str) -> Value {
        let mut incoming = app.attachment.raw_view().clone();
        incoming["windows"][0]["focused_block_id"] = json!(block);
        incoming["revision"] = json!(2);
        incoming
    }

    #[tokio::test]
    async fn stale_replies_cannot_read_more_or_publish() {
        let large = write("front", json!({"id":7, "bytes":8}));
        for invalidation in ["pane", "session", "workspace", "announced", "inline", "large", "disconnect"] {
            let (mut app, mut peer, listener, mut events) = fixture().await;
            app.on_clipboard_written(1, &large);
            let req = request(&mut peer, 7, 0).await;
            let data = if matches!(invalidation, "pane" | "inline" | "disconnect") {
                json!({"data":"old text", "eof":true})
            } else {
                json!({"data":"part", "eof":false})
            };
            let (copy, chunk) = reply(&mut app, &mut peer, &req, data).await;
            match invalidation {
                "pane" => {
                    app.on_view(1, focused_on(&app, "back"));
                    answer_program_status(&mut peer, "shown", &["front", "back"]).await;
                }
                "session" => {
                    let mut view = app.attachment.raw_view().clone();
                    view["session_id"] = json!("elsewhere");
                    app.attachment.show_opened(1, "elsewhere".into(), view);
                }
                "workspace" => {
                    app.display.on_session_replaced_or_closed();
                    app.render_to(&mut Vec::new()).unwrap();
                }
                "announced" => {
                    app.attachment.note_change(1, "shown", 2);
                }
                "inline" => {
                    let newer = write("front", json!({"text":"newer inline copy"}));
                    assert_eq!(app.on_clipboard_written(1, &newer), Some("newer inline copy"));
                }
                "large" => {
                    let newer = write("front", json!({"id":8, "bytes":8}));
                    app.on_clipboard_written(1, &newer);
                }
                "disconnect" => {
                    drop(peer);
                    let lost = timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
                    assert!(matches!(lost, control::Event::Lost(_)));
                    peer = Peer::accept(&listener, 27, true).await;
                    // The app has yet to dispatch Lost and Back. The pinned
                    // generation must still reject the already received reply.
                    assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, .. })));
                }
                _ => unreachable!(),
            }
            assert_eq!(app.on_clipboard_chunk(copy, chunk), None);
            if invalidation == "large" {
                let req = request(&mut peer, 8, 0).await;
                let (copy, chunk) = reply(&mut app, &mut peer, &req, json!({"data":"new text", "eof":true})).await;
                assert_eq!(app.on_clipboard_chunk(copy, chunk).as_deref(), Some("new text"));
            }
            assert!(app.clipboard.pending.is_none());
            no_request(&mut peer).await;
        }
    }
}
