//! Panes the server reports unavailable (Rex API r42+). The pane keeps its
//! place, size and focus, says why it can't be used, and takes no terminal
//! input until it is back. The client never restarts the plugin behind it.

use rex_core::availability::{Availability, Change};
use serde_json::Value;

use super::App;

impl App {
    pub(super) fn pane_availability(&self, block: &str) -> Option<Availability> {
        let connection = self.attachment.generation();
        self.pane_availability.current(connection, self.attachment.session(), self.attachment.view(), block)
    }

    /// The accepted view is the authority over what events reported.
    pub(super) fn settle_pane_availability(&mut self, connection: u64) {
        self.pane_availability.settle(connection, self.attachment.session(), self.attachment.view());
        self.sync_unavailable_input(connection);
    }

    pub(super) fn forget_pane_availability(&mut self, connection: u64, block: &str) {
        self.pane_availability.forget(block);
        self.sync_unavailable_input(connection);
    }

    pub(super) fn clear_pane_availability(&mut self) {
        self.pane_availability.clear();
        self.sync_unavailable_input(self.attachment.generation());
    }

    /// A `block_availability_changed` event about the attached session, on
    /// a connection the attachment accepts.
    pub(super) fn on_block_availability(&mut self, connection: u64, payload: &Value) {
        let session = self.attachment.session().to_owned();
        let Some(change) = self.pane_availability.note(connection, &session, self.attachment.view(), payload) else {
            return;
        };
        self.sync_unavailable_input(connection);
        if let Change::Recovered(_) = change {
            // The block's row, and anything that changed with it, is read again.
            self.refresh_view(connection);
        }
        self.dirty = true;
    }

    fn sync_unavailable_input(&self, connection: u64) {
        let session = self.attachment.session();
        let view = self.attachment.view();
        let focused = rex_core::session::focused_block(view.raw());
        self.input.set_unavailable(
            connection,
            self.pane_availability.unavailable(connection, session, view),
            Some((connection, session, focused.as_deref())),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use crossterm::event::{KeyCode, KeyModifiers};

    use super::super::{
        App, AppMsg, data_chunk, install_fixture_stream, open_snapshot, terminal_key_tests::type_bytes,
        test_peer::Peer, tests::received_key,
    };
    use rex_core::{control::Control, stream};

    fn view(revision: u64, pane: Option<Value>) -> Value {
        let mut row = json!({"block_id": "pane", "flavor": "com.superlogical.terminal.shell", "owner": "fixture"});
        if let Some(availability) = pane {
            row["availability"] = availability;
        }
        json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [
            {"window_id": "w", "focused_block_id": "pane", "layers": [{"kind": "tiled",
                "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "pane"}, "after": {"block_id": "plugin"}}},
                "blocks": [row, {"block_id": "plugin", "flavor": "example.lab.pane", "owner": "fixture"}]}]}
        ]})
    }

    fn crashed() -> Value {
        json!({"state": "unavailable", "reason": "plugin_crashed", "message": "the plugin crashed",
               "retry_at": "2026-12-17T15:01:48.742922594-05:00"})
    }

    fn event(session: &str, block: &str, availability: Option<Value>) -> Value {
        let mut payload = json!({"block_id": block});
        if let Some(availability) = availability {
            payload["availability"] = availability;
        }
        json!({"type": "session_event", "payload": {"session_id": session,
            "event": {"type": "block_availability_changed", "payload": payload}}})
    }

    async fn connect_raw(revision: u64, first: Value) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, revision, false));
        let (ctl, _events) = connected.unwrap();
        let (msg_tx, msgs) = mpsc::unbounded_channel();
        let app = App::new(endpoint, ctl, "s".into(), (1, first), (120, 24), stream::bounded_channel().0, msg_tx);
        (app, peer, msgs)
    }

    async fn connect(revision: u64, first: Value) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
        let (mut app, peer, msgs) = connect_raw(revision, first).await;
        app.render_to(&mut Vec::new()).unwrap();
        (app, peer, msgs)
    }

    /// Requests other than input and view reads, such as terminal streams,
    /// are answered and skipped.
    async fn next_request(peer: &mut Peer) -> Value {
        loop {
            let request = peer.next().await;
            let input = request["method"] == "client.key"
                || request["method"] == "session.view"
                || (request["method"] == "block.method" && request["payload"]["method"] == "write");
            if input {
                return request;
            }
            peer.answer(&request, json!({})).await;
        }
    }

    async fn next(peer: &mut Peer) -> Value {
        tokio::time::timeout(Duration::from_secs(3), next_request(peer)).await.expect("nothing reached the server")
    }

    async fn nothing_sent(peer: &mut Peer) {
        let sent = tokio::time::timeout(Duration::from_millis(150), next_request(peer)).await;
        assert!(sent.is_err(), "unexpected request: {sent:?}");
    }

    fn typed(request: &Value) -> &str {
        assert_eq!(request["method"], "client.key", "{request}");
        request["payload"]["key"]["text"].as_str().unwrap()
    }

    fn screen(app: &mut App) -> String {
        app.render_to(&mut Vec::new()).unwrap();
        let frame = app.prev.as_ref().unwrap();
        (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn a_failure_discards_typing_and_recovery_reads_the_row_again() {
        let (mut app, mut peer, mut msgs) = connect(47, view(1, None)).await;
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");

        assert!(app.on_server_event(1, 2, &event("s", "pane", Some(crashed()))).is_none());
        assert!(app.pane_availability("pane").is_some());
        assert_eq!(app.focused_block().as_deref(), Some("pane"));
        let shown = screen(&mut app);
        assert!(shown.contains("Pane unavailable") && shown.contains("The plugin crashed."), "{shown}");
        assert!(shown.contains("Typing here is discarded until the pane is back."), "{shown}");
        type_bytes(&mut app, b"x");
        nothing_sent(&mut peer).await;

        assert!(app.on_server_event(1, 3, &event("s", "pane", None)).is_none());
        assert!(app.pane_availability("pane").is_none());
        let refresh = next(&mut peer).await;
        assert_eq!(refresh["method"], "session.view");
        let mut recovered = view(2, None);
        recovered["windows"][0]["layers"][0]["blocks"][0]["label"] = json!("Lab Alpha");
        peer.answer(&refresh, recovered).await;
        // Other replies, such as program status reads, can arrive first.
        while app.attachment.view().block("pane").unwrap().raw()["label"] != "Lab Alpha" {
            app.on_msg(tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap());
        }
        assert!(!screen(&mut app).contains("Pane unavailable"));
        type_bytes(&mut app, b"z");
        assert_eq!(typed(&next(&mut peer).await), "z");
        nothing_sent(&mut peer).await;
    }

    #[tokio::test]
    async fn a_pane_that_starts_unavailable_says_why_and_takes_no_input() {
        let mut first = view(1, Some(json!({"state": "hibernating", "reason": "fixture_reason"})));
        first["windows"][0]["layers"][0]["blocks"][1]["availability"] = crashed();
        let (mut app, mut peer, _msgs) = connect(47, first).await;
        let shown = screen(&mut app);
        assert!(shown.contains("Pane unavailable") && shown.contains("Rex did not say why."), "{shown}");
        assert!(shown.contains("The plugin crashed."), "{shown}");
        assert!(shown.contains("Rex will try again on its own."), "{shown}");
        assert!(!shown.contains("fixture_reason") && !shown.contains("plugin_crashed"), "{shown}");
        type_bytes(&mut app, b"x");
        nothing_sent(&mut peer).await;

        // Removal clears it.
        app.on_server_event(
            1,
            2,
            &json!({"type": "session_event", "payload": {"session_id": "s",
            "event": {"type": "block_closed", "payload": {"block_id": "plugin"}}}}),
        );
        assert!(app.pane_availability("plugin").is_some(), "the view still holds the row until it is read again");
        let mut removed = view(2, None);
        removed["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
        removed["windows"][0]["layers"][0]["layout"] = json!({"block_id": "pane"});
        app.on_view(1, removed);
        assert!(app.pane_availability("plugin").is_none() && app.pane_availability("pane").is_none());
    }

    #[tokio::test]
    async fn late_events_and_a_reconnect_change_nothing_the_view_does_not_say() {
        let (mut app, mut peer, _msgs) = connect(47, view(1, None)).await;
        // Another connection or session.
        assert!(app.on_server_event(2, 2, &event("s", "pane", Some(crashed()))).is_none());
        assert!(app.on_server_event(1, 3, &event("other", "pane", Some(crashed()))).is_none());
        assert!(app.pane_availability("pane").is_none());
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");
        // A report on one connection gives way to the view read on the next.
        app.on_server_event(1, 4, &event("s", "pane", Some(crashed())));
        assert!(app.pane_availability("pane").is_some());
        app.pane_availability.settle(2, "s", app.attachment.view());
        assert!(app.pane_availability.current(2, "s", app.attachment.view(), "pane").is_none());
        // While the view still says so, a reconnect keeps the pane unavailable.
        app.on_view(1, view(2, Some(crashed())));
        app.pane_availability.settle(2, "s", app.attachment.view());
        assert!(app.pane_availability.current(2, "s", app.attachment.view(), "pane").is_some());
    }

    #[tokio::test]
    async fn a_ready_terminal_keeps_its_last_output_behind_the_badge() {
        let (mut app, _peer, _msgs) = connect_raw(47, view(1, None)).await;
        let stream = install_fixture_stream(&mut app, "pane");
        let term = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 30, rows: 8, ..Default::default() })
            .unwrap();
        open_snapshot(&mut app, stream, "pane", &term);
        data_chunk(&mut app, stream, "pane", b"\r\n\r\nLAST-OUTPUT\r\n");
        assert!(app.on_server_event(1, 2, &event("s", "pane", Some(crashed()))).is_none());
        let shown = screen(&mut app);
        assert!(shown.contains("LAST-OUTPUT"), "{shown}");
        assert!(shown.contains("Pane unavailable: The plugin crashed."), "{shown}");
    }

    #[tokio::test]
    async fn switching_sessions_drops_the_old_sessions_reports_and_input_block() {
        let (mut app, mut peer, _msgs) = connect(47, view(1, None)).await;
        assert!(app.on_server_event(1, 2, &event("s", "pane", Some(crashed()))).is_none());
        assert!(app.pane_availability("pane").is_some());
        type_bytes(&mut app, b"x");
        nothing_sent(&mut peer).await;

        let mut other = view(1, None);
        other["session_id"] = json!("other");
        app.show_session(1, 2, "other".into(), other);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(app.pane_availability("pane").is_none());
        let event = received_key(&app, KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(app.on_input(event).is_none());
        assert_eq!(typed(&next(&mut peer).await), "a");
    }

    #[tokio::test]
    async fn a_server_below_r42_changes_nothing() {
        let (mut app, mut peer, _msgs) = connect(41, view(1, None)).await;
        let shown = screen(&mut app);
        assert!(shown.contains("This client cannot display example.lab.pane yet."), "{shown}");
        assert!(!shown.contains("Pane unavailable"));
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");
    }
}
