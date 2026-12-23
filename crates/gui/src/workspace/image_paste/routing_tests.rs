mod clipboard_reads;
mod entry_points;
mod failures_and_recovery;
mod focus_routing;
mod guard_and_queue;
mod input_ordering;
mod mouse_ordering;
mod property;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use super::reader::{FakeReader, Pending, Selection, Source};
use super::{
    DISCONNECTED, IMAGE_READ_ERROR, IMAGE_TOO_LARGE, NEEDS_TERMINAL, PasteContent, SERVER_SIZE, UNCONFIRMED,
    UNCONFIRMED_FOCUS, UNSUPPORTED,
};
use futures::{SinkExt, StreamExt, channel::oneshot};
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{
    App, AppContext, ClipboardItem, EntityInputHandler, Image, ImageFormat, KeyDownEvent, Keystroke, Modifiers,
};
use gpui_linux::PaneClipboardError;
use rex_core::{
    control::{self, Control},
    input::TerminalInput,
    keys::RexKey,
    pane::Pane,
    session::FocusRequest,
};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    runtime::Runtime,
    sync::mpsc,
};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

use crate::{
    remote::Plan,
    workspace::{
        Command, Msg, ShownLease, SwitchHandoff, Workspace,
        terminal_keys::{TEST_DOWN, TEST_UP},
        tests::{
            accept_test_stream_with_limit, install_test_mirror, open_test_workspace_at,
            reinstall_test_control_at_accepted_epoch, with_test_clipboard_workspace,
            with_test_clipboard_workspace_configured, with_test_workspace_then, with_test_workspace_using,
        },
    },
};

const SESSION: &str = "fixture-session";
const A: &str = "pane-a";
const B: &str = "pane-b";
const C: &str = "pane-c";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";
const WAIT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(100);

fn mixed_clipboard(text: &str) -> ClipboardItem {
    ClipboardItem {
        entries: vec![text.to_owned().into(), Image { format: ImageFormat::Png, bytes: PNG.to_vec(), id: 0 }.into()],
    }
}

struct Peer {
    rt: Runtime,
    listener: TcpListener,
    socket: WebSocketStream<TcpStream>,
    ctl: Control,
    events: mpsc::UnboundedReceiver<control::Event>,
}

impl Peer {
    fn new() -> Self {
        Self::with_limit(1_048_576)
    }

    fn with_limit(limit: usize) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (listener, ctl, events, socket) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let fixture = tokio::time::timeout(WAIT, async {
                let (stream, _) = listener.accept().await.unwrap();
                accept_test_stream_with_limit(stream, false, limit).await
            });
            let (connected, socket) = tokio::join!(Control::connect(&endpoint), fixture);
            let (ctl, events) = connected.unwrap();
            (listener, ctl, events, socket.unwrap())
        });
        Self { rt, listener, socket, ctl, events }
    }

    fn install(&self, ws: &mut Workspace) {
        self.install_with_direct_evidence(ws, self.ctl.connection());
    }

    fn install_with_direct_evidence(&self, ws: &mut Workspace, direct_epoch: u64) {
        ws.rt = self.rt.handle().clone();
        crate::workspace::tests::bootstrap_test_display(ws, SESSION, direct_epoch);
        crate::workspace::tests::show_test_snapshot(
            ws,
            json!({"active_window_id": "w1", "windows": [{
                "window_id": "w1", "focused_block_id": A,
                "layers": [{"blocks": [
                    {"block_id": A, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"},
                    {"block_id": B, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"},
                ]}],
            }]}),
        );
        crate::workspace::tests::mark_test_attached(ws);
        crate::workspace::tests::bootstrap_test_control(ws, self.ctl.clone(), self.ctl.connection());
        ws.input = Some(TerminalInput::new(self.ctl.clone(), ws.rt.clone(), |err| panic!("{err}")));
    }

    fn request(&mut self, method: &str) -> Value {
        self.request_within(method, WAIT).unwrap_or_else(|| panic!("missing {method} request"))
    }

    fn request_within(&mut self, method: &str, wait: Duration) -> Option<Value> {
        let msg =
            self.rt.block_on(async { tokio::time::timeout(wait, self.socket.next()).await }).ok()?.unwrap().unwrap();
        let request: Value = serde_json::from_str(msg.into_text().unwrap().as_str()).unwrap();
        assert_eq!(request["type"], "request", "{request}");
        assert_eq!(request["method"], method, "{request}");
        Some(request)
    }

    fn upload_begin(&mut self, block: &str) -> Value {
        self.upload_begin_for(SESSION, block)
    }

    fn upload_begin_for(&mut self, session: &str, block: &str) -> Value {
        let request = self.request("com.superlogical.terminal.upload_begin");
        let reference = request["payload"]["args"]["ref"].as_str().unwrap();
        assert!(reference.starts_with("upload:"));
        assert_eq!(
            request["payload"],
            json!({"session_id": session, "block_id": block,
                "args": {"name": "clipboard.png", "size": PNG.len(), "ref": reference},
            })
        );
        request
    }

    fn expect_text(&mut self, block: &str, text: &str) {
        let request = self.request("block.method");
        assert_eq!(
            request["payload"],
            json!({"session_id": SESSION, "block_id": block,
                "method": "write", "args": {"data": text},
            })
        );
        self.reply(&request, json!({"payload": {}}));
    }

    fn reply(&mut self, request: &Value, mut body: Value) {
        body["type"] = json!("response");
        body["id"] = request["id"].clone();
        body["seq"] = json!(0);
        self.rt.block_on(async {
            tokio::time::timeout(WAIT, self.socket.send(Message::text(body.to_string()))).await.unwrap().unwrap();
        });
    }

    fn reply_with_focus(&mut self, request: &Value, block: &str) {
        self.reply(
            request,
            json!({"payload": {"active_window_id": "w1", "windows": [{"window_id": "w1", "focused_block_id": block}]}}),
        );
    }

    fn disconnect(&mut self) {
        self.rt.block_on(async {
            tokio::time::timeout(WAIT, async {
                self.socket.send(Message::Close(None)).await.unwrap();
                assert!(matches!(self.events.recv().await, Some(control::Event::Lost(_))));
                tokio::task::yield_now().await;
            })
            .await
            .expect("disconnected peer was not noticed");
        });
    }

    fn end_without_confirming(&mut self, upload: &Value) {
        const TICKET: &str = "BwcHBwcHBwcHBwcHBwcHBw";
        self.reply(upload, json!({"payload": {"ticket": TICKET}}));
        self.rt.block_on(async {
            tokio::time::timeout(WAIT, async {
                let (stream, _) = self.listener.accept().await.unwrap();
                #[allow(clippy::result_large_err)]
                let select = |req: &Request, mut response: Response| {
                    assert_eq!(req.uri().path(), "/api/data");
                    let protocol = &req.headers()["Sec-WebSocket-Protocol"];
                    assert_eq!(protocol, "rex.data.bytes.v1");
                    response.headers_mut().insert("Sec-WebSocket-Protocol", protocol.clone());
                    Ok(response)
                };
                let mut data = accept_hdr_async(stream, select).await.unwrap();
                let mut hello = vec![0x01];
                hello.extend([7; 16]);
                assert_eq!(data.next().await.unwrap().unwrap(), Message::binary(hello));
                let mut welcome = vec![0; 32];
                welcome[0] = 0x81;
                data.send(Message::binary(welcome)).await.unwrap();
                assert_eq!(data.next().await.unwrap().unwrap(), Message::binary(PNG.to_vec()));
                assert_eq!(data.next().await.unwrap().unwrap(), Message::binary(Vec::new()));
            })
            .await
            .expect("upload did not reach the end marker");
        });
    }

    fn expect_quiet(&mut self) {
        self.rt.block_on(async {
            tokio::select! {
                biased;
                request = self.socket.next() => panic!("unexpected control frame: {request:?}"),
                connection = self.listener.accept() => panic!("unexpected additional connection: {connection:?}"),
                () = tokio::time::sleep(QUIET) => {},
            }
        });
    }
}

fn accept_palette_paste(ws: &mut Workspace, window: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Workspace>) {
    let palette = ws.palette.as_mut().unwrap();
    palette.input.update(cx, |input, cx| input.set_value("Paste into Pane", window, cx));
    palette.refilter(cx);
    assert_eq!(palette.chosen(), Some(crate::palette::Action::Run(Command::Paste)));
    ws.palette_accept(window, cx);
}

fn fake_source(receive: oneshot::Receiver<Result<Vec<u8>, PaneClipboardError>>) -> Source {
    Source::Fake(Box::pin(async move { receive.await.unwrap_or(Err(PaneClipboardError::Read)) }))
}

fn fake_reader<const N: usize>(cx: &mut App, selections: [Selection; N]) {
    let selections = RefCell::new(VecDeque::from(selections));
    cx.set_global(FakeReader(Box::new(move || selections.borrow_mut().pop_front().expect("unplanned paste"))));
}

fn start_mouse_ordered(ws: &mut Workspace, ctl: &Control) {
    start_ordered(ws, ctl);
    for block in [A, B] {
        let terminal = Terminal::new(Options::default()).unwrap();
        install_test_mirror(ws, block, Pane::for_terminal(terminal).unwrap());
    }
}

fn start_ordered(ws: &mut Workspace, ctl: &Control) {
    let (tx, rx) = crate::workspace::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    for block in [A, B] {
        ws.terminals.install_test_follower(block);
    }
    let attachments = crate::workspace::Attachments::new(ctl.clone(), ws.accepted_epoch(), SESSION.into());
    ws.rt.spawn(crate::workspace::ordered_queue::run_ordered(
        rx,
        ctl.clone(),
        attachments,
        ws.msg_tx.clone(),
        ws.incarnation(),
    ));
}

fn drive(app: &mut gpui_kit::TestApp, peer: &Peer) {
    for _ in 0..4 {
        peer.rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        app.run_until_parked();
    }
}

fn show_focus(ws: &mut Workspace, block: &str, revision: u64, cx: &mut gpui_kit::Context<Workspace>) {
    let mut view = ws.snapshot().raw().clone();
    view["session_id"] = json!(SESSION);
    view["revision"] = json!(revision);
    view["windows"][0]["focused_block_id"] = json!(block);
    ws.on_msg(
        Msg::View { control_id: ws.incarnation(), connection: ws.accepted_epoch(), session: SESSION.into(), view },
        cx,
    );
}

fn start_three_panes(ws: &mut Workspace, peer: &Peer) {
    peer.install(ws);
    start_ordered(ws, &peer.ctl);
    let mut view = ws.snapshot().raw().clone();
    view["revision"] = json!(1);
    view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({
        "block_id": C, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture",
    }));
    crate::workspace::tests::show_test_snapshot(ws, view);
    ws.terminals.install_test_follower(C);
}
