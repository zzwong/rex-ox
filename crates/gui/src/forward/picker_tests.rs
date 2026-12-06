use std::time::Duration;

use futures::{SinkExt, StreamExt};
use rex_core::control::{Control, Event};
use serde_json::json;
use tokio::{runtime::Runtime, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::workspace::{
    Command,
    tests::{
        TestPeer, connect_test_peer, deliver_test_event, install_test_terminal_control, test_workspace_root_at,
        with_test_workspace,
    },
};

const PORTS: &str = "com.superlogical.terminal.ports";
const WAIT: Duration = Duration::from_secs(2);

struct Fixture {
    rt: Runtime,
    ctl: Control,
    peer: TestPeer,
    events: mpsc::UnboundedReceiver<Event>,
    messages: mpsc::UnboundedReceiver<Msg>,
}

impl Fixture {
    /// Opens a root on the peer's endpoint, keeping the template's This Computer.
    fn open(template: &gpui_kit::WindowHandle<Workspace>, app: &mut App) -> (gpui_kit::WindowHandle<Workspace>, Self) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, events, peer) = rt.block_on(connect_test_peer(&listener));
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (handle, local) = {
            let ws = template.read(app).unwrap();
            (ws.rt.clone(), ws.local_server.clone())
        };
        let workspace = app
            .open_window(Default::default(), |window, cx| {
                cx.new(|cx| {
                    let mut ws = test_workspace_root_at(&handle, &endpoint, window, cx);
                    ws.local_server = local;
                    ws
                })
            })
            .unwrap();
        let messages = workspace
            .update(app, |ws, _, _| {
                install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |e| panic!("{e}"));
                // Adopting this view would start terminal streams, whose data.connect calls the peer doesn't expect.
                let mut snapshot = ws.snapshot().raw().clone();
                snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({
                    "block_id":"b2", "flavor":"com.superlogical.terminal.shell"
                }));
                crate::workspace::tests::show_test_snapshot(ws, snapshot);
                let (tx, messages) = mpsc::unbounded_channel();
                ws.msg_tx = tx;
                messages
            })
            .unwrap();
        (workspace, Self { rt, ctl, peer, events, messages })
    }

    fn send(&mut self, wire: Value) {
        self.rt.block_on(self.peer.send(Message::text(wire.to_string()))).unwrap();
    }

    fn request(&mut self) -> Value {
        loop {
            let request = self.next(WAIT).expect("a terminal.ports request");
            if request["method"] == PORTS {
                return request;
            }
            self.answer_session_list(&request);
        }
    }

    fn next(&mut self, wait: Duration) -> Option<Value> {
        self.rt
            .block_on(async { timeout(wait, self.peer.next()).await })
            .ok()
            .map(|frame| serde_json::from_str(frame.unwrap().unwrap().into_text().unwrap().as_str()).unwrap())
    }

    fn answer_session_list(&mut self, request: &Value) {
        assert_eq!(request["method"], "session.list", "unexpected request: {request}");
        self.send(json!({"type":"response", "seq":0, "id": request["id"], "payload":{"sessions":[]}}));
    }

    fn response(&mut self, ws: &mut Workspace, request: &Value, seq: u64, payload: Value) {
        self.send(json!({"type":"response", "seq":seq, "id":request["id"], "payload":payload}));
        self.deliver_reply(ws);
    }

    fn deliver_reply(&mut self, ws: &mut Workspace) {
        loop {
            let msg = self.rt.block_on(async { timeout(WAIT, self.messages.recv()).await }).unwrap().unwrap();
            if let Msg::PortHints(stamp, list, seq) = msg {
                ws.receive_forward_hints(stamp, list, seq);
                return;
            }
        }
    }

    fn event(&mut self, ws: &mut Workspace, block: &str, seq: u64, reply: Value) {
        self.send(json!({"type":"event", "seq":seq, "payload":{
            "type":"session_event", "payload":{"session_id":"fixture", "event":{
                "type":"block_event", "payload":{"block_id":block, "creator_name":"com.superlogical.terminal",
                    "name":"ports_changed", "payload":reply}
            }}
        }}));
        let event = self.rt.block_on(async { timeout(WAIT, self.events.recv()).await }).unwrap().unwrap();
        let Event::Server { connection, seq, event, .. } = event else { panic!("expected a server event") };
        assert_eq!(connection, self.ctl.connection());
        ws.forward_port_event(connection, seq, &event);
    }

    fn assert_read_only(&mut self, ws: &Workspace) {
        while let Some(r) = self.next(Duration::from_millis(75)) {
            self.answer_session_list(&r);
        }
        assert!(ws.running_forwards().is_empty());
    }
}

fn snapshot(addresses: &[(&str, u16)]) -> Value {
    let ports: Vec<_> = addresses.iter().map(|(a, p)| json!({"address":a,"port":p,"protocol":"tcp"})).collect();
    json!({"status":"ok", "ports":ports, "processes":[]})
}

fn open(ws: &mut Workspace, block: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.command_on(block, Command::ForwardPort, window, cx);
}

fn chosen(ws: &Workspace) -> Option<Action> {
    ws.palette.as_ref().and_then(|p| p.chosen())
}

fn destination(ws: &Workspace, action: &Action) -> Option<(String, u16)> {
    match action {
        Action::ForwardHint(stamp, listener) => ws.forward_hint_destination(*stamp, listener),
        _ => None,
    }
}

#[::core::prelude::v1::test]
fn ports_reply_and_rows_belong_to_one_picker_and_listener() {
    with_test_workspace(module_path!(), "ports_reply_and_rows_belong_to_one_picker_and_listener", |template, app| {
        let (workspace, mut peer) = Fixture::open(&template, app);
        workspace
            .update(app, |ws, window, cx| {
                open(ws, "b1", window, cx);
                let a = peer.request();
                assert_eq!(a["payload"], json!({"session_id":"fixture", "block_id":"b1", "args":{}}));
                ws.dismiss_palette(window, cx);
                open(ws, "b2", window, cx);
                let b = peer.request();
                assert_eq!(b["payload"]["block_id"], "b2");
                let sockets = [("127.0.0.1", 5173), ("127.0.0.2", 5173), ("::", 5173)];
                peer.response(ws, &b, 0, snapshot(&sockets));
                ws.sync_forward_picker(cx);
                let selection = chosen(ws).unwrap();
                peer.response(ws, &a, 0, snapshot(&[("127.0.0.1", 1234)]));
                ws.sync_forward_picker(cx);
                assert_eq!(chosen(ws), Some(selection));
                let offered: Vec<_> =
                    ws.forward_picker().unwrap().rows("").iter().filter_map(|i| destination(ws, &i.action)).collect();
                assert_eq!(offered, [("127.0.0.1".to_owned(), 5173), ("127.0.0.2".into(), 5173), ("::1".into(), 5173)]);

                ws.palette.as_mut().unwrap().move_selection(1);
                let selected = chosen(ws).unwrap();
                assert_eq!(destination(ws, &selected), Some(("127.0.0.2".into(), 5173)));
                peer.event(ws, "b1", 1, snapshot(&[]));
                assert_eq!(destination(ws, &selected), Some(("127.0.0.2".into(), 5173)));
                ws.palette_accept(window, cx);
                peer.event(ws, "b2", 2, snapshot(&[sockets[0], sockets[2]]));
                assert_eq!(destination(ws, &selected), None, "old painted row is already stale");
                ws.run_pending(window, cx);
                assert!(ws.palette.is_some(), "a queued Enter cannot dial a vanished listener");
                ws.sync_forward_picker(cx);
                assert_eq!(chosen(ws), None, "Enter must not fall through to the next listener or Refresh");
                ws.palette_accept(window, cx);
                ws.run_pending(window, cx);

                ws.dismiss_palette(window, cx);
                peer.event(ws, "b2", 3, snapshot(&sockets));
                ws.sync_forward_picker(cx);
                assert!(ws.palette.is_none());
                peer.assert_read_only(ws);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn dropped_ports_hint_repairs_only_the_matching_picker() {
    with_test_workspace(module_path!(), "dropped_ports_hint_repairs_only_the_matching_picker", |template, app| {
        let (workspace, mut peer) = Fixture::open(&template, app);
        workspace
            .update(app, |ws, window, cx| {
                open(ws, "b1", window, cx);
                let first = peer.request();
                peer.response(ws, &first, 1, snapshot(&[("127.0.0.1", 4242)]));
                ws.sync_forward_picker(cx);
                let old = chosen(ws).unwrap();
                let connection = peer.ctl.connection();
                let hint = |connection, seq, session, block| Event::Server {
                    connection,
                    seq,
                    received_at: std::time::Instant::now(),
                    event: json!({"type":"event_dropped", "payload":{
                        "event_type":"block_event", "creator_name":"com.superlogical.terminal",
                        "session_id": session, "block_id": block, "block_event_name":"ports_changed"
                    }}),
                };
                for event in [
                    hint(connection + 1, 3, "fixture", "b1"),
                    hint(connection, 3, "other", "b1"),
                    hint(connection, 3, "fixture", "b2"),
                    hint(connection, 1, "fixture", "b1"),
                ] {
                    deliver_test_event(ws, event, window, cx);
                }
                assert_eq!(destination(ws, &old), Some(("127.0.0.1".into(), 4242)));
                peer.assert_read_only(ws);

                ws.palette_accept(window, cx);
                deliver_test_event(ws, hint(connection, 3, "fixture", "b1"), window, cx);
                assert_eq!(destination(ws, &old), None, "a painted row becomes stale before the read completes");
                ws.run_pending(window, cx);
                assert!(ws.palette.is_some(), "a queued Enter cannot start a forward from a stale row");
                assert_eq!(ws.forward_picker().unwrap().list.message(), Some("Reading listeners…"));
                let repair = peer.request();
                assert_eq!(repair["payload"], first["payload"]);
                peer.event(ws, "b1", 2, snapshot(&[("127.0.0.1", 4242)]));
                assert!(ws.forward_picker().unwrap().list.hints.is_empty());
                peer.event(ws, "b1", 5, snapshot(&[("127.0.0.1", 4545)]));
                peer.response(ws, &repair, 4, snapshot(&[("127.0.0.1", 4343)]));
                assert_eq!(ws.forward_picker().unwrap().rows("")[0].title, "Forward 127.0.0.1:4545");

                deliver_test_event(ws, hint(connection, 6, "fixture", "b1"), window, cx);
                let older = peer.request();
                deliver_test_event(ws, hint(connection, 7, "fixture", "b1"), window, cx);
                let repair = peer.request();
                peer.response(ws, &older, 6, snapshot(&[("127.0.0.1", 4242)]));
                assert!(ws.forward_picker().unwrap().list.hints.is_empty());
                peer.response(ws, &repair, 7, snapshot(&[("127.0.0.1", 4343)]));
                assert_eq!(ws.forward_picker().unwrap().rows("")[0].title, "Forward 127.0.0.1:4343");
                ws.dismiss_palette(window, cx);
                deliver_test_event(ws, hint(connection, 8, "fixture", "b1"), window, cx);
                peer.assert_read_only(ws);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn refresh_coalesces_events_and_reports_incomplete_and_failed_reads() {
    with_test_workspace(
        module_path!(),
        "refresh_coalesces_events_and_reports_incomplete_and_failed_reads",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    open(ws, "b1", window, cx);
                    let first = peer.request();
                    let mut reply = snapshot(&[("0.0.0.0", 5173), ("0.0.0.0", 5173), ("fe80::1%2", 5173)]);
                    reply["ports"].as_array_mut().unwrap().extend([
                        json!({"port":123, "address":"127.0.0.1", "protocol":"udp"}),
                        json!({"port":0, "address":"127.0.0.1", "protocol":"tcp"}),
                        json!({"port":8000, "address":"not an IP", "protocol":"tcp"}),
                        json!({"port":9000, "address":"127.0.0.1"}),
                    ]);
                    reply["status"] = json!("partial");
                    reply["truncated"] = json!(true);
                    reply["id"] = json!(123);
                    peer.response(ws, &first, 0, reply);
                    ws.sync_forward_picker(cx);
                    let picker = ws.forward_picker().unwrap();
                    assert_eq!(picker.list.message(), Some("Rex returned only some listeners. Type a port if yours isn't shown."));
                    assert_eq!(picker.list.hints.len(), 2);
                    assert_eq!(picker.rows("")[0].title, "Forward 127.0.0.1:5173 (binds 0.0.0.0)");
                    assert_eq!(picker.rows("")[1].title, "Forward [fe80::1%2]:5173");
                    ws.palette.as_mut().unwrap().move_selection(-1);
                    assert!(matches!(chosen(ws), Some(Action::RefreshForwardHints(_))));
                    ws.palette_accept(window, cx);
                    ws.run_pending(window, cx);
                    let refresh = peer.request();
                    assert_eq!(refresh["payload"], first["payload"]);
                    ws.sync_forward_picker(cx);
                    assert_eq!(ws.forward_picker().unwrap().list.message(), Some("Reading listeners…"));
                    peer.event(ws, "b1", 1, snapshot(&[("127.0.0.3", 5173)]));
                    peer.event(ws, "b1", 2, snapshot(&[("127.0.0.4", 5173)]));
                    peer.response(ws, &refresh, 1, snapshot(&[("127.0.0.3", 5173)]));
                    ws.sync_forward_picker(cx);
                    assert_eq!(ws.forward_picker().unwrap().rows("")[0].title, "Forward 127.0.0.4:5173");
                    peer.assert_read_only(ws);

                    for (reply, message) in [
                        (json!({"status":"ok", "ports":false}), "Couldn't read listeners for this pane."),
                        (json!({"status":"unsupported"}), "This server can't list listeners for this pane."),
                        (
                            json!({"status":"partial", "ports":[], "processes":[]}),
                            "Rex returned only some listeners. Type a port if yours isn't shown.",
                        ),
                        (
                            json!({"status":"ok", "truncated":true, "ports":[], "processes":[]}),
                            "Rex returned only some listeners. Type a port if yours isn't shown.",
                        ),
                        (snapshot(&[]), "No TCP listeners in this pane."),
                    ] {
                        ws.dismiss_palette(window, cx);
                        open(ws, "b1", window, cx);
                        let request = peer.request();
                        peer.response(ws, &request, 2, reply);
                        ws.sync_forward_picker(cx);
                        let p = ws.palette.as_mut().unwrap().forward.as_mut().unwrap();
                        p.running.push(Running {
                            block: "dial".into(),
                            local: "127.0.0.1:8010".into(),
                            target: "127.0.0.2:8010".into(),
                        });
                        assert_eq!(p.list.message(), Some(message));
                        assert_eq!(p.rows("[::1]:9000")[0].action, Action::Forward("::1".into(), 9000));
                        assert_eq!(p.rows("")[0].action, Action::StopForward("dial".into()));
                    }
                    for (code, message) in [
                        ("unsupported_method", "This server can't list listeners for this pane."),
                        ("forbidden", "Couldn't read listeners for this pane."),
                    ] {
                        ws.dismiss_palette(window, cx);
                        open(ws, "b1", window, cx);
                        let request = peer.request();
                        peer.send(json!({"type":"response", "id":request["id"], "seq":2, "error":{"code":code, "message":"fixture"}}));
                        peer.deliver_reply(ws);
                        assert_eq!(ws.forward_picker().unwrap().list.message(), Some(message));
                    }
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}
