//! Unavailable panes (Rex API r42+): keep place and focus, discard input, never restart the plugin.

use std::collections::HashSet;

use rex_core::{
    availability::{Availability, Change},
    focus_direction::{self, RecentPanes},
    session::FocusRequest,
    view::Window,
};
use serde_json::Value;

use super::App;

impl App {
    pub(super) fn pane_availability(&self, block: &str) -> Option<Availability> {
        let connection = self.attachment.generation();
        if !self.availability_enabled(connection) {
            return None;
        }
        self.pane_availability.current(connection, self.attachment.session(), self.attachment.view(), block)
    }

    fn connection_revision(&self, connection: u64) -> Option<u64> {
        self.pane_availability
            .revision(connection)
            .or_else(|| self.attachment.control().connection_info().map(|info| info.revision))
    }

    fn availability_enabled(&self, connection: u64) -> bool {
        self.connection_revision(connection).is_some_and(rex_core::availability::supports)
    }

    pub(super) fn note_focus_view(&mut self) {
        let view = self.attachment.view();
        let mut live = HashSet::new();
        for window in view.windows() {
            let Some(tab) = window.id() else { continue };
            live.insert(tab);
            if let Some(block) = window.focused_block_id() {
                self.recent_panes.entry(tab.to_owned()).or_default().note(block);
            }
        }
        self.recent_panes.retain(|tab, _| live.contains(tab.as_str()));
    }

    /// Predicts where a relative focus request lands, for availability checks and the origin of a further move.
    pub(super) fn relative_focus_target(&self, request: &FocusRequest) -> Option<String> {
        let view = self.attachment.raw_view();
        let window = self.active_window()?;
        let origin = self.pending_focus_block().map(str::to_owned).or_else(|| self.focused_block())?;
        let cycle = |ids: &[&str], forward: bool, wrap: bool| -> Option<String> {
            let at = ids.iter().position(|id| *id == origin)?;
            if ids.len() < 2 {
                return None;
            }
            let next = if forward {
                ids.get(at + 1).or_else(|| wrap.then(|| ids.first()).flatten())
            } else {
                at.checked_sub(1).and_then(|i| ids.get(i)).or_else(|| wrap.then(|| ids.last()).flatten())
            };
            next.map(|id| (*id).to_owned())
        };
        match *request {
            FocusRequest::NextPane { wrap } | FocusRequest::PreviousPane { wrap } => {
                let placement = crate::layout::place_window(window, self.pane_area());
                let ids: Vec<&str> =
                    placement.layers.iter().flat_map(|l| l.panes.iter().map(|(id, _)| id.as_str())).collect();
                cycle(&ids, matches!(request, FocusRequest::NextPane { .. }), wrap)
            }
            FocusRequest::Direction { direction, wrap } => {
                let window = Window::of(window);
                let recent =
                    window.id().and_then(|tab| self.recent_panes.get(tab)).map_or_else(Vec::new, RecentPanes::ids);
                focus_direction::target(window, None, &origin, direction, wrap, |_| true, &recent).map(str::to_owned)
            }
            FocusRequest::NextWindow { wrap } | FocusRequest::PreviousWindow { wrap } => {
                let windows = view["windows"].as_array()?;
                let ids: Vec<&str> = windows.iter().filter_map(|w| w["window_id"].as_str()).collect();
                let active = view["active_window_id"].as_str()?;
                let at = ids.iter().position(|id| *id == active)?;
                if ids.len() < 2 {
                    return None;
                }
                let forward = matches!(request, FocusRequest::NextWindow { .. });
                let next = if forward {
                    ids.get(at + 1).or_else(|| wrap.then(|| ids.first()).flatten())?
                } else {
                    at.checked_sub(1).and_then(|i| ids.get(i)).or_else(|| wrap.then(|| ids.last()).flatten())?
                };
                windows
                    .iter()
                    .find(|w| w["window_id"].as_str() == Some(*next))
                    .and_then(|w| w["focused_block_id"].as_str())
                    .map(str::to_owned)
            }
            FocusRequest::Block(_) | FocusRequest::Window(_) => None,
        }
    }

    /// The accepted view is the authority over what events reported.
    pub(super) fn settle_pane_availability(&mut self, connection: u64) {
        match self.connection_revision(connection).filter(|&revision| rex_core::availability::supports(revision)) {
            Some(revision) => {
                self.pane_availability.settle(connection, self.attachment.session(), self.attachment.view(), revision);
            }
            None => self.pane_availability.clear(),
        }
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

    /// Handles a `block_availability_changed` event about the attached session.
    pub(super) fn on_block_availability(&mut self, connection: u64, payload: &Value) {
        let Some(revision) =
            self.connection_revision(connection).filter(|&revision| rex_core::availability::supports(revision))
        else {
            return;
        };
        let session = self.attachment.session().to_owned();
        let Some(change) = self.pane_availability.note(connection, &session, self.attachment.view(), payload, revision)
        else {
            return;
        };
        self.sync_unavailable_input(connection);
        let (Change::Unavailable(block) | Change::Recovered(block)) = &change;
        self.relative_target_lost(block);
        if let Change::Recovered(_) = change {
            self.refresh_view(connection);
        }
        self.dirty = true;
    }

    fn sync_unavailable_input(&self, connection: u64) {
        let session = self.attachment.session();
        let view = self.attachment.view();
        let (blocks, focused) = if self.availability_enabled(connection) {
            (
                self.pane_availability.unavailable(connection, session, view),
                rex_core::session::focused_block(view.raw()),
            )
        } else {
            (Default::default(), None)
        };
        self.input.set_unavailable(connection, blocks, Some((connection, session, focused.as_deref())));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

    use super::super::{
        App, AppMsg, Command, CommandContext, data_chunk, install_fixture_stream, open_snapshot,
        terminal_key_tests::type_bytes, test_peer::Peer, tests::received_key,
    };
    use rex_core::{
        control::{self, Control},
        focus_direction::Direction,
        session::FocusRequest,
        stream,
    };

    fn view(revision: u64, pane: Option<Value>) -> Value {
        let mut row = json!({"block_id": "pane", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"});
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

    async fn connect_listening(
        revision: u64,
        first: Value,
    ) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>, tokio::net::TcpListener, mpsc::UnboundedReceiver<control::Event>)
    {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, revision, false));
        let (ctl, events) = connected.unwrap();
        let (msg_tx, msgs) = mpsc::unbounded_channel();
        let mut app = App::new(endpoint, ctl, "s".into(), (1, first), (120, 24), stream::bounded_channel().0, msg_tx);
        app.render_to(&mut Vec::new()).unwrap();
        (app, peer, msgs, listener, events)
    }

    fn two_terminal_view(revision: u64, focused: &str, pane_avail: Option<Value>) -> Value {
        let mut pane = json!({"block_id": "pane", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"});
        if let Some(availability) = pane_avail {
            pane["availability"] = availability;
        }
        json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [
            {"window_id": "w", "focused_block_id": focused, "layers": [{"kind": "tiled",
                "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "pane"}, "after": {"block_id": "shell"}}},
                "blocks": [pane, {"block_id": "shell", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"}]}]}
        ]})
    }

    fn three_terminal_view(revision: u64) -> Value {
        let row = |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"});
        json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [
            {"window_id": "w", "focused_block_id": "pane", "layers": [{"kind": "tiled",
                "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "pane"},
                    "after": {"split": {"direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "mid"}, "after": {"block_id": "shell"}}}}},
                "blocks": [row("pane"), row("mid"), row("shell")]}]}
        ]})
    }

    async fn refuse_focus(app: &mut App, peer: &mut Peer, msgs: &mut mpsc::UnboundedReceiver<AppMsg>) {
        let request = loop {
            let request = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
            if request["method"] == "session.focus_next_pane" {
                break request;
            }
            peer.answer(&request, json!({})).await;
        };
        peer.send(json!({"type": "response", "id": request["id"],
            "error": {"code": "conflict", "message": "fixture"}}))
            .await;
        let mut failed = false;
        while !failed {
            let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
            failed = matches!(&msg, AppMsg::RelativeFocus(reply) if reply.refused());
            app.on_msg(msg);
        }
    }

    async fn next_focus_request(peer: &mut Peer) -> Value {
        loop {
            let request = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
            if request["method"] == "session.focus_next_pane" {
                return request;
            }
            peer.answer(&request, json!({})).await;
        }
    }

    async fn refuse_request(peer: &mut Peer, request: &Value) {
        peer.send(json!({"type": "response", "id": request["id"],
            "error": {"code": "conflict", "message": "fixture"}}))
            .await;
    }

    async fn wait_for_focus_failed(app: &mut App, msgs: &mut mpsc::UnboundedReceiver<AppMsg>) {
        let mut failed = false;
        while !failed {
            let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
            failed = matches!(&msg, AppMsg::RelativeFocus(reply) if reply.refused());
            app.on_msg(msg);
        }
    }

    /// Returns input and view requests, answering and skipping others such as terminal streams.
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
    async fn a_dropped_report_reads_the_view_again() {
        let (mut app, mut peer, mut msgs, _listener, mut events) = connect_listening(47, view(1, None)).await;
        for (seq, pane) in [(2, Some(crashed())), (3, None)] {
            app.on_server_event(
                1,
                seq,
                &json!({"type": "event_dropped", "payload":
                {"event_type": "block_availability_changed", "session_id": "s", "size": 70000}}),
            );
            let read = next(&mut peer).await;
            assert_eq!(read["method"], "session.view");
            // Rex raises the view's revision with every availability change.
            peer.send(json!({"type": "response", "id": read["id"], "seq": seq,
                "payload": {"view": view(seq, pane.clone())}}))
                .await;
            while app.attachment.view().revision() < seq {
                let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
                assert!(app.deliver_msg(msg, &mut events).is_none());
            }
            assert_eq!(app.pane_availability("pane").is_some(), pane.is_some());
        }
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
        let (mut app, mut peer, mut msgs, listener, mut events) = connect_listening(47, view(1, None)).await;
        assert!(app.on_server_event(2, 2, &event("s", "pane", Some(crashed()))).is_none());
        assert!(app.on_server_event(1, 3, &event("other", "pane", Some(crashed()))).is_none());
        assert!(app.pane_availability("pane").is_none());
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");
        // A report on one connection gives way to the view read on the next.
        app.on_server_event(1, 4, &event("s", "pane", Some(crashed())));
        assert!(app.pane_availability("pane").is_some());
        drop(peer);
        let mut next_peer = Peer::accept(&listener, 47, true).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        assert!(app.pane_availability("pane").is_none());
        let refresh = loop {
            let request = tokio::time::timeout(Duration::from_secs(3), next_peer.next()).await.unwrap();
            match request["method"].as_str() {
                Some("session.view") => break request,
                Some("data.connect") => {}
                _ => panic!("unexpected request after reconnect: {request}"),
            }
        };
        next_peer.answer(&refresh, view(2, None)).await;
        app.on_msg(tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap());
        // While the view still says so, a reconnect keeps the pane unavailable.
        app.on_view(2, view(3, Some(crashed())));
        assert!(app.pane_availability("pane").is_some());
        app.on_back(2, true);
        assert!(app.pane_availability("pane").is_some());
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
        let mut first = view(1, Some(crashed()));
        first["windows"][0]["layers"][0]["blocks"][1]["availability"] = crashed();
        let (mut app, mut peer, _msgs) = connect(41, first).await;
        let shown = screen(&mut app);
        assert!(shown.contains("This client cannot display example.lab.pane yet."), "{shown}");
        assert!(!shown.contains("Pane unavailable"));
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");
    }

    #[tokio::test]
    async fn a_newer_view_clears_a_reported_failure() {
        let (mut app, mut peer, _msgs) = connect(47, view(1, None)).await;
        assert!(app.on_server_event(1, 2, &event("s", "pane", Some(crashed()))).is_none());
        assert!(app.pane_availability("pane").is_some());
        app.on_view(1, view(2, None));
        assert!(app.pane_availability("pane").is_none());
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");
    }

    #[tokio::test]
    async fn block_closed_forgets_a_reported_failure_before_the_next_view() {
        let (mut app, mut peer, _msgs) = connect(47, view(1, None)).await;
        assert!(app.on_server_event(1, 2, &event("s", "pane", Some(crashed()))).is_none());
        assert!(app.pane_availability("pane").is_some());
        app.on_server_event(
            1,
            3,
            &json!({"type": "session_event", "payload": {"session_id": "s",
                "event": {"type": "block_closed", "payload": {"block_id": "pane"}}}}),
        );
        assert!(app.pane_availability("pane").is_none());
        type_bytes(&mut app, b"a");
        assert_eq!(typed(&next(&mut peer).await), "a");
    }

    #[tokio::test]
    async fn relative_focus_away_from_an_unavailable_pane_leaves_typing_for_the_new_pane() {
        let (mut app, mut peer, mut msgs) = connect(47, two_terminal_view(1, "pane", Some(crashed()))).await;
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(1), layout_epoch: None },
            KeyEventKind::Press,
        );
        type_bytes(&mut app, b"x");
        let focus = next_focus_request(&mut peer).await;
        peer.answer(&focus, json!({"revision": 2})).await;
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
            let replied = matches!(msg, AppMsg::RelativeFocus(_));
            app.on_msg(msg);
            if replied {
                break;
            }
        }
        app.on_view(1, two_terminal_view(2, "shell", Some(crashed())));
        let key = next(&mut peer).await;
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["key"]["text"], "x");
        assert_eq!(key["payload"]["block_id"], "shell", "{key}");
        peer.answer(&key, json!({})).await;
        nothing_sent(&mut peer).await;
    }

    #[tokio::test]
    async fn relative_focus_toward_an_unavailable_pane_discards_typing() {
        let (mut app, mut peer, mut msgs) = connect(47, two_terminal_view(1, "shell", Some(crashed()))).await;
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(1), layout_epoch: None },
            KeyEventKind::Press,
        );
        let focus = next_focus_request(&mut peer).await;
        type_bytes(&mut app, b"x");
        nothing_sent(&mut peer).await;
        // Rex keeps the available pane focused; the typing stays discarded.
        peer.answer(&focus, json!({"revision": 1})).await;
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
            let replied = matches!(msg, AppMsg::RelativeFocus(_));
            app.on_msg(msg);
            if replied {
                break;
            }
        }
        assert!(app.relative_focus.is_none());
        nothing_sent(&mut peer).await;
    }

    #[tokio::test]
    async fn a_refused_next_pane_keeps_a_kitty_hold_on_the_focused_pane() {
        let (mut app, mut peer, mut msgs) = connect(47, two_terminal_view(1, "shell", None)).await;
        app.host_key_events = true;
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(1), layout_epoch: None },
            KeyEventKind::Press,
        );
        assert_eq!(app.pending_focus_block(), Some("pane"));
        refuse_focus(&mut app, &mut peer, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), None);
        type_bytes(&mut app, b"\x1b[97u");
        let key = next(&mut peer).await;
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["key"]["text"], "a");
        assert_eq!(key["payload"]["block_id"], "shell", "{key}");
        peer.answer(&key, json!({})).await;
        nothing_sent(&mut peer).await;
    }

    #[tokio::test]
    async fn a_refused_next_pane_toward_an_unavailable_pane_keeps_typing_on_the_focused_pane() {
        let (mut app, mut peer, mut msgs) = connect(47, two_terminal_view(1, "shell", Some(crashed()))).await;
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(1), layout_epoch: None },
            KeyEventKind::Press,
        );
        assert_eq!(app.pending_focus_block(), Some("pane"));
        refuse_focus(&mut app, &mut peer, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), None);
        type_bytes(&mut app, b"y");
        let key = next(&mut peer).await;
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["key"]["text"], "y");
        assert!(matches!(key["payload"]["block_id"].as_str(), None | Some("shell")), "{key}");
        peer.answer(&key, json!({})).await;
        nothing_sent(&mut peer).await;
    }

    #[tokio::test]
    async fn two_quick_relative_moves_predict_from_the_first_target() {
        let (mut app, _peer, _msgs) = connect(47, three_terminal_view(1)).await;
        let context = || CommandContext { connection: Some(1), layout_epoch: None };
        app.dispatch_command(Command::NextPane, context(), KeyEventKind::Press);
        assert_eq!(app.pending_focus_block(), Some("mid"));
        app.dispatch_command(Command::NextPane, context(), KeyEventKind::Press);
        assert_eq!(app.pending_focus_block(), Some("shell"));
    }

    #[tokio::test]
    async fn an_unanswered_focus_call_clears_the_prediction() {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 47, false));
        let (ctl, _events) = connected.unwrap();
        let ctl = ctl.with_short_reply_deadline();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let mut app = App::new(
            endpoint,
            ctl,
            "s".into(),
            (1, two_terminal_view(1, "shell", None)),
            (120, 24),
            stream::bounded_channel().0,
            msg_tx,
        );
        app.render_to(&mut Vec::new()).unwrap();
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(1), layout_epoch: None },
            KeyEventKind::Press,
        );
        assert_eq!(app.pending_focus_block(), Some("pane"));
        let _focus = next_focus_request(&mut peer).await;
        // Leave the focus request unanswered until its reply deadline passes.
        wait_for_focus_failed(&mut app, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), None);
    }

    #[tokio::test]
    async fn a_refused_earlier_move_keeps_a_later_moves_prediction() {
        let (mut app, mut peer, mut msgs) = connect(47, three_terminal_view(1)).await;
        let context = || CommandContext { connection: Some(1), layout_epoch: None };
        app.dispatch_command(Command::NextPane, context(), KeyEventKind::Press);
        assert_eq!(app.pending_focus_block(), Some("mid"));
        app.dispatch_command(Command::NextPane, context(), KeyEventKind::Press);
        assert_eq!(app.pending_focus_block(), Some("shell"));
        let first = next_focus_request(&mut peer).await;
        let second = next_focus_request(&mut peer).await;
        refuse_request(&mut peer, &first).await;
        wait_for_focus_failed(&mut app, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), Some("shell"));
        refuse_request(&mut peer, &second).await;
        wait_for_focus_failed(&mut app, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), None);
    }

    #[tokio::test]
    async fn a_refusal_from_an_old_connection_keeps_the_current_prediction() {
        let (mut app, mut peer, mut msgs, listener, mut events) =
            connect_listening(47, two_terminal_view(1, "shell", None)).await;
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(1), layout_epoch: None },
            KeyEventKind::Press,
        );
        assert_eq!(app.pending_focus_block(), Some("pane"));
        let old_focus = next_focus_request(&mut peer).await;
        refuse_request(&mut peer, &old_focus).await;
        let old_failed = loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
            if matches!(&msg, AppMsg::RelativeFocus(reply) if reply.refused()) {
                break msg;
            }
            app.on_msg(msg);
        };
        drop(peer);
        let mut next_peer = Peer::accept(&listener, 47, true).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        app.dispatch_command(
            Command::NextPane,
            CommandContext { connection: Some(2), layout_epoch: None },
            KeyEventKind::Press,
        );
        assert_eq!(app.pending_focus_block(), Some("pane"));
        let new_focus = loop {
            let request = tokio::time::timeout(Duration::from_secs(3), next_peer.next()).await.unwrap();
            if request["method"] == "session.focus_next_pane" {
                break request;
            }
        };
        app.on_msg(old_failed);
        assert_eq!(app.pending_focus_block(), Some("pane"));
        refuse_request(&mut next_peer, &new_focus).await;
        wait_for_focus_failed(&mut app, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), None);
    }

    #[tokio::test]
    async fn a_refusal_from_before_a_newer_view_keeps_a_later_moves_prediction() {
        let (mut app, mut peer, mut msgs) = connect(47, two_terminal_view(1, "shell", None)).await;
        let context = || CommandContext { connection: Some(1), layout_epoch: None };
        app.dispatch_command(Command::NextPane, context(), KeyEventKind::Press);
        assert_eq!(app.pending_focus_block(), Some("pane"));
        let old_focus = next_focus_request(&mut peer).await;
        // A view on its own may show a peer's move, so the move stays pending.
        app.on_view(1, two_terminal_view(2, "shell", None));
        assert_eq!(app.pending_focus_block(), Some("pane"));
        app.dispatch_command(Command::NextPane, context(), KeyEventKind::Press);
        assert_eq!(app.pending_focus_block(), Some("shell"));
        let new_focus = next_focus_request(&mut peer).await;
        refuse_request(&mut peer, &old_focus).await;
        wait_for_focus_failed(&mut app, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), Some("shell"));
        refuse_request(&mut peer, &new_focus).await;
        wait_for_focus_failed(&mut app, &mut msgs).await;
        assert_eq!(app.pending_focus_block(), None);
    }

    async fn no_resize_sent(peer: &mut Peer) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(150);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return;
            }
            let request = match tokio::time::timeout(left, peer.next()).await {
                Err(_) => return,
                Ok(request) => request,
            };
            let resize = request["method"] == "session.own_block"
                || (request["method"] == "block.method" && request["payload"]["method"] == "resize");
            assert!(!resize, "a resize was offered while unavailable: {request}");
            peer.answer(&request, json!({})).await;
        }
    }

    #[tokio::test]
    async fn an_unavailable_pane_is_offered_no_size_until_a_newer_view_restores_it() {
        let (mut app, mut peer, _msgs) = connect(47, view(1, Some(crashed()))).await;
        app.request_size("pane", crate::layout::Rect { x: 0, y: 0, w: 80, h: 20 });
        no_resize_sent(&mut peer).await;
        app.on_view(1, view(2, None));
        app.request_size("pane", crate::layout::Rect { x: 0, y: 0, w: 80, h: 20 });
        let request = loop {
            let request = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
            if request["method"] == "block.method" && request["payload"]["method"] == "resize" {
                break request;
            }
            peer.answer(&request, json!({})).await;
        };
        assert_eq!(request["payload"]["block_id"], "pane");
    }

    fn float_view(focused: &str, zoomed: Option<&str>) -> Value {
        let row = |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"});
        json!({"session_id": "s", "revision": 1, "active_window_id": "w", "windows": [
            {"window_id": "w", "focused_block_id": focused, "tiled_zoomed_block_id": zoomed, "layers": [
                {"layer_id": "tiles", "kind": "tiled",
                    "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "l"}, "after": {"block_id": "r"}}},
                    "blocks": [row("l"), row("r")]},
                {"layer_id": "float", "kind": "floating", "bounds": [0.6, 0.1, 0.2, 0.5],
                    "layout": {"block_id": "f"}, "blocks": [row("f")]}]}
        ]})
    }

    #[tokio::test]
    async fn a_directional_prediction_crosses_layers_and_ignores_zoom() {
        let left = FocusRequest::Direction { direction: Direction::Left, wrap: true };
        let right = FocusRequest::Direction { direction: Direction::Right, wrap: true };
        let (app, _peer, _msgs) = connect(47, float_view("f", None)).await;
        assert_eq!(app.relative_focus_target(&left).as_deref(), Some("l"));
        let (app, _peer, _msgs) = connect(47, float_view("l", Some("l"))).await;
        assert_eq!(app.relative_focus_target(&right).as_deref(), Some("r"));
    }

    fn split(direction: &str, ratio: f64, before: Value, after: Value) -> Value {
        json!({"split": {"direction": direction, "ratio": ratio, "before": before, "after": after}})
    }

    fn leaf(id: &str) -> Value {
        json!({"block_id": id})
    }

    fn layout_view(layout: Value, origin: &str) -> Value {
        let mut view = float_view(origin, None);
        let layers = view["windows"][0]["layers"].as_array_mut().unwrap();
        layers.truncate(1);
        layers[0]["layout"] = layout;
        layers[0]["blocks"] = json!([]);
        view
    }

    #[tokio::test]
    async fn directional_prediction_uses_fractions_at_small_pty_sizes() {
        let grid = split(
            "vertical",
            0.5,
            split("horizontal", 0.5, leaf("tl"), leaf("tr")),
            split("horizontal", 0.5, leaf("bl"), leaf("br")),
        );
        let uneven = split("horizontal", 0.4, leaf("a"), split("horizontal", 5.0 / 6.0, leaf("b"), leaf("c")));
        let mut float_to_float = layout_view(leaf("t"), "f");
        float_to_float["windows"][0]["layers"].as_array_mut().unwrap().extend([
            json!({"kind":"floating", "layout":leaf("f"), "bounds":[0.1, 0.1, 0.2, 0.2]}),
            json!({"kind":"floating", "layout":leaf("g"), "bounds":[0.6, 0.1, 0.2, 0.2]}),
        ]);
        let mut straddle = float_view("l", None);
        straddle["windows"][0]["layers"][1]["bounds"] = json!([0.4, 0.1, 0.2, 0.3]);
        for (name, size, view, visits, direction, wrap, expected) in [
            ("float-to-float", (80, 15), float_to_float, "t g", "right", true, "g"),
            ("float-straddle", (29, 23), straddle, "f r", "right", true, "r"),
            ("uneven-right-wrap-b-forward", (30, 23), layout_view(uneven.clone(), "b"), "a c", "down", true, "a"),
            ("uneven-right-wrap-b-reverse", (30, 23), layout_view(uneven, "b"), "c a", "down", true, "a"),
            ("grid-right-no-wrap", (9, 4), layout_view(grid.clone(), "tl"), "", "right", false, "tr"),
            ("grid-right-wrap", (9, 4), layout_view(grid, "tl"), "", "right", true, "tr"),
        ] {
            let (mut app, _peer, _msgs) = connect_raw(47, view.clone()).await;
            app.size = size;
            let mut revision = 1;
            for block in visits.split_whitespace().chain(view["windows"][0]["focused_block_id"].as_str()) {
                revision += 1;
                let mut update = view.clone();
                update["revision"] = json!(revision);
                update["windows"][0]["focused_block_id"] = json!(block);
                app.on_view(1, update);
            }
            if name.starts_with("grid-") {
                let placement = crate::layout::place_window(app.active_window().unwrap(), app.pane_area());
                assert_eq!(placement.panes().map(|(_, r)| r.h).collect::<Vec<_>>(), [1; 4]);
            }
            let request = FocusRequest::Direction { direction: Direction::parse(direction).unwrap(), wrap };
            assert_eq!(app.relative_focus_target(&request).as_deref(), Some(expected), "{name}");
        }
    }

    #[tokio::test]
    async fn directional_prediction_uses_the_tabs_confirmed_recency() {
        let abc = split("vertical", 0.5, split("horizontal", 0.5, leaf("a"), leaf("b")), leaf("c"));
        let mut view = layout_view(abc, "b");
        let (mut app, _peer, _msgs) = connect_raw(47, view.clone()).await;
        let down = FocusRequest::Direction { direction: Direction::Down, wrap: true };
        let up = FocusRequest::Direction { direction: Direction::Up, wrap: true };
        assert_eq!(app.relative_focus_target(&down).as_deref(), Some("c"));
        view["revision"] = json!(2);
        view["windows"][0]["focused_block_id"] = json!("c");
        app.on_view(1, view.clone());
        view["revision"] = json!(1);
        view["windows"][0]["focused_block_id"] = json!("a");
        app.on_view(1, view);
        assert_eq!(app.relative_focus_target(&up).as_deref(), Some("b"));
    }
}
