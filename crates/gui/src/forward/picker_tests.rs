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
            .open_window_sync(Default::default(), |window, cx| {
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

    fn expect_method(&mut self, method: &str) -> Value {
        loop {
            let request = self.next(WAIT).unwrap_or_else(|| panic!("expected {method} after a truncated scan"));
            if request["method"] != "session.list" {
                assert_eq!(request["method"], method);
                return request;
            }
            self.answer_session_list(&request);
        }
    }

    fn blob(&mut self, id: u64, offset: usize) -> Value {
        let request = self.expect_method("com.superlogical.terminal.blob_read");
        let payload = &request["payload"];
        assert_eq!(payload["session_id"], "fixture");
        assert_eq!(payload["block_id"], "b1");
        assert_eq!(payload["args"]["id"], id);
        assert_eq!(payload["args"]["offset"], offset);
        request
    }

    fn describe_blob(&mut self, seq: u64, available: bool) {
        let request = self.expect_method("session.describe_block");
        assert_eq!(request["payload"], json!({"session_id":"fixture","block_id":"b1"}));
        let methods = if available { json!({"blob_read":{}}) } else { json!({"ports":{}}) };
        self.send(json!({"type":"response","id":request["id"],"seq":seq,"payload":{"api":{"methods":methods}}}));
    }

    fn answer_session_list(&mut self, request: &Value) {
        assert_eq!(request["method"], "session.list", "unexpected request: {request}");
        self.send(json!({"type":"response", "seq":0, "id": request["id"], "payload":{"sessions":[]}}));
    }

    fn reply(&mut self, request: &Value, seq: u64, payload: Value) {
        self.send(json!({"type":"response", "seq":seq, "id":request["id"], "payload":payload}));
    }

    fn reply_with_preview(&mut self, ws: &mut Workspace, request: &Value, seq: u64, id: u64) {
        self.reply(request, seq, truncated(id));
        loop {
            let msg = self.rt.block_on(async { timeout(WAIT, self.messages.recv()).await }).unwrap().unwrap();
            if let Msg::PortPreview(request, original_seq, preview) = msg {
                assert_eq!(original_seq, seq);
                ws.receive_forward_preview(request, original_seq, preview);
                return;
            }
        }
    }

    fn response(&mut self, ws: &mut Workspace, request: &Value, seq: u64, payload: Value) {
        self.reply(request, seq, payload);
        self.deliver_reply(ws);
    }

    fn deliver_reply(&mut self, ws: &mut Workspace) {
        let (scan, list) = self.queued_reply();
        ws.receive_forward_hints(scan, list);
    }

    fn queued_reply(&mut self) -> (Scan, PortList) {
        loop {
            let msg = self.rt.block_on(async { timeout(WAIT, self.messages.recv()).await }).unwrap().unwrap();
            if let Msg::PortHints(scan, list) = msg {
                return (scan, list);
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

    fn install_forward(&mut self, ws: &mut Workspace, block: &str, port: u16) {
        let start = self.rt.spawn(tunnel::start(
            self.ctl.clone(),
            self.ctl.connection(),
            ws.endpoint().to_owned(),
            ws.shown_id().to_owned(),
            "example.invalid",
            port,
            0,
        ));
        let list = self.expect_method("block_creator.list");
        self.reply(&list, 0, json!({"creators":[{"flavors":[{"flavor":tunnel::DIAL}]}]}));
        let create = self.expect_method("session.new_block");
        self.reply(&create, 0, json!({"block_id":block}));
        let tunnel = self.rt.block_on(start).unwrap().unwrap();
        ws.forwards.push(Forward { tunnel, open: None });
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

fn truncated(id: u64) -> Value {
    let mut prefix = snapshot(&[("127.0.0.1", 5173)]);
    prefix["id"] = json!(id);
    prefix["truncated"] = json!(true);
    prefix
}

fn stored() -> String {
    let mut full = snapshot(&[("127.0.0.1", 5173), ("127.0.0.1", 9000)]);
    full["processes"] = json!([{"pid":1,"name":"écoute"}]);
    full["ports"][1]["pid"] = json!(1);
    full.to_string()
}

#[::core::prelude::v1::test]
fn close_port_forward_filters_running_rows_without_scanning_or_starting() {
    with_test_workspace(
        module_path!(),
        "close_port_forward_filters_running_rows_without_scanning_or_starting",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    ws.command_in(Command::ClosePortForward, window, cx);
                    assert_eq!(ws.palette.as_ref().unwrap().mode, Mode::ClosePortForward);
                    assert!(ws.forward_picker().unwrap().target.is_none());
                    peer.event(ws, "b1", 1, snapshot(&[("127.0.0.1", 8080)]));
                    let filter =
                        |ws: &mut Workspace, query: String, window: &mut Window, cx: &mut Context<Workspace>| {
                            let p = ws.palette.as_mut().unwrap();
                            p.input.update(cx, |i, cx| i.set_value(query, window, cx));
                            p.refilter(cx);
                        };
                    for query in ["", "8080", "example.invalid:8080"] {
                        filter(ws, query.into(), window, cx);
                        assert_eq!(chosen(ws), None);
                        ws.palette_accept(window, cx);
                        ws.run_pending(window, cx);
                    }
                    peer.assert_read_only(ws);

                    peer.install_forward(ws, "dial-a", 8080);
                    peer.install_forward(ws, "dial-b", 9000);
                    ws.sync_forward_picker(cx);
                    assert_eq!(chosen(ws), None, "an arriving forward must not arm Enter");
                    let running = ws.running_forwards();
                    let input = ws.palette.as_ref().unwrap().input.entity_id();
                    filter(ws, " 8080 ".into(), window, cx);
                    assert_eq!(chosen(ws), Some(Action::StopForward(input, running[0].clone())));
                    for query in [running[1].local.clone(), running[1].target.clone()] {
                        filter(ws, query, window, cx);
                        assert_eq!(chosen(ws), Some(Action::StopForward(input, running[1].clone())));
                    }
                    let row = ws.palette.as_ref().unwrap().chosen_item().unwrap();
                    assert_eq!(row.title, format!("Stop Forwarding {}", running[1].local));
                    assert_eq!(row.detail.as_deref(), Some("example.invalid:9000 on the server"));
                    ws.palette_enter_at(false, true, std::time::Instant::now(), window, cx);
                    ws.run_pending(window, cx);
                    assert_eq!(ws.running_forwards(), running, "holding Enter cannot choose a forward");
                    ws.palette_accept(window, cx);
                    ws.run_pending(window, cx);
                    assert!(ws.palette.is_none());
                    assert_eq!(ws.running_forwards(), [running[0].clone()]);
                    let close = peer.expect_method("block.close");
                    assert_eq!(close["payload"], json!({"block_id":"dial-b", "session_id":"fixture"}));
                    peer.reply(&close, 0, Value::Null);
                    while let Some(request) = peer.next(Duration::from_millis(75)) {
                        peer.answer_session_list(&request);
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn close_port_forward_rejects_stale_rows_and_replaced_pickers() {
    with_test_workspace(
        module_path!(),
        "close_port_forward_rejects_stale_rows_and_replaced_pickers",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    peer.install_forward(ws, "dial-a", 8080);
                    peer.install_forward(ws, "dial-b", 9000);
                    ws.command_in(Command::ClosePortForward, window, cx);
                    ws.palette_accept(window, cx);
                    ws.dismiss_palette(window, cx);
                    ws.command_in(Command::ClosePortForward, window, cx);
                    ws.run_pending(window, cx);
                    assert_eq!(ws.forwards.len(), 2);

                    ws.palette_accept(window, cx);
                    ws.forwards.remove(0);
                    ws.run_pending(window, cx);
                    assert_eq!(chosen(ws), None, "the next row cannot inherit the selection");
                    ws.palette.as_mut().unwrap().move_selection(1);
                    assert!(matches!(chosen(ws), Some(Action::StopForward(_, r)) if r.block == "dial-b"));
                    ws.palette_accept(window, cx);
                    crate::workspace::tests::reinstall_test_control_at_accepted_epoch(ws);
                    ws.run_pending(window, cx);
                    assert_eq!(chosen(ws), None, "a matching block on a new control is a different destination");
                    assert_eq!(ws.running_forwards()[0].block, "dial-b");
                    ws.forwards.clear();
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn truncated_read_keeps_its_scan_sequence_while_the_blob_is_read() {
    with_test_workspace(
        module_path!(),
        "truncated_read_keeps_its_scan_sequence_while_the_blob_is_read",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    let full = stored();
                    let split = full.find("écoute").unwrap() + "é".len();
                    for newer_event in [false, true] {
                        open(ws, "b1", window, cx);
                        let scan = peer.request();
                        peer.reply_with_preview(ws, &scan, 1, 41);
                        peer.describe_blob(1, true);
                        let a = peer.blob(41, 0);
                        peer.reply(&a, 1, json!({"id":41,"total":full.len(),"eof":false,"data":&full[..split]}));
                        let b = peer.blob(41, split);
                        peer.reply(&b, 3, json!({"id":41,"total":full.len(),"eof":true,"data":&full[split..]}));
                        let (scan, list) = peer.queued_reply();
                        assert!(matches!(scan, Scan::Read(_, Some(1))));
                        if newer_event {
                            peer.event(ws, "b1", 2, snapshot(&[("127.0.0.2", 9001)]));
                        }
                        ws.receive_forward_hints(scan, list);
                        ws.sync_forward_picker(cx);
                        let picker = ws.forward_picker().unwrap();
                        assert_eq!(picker.list.message(), None);
                        let ports: Vec<_> = picker.list.hints.iter().map(|hint| hint.listener.port).collect();
                        if newer_event {
                            assert_eq!(ports, [9001], "a blob page's sequence cannot make an old scan current");
                        } else {
                            assert_eq!(ports, [5173, 9000]);
                            assert_eq!(picker.list.hints[1].program.as_deref(), Some("écoute"));
                        }
                        ws.dismiss_palette(window, cx);
                    }
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn truncated_event_uses_its_own_blob_and_unavailable_recovery_keeps_the_prefix() {
    with_test_workspace(
        module_path!(),
        "truncated_event_uses_its_own_blob_and_unavailable_recovery_keeps_the_prefix",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    open(ws, "b1", window, cx);
                    let scan = peer.request();
                    peer.reply_with_preview(ws, &scan, 1, 41);
                    peer.describe_blob(1, false);
                    peer.deliver_reply(ws);
                    let picker = ws.forward_picker().unwrap();
                    assert_eq!(picker.list.hints.len(), 1);
                    assert!(picker.list.message().unwrap().contains("only some"));
                    peer.assert_read_only(ws);

                    peer.event(ws, "b1", 2, truncated(42));
                    peer.describe_blob(2, true);
                    let blob = peer.blob(42, 0);
                    let full = stored();
                    peer.response(ws, &blob, 2, json!({"id":42,"total":full.len(),"eof":true,"data":full}));
                    let picker = ws.forward_picker().unwrap();
                    assert_eq!(picker.list.hints.len(), 2);
                    assert_eq!(picker.list.message(), None);
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_provisional_event_preserves_selection_until_recovery_settles() {
    with_test_workspace(
        module_path!(),
        "a_provisional_event_preserves_selection_until_recovery_settles",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    let sockets = [("127.0.0.1", 5173), ("127.0.0.1", 9000)];
                    for new_tail in [Some(9000), Some(9001), None] {
                        open(ws, "b1", window, cx);
                        let first = peer.request();
                        peer.response(ws, &first, 1, snapshot(&sockets));
                        ws.sync_forward_picker(cx);
                        ws.palette.as_mut().unwrap().move_selection(1);
                        let old = chosen(ws).unwrap();
                        assert_eq!(destination(ws, &old), Some(("127.0.0.1".into(), 9000)));
                        ws.palette_accept(window, cx);
                        peer.event(ws, "b1", 2, truncated(42));
                        assert_eq!(destination(ws, &old), None, "painted rows are stale before refiltering");
                        ws.run_pending(window, cx);
                        assert!(ws.palette.is_some(), "Enter queued before recovery cannot start a forward");
                        ws.sync_forward_picker(cx);
                        let pending = chosen(ws).unwrap();
                        assert!(matches!((&old, &pending), (Action::ForwardHint(_, a), Action::ForwardHint(_, b)) if a == b));
                        assert_eq!(ws.forward_picker().unwrap().message(), Some("Reading listeners…"));
                        assert_eq!(destination(ws, &pending), None);
                        ws.palette_accept(window, cx);

                        peer.describe_blob(2, true);
                        let page = peer.blob(42, 0);
                        if let Some(port) = new_tail {
                            let full = snapshot(&[sockets[0], ("127.0.0.1", port)]).to_string();
                            peer.response(ws, &page, 3, json!({"id":42,"total":full.len(),"eof":true,"data":full}));
                        } else {
                            peer.send(json!({"type":"response","id":page["id"],"error":{"code":"not_found","message":"expired"}}));
                            peer.deliver_reply(ws);
                            assert!(ws.forward_picker().unwrap().message().unwrap().contains("only some"));
                        }
                        ws.sync_forward_picker(cx);
                        assert_eq!(destination(ws, &pending), None);
                        ws.run_pending(window, cx);
                        assert!(ws.palette.is_some(), "Enter queued during recovery cannot start a forward");
                        if new_tail == Some(9000) {
                            assert_eq!(destination(ws, &chosen(ws).unwrap()), Some(("127.0.0.1".into(), 9000)));
                        } else {
                            assert_eq!(chosen(ws), None, "the final list no longer contains the selected row");
                            peer.event(ws, "b1", 4, snapshot(&sockets));
                            ws.sync_forward_picker(cx);
                            assert_eq!(chosen(ws), None, "a later snapshot cannot re-arm a lost selection");
                        }
                        ws.dismiss_palette(window, cx);
                    }
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn exact_manual_entry_is_available_beside_an_inert_suggestion() {
    with_test_workspace(
        module_path!(),
        "exact_manual_entry_is_available_beside_an_inert_suggestion",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    open(ws, "b1", window, cx);
                    let scan = peer.request();
                    peer.response(ws, &scan, 1, snapshot(&[("127.0.0.1", 9000)]));
                    let type_query = |ws: &mut Workspace, text, window: &mut Window, cx: &mut Context<Workspace>| {
                        let palette = ws.palette.as_mut().unwrap();
                        palette.input.update(cx, |i, cx| i.set_value(text, window, cx));
                        palette.refilter(cx);
                    };
                    type_query(ws, "9000", window, cx);
                    let prior = chosen(ws).unwrap();
                    assert_eq!(destination(ws, &prior), Some(("127.0.0.1".into(), 9000)));
                    ws.palette_accept(window, cx);

                    peer.event(ws, "b1", 2, truncated(42));
                    peer.describe_blob(2, true);
                    let _held = peer.blob(42, 0);
                    ws.sync_forward_picker(cx);
                    let manual = Action::Forward("127.0.0.1".into(), 9000);
                    let rows = ws.forward_picker().unwrap().rows("9000");
                    assert_eq!(rows[0].action, manual);
                    assert_eq!(rows[0].title, "Forward Port 9000");
                    let inert = chosen(ws).unwrap();
                    assert!(
                        matches!((&prior, &inert), (Action::ForwardHint(_, a), Action::ForwardHint(_, b)) if a == b)
                    );
                    assert_eq!(destination(ws, &inert), None);
                    ws.run_pending(window, cx);
                    assert!(ws.palette.is_some(), "the queued suggestion does not turn into manual entry");
                    ws.palette_accept(window, cx);
                    ws.run_pending(window, cx);
                    assert!(ws.palette.is_some(), "Enter on the retained suggestion remains inert");
                    ws.palette.as_mut().unwrap().move_selection(-1);
                    assert_eq!(chosen(ws), Some(manual.clone()));
                    type_query(ws, "9", window, cx);
                    type_query(ws, "9000", window, cx);
                    assert_eq!(chosen(ws), Some(manual));
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn consecutive_truncated_events_show_the_latest_prefix_without_a_previous_list() {
    with_test_workspace(
        module_path!(),
        "consecutive_truncated_events_show_the_latest_prefix_without_a_previous_list",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    open(ws, "b1", window, cx);
                    let _scan = peer.request();
                    for (seq, id, port) in [(1, 41, 5173), (2, 42, 7000)] {
                        let mut prefix = truncated(id);
                        prefix["ports"][0]["port"] = json!(port);
                        peer.event(ws, "b1", seq, prefix);
                        peer.describe_blob(seq, true);
                        let _held = peer.blob(id, 0);
                        ws.sync_forward_picker(cx);
                        let picker = ws.forward_picker().unwrap();
                        assert_eq!(picker.message(), Some("Reading listeners…"));
                        let rows = picker.rows("");
                        assert_eq!(
                            rows.first().map(|row| row.title.as_str()),
                            Some(format!("Forward 127.0.0.1:{port}").as_str())
                        );
                        assert!(matches!(rows[0].action, Action::ForwardHint(..)));
                        assert_eq!(destination(ws, &rows[0].action), None);
                    }
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_newer_event_stops_an_explicit_scan_after_its_held_page() {
    with_test_workspace(module_path!(), "a_newer_event_stops_an_explicit_scan_after_its_held_page", |template, app| {
        let (workspace, mut peer) = Fixture::open(&template, app);
        workspace
            .update(app, |ws, window, cx| {
                open(ws, "b1", window, cx);
                let scan = peer.request();
                peer.reply_with_preview(ws, &scan, 1, 41);
                peer.describe_blob(1, true);
                let held = peer.blob(41, 0);
                peer.event(ws, "b1", 2, snapshot(&[("127.0.0.1", 7000)]));
                assert_eq!(ws.forward_picker().unwrap().list.hints[0].listener.port, 7000);
                peer.reply(&held, 3, json!({"id":41,"total":stored().len(),"eof":false,"data":"{"}));
                peer.assert_read_only(ws);

                ws.dismiss_palette(window, cx);
                open(ws, "b1", window, cx);
                let scan = peer.request();
                peer.event(ws, "b1", 1, snapshot(&[("127.0.0.1", 6000)]));
                peer.reply_with_preview(ws, &scan, 3, 42);
                peer.describe_blob(4, true);
                let page = peer.blob(42, 0);
                peer.event(ws, "b1", 2, snapshot(&[("127.0.0.1", 7000)]));
                let full = stored();
                peer.response(ws, &page, 5, json!({"id":42,"total":full.len(),"eof":true,"data":full}));
                let ports: Vec<_> = ws.forward_picker().unwrap().hints().iter().map(|h| h.listener.port).collect();
                assert_eq!(ports, [5173, 9000], "an earlier event cannot cancel a scan that beats its sequence");
                peer.assert_read_only(ws);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn below_floor_repair_does_not_request_a_blob() {
    with_test_workspace(module_path!(), "below_floor_repair_does_not_request_a_blob", |template, app| {
        let (workspace, mut peer) = Fixture::open(&template, app);
        workspace
            .update(app, |ws, window, cx| {
                open(ws, "b1", window, cx);
                let _scan = peer.request();
                deliver_test_event(ws, dropped_hint(peer.ctl.connection(), 4, "fixture", "b1"), window, cx);
                let repair = peer.request();
                peer.reply_with_preview(ws, &repair, 3, 41);
                let picker = ws.forward_picker().unwrap();
                assert!(picker.hints().is_empty());
                assert_eq!(picker.message(), Some("Couldn't read listeners for this pane."));
                peer.assert_read_only(ws);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn dismissed_or_superseded_explicit_scans_stop_paging() {
    with_test_workspace(module_path!(), "dismissed_or_superseded_explicit_scans_stop_paging", |template, app| {
        let (workspace, mut peer) = Fixture::open(&template, app);
        workspace
            .update(app, |ws, window, cx| {
                for refresh in [false, true] {
                    open(ws, "b1", window, cx);
                    let scan = peer.request();
                    if refresh {
                        peer.event(ws, "b1", 1, snapshot(&[("127.0.0.1", 6000)]));
                    }
                    peer.reply_with_preview(ws, &scan, 2, 41);
                    peer.describe_blob(2, true);
                    let held = peer.blob(41, 0);
                    if refresh {
                        ws.refresh_forward_hints(ws.forward_picker().unwrap().stamp.input, cx);
                        let next = peer.request();
                        peer.response(ws, &next, 3, snapshot(&[("127.0.0.1", 7000)]));
                    } else {
                        ws.dismiss_palette(window, cx);
                    }
                    peer.reply(&held, 4, json!({"id":41,"total":stored().len(),"eof":false,"data":"{"}));
                    peer.assert_read_only(ws);
                    ws.dismiss_palette(window, cx);
                }
            })
            .unwrap();
    });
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
                peer.reply(&a, 0, snapshot(&[("127.0.0.1", 1234)]));
                let (stale, old_list) = peer.queued_reply();
                ws.dismiss_palette(window, cx);
                open(ws, "b2", window, cx);
                let b = peer.request();
                assert_eq!(b["payload"]["block_id"], "b2");
                let sockets = [("127.0.0.1", 5173), ("127.0.0.2", 5173), ("::", 5173)];
                peer.response(ws, &b, 0, snapshot(&sockets));
                ws.sync_forward_picker(cx);
                let selection = chosen(ws).unwrap();
                ws.receive_forward_hints(stale, old_list);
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

fn dropped_hint(connection: u64, seq: u64, session: &str, block: &str) -> Event {
    Event::Server {
        connection,
        seq,
        received_at: std::time::Instant::now(),
        event: json!({"type":"event_dropped", "payload":{
            "event_type":"block_event", "creator_name":"com.superlogical.terminal",
            "session_id":session, "block_id":block, "block_event_name":"ports_changed"
        }}),
    }
}

#[::core::prelude::v1::test]
fn dropped_ports_hint_supersedes_held_pages_and_sets_the_scan_floor() {
    with_test_workspace(
        module_path!(),
        "dropped_ports_hint_supersedes_held_pages_and_sets_the_scan_floor",
        |template, app| {
            let (workspace, mut peer) = Fixture::open(&template, app);
            workspace
                .update(app, |ws, window, cx| {
                    for id in [41, 42] {
                        open(ws, "b1", window, cx);
                        let scan = peer.request();
                        if id == 41 {
                            peer.reply_with_preview(ws, &scan, 1, id);
                        } else {
                            peer.event(ws, "b1", 1, truncated(id));
                        }
                        peer.describe_blob(1, true);
                        let held = peer.blob(id, 0);
                        let connection = peer.ctl.connection();
                        deliver_test_event(ws, dropped_hint(connection, 4, "fixture", "b1"), window, cx);
                        let repair = peer.request();
                        let full = stored();
                        peer.reply(&held, 8, json!({"id":id,"total":full.len(),"eof":false,"data":"{"}));
                        peer.assert_read_only(ws);
                        assert_eq!(ws.forward_picker().unwrap().message(), Some("Reading listeners…"));
                        peer.reply_with_preview(ws, &repair, 4, 44);
                        peer.describe_blob(9, true);
                        let page = peer.blob(44, 0);
                        peer.response(ws, &page, 10, json!({"id":44,"total":full.len(),"eof":true,"data":full}));
                        assert_eq!(
                            ws.forward_picker().unwrap().list.hints.len(),
                            2,
                            "a repair at the floor is current"
                        );
                        peer.event(ws, "b1", 6, snapshot(&[("127.0.0.1", 7000)]));
                        assert_eq!(ws.forward_picker().unwrap().list.hints[0].listener.port, 7000);
                        ws.dismiss_palette(window, cx);
                    }
                    peer.assert_read_only(ws);
                })
                .unwrap();
        },
    );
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
                for event in [
                    dropped_hint(connection + 1, 3, "fixture", "b1"),
                    dropped_hint(connection, 3, "other", "b1"),
                    dropped_hint(connection, 3, "fixture", "b2"),
                    dropped_hint(connection, 1, "fixture", "b1"),
                ] {
                    deliver_test_event(ws, event, window, cx);
                }
                assert_eq!(destination(ws, &old), Some(("127.0.0.1".into(), 4242)));
                peer.assert_read_only(ws);

                ws.palette_accept(window, cx);
                deliver_test_event(ws, dropped_hint(connection, 3, "fixture", "b1"), window, cx);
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

                deliver_test_event(ws, dropped_hint(connection, 6, "fixture", "b1"), window, cx);
                let older = peer.request();
                peer.reply(&older, 6, snapshot(&[("127.0.0.1", 4242)]));
                let (stale, old_list) = peer.queued_reply();
                deliver_test_event(ws, dropped_hint(connection, 7, "fixture", "b1"), window, cx);
                let repair = peer.request();
                ws.receive_forward_hints(stale, old_list);
                assert!(ws.forward_picker().unwrap().list.hints.is_empty());
                peer.response(ws, &repair, 7, snapshot(&[("127.0.0.1", 4343)]));
                assert_eq!(ws.forward_picker().unwrap().rows("")[0].title, "Forward 127.0.0.1:4343");
                ws.dismiss_palette(window, cx);
                deliver_test_event(ws, dropped_hint(connection, 8, "fixture", "b1"), window, cx);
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
                            incarnation: 1,
                            connection: Some(1),
                            block: "dial".into(),
                            local: "127.0.0.1:8010".into(),
                            target: "127.0.0.2:8010".into(),
                        });
                        assert_eq!(p.list.message(), Some(message));
                        assert_eq!(p.rows("[::1]:9000")[0].action, Action::Forward("::1".into(), 9000));
                        assert_eq!(p.rows("")[0].action, Action::StopForward(p.stamp.input, p.running[0].clone()));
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
