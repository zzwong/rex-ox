mod property;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use super::reader::{FakeReader, Pending, Selection, Source};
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

#[::core::prelude::v1::test]
fn restart_waits_for_image_upload_and_leaves_the_pane_usable() {
    use crate::updates::restart::{Blocked, Restart, blocked};
    crate::workspace::tests::with_test_clipboard_workspace_at(
        module_path!(),
        "restart_waits_for_image_upload_and_leaves_the_pane_usable",
        "/lab/server.sock",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                Restart::default().install(true, cx);
                cx.write_to_clipboard(mixed_clipboard("not sent"));
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.command_on(B, Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let upload = peer.upload_begin(B);
            assert_eq!(app.update(blocked), Some(Blocked::Transfers));
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("still connected".into()));
                workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap();
            });
            peer.expect_text(A, "still connected");
            peer.reply(&upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
            app.run_until_parked();
            assert_eq!(app.update(blocked), None);
        },
    );
}

#[::core::prelude::v1::test]
fn a_named_pane_owns_the_image_paste_but_text_still_reaches_the_focused_pane() {
    with_test_workspace_using(
        module_path!(),
        "a_named_pane_owns_the_image_paste_but_text_still_reaches_the_focused_pane",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    assert_eq!(ws.focused_block().as_deref(), Some(A));
                    ws.command_on(B, Command::Paste, window, cx);
                    assert_eq!(ws.target_block().as_deref(), Some(A));
                })
                .unwrap();
            let upload = peer.upload_begin(B);
            // Keep the reservation unanswered so the second attempt hits the busy slot.
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::Paste, window, cx);
                    let toast = ws.toast.as_ref().expect("busy image paste should show a toast");
                    assert!(toast.danger);
                    assert_eq!(toast.text.as_ref(), "An image paste is already in progress.");
                    cx.write_to_clipboard(ClipboardItem::new_string("text while busy".into()));
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            peer.expect_text(A, "text while busy");
            peer.expect_quiet();
            peer.reply(&upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
    );
}

fn accept_palette_paste(ws: &mut Workspace, window: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Workspace>) {
    let palette = ws.palette.as_mut().unwrap();
    palette.input.update(cx, |input, cx| input.set_value("Paste into Pane", window, cx));
    palette.refilter(cx);
    assert_eq!(palette.chosen(), Some(crate::palette::Action::Run(Command::Paste)));
    ws.palette_accept(window, cx);
}

#[::core::prelude::v1::test]
fn accepting_paste_in_the_palette_pins_the_pane_before_the_next_frame() {
    with_test_workspace_using(
        module_path!(),
        "accepting_paste_in_the_palette_pins_the_pane_before_the_next_frame",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(crate::palette::Mode::Commands, window, cx);
                    peer.install(ws);
                    assert_eq!(ws.focused_block().as_deref(), Some(A));
                    accept_palette_paste(ws, window, cx);
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["focused_block_id"] = json!(B);
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    ws.run_pending(window, cx);
                })
                .unwrap();
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_server_key_binding_cannot_turn_an_unrelated_key_into_an_image_paste() {
    with_test_workspace_using(
        module_path!(),
        "a_server_key_binding_cannot_turn_an_unrelated_key_into_an_image_paste",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("text only from the server binding"));
            let key = |chord| KeyDownEvent {
                keystroke: Keystroke::parse(chord).unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    ws.settings.shortcuts.iter_mut().find(|entry| entry.id == "view.paste").unwrap().custom_keys =
                        Some(vec!["Ctrl+Alt+Y".into()]);
                    ws.take_keymap(&json!({"bindings": [
                        {"keys": ["g"], "action": "pane.paste"},
                        {"keys": ["ctrl+alt+y"], "action": "pane.paste"}
                    ]}));
                    ws.on_key_down(&key("g"), window, cx);
                })
                .unwrap();
            peer.expect_text(A, "text only from the server binding");
            peer.expect_quiet();
            workspace.update(cx, |ws, window, cx| ws.on_key_down(&key("ctrl-alt-y"), window, cx)).unwrap();
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_menu_pastes_an_image_into_a_pane_outside_copy_mode() {
    with_test_workspace_using(
        module_path!(),
        "a_menu_pastes_an_image_into_a_pane_outside_copy_mode",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back to text"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"one\r\ntwo\r\nthree\r\nfour\r\nlive");
                    install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                    ws.command_in(Command::CopyMode, window, cx);
                    assert_eq!(ws.surface.copy.as_ref().unwrap().block, A);
                    ws.open_context_menu(
                        vec![crate::contextmenu::Entry::item("Paste", Command::Paste)],
                        Some(B.into()),
                        gpui_kit::Point::default(),
                        cx,
                    );
                    for key in ["down", "enter"] {
                        assert!(ws.context_menu_key(
                            &KeyDownEvent {
                                keystroke: Keystroke::parse(key).unwrap(),
                                is_held: false,
                                prefer_character_input: false,
                            },
                            window,
                            cx,
                        ));
                    }
                    assert_eq!(ws.surface.copy.as_ref().unwrap().block, A);
                })
                .unwrap();
            let upload = peer.upload_begin(B);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn copy_mode_and_remote_paste_take_only_text_from_a_mixed_clipboard() {
    with_test_workspace_using(
        module_path!(),
        "copy_mode_and_remote_paste_take_only_text_from_a_mixed_clipboard",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("copy mode text"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"one\r\ntwo\r\nthree\r\nfour\r\nlive");
                    install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                    ws.command_in(Command::CopyMode, window, cx);
                    assert!(ws.surface.copy.is_some());
                    ws.command_in(Command::Paste, window, cx);
                    assert!(ws.surface.copy.is_none());
                })
                .unwrap();
            peer.expect_text(A, "copy mode text");
            cx.write_to_clipboard(mixed_clipboard("remote text"));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.perform(Plan::Command { command: Command::Paste, block: Some(B.into()) }, window, cx).unwrap();
                })
                .unwrap();
            peer.expect_text(B, "remote text");
            peer.expect_quiet();
        },
    );
}

fn fake_source(receive: oneshot::Receiver<Result<Vec<u8>, PaneClipboardError>>) -> Source {
    Source::Fake(Box::pin(async move { receive.await.unwrap_or(Err(PaneClipboardError::Read)) }))
}

fn fake_reader<const N: usize>(cx: &mut App, selections: [Selection; N]) {
    let selections = RefCell::new(VecDeque::from(selections));
    cx.set_global(FakeReader(Box::new(move || selections.borrow_mut().pop_front().expect("unplanned paste"))));
}

#[::core::prelude::v1::test]
fn paste_guard_approval_sends_the_original_clipboard_text() {
    paste_guard("paste_guard_approval_sends_the_original_clipboard_text", Some("confirm-paste"));
}

#[::core::prelude::v1::test]
fn paste_guard_approval_uses_the_original_panes_current_mode() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "paste_guard_approval_uses_the_original_panes_current_mode",
        |workspace, cx| {
            let mut peer = Peer::new();
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                    fake_reader(cx, [Selection::CapturedText(Ok("Alpha\nBeta".into()))]);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.has_active_prompt());
            });
            workspace
                .update(cx, |ws, _, cx| {
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["focused_block_id"] = json!(B);
                    crate::workspace::tests::show_test_snapshot(ws, view);
                    crate::workspace::tests::feed_test_terminal(ws, A, b"\x1b[?2004h");
                    assert!(ws.terminals.get(A).unwrap().pane.bracketed_paste());
                    ws.paste_into(A, "later".into(), cx);
                })
                .unwrap();
            cx.run_until_parked();
            peer.expect_quiet();
            let at = cx.debug_bounds("confirm-paste").unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            peer.expect_text(A, "\x1b[200~Alpha\nBeta\x1b[201~");
            peer.expect_text(A, "\x1b[200~later\x1b[201~");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn pending_session_switch_blocks_primary_and_late_paste_confirmation() {
    let name = "pending_session_switch_blocks_primary_and_late_paste_confirmation";
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let mut peer = Peer::new();
        workspace
            .update(cx, |ws, _, cx| {
                peer.install(ws);
                install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                ws.paste_into(A, "Alpha\nBeta".into(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.has_active_prompt());
        });
        workspace
            .update(cx, |ws, _, cx| {
                ws.switches.begin_session(ws.navigation).unwrap();
                ws.switches.destination = Some("next-session".into());
                ws.paste_into(A, "primary".into(), cx);
            })
            .unwrap();
        let at = cx.debug_bounds("confirm-paste").unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.has_active_prompt()));
        peer.expect_quiet();
        workspace
            .update(cx, |ws, _, cx| {
                assert!(ws.escape_session_switch(cx));
                ws.paste_into(A, "after".into(), cx);
            })
            .unwrap();
        peer.expect_text(A, "after");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn paste_guard_releases_the_slot_if_the_stream_ended_during_confirmation() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "paste_guard_releases_the_slot_if_the_stream_ended_during_confirmation",
        |workspace, cx| {
            let mut peer = Peer::new();
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                    crate::workspace::tests::feed_test_terminal(ws, A, b"\x1b[?2004l");
                    fake_reader(cx, [Selection::CapturedText(Ok("Alpha\nBeta".into()))]);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.has_active_prompt());
            });
            workspace
                .update(cx, |ws, _, cx| {
                    let from = ws.terminals.test_follower(A);
                    let closed = rex_core::stream::DataMsg::Closed { block: A.into(), why: "stream ended".into() };
                    ws.on_data(from.data(closed), std::convert::identity);
                    assert_eq!(ws.term_error(A), Some("stream ended"));
                    assert!(ws.terminals.get(A).unwrap().pane.ready());
                    ws.paste_into(A, "later".into(), cx);
                })
                .unwrap();
            cx.run_until_parked();
            peer.expect_quiet();
            let at = cx.debug_bounds("confirm-paste").unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            assert!(!cx.update(|window, _| window.has_active_prompt()));
            peer.expect_text(A, "later");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn paste_guard_cancel_discards_the_primary_selection() {
    paste_guard("paste_guard_cancel_discards_the_primary_selection", Some("cancel-paste"));
}

#[::core::prelude::v1::test]
fn paste_guard_disabled_sends_without_asking() {
    paste_guard("paste_guard_disabled_sends_without_asking", None);
}

fn paste_guard(name: &'static str, choice: Option<&'static str>) {
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let mut peer = Peer::new();
        let text = "Lab Alpha\nLab Beta\nLab Gamma";
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                if choice.is_none() {
                    ws.settings = crate::settings::Settings::parse(r#"{"confirm_multiline_paste":false}"#);
                }
                if choice == Some("cancel-paste") {
                    ws.paste_into(A, "Lab Alpha\x1b".into(), cx);
                } else {
                    fake_reader(cx, [Selection::CapturedText(Ok(text.into()))]);
                    ws.command_in(Command::Paste, window, cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(window.has_active_prompt(), choice.is_some());
        });
        if let Some(button) = choice {
            peer.expect_quiet();
            let at = cx.debug_bounds(button).expect("rendered paste choice").center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            assert!(!cx.update(|window, _| window.has_active_prompt()));
        }
        if choice == Some("cancel-paste") {
            workspace.update(cx, |ws, _, cx| ws.paste_into(A, "plain".into(), cx)).unwrap();
            peer.expect_text(A, "plain");
        } else {
            peer.expect_text(A, "Lab Alpha\rLab Beta\rLab Gamma");
        }
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn queued_paste_uses_its_own_selection() {
    held_write_then_paste("queued_paste_uses_its_own_selection", HeldWrite::Readable);
}

#[::core::prelude::v1::test]
fn queued_paste_does_not_retarget_when_its_pane_closes() {
    held_write_then_paste("queued_paste_does_not_retarget_when_its_pane_closes", HeldWrite::ClosedPane);
}

#[::core::prelude::v1::test]
fn queued_paste_never_retries_an_invalidated_selection() {
    held_write_then_paste("queued_paste_never_retries_an_invalidated_selection", HeldWrite::Invalidated);
}

#[::core::prelude::v1::test]
fn queued_text_only_paste_rejects_a_change_during_negotiation() {
    held_write_then_paste("queued_text_only_paste_rejects_a_change_during_negotiation", HeldWrite::TextOnly);
}

#[derive(Clone, Copy)]
enum HeldWrite {
    Readable,
    ClosedPane,
    Invalidated,
    TextOnly,
}

fn held_write_then_paste(test: &'static str, case: HeldWrite) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let selection = Rc::new(Cell::new("FIRST"));
        let (changed, wait_for_change) = oneshot::channel();
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("THIRD".into()));
            let selection = selection.clone();
            let wait_for_change = Cell::new(Some(wait_for_change));
            cx.set_global(FakeReader(Box::new(move || {
                let value = selection.get();
                if value == "SECOND" && matches!(case, HeldWrite::TextOnly) {
                    let wait_for_change = wait_for_change.take().unwrap();
                    return Selection::Pending(Pending::Fake(Box::pin(async move {
                        wait_for_change.await.unwrap();
                        Selection::Error(PaneClipboardError::Changed)
                    })));
                }
                Selection::Text(Source::Fake(Box::pin(async move {
                    if value == "SECOND" && matches!(case, HeldWrite::Invalidated) {
                        Err(PaneClipboardError::Changed)
                    } else {
                        Ok(value.as_bytes().to_vec())
                    }
                })))
            })));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        let first = peer.request("block.method");
        assert_eq!(first["payload"]["args"]["data"], "FIRST");
        selection.set("SECOND");
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    if matches!(case, HeldWrite::TextOnly) {
                        ws.perform(Plan::Command { command: Command::Paste, block: Some(A.into()) }, window, cx)
                            .unwrap();
                    } else {
                        ws.command_in(Command::Paste, window, cx);
                    }
                })
                .unwrap();
        });
        drive(app, &peer);
        selection.set("THIRD");
        if matches!(case, HeldWrite::TextOnly) {
            changed.send(()).expect("text-only Paste must bind SECOND before the write reply");
        }
        if matches!(case, HeldWrite::ClosedPane) {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        show_focus(ws, B, 2, cx);
                    })
                    .unwrap();
            });
        }
        peer.expect_quiet();
        peer.reply(&first, json!({"payload": {}}));
        drive(app, &peer);
        if matches!(case, HeldWrite::Readable) {
            peer.expect_text(A, "SECOND");
        }
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn paste_reservation_cannot_cross_a_reconnect_after_target_validation() {
    with_test_clipboard_workspace(
        module_path!(),
        "paste_reservation_cannot_cross_a_reconnect_after_target_validation",
        |workspace, app| {
            let mut peer = Peer::new();
            let target = app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        peer.install(ws);
                        ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), |_| {}));
                        let target = ws.pane_paste_target(None).unwrap();
                        assert!(target.is_current(ws));
                        target
                    })
                    .unwrap()
            });
            peer.disconnect();
            peer.socket = peer.rt.block_on(async {
                tokio::time::timeout(WAIT, async {
                    let (stream, _) = peer.listener.accept().await.unwrap();
                    let socket = accept_test_stream_with_limit(stream, true, 1_048_576).await;
                    assert!(matches!(peer.events.recv().await, Some(control::Event::Back { resumed: true, connection }) if connection != target.connection));
                    socket
                }).await.unwrap()
            });
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        assert_eq!(ws.accepted_epoch(), target.connection);
                        assert!(ws.reserve_pane_paste(&target, None, false).is_none());
                    })
                    .unwrap();
            });
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_presenter_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect() {
    delayed_presenter_paste("a_presenter_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect", false);
}

#[::core::prelude::v1::test]
fn a_pane_window_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect() {
    delayed_presenter_paste("a_pane_window_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect", true);
}

fn delayed_presenter_paste(name: &str, loan: bool) {
    use crate::workspace::{presenter_window::PresenterWindow, presenters::Scope};

    with_test_clipboard_workspace(module_path!(), name, move |workspace, app| {
        for restore in [true, false] {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            let presenter = app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                let presenter = workspace
                    .update(cx, |ws, _, cx| {
                        peer.install(ws);
                        let mut view = ws.snapshot().raw().clone();
                        let layer = &mut view["windows"][0]["layers"][0];
                        layer["layout"] = json!({"block_id": A});
                        let scope = if loan {
                            layer["kind"] = json!("floating");
                            layer["layer_id"] = json!("float");
                            Scope::Layer { tab: "w1".into(), layer: "float".into() }
                        } else {
                            Scope::Tab("w1".into())
                        };
                        crate::workspace::tests::show_test_snapshot(ws, view);
                        ws.open_test_presenter_scope(scope, cx).downcast::<PresenterWindow>().unwrap()
                    })
                    .unwrap();
                if loan {
                    presenter.update(cx, |_, window, cx| {
                        workspace.update(cx, |ws, _, cx| {
                            let token = ws.lent_pane_presenter(A).expect("fixture loan");
                            ws.with_surface(crate::workspace::SurfaceKey::Presenter(token), |ws| {
                                let entries = ws.terminal_menu(A);
                                let paste = entries.iter().position(|row| matches!(row,
                                    crate::contextmenu::Entry::Item(item) if item.action == Some(Command::Paste) && item.enabled
                                )).expect("public Paste row");
                                ws.open_context_menu(entries, Some(A.into()), gpui_kit::point(gpui_kit::px(20.), gpui_kit::px(50.)), cx);
                                ws.surface.menu.as_mut().unwrap().selected = Some(paste);
                                let enter = KeyDownEvent { keystroke: Keystroke::parse("enter").unwrap(), is_held: false, prefer_character_input: false };
                                assert!(ws.context_menu_key(&enter, window, cx));
                            }).unwrap();
                        }).unwrap();
                    }).unwrap();
                } else {
                    let target = presenter.read(cx).unwrap().input_target(cx).expect("admitted presenter target");
                    workspace.update(cx, |ws, _, cx| {
                        ws.paste_on_surface(target, super::PasteContent::Clipboard { allow_image: false }, cx);
                    }).unwrap();
                }
                presenter
            });
            drive(app, &peer);
            peer.expect_quiet();
            if restore {
                app.update(|cx| presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap());
            } else {
                peer.disconnect();
                peer.socket = peer.rt.block_on(async {
                    tokio::time::timeout(WAIT, async {
                        let (stream, _) = peer.listener.accept().await.unwrap();
                        let socket = accept_test_stream_with_limit(stream, true, 1_048_576).await;
                        assert!(matches!(peer.events.recv().await, Some(control::Event::Back { resumed: true, .. })));
                        socket
                    })
                    .await
                    .unwrap()
                });
            }
            send.send(Ok(b"not replayed".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_quiet();
        }
    });
}

// Keep these red reproductions separate from the supported timing contract below.
#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn slow_copy_mode_paste_holds_the_motion_and_its_commit() {
    gated_copy_mode_paste("slow_copy_mode_paste_holds_the_motion_and_its_commit", "h", Ok(b"SECOND".to_vec()), false);
}

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn slow_copy_mode_paste_keys_and_release_precede_focus() {
    gated_copy_mode_paste("slow_copy_mode_paste_keys_and_release_precede_focus", "h", Ok(b"SECOND".to_vec()), true);
}

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn failed_copy_mode_paste_holds_enter_until_the_read_settles() {
    gated_copy_mode_paste(
        "failed_copy_mode_paste_holds_enter_until_the_read_settles",
        "enter",
        Err(PaneClipboardError::Read),
        false,
    );
}

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn empty_copy_mode_paste_holds_enter_until_the_read_settles() {
    gated_copy_mode_paste("empty_copy_mode_paste_holds_enter_until_the_read_settles", "enter", Ok(Vec::new()), false);
}

fn gated_copy_mode_paste(
    test: &'static str,
    next: &'static str,
    result: Result<Vec<u8>, PaneClipboardError>,
    interleave_focus: bool,
) {
    with_test_clipboard_workspace_configured(
        module_path!(),
        test,
        |child, _| {
            child.arg("--ignored");
        },
        move |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            let key = |chord, text: Option<&str>| KeyDownEvent {
                keystroke: Keystroke { key_char: text.map(str::to_owned), ..Keystroke::parse(chord).unwrap() },
                is_held: false,
                prefer_character_input: false,
            };
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("original clipboard".into()));
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                        terminal.vt_write(b"selected\r\nlive");
                        if interleave_focus {
                            terminal.vt_write(b"\x1b[>11u");
                        }
                        install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                        ws.surface.focus.focus(window, cx);
                        ws.command_in(Command::CopyMode, window, cx);
                        for chord in ["k", "0", "v", "l", "l"] {
                            ws.on_key_down(&key(chord, None), window, cx);
                        }
                        assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("sel"));
                        ws.on_key_down(&key("ctrl-shift-v", None), window, cx);
                    })
                    .unwrap();
            });
            app.run_until_parked();
            app.update(|cx| {
                let mut press = |chord: &'static str, code: u32, typed: Option<&str>| {
                    TEST_DOWN.set(Some(code));
                    let event = key(chord, (chord != "enter").then_some(chord));
                    let dispatch = cx
                        .update_window(workspace.into(), |_, window, cx| {
                            window.draw(cx).clear(cx);
                            window.dispatch_event(gpui_kit::PlatformInput::KeyDown(event), cx)
                        })
                        .unwrap();
                    // The platform's ordinary text fallback calls the pane input handler.
                    if let Some(typed) = typed.filter(|_| dispatch.propagate && !dispatch.default_prevented) {
                        workspace
                            .update(cx, |ws, window, cx| ws.replace_text_in_range(None, typed, window, cx))
                            .unwrap();
                    }
                    TEST_DOWN.set(None);
                };
                press(next, if next == "h" { 43 } else { 36 }, (next == "h").then_some("h"));
                if interleave_focus {
                    press("j", 44, Some("é"));
                    cx.update_window(workspace.into(), |_, window, cx| {
                        TEST_UP.set(Some((43, Modifiers::default())));
                        let event = gpui_kit::KeyUpEvent { keystroke: Keystroke::parse("h").unwrap() };
                        window.dispatch_event(gpui_kit::PlatformInput::KeyUp(event), cx);
                        TEST_UP.set(None);
                    })
                    .unwrap();
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.submit_focus(FocusRequest::Block(B.into()));
                        })
                        .unwrap();
                }
            });
            app.run_until_parked();
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        assert_eq!(
                            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
                            Some("original clipboard")
                        );
                        assert!(ws.surface.copy.is_some());
                        assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("sel"));
                    })
                    .unwrap();
            });
            send.send(result).unwrap();
            drive(app, &peer);
            if next == "h" {
                let write = peer.request("block.method");
                assert_eq!(write["payload"]["block_id"], A);
                assert_eq!(write["payload"]["args"]["data"], "SECOND");
                peer.expect_quiet();
                peer.reply(&write, json!({"payload": {}}));
                let expect_key = |peer: &mut Peer, key, action, text| {
                    let request = peer.request("client.key");
                    assert!(request["payload"]["block_id"].as_str().is_none_or(|block| block == A));
                    assert_eq!(request["payload"]["key"]["key"], key);
                    assert_eq!(request["payload"]["key"]["action"], action);
                    assert_eq!(request["payload"]["key"]["text"], text);
                    peer.reply(&request, json!({"payload": {"handled": false}}));
                };
                expect_key(&mut peer, "h", "press", "h");
                if interleave_focus {
                    expect_key(&mut peer, "é", "press", "é");
                    expect_key(&mut peer, "h", "release", "");
                    let focus = peer.request("session.focus_block");
                    assert_eq!(focus["payload"]["block_id"], B);
                    peer.reply_with_focus(&focus, B);
                }
            }
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        assert!(ws.surface.copy.is_none());
                        if next == "enter" {
                            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("sel"));
                        }
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn empty_paste_keeps_copy_mode_selection_for_enter() {
    copy_mode_paste_keeps_selection("empty_paste_keeps_copy_mode_selection_for_enter", false);
}

#[::core::prelude::v1::test]
fn failed_paste_keeps_copy_mode_selection_for_enter() {
    copy_mode_paste_keeps_selection("failed_paste_keeps_copy_mode_selection_for_enter", true);
}

fn copy_mode_paste_keeps_selection(test: &'static str, failed: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let key = |chord| KeyDownEvent {
            keystroke: Keystroke::parse(chord).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        app.update(|cx| {
            let selection = if failed {
                Selection::Text(Source::Fake(Box::pin(async { Err(PaneClipboardError::Read) })))
            } else {
                Selection::Empty
            };
            fake_reader(cx, [selection]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"selected\r\nlive");
                    install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                    ws.surface.focus.focus(window, cx);
                    ws.command_in(Command::CopyMode, window, cx);
                    for chord in ["k", "0", "v", "l"] {
                        ws.on_key_down(&key(chord), window, cx);
                    }
                    assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("se"));
                    ws.on_key_down(&key("ctrl-shift-v"), window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.surface.copy.is_some());
                    assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("se"));
                    ws.on_key_down(&key("enter"), window, cx);
                    assert!(ws.surface.copy.is_none());
                    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("se"));
                })
                .unwrap();
        });
        drive(app, &peer);
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn late_image_stays_with_the_captured_pane_while_text_can_paste_elsewhere() {
    with_test_clipboard_workspace(
        module_path!(),
        "late_image_stays_with_the_captured_pane_while_text_can_paste_elsewhere",
        |workspace, app| {
            let mut peer = Peer::new();
            let (image, first) = oneshot::channel();
            let (busy, second) = oneshot::channel();
            let (text, third) = oneshot::channel();
            app.update(|cx| {
                fake_reader(
                    cx,
                    [
                        Selection::Image(ImageFormat::Png, fake_source(first)),
                        Selection::Image(ImageFormat::Png, fake_source(second)),
                        Selection::Text(fake_source(third)),
                    ],
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.command_in(Command::Paste, window, cx);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["focused_block_id"] = json!(B);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        ws.command_in(Command::Paste, window, cx);
                        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "An image paste is already in progress.");
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            assert!(busy.is_canceled());
            text.send(Ok(b"while image reads".to_vec())).unwrap();
            app.run_until_parked();
            peer.expect_text(B, "while image reads");
            peer.expect_quiet();

            image.send(Ok(PNG.to_vec())).unwrap();
            app.run_until_parked();
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn late_clipboard_results_are_dropped_after_pane_connection_or_owner_changes() {
    with_test_clipboard_workspace(
        module_path!(),
        "late_clipboard_results_are_dropped_after_pane_connection_or_owner_changes",
        |workspace, app| {
            let mut peer = Peer::new();
            for (mode, changed) in [
                (true, "pane"),
                (false, "pane"),
                (true, "connection"),
                (false, "connection"),
                (true, "control"),
                (false, "control"),
                (true, "owner"),
                (false, "owner"),
            ] {
                let (send, receive) = oneshot::channel();
                let started = Rc::new(Cell::new(false));
                app.update(|cx| {
                    let observed = started.clone();
                    let source = Source::Fake(Box::pin(async move {
                        observed.set(true);
                        receive.await.unwrap()
                    }));
                    let selection =
                        if mode { Selection::Image(ImageFormat::Png, source) } else { Selection::Text(source) };
                    fake_reader(cx, [selection]);
                    workspace
                        .update(cx, |ws, window, cx| {
                            peer.install(ws);
                            ws.terminals.lift_test_tombstones();
                            ws.command_in(Command::Paste, window, cx);
                            match changed {
                                "pane" => {
                                    ws.terminals.control_closed(A);
                                }
                                "connection" => crate::workspace::tests::accept_test_later_handshake(ws),
                                "control" => reinstall_test_control_at_accepted_epoch(ws),
                                _ => {}
                            }
                        })
                        .unwrap();
                });
                app.run_until_parked();
                assert!(started.get(), "the {changed} case must reach the clipboard read (image: {mode})");
                let result = if changed == "owner" {
                    Err(PaneClipboardError::Changed)
                } else {
                    Ok(if mode { PNG } else { b"valid stale text" }.to_vec())
                };
                send.send(result).unwrap();
                app.run_until_parked();
                app.update(|cx| {
                    workspace.update(cx, |ws, _, _| assert!(ws.image_paste.start().is_ok())).unwrap();
                });
                peer.expect_quiet();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn a_read_failure_releases_the_image_slot_without_pasting_legacy_text() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_read_failure_releases_the_image_slot_without_pasting_legacy_text",
        |workspace, app| {
            let mut peer = Peer::new();
            for (error, expected) in [
                (PaneClipboardError::Read, super::IMAGE_READ_ERROR),
                (PaneClipboardError::TooLarge, super::IMAGE_TOO_LARGE),
            ] {
                let (send, receive) = oneshot::channel();
                app.update(|cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("never paste this text".into()));
                    fake_reader(cx, [Selection::Image(ImageFormat::Png, fake_source(receive))]);
                    workspace
                        .update(cx, |ws, window, cx| {
                            peer.install(ws);
                            ws.command_in(Command::Paste, window, cx);
                        })
                        .unwrap();
                });
                send.send(Err(error)).unwrap();
                app.run_until_parked();
                app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), expected);
                            assert!(ws.image_paste.start().is_ok());
                        })
                        .unwrap();
                });
                peer.expect_quiet();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn slow_text_keeps_its_place_before_enter_and_uses_the_original_bracketed_mode() {
    with_test_clipboard_workspace(
        module_path!(),
        "slow_text_keeps_its_place_before_enter_and_uses_the_original_bracketed_mode",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            let enter = RexKey::named("enter");
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        let terminal = |enabled| {
                            let mut term = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                            term.vt_write(if enabled { b"\x1b[?2004h" } else { b"\x1b[?2004l" });
                            Pane::for_terminal(term).unwrap()
                        };
                        install_test_mirror(ws, A, terminal(true));
                        ws.command_in(Command::Paste, window, cx);
                        install_test_mirror(ws, A, terminal(false));
                        install_test_mirror(ws, B, terminal(false));
                        ws.send_key(enter.clone(), cx);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["focused_block_id"] = json!(B);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            send.send(Ok(b"slow\ntext".to_vec())).unwrap();
            app.run_until_parked();
            peer.expect_text(A, "\x1b[200~slow\ntext\x1b[201~");
            let request = peer.request("client.key");
            assert_eq!(request["payload"]["key"], enter.to_json());
            assert!(request["payload"].get("block_id").is_none());
            peer.reply(&request, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn pending_clipboard_negotiation_keeps_the_original_bracketed_mode() {
    with_test_clipboard_workspace(
        module_path!(),
        "pending_clipboard_negotiation_keeps_the_original_bracketed_mode",
        |workspace, app| {
            let mut peer = Peer::new();
            let (release, waiting) = oneshot::channel();
            let probing = Rc::new(Cell::new(false));
            let terminal = |enabled| {
                let mut term = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                term.vt_write(if enabled { b"\x1b[?2004h" } else { b"\x1b[?2004l" });
                Pane::for_terminal(term).unwrap()
            };
            app.update(|cx| {
                let started = probing.clone();
                fake_reader(
                    cx,
                    [Selection::Pending(Pending::Fake(Box::pin(async move {
                        started.set(true);
                        waiting.await.unwrap();
                        Selection::Text(Source::Fake(Box::pin(async { Ok(b"slow\ntext".to_vec()) })))
                    })))],
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        install_test_mirror(ws, A, terminal(true));
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            assert!(probing.get());
            let enter = RexKey::named("enter");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        install_test_mirror(ws, A, terminal(false));
                        ws.send_key(enter.clone(), cx);
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            release.send(()).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "\x1b[200~slow\ntext\x1b[201~");
            let request = peer.request("client.key");
            assert_eq!(request["payload"]["key"], enter.to_json());
            peer.reply(&request, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn mouse_reports_follow_paste_awaiting_focus_without_retargeting_it() {
    with_test_clipboard_workspace(
        module_path!(),
        "mouse_reports_follow_paste_awaiting_focus_without_retargeting_it",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_mouse_ordered(ws, &peer.ctl);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_next_pane");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.submit_focus(FocusRequest::Block(A.into()));
                        // The mouse gesture is addressed to B regardless of the later focus choice.
                        ws.write(B, b"\x1b[<0;1;1M");
                        ws.write(B, b"\x1b[<0;1;1m");
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let early = peer.request_within("block.method", QUIET);
            assert!(early.is_none(), "mouse report overtook paste awaiting focus: {early:?}");

            peer.reply(&focus, json!({"payload": {"revision": 2}}));
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
            drive(app, &peer);
            peer.expect_text(B, "paste");

            let click_focus = peer.request("session.focus_block");
            peer.reply(&click_focus, json!({"payload": {"revision": 3}}));
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, A, 3, cx)).unwrap());
            let reports = peer.request("block.method");
            assert_eq!(reports["payload"]["block_id"], B);
            assert_eq!(reports["payload"]["args"]["data"], "\x1b[<0;1;1M\x1b[<0;1;1m");
            peer.expect_quiet();
            peer.reply(&reports, json!({"payload": {}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn typed_press_and_release_wait_for_paste_awaiting_focus() {
    typed_mouse_waits_for_paste("typed_press_and_release_wait_for_paste_awaiting_focus", true);
}

#[::core::prelude::v1::test]
fn typed_release_of_an_acknowledged_press_waits_for_paste_awaiting_focus() {
    typed_mouse_waits_for_paste("typed_release_of_an_acknowledged_press_waits_for_paste_awaiting_focus", false);
}

fn typed_mouse_waits_for_paste(test: &'static str, press_while_pasting: bool) {
    const PRESS: &str = "\x1b[<0;1;1M";
    const RELEASE: &str = "\x1b[<0;1;1m";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let press = app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, _, _| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    (!press_while_pasting)
                        .then(|| ws.press_terminal_mouse(B, PRESS.as_bytes().to_vec(), false).unwrap())
                })
                .unwrap()
        });
        if !press_while_pasting {
            peer.expect_text(B, PRESS);
        }
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        let focus = peer.request("session.focus_next_pane");
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let press =
                        press.unwrap_or_else(|| ws.press_terminal_mouse(B, PRESS.as_bytes().to_vec(), false).unwrap());
                    ws.release_terminal_mouse(B, press, RELEASE.as_bytes().to_vec());
                })
                .unwrap();
        });
        let early = peer.request_within("block.method", QUIET);
        assert!(early.is_none(), "typed mouse report overtook paste awaiting focus: {early:?}");

        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
        drive(app, &peer);
        peer.expect_text(B, "paste");

        if press_while_pasting {
            let press = peer.request("block.method");
            assert_eq!(press["payload"]["block_id"], B);
            assert_eq!(press["payload"]["args"]["data"], PRESS);
            peer.expect_quiet();
            peer.reply(&press, json!({"payload": {}}));
        }
        peer.expect_text(B, RELEASE);
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn settled_paste_never_retargets_after_the_pane_closes() {
    with_test_clipboard_workspace(
        module_path!(),
        "settled_paste_never_retargets_after_the_pane_closes",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("only for A".into()));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_mouse_ordered(ws, &peer.ctl);
                        assert_eq!(ws.focused_block().as_deref(), Some(A));
                        ws.call_ordered("fixture.hold", json!({}));
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let hold = peer.request("fixture.hold");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        show_focus(ws, B, 2, cx);
                        ws.write(B, b"\x1b[<0;1;1M");
                    })
                    .unwrap()
            });
            peer.reply(&hold, json!({"payload": {}}));
            drive(app, &peer);
            peer.expect_text(B, "\x1b[<0;1;1M");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn queued_press_blocks_its_release_when_the_paste_finishes_during_enqueue() {
    with_test_clipboard_workspace(
        module_path!(),
        "queued_press_blocks_its_release_when_the_paste_finishes_during_enqueue",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        peer.install(ws);
                        start_mouse_ordered(ws, &peer.ctl);
                        ws.call_ordered("fixture.hold", json!({}));
                    })
                    .unwrap()
            });
            let hold = peer.request("fixture.hold");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        let finishing_paste = ws.focus_order.track_pane_input(ws.accepted_epoch());
                        ws.ordered_tx.as_ref().unwrap().before_pane_write(move || drop(finishing_paste));
                        ws.write(A, b"\x1b[<0;1;1M");
                        ws.write(A, b"\x1b[<0;1;1m");
                    })
                    .unwrap()
            });
            peer.expect_quiet();
            peer.reply(&hold, json!({"payload": {}}));
            peer.expect_text(A, "\x1b[<0;1;1M\x1b[<0;1;1m");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn click_queued_behind_paste_and_enter_waits_for_enters_reply() {
    click_waits_for_enters_reply("click_queued_behind_paste_and_enter_waits_for_enters_reply", true);
}

#[::core::prelude::v1::test]
fn click_after_enter_is_submitted_still_waits_for_enters_reply() {
    click_waits_for_enters_reply("click_after_enter_is_submitted_still_waits_for_enters_reply", false);
}

fn click_waits_for_enters_reply(test: &'static str, click_while_pasting: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    if click_while_pasting {
                        ws.write(A, b"\x1b[<0;1;1M");
                    }
                })
                .unwrap();
        });
        drive(app, &peer);
        peer.expect_text(A, "paste");
        let key = peer.request("client.key");
        assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
        assert!(key["payload"].get("block_id").is_none());
        if !click_while_pasting {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        assert!(!ws.focus_order.pending(ws.accepted_epoch()));
                        ws.write(A, b"\x1b[<0;1;1M");
                    })
                    .unwrap()
            });
        }
        peer.expect_quiet();
        peer.reply(&key, json!({"payload": {}}));
        peer.expect_text(A, "\x1b[<0;1;1M");
        peer.expect_quiet();
    });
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

#[::core::prelude::v1::test]
fn next_pane_paste_enter_reaches_b_with_the_x11_reader() {
    ordered_focus_paste_enter(
        "next_pane_paste_enter_reaches_b_with_the_x11_reader",
        true,
        B,
        Command::CyclePane(true),
        "session.focus_next_pane",
    );
}

#[::core::prelude::v1::test]
fn next_pane_paste_enter_reaches_b_with_the_wayland_reader() {
    ordered_focus_paste_enter(
        "next_pane_paste_enter_reaches_b_with_the_wayland_reader",
        false,
        B,
        Command::CyclePane(true),
        "session.focus_next_pane",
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

#[::core::prelude::v1::test]
fn a_peer_cannot_redirect_a_paste_after_a_click() {
    paste_after_click("a_peer_cannot_redirect_a_paste_after_a_click", false);
}

#[::core::prelude::v1::test]
fn closing_the_clicked_pane_discards_the_queued_paste() {
    paste_after_click("closing_the_clicked_pane_discards_the_queued_paste", true);
}

fn paste_after_click(test: &'static str, close: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, [Selection::CapturedText(Ok("only for B".into()))]);
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    ws.focus_pane(B, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        let click = peer.request("session.focus_block");
        assert_eq!(click["payload"]["block_id"], B);
        peer.reply(&click, json!({"payload": {"revision": 2}}));
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    if close {
                        let mut view = ws.snapshot().raw().clone();
                        view["windows"][0]["layers"][0]["blocks"]
                            .as_array_mut()
                            .unwrap()
                            .retain(|b| b["block_id"] != B);
                        crate::workspace::tests::show_test_snapshot(ws, view);
                    }
                    show_focus(ws, C, 3, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        if !close {
            peer.expect_text(B, "only for B");
            let enter = peer.request("client.key");
            assert_eq!(enter["payload"]["block_id"], B);
            assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
            peer.reply(&enter, json!({"payload": {}}));
        }
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_peer_cannot_redirect_a_paste_after_relative_focus() {
    let test = "a_peer_cannot_redirect_a_paste_after_relative_focus";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        let next = peer.request("session.focus_next_pane");
        peer.reply(&next, json!({"payload": {"revision": 2}}));
        app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, C, 3, cx)).unwrap());
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        peer.expect_quiet();
        app.update(|cx| {
            let ws = workspace.read(cx).unwrap();
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), super::UNCONFIRMED_FOCUS);
        });
    });
}

#[::core::prelude::v1::test]
fn enter_while_a_paste_waits_cannot_outlive_an_already_refused_click() {
    let test = "enter_while_a_paste_waits_cannot_outlive_an_already_refused_click";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, ["only for B", "fresh for A"].map(|text| Selection::CapturedText(Ok(text.into()))));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.focus_pane(B, cx);
                    ws.call_ordered("fixture.hold", json!({}));
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        let click = peer.request("session.focus_block");
        let hold = peer.request("fixture.hold");
        peer.reply(&click, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        drive(app, &peer);
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.pending_pane_focus().is_none());
                    assert!(ws.focus_order.pane_input_pending(ws.accepted_epoch()));
                    ws.send_key(RexKey::named("enter"), cx);
                    show_focus(ws, A, 2, cx);
                    assert!(ws.pending_pane_focus().is_none());
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-fresh", json!({}));
                })
                .unwrap()
        });
        peer.reply(&hold, json!({"payload": {}}));
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        drive(app, &peer);
        peer.expect_text(A, "fresh for A");
        let enter = peer.request("client.key");
        assert!(enter["payload"]["block_id"].as_str().is_none_or(|target| target == A));
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&enter, json!({"payload": {}}));
        let barrier = peer.request("fixture.after-fresh");
        peer.reply(&barrier, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn refused_focus_cancels_only_the_waiting_paste() {
    let test = "refused_focus_cancels_only_the_waiting_paste";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, ["only for B", "fresh"].map(|s| Selection::CapturedText(Ok(s.into()))));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.focus_pane(B, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        let click = peer.request("session.focus_block");
        peer.reply(&click, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        app.update(|cx| workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap());
        drive(app, &peer);
        peer.expect_text(A, "fresh");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn next_pane_then_click_the_still_visible_pane_then_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "next_pane_then_click_the_still_visible_pane_then_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("paste after click".into()));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.focus_pane(A, cx);
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let next = peer.request("session.focus_next_pane");
            peer.reply(&next, json!({"payload": {"revision": 2}}));
            let click = peer.request("session.focus_block");
            assert_eq!(click["payload"]["block_id"], A);
            peer.reply(&click, json!({"payload": {"revision": 3}}));
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, A, 3, cx)).unwrap());
            drive(app, &peer);
            peer.expect_text(A, "paste after click");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn refused_later_text_chunk_discards_queued_input() {
    failed_later_text_chunk_discards_queued_input("refused_later_text_chunk_discards_queued_input", false, B);
}

#[::core::prelude::v1::test]
fn unanswered_later_text_chunk_discards_queued_input() {
    failed_later_text_chunk_discards_queued_input("unanswered_later_text_chunk_discards_queued_input", true, B);
}

#[::core::prelude::v1::test]
fn a_no_op_focus_does_not_release_keys_after_a_failed_paste() {
    failed_later_text_chunk_discards_queued_input("a_no_op_focus_does_not_release_keys_after_a_failed_paste", false, A);
}

fn failed_later_text_chunk_discards_queued_input(test: &'static str, unanswered: bool, focused_after: &str) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        use rex_core::input::PhysicalKey;

        let mut peer = Peer::new();
        let (report, mut reports) = mpsc::unbounded_channel();
        let repeat_after_focus = !unanswered && focused_after == B;
        if unanswered {
            peer.ctl = peer.ctl.with_short_reply_deadline();
        }
        let physical = PhysicalKey { code: 41, pair_release: true };
        app.update(|cx| {
            let len = if unanswered { 2_097_152 } else { 1_048_576 };
            cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(len)));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    if focused_after == A {
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    }
                    ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), move |msg| {
                        let _ = report.send(msg);
                    }));
                    start_ordered(ws, &peer.ctl);
                    if repeat_after_focus {
                        let press = RexKey::named("f");
                        let hold = ws
                            .input
                            .as_ref()
                            .unwrap()
                            .physical_key(SESSION, A, press.to_json(), &[], physical, false)
                            .unwrap();
                        ws.hold_terminal_key(physical.code, press, hold);
                    }
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.send_remote_key(RexKey::named("a"), Some(A), cx);
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.send_key(RexKey::named("b"), cx);
                    if repeat_after_focus {
                        ws.send_key_with_prefix(
                            RexKey { action: "repeat", ..RexKey::named("f") },
                            &[],
                            Some(physical),
                            cx,
                        );
                    }
                    ws.send_remote_key(RexKey::named("c"), Some(A), cx);
                })
                .unwrap();
        });
        if repeat_after_focus {
            let press = peer.request("client.key");
            assert_eq!(press["payload"]["key"], RexKey::named("f").to_json());
            peer.reply(&press, json!({"payload": {}}));
        }
        drive(app, &peer);
        let first = peer.request("block.method");
        assert_eq!(first["payload"]["block_id"], A);
        peer.reply(&first, json!({"payload": {}}));
        let second = peer.request("block.method");
        assert_eq!(second["payload"]["block_id"], A);
        peer.expect_quiet();
        if !unanswered {
            peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        }
        let msg = peer.rt.block_on(async { tokio::time::timeout(WAIT, reports.recv()).await.unwrap().unwrap() });
        assert!(msg.contains("terminal input was dropped"), "{msg}");
        assert_eq!(msg.contains("the last of it may still arrive"), unanswered, "{msg}");
        let view = peer.request("session.view");
        peer.reply_with_focus(&view, A);
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let view = peer.request("session.view");
        app.update(|cx| {
            workspace.update(cx, |ws, _, _| assert!(ws.focus_order.pending(ws.accepted_epoch()))).unwrap();
        });
        peer.reply_with_focus(&view, focused_after);
        if focused_after == B {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("b").to_json());
            peer.reply(&key, json!({"payload": {}}));
        }
        if repeat_after_focus {
            let repeat = peer.request("client.key");
            assert_eq!(repeat["payload"]["key"]["action"], "repeat");
            assert!(repeat["payload"].get("block_id").is_none());
            peer.reply(&repeat, json!({"payload": {}}));
        }
        peer.expect_quiet();
        app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::named("z"), cx)).unwrap());
        let fresh = peer.request("client.key");
        assert_eq!(fresh["payload"]["key"], RexKey::named("z").to_json());
        peer.reply(&fresh, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn failed_text_write_discards_later_text_in_a_but_leaves_other_pane_input_and_images() {
    with_test_clipboard_workspace(
        module_path!(),
        "failed_text_write_discards_later_text_in_a_but_leaves_other_pane_input_and_images",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(1_048_576)));
                fake_reader(
                    cx,
                    [
                        Selection::Legacy,
                        Selection::Text(Source::Fake(Box::pin(async { Ok(b"queued text in A".to_vec()) }))),
                        Selection::Image(ImageFormat::Png, Source::Fake(Box::pin(async { Ok(PNG.to_vec()) }))),
                    ],
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), |_| {}));
                        start_mouse_ordered(ws, &peer.ctl);
                        let destination = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                        ws.start_receipt(destination, cx).unwrap();
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            let first = peer.request("block.method");
            peer.reply(&first, json!({"payload": {}}));
            let second = peer.request("block.method");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.write(A, b"\x1b[<0;1;1M");
                        ws.write(B, b"\x1b[<0;1;1M");
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.command_on(A, Command::Paste, window, cx);
                        show_focus(ws, B, 2, cx);
                        ws.send_key(RexKey::named("b"), cx);
                        ws.command_on(A, Command::Paste, window, cx);
                        ws.write(A, b"\x1b[<0;1;1m");
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            let report = peer.request("block.method");
            assert_eq!(report["payload"]["block_id"], B);
            assert_eq!(report["payload"]["args"]["data"], "\x1b[<0;1;1M");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| assert!(ws.focus_order.pane_input_pending(ws.accepted_epoch())))
                    .unwrap();
            });
            peer.reply(&report, json!({"payload": {}}));
            let view = peer.request("session.view");
            peer.reply_with_focus(&view, A);
            drive(app, &peer);
            let view = peer.request("session.view");
            peer.reply_with_focus(&view, B);
            let b = peer.request("client.key");
            assert_eq!(b["payload"]["key"], RexKey::named("b").to_json());
            peer.reply(&b, json!({"payload": {}}));
            drive(app, &peer);
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
            app.update(|cx| {
                let receipt = workspace.read(cx).unwrap().copy_receipt().unwrap();
                assert_eq!(receipt.lines().count(), 4);
                assert_eq!(receipt.lines().last().unwrap().split_once(' ').unwrap().1, "waiting input discarded C1");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn failed_paste_drops_enter_for_the_pane_that_received_the_text_not_the_old_view() {
    with_test_clipboard_workspace(
        module_path!(),
        "failed_paste_drops_enter_for_the_pane_that_received_the_text_not_the_old_view",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(1_048_576)));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), |_| {}));
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_next_pane");
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
            peer.reply(&focus, json!({"payload": {"revision": 2}}));
            drive(app, &peer);
            let first = peer.request("block.method");
            assert_eq!(first["payload"]["block_id"], B);
            peer.reply(&first, json!({"payload": {}}));
            let second = peer.request("block.method");
            assert_eq!(second["payload"]["block_id"], B);
            peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            let view = peer.request("session.view");
            peer.reply_with_focus(&view, B);
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn one_pane_next_pane_then_paste_then_enter() {
    ordered_focus_paste_enter(
        "one_pane_next_pane_then_paste_then_enter",
        false,
        A,
        Command::CyclePane(true),
        "session.focus_next_pane",
    );
}

#[::core::prelude::v1::test]
fn one_pane_focus_right_then_paste_then_enter() {
    ordered_focus_paste_enter(
        "one_pane_focus_right_then_paste_then_enter",
        false,
        A,
        Command::Focus("right"),
        "session.focus_direction",
    );
}

#[::core::prelude::v1::test]
fn one_pane_next_tab_then_paste_then_enter() {
    ordered_focus_paste_enter(
        "one_pane_next_tab_then_paste_then_enter",
        false,
        A,
        Command::NextTab,
        "session.focus_next_window",
    );
}

#[::core::prelude::v1::test]
fn restore_float_then_paste_waits_for_the_restored_pane_to_get_focus() {
    ordered_focus_paste_enter(
        "restore_float_then_paste_waits_for_the_restored_pane_to_get_focus",
        false,
        B,
        Command::RestoreFloat("fixture-float".into()),
        "session.set_layer_state",
    );
}

fn ordered_focus_paste_enter(
    test: &'static str,
    legacy: bool,
    recipient: &'static str,
    command: Command,
    method: &'static str,
) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let starts = Rc::new(Cell::new(0));
        let text = if legacy { "x".repeat(1_048_576) + "tail" } else { "paste".into() };
        let restore = matches!(command, Command::RestoreFloat(_));
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            let starts = starts.clone();
            cx.set_global(FakeReader(Box::new(move || {
                starts.set(starts.get() + 1);
                if legacy {
                    Selection::Legacy
                } else {
                    Selection::Text(Source::Fake(Box::pin(async { Ok(b"paste".to_vec()) })))
                }
            })));
            workspace
                .update(cx, |ws, _, _| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    if recipient == A || restore {
                        let mut snapshot = ws.snapshot().raw().clone();
                        let layers = snapshot["windows"][0]["layers"].as_array_mut().unwrap();
                        let second = layers[0]["blocks"].as_array_mut().unwrap().pop().unwrap();
                        if restore {
                            layers.push(json!({"layer_id": "fixture-float", "kind": "floating", "state": "minimized", "blocks": [second]}));
                            ws.surface.float_shelf.accept_tab(Some(crate::float_shelf::Tab::new(ws.accepted_epoch(), ws.endpoint(), SESSION, "w1")));
                        }
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    }
                })
                .unwrap();
        });
        {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(command, window, cx);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap()
            });
            let focus = peer.request(method);
            assert_eq!(starts.get(), 1, "the gesture binds the selection before the navigation reply");
            let revision = 2;
            peer.reply(&focus, json!({"payload": {"revision": revision}}));
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        if restore {
                            let mut snapshot = ws.snapshot().raw().clone();
                            snapshot["windows"][0]["layers"][1]["state"] = json!("normal");
                            crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        }
                        show_focus(ws, recipient, revision, cx);
                    })
                    .unwrap()
            });
            drive(app, &peer);
            let mut received = String::new();
            while received.len() < text.len() {
                let write = peer.request("block.method");
                assert_eq!(write["payload"]["block_id"], recipient, "the paste must use the settled focus");
                assert_eq!(write["payload"]["method"], "write");
                received.push_str(write["payload"]["args"]["data"].as_str().unwrap());
                peer.expect_quiet();
                peer.reply(&write, json!({"payload": {}}));
            }
            assert!(received == text);
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            assert_eq!(key["payload"]["block_id"].as_str().unwrap_or(recipient), recipient);
            peer.reply(&key, json!({"payload": {}}));
            drive(app, &peer);
            assert_eq!(starts.get(), 1);
        }
        peer.expect_quiet();
    });
}

fn start_split(ws: &mut Workspace, peer: &Peer) {
    peer.install(ws);
    start_ordered(ws, &peer.ctl);
    ws.theme_delivery.suspend();
    let mut view = ws.snapshot().raw().clone();
    view["session_id"] = json!(SESSION);
    view["revision"] = json!(1);
    let layer = &mut view["windows"][0]["layers"][0];
    layer["kind"] = json!("tiled");
    layer["layout"] = json!({"split": {"direction": "horizontal", "ratio": 0.5,
        "before": {"block_id": A}, "after": {"block_id": B}}});
    ws.on_view(view);
}

#[::core::prelude::v1::test]
fn a_second_click_owns_typing_during_the_first_clicks_refresh() {
    let name = "a_second_click_owns_typing_during_the_first_clicks_refresh";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    start_split(ws, &peer);
                    ws.focus_pane(B, cx);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                    ws.send_key(RexKey::typed('x'), cx);
                    ws.focus_pane(A, cx);
                    ws.send_key(RexKey::typed('y'), cx);
                })
                .unwrap();
        });
        let first = peer.request("session.focus_block");
        assert_eq!(first["payload"]["block_id"], B);
        let _read = peer.request("session.view");
        peer.reply(&first, json!({"payload": {"revision": 2}}));
        let x = peer.request("client.key");
        assert_eq!(x["payload"]["block_id"], B);
        assert_eq!(x["payload"]["key"]["text"], "x");
        peer.reply(&x, json!({"payload": {}}));
        let second = peer.request("session.focus_block");
        assert_eq!(second["payload"]["block_id"], A);
        peer.reply(&second, json!({"payload": {"revision": 3}}));
        let y = peer.request("client.key");
        assert_eq!(y["payload"]["block_id"], A);
        assert_eq!(y["payload"]["key"]["text"], "y");
        peer.reply(&y, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

fn a_clicked_pane_stops_taking_keys(name: &str, interrupt: fn(&mut Workspace)) {
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    start_split(ws, &peer);
                    ws.focus_pane(B, cx);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                    ws.send_key(RexKey::typed('a'), cx);
                })
                .unwrap();
        });
        let focus = peer.request("session.focus_block");
        let _read = peer.request("session.view");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        for letter in ["a", "b"] {
            if letter == "b" {
                app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('b'), cx)).unwrap());
            }
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["block_id"], B);
            assert_eq!(key["payload"]["key"]["text"], letter);
            peer.reply(&key, json!({"payload": {}}));
        }
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    interrupt(ws);
                    ws.send_key(RexKey::typed('x'), cx);
                    let notice = ws.toast.as_ref().map(|toast| toast.text.as_ref());
                    assert_eq!(notice, Some("Input wasn’t sent while refreshing the session."));
                })
                .unwrap();
        });
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_newer_change_stops_typing_in_a_clicked_pane() {
    a_clicked_pane_stops_taking_keys("a_newer_change_stops_typing_in_a_clicked_pane", |ws| {
        ws.displayed.announce(SESSION, 3);
    });
}

#[::core::prelude::v1::test]
fn a_slow_refresh_stops_typing_in_a_clicked_pane() {
    a_clicked_pane_stops_taking_keys("a_slow_refresh_stops_typing_in_a_clicked_pane", |_| {
        std::thread::sleep(crate::workspace::displayed::REFRESH_NOTICE_DELAY);
    });
}

#[::core::prelude::v1::test]
fn typing_through_a_click_after_a_slow_paste_keeps_every_letter() {
    let name = "typing_through_a_click_after_a_slow_paste_keeps_every_letter";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        let type_key = |cx: &mut App, key: &'static str| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
            })
            .unwrap();
        };
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, window, cx| {
                    start_split(ws, &peer);
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
            type_key(cx, "ctrl-shift-v");
        });
        drive(app, &peer);
        let paste = peer.request("block.method");
        assert_eq!(paste["payload"]["block_id"], A);
        assert_eq!(paste["payload"]["args"]["data"], "paste");
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.focus_pane(B, cx);
                    // Keep the worker between the focus reply and the first queued key.
                    ws.call_ordered("fixture.hold", json!({}));
                })
                .unwrap();
            type_key(cx, "k");
            workspace
                .update(cx, |ws, window, cx| {
                    let mut keystroke = Keystroke::parse("l").unwrap();
                    keystroke.key_char = Some("l".into());
                    let down = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
                    ws.on_key_down(&down, window, cx);
                    assert!(ws.surface.typed_by.is_some());
                })
                .unwrap();
        });
        peer.expect_quiet();
        peer.reply(&paste, json!({"payload": {}}));
        let focus = peer.request("session.focus_block");
        assert_eq!(focus["payload"]["block_id"], B);
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let held = peer.request("fixture.hold");
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.focus_order.pane_input_pending(ws.accepted_epoch()));
                    ws.replace_text_in_range(None, "l", window, cx);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                })
                .unwrap();
        });
        let read = peer.request("session.view");
        app.update(|cx| type_key(cx, "m"));
        peer.reply(&held, json!({"payload": {}}));
        for letter in ["k", "l", "m"] {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"]["text"], letter);
            assert_eq!(key["payload"]["block_id"], B);
            peer.reply(&key, json!({"payload": {}}));
        }
        let view = app.update(|cx| {
            type_key(cx, "n");
            workspace
                .update(cx, |ws, window, cx| {
                    show_focus(ws, B, 2, cx);
                    assert!(ws.displayed.awaiting_view_paint());
                    ws.replace_text_in_range(None, "o", window, cx);
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        peer.reply(&read, json!({"payload": view}));
        app.update(|cx| type_key(cx, "p"));
        for letter in ["n", "o", "p"] {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"]["text"], letter);
            assert_eq!(key["payload"]["block_id"].as_str(), (letter != "p").then_some(B));
            peer.reply(&key, json!({"payload": {}}));
        }
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn paste_then_next_pane_then_x_orders_navigation_after_the_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "paste_then_next_pane_then_x_orders_navigation_after_the_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.send_key(RexKey::named("x"), cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Ok(b"paste".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "paste");
            let focus = peer.request("session.focus_next_pane");
            peer.reply(&focus, json!({"payload": {"revision": 2}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("x").to_json());
            assert_eq!(key["payload"]["block_id"].as_str().unwrap_or(B), B);
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_later_x11_paste_cannot_pass_enter() {
    paste_enter_paste("a_later_x11_paste_cannot_pass_enter", false);
}

#[::core::prelude::v1::test]
fn a_later_wayland_paste_cannot_pass_enter_when_the_first_is_dropped() {
    paste_enter_paste("a_later_wayland_paste_cannot_pass_enter_when_the_first_is_dropped", true);
}

fn paste_enter_paste(test: &'static str, drop_first: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let (release, read) = oneshot::channel();
        let starts = Rc::new(Cell::new(0));
        app.update(|cx| {
            let first = if drop_first { Selection::Text(fake_source(read)) } else { Selection::Legacy };
            let second = if drop_first {
                Selection::Text(Source::Fake(Box::pin(async { Ok(b"second".to_vec()) })))
            } else {
                Selection::Legacy
            };
            let starts = starts.clone();
            let choices = RefCell::new(VecDeque::from([first, second]));
            cx.set_global(FakeReader(Box::new(move || {
                starts.set(starts.get() + 1);
                choices.borrow_mut().pop_front().unwrap()
            })));
            cx.write_to_clipboard(ClipboardItem::new_string("first".into()));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        assert_eq!(starts.get(), 1);
        let first = (!drop_first).then(|| peer.request("block.method"));
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("second".into()));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::NextTab, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        // Let the peer answer navigation whenever it arrives. The invariant
        // here is that the second paste cannot pass Enter, even on cancellation.
        let early = peer.request_within("session.focus_next_window", QUIET);
        if let Some(focus) = &early {
            peer.reply(focus, json!({"payload": {"revision": 0}}));
        }
        if let Some(first) = first {
            assert_eq!(first["payload"]["args"]["data"], "first");
            peer.reply(&first, json!({"payload": {}}));
        } else {
            release.send(Err(PaneClipboardError::Changed)).unwrap();
        }
        drive(app, &peer);
        if early.is_none() {
            let focus = peer.request("session.focus_next_window");
            peer.reply(&focus, json!({"payload": {"revision": 0}}));
        }
        let enter = peer.request("client.key");
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        drive(app, &peer);
        assert_eq!(starts.get(), 2, "the second gesture binds its selection while Enter is pending");
        peer.expect_quiet();
        peer.reply(&enter, json!({"payload": {}}));
        drive(app, &peer);
        peer.expect_text(A, "second");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_remote_text_paste_cannot_pass_enter_held_by_a_pane_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_remote_text_paste_cannot_pass_enter_held_by_a_pane_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive)), Selection::Legacy]);
                cx.write_to_clipboard(ClipboardItem::new_string("remote".into()));
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.perform(Plan::Command { command: Command::Paste, block: Some(A.into()) }, window, cx)
                            .unwrap();
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Ok(b"first".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "first");
            let enter = peer.request("client.key");
            assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
            peer.expect_quiet();
            app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("replacement".into())));
            peer.reply(&enter, json!({"payload": {}}));
            drive(app, &peer);
            peer.expect_text(A, "remote");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn the_first_recovery_read_cannot_release_enter_for_a_second_paste() {
    let test = "the_first_recovery_read_cannot_release_enter_for_a_second_paste";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let mut view = app.update(|cx| {
            fake_reader(cx, ["first", "second", "fresh"].map(|text| Selection::CapturedText(Ok(text.into()))));
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    let focus = ws.expect_pane_focus(Some(B.into()), None);
                    focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    show_focus(ws, A, 3, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        let first = peer.request("session.view");
        view["revision"] = json!(4);
        peer.reply(&first, json!({"payload": view}));
        drive(app, &peer);
        peer.expect_text(A, "first");
        let second = peer.request("session.view");
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        app.update(|cx| {
            workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap();
        });
        let fresh = peer.request("session.view");
        view["revision"] = json!(5);
        view["windows"][0]["focused_block_id"] = json!(B);
        peer.reply(&fresh, json!({"payload": view}));
        drive(app, &peer);
        peer.expect_text(B, "fresh");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_rejected_focus_check_leaves_the_next_paste_to_recover() {
    let test = "a_rejected_focus_check_leaves_the_next_paste_to_recover";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let mut view = app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("waiting".into()));
            workspace
                .update(cx, |ws, _, cx| {
                    start_three_panes(ws, &peer);
                    let focus = ws.expect_pane_focus(Some(B.into()), None);
                    focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    show_focus(ws, C, 3, cx);
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        view["revision"] = json!(2);
        view["windows"][0]["focused_block_id"] = json!(B);
        let mut wrong_session = view.clone();
        wrong_session["session_id"] = json!("other-session");
        wrong_session["revision"] = json!(4);
        for reply in [
            json!({"payload": view}),
            json!({"payload": wrong_session}),
            json!({"payload": {"revision": 4}}),
            json!({"error": {"code": "fixture_refusal", "message": "fixture"}}),
        ] {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.call_ordered("fixture.after-paste", json!({}));
                    })
                    .unwrap();
            });
            let read = peer.request("session.view");
            peer.reply(&read, reply);
            drive(app, &peer);
            let barrier = peer.request("fixture.after-paste");
            peer.reply(&barrier, json!({"payload": {}}));
            app.update(|cx| assert_eq!(workspace.read(cx).unwrap().view_floor(), 3));
        }
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("fresh".into()));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                })
                .unwrap();
        });
        let read = peer.request("session.view");
        view["revision"] = json!(4);
        peer.reply(&read, json!({"payload": {"view": view}}));
        drive(app, &peer);
        peer.expect_text(B, "fresh");
        let enter = peer.request("client.key");
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&enter, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_fresh_paste_after_unanswered_focus_checks_the_current_view() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_fresh_paste_after_unanswered_focus_checks_the_current_view",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("fresh".into()));
                fake_reader(cx, [Selection::Legacy, Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        let focus = ws.expect_pane_focus(None, None);
                        ws.command_in(Command::Paste, window, cx);
                        show_focus(ws, B, 2, cx);
                        focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), super::UNCONFIRMED_FOCUS);
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap()
            });
            let read = peer.request("session.view");
            let mut view = app.update(|cx| workspace.read(cx).unwrap().snapshot().raw().clone());
            view["revision"] = json!(3);
            view["windows"][0]["focused_block_id"] = json!(A);
            peer.reply(&read, json!({"payload": view}));
            drive(app, &peer);
            peer.expect_text(A, "fresh");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn new_tab_does_not_pin_enter_to_the_panes_pending_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "new_tab_does_not_pin_enter_to_the_panes_pending_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.command_in(Command::NewTab, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Ok(b"old tab".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "old tab");
            let cwd = peer.request("com.superlogical.terminal.process");
            peer.reply(&cwd, json!({"payload": {}}));
            let tab = peer.request("session.new_window");
            peer.expect_quiet();
            peer.reply(&tab, json!({"payload": {"revision": 3}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            assert!(key["payload"].get("block_id").is_none());
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn an_addressed_key_cannot_overtake_a_key_deferred_by_a_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "an_addressed_key_cannot_overtake_a_key_deferred_by_a_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.send_remote_key(RexKey::named("escape"), Some(A), cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Err(PaneClipboardError::Changed)).unwrap();
            drive(app, &peer);
            for (name, target) in [("enter", None), ("escape", Some(A))] {
                let key = peer.request("client.key");
                assert_eq!(key["payload"]["key"], RexKey::named(name).to_json());
                assert_eq!(key["payload"]["block_id"].as_str(), target);
                peer.reply(&key, json!({"payload": {}}));
            }
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_does_not_reuse_the_only_pane_while_a_new_tab_is_pending() {
    with_test_clipboard_workspace(
        module_path!(),
        "relative_focus_does_not_reuse_the_only_pane_while_a_new_tab_is_pending",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        let (tx, worker) = crate::workspace::ordered_queue::channel();
                        ws.ordered_tx = Some(tx);
                        let attachments =
                            crate::workspace::Attachments::new(peer.ctl.clone(), ws.accepted_epoch(), SESSION.into());
                        drop(ws.rt.spawn(crate::workspace::ordered_queue::run_ordered(
                            worker,
                            peer.ctl.clone(),
                            attachments,
                            ws.msg_tx.clone(),
                            ws.incarnation(),
                        )));
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::NewTab, window, cx);
                    })
                    .unwrap();
            });
            let first_focus = peer.request("session.focus_next_pane");
            peer.reply(&first_focus, json!({"payload": {"revision": 2}}));
            let cwd = peer.request("com.superlogical.terminal.process");
            peer.reply(&cwd, json!({"payload": {}}));
            let tab = peer.request("session.new_window");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            peer.reply(&tab, json!({"payload": {"revision": 3}}));
            let next_focus = peer.request("session.focus_next_pane");
            peer.reply(&next_focus, json!({"payload": {"revision": 3}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            assert!(key["payload"].get("block_id").is_none());
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_does_not_reuse_the_only_pane_while_undo_close_is_queued() {
    use crate::workspace::Ordered;
    with_test_clipboard_workspace(
        module_path!(),
        "relative_focus_does_not_reuse_the_only_pane_while_undo_close_is_queued",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, mut worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        ws.ordered_tx = Some(tx);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::UndoClose, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_next_pane");
            peer.expect_quiet();
            assert!(matches!(worker.try_recv().unwrap(), Ordered::UndoClose { .. }));
            assert!(matches!(worker.try_recv().unwrap(), Ordered::KeyAfterFocus { .. }));
            peer.reply(&focus, json!({"payload": {"revision": 2}}));
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_keeps_the_physical_key_release() {
    use crate::workspace::terminal_keys::TEST_UP;
    use rex_core::input::PhysicalKey;
    with_test_clipboard_workspace(module_path!(), "relative_focus_keeps_the_physical_key_release", |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    peer.install(ws);
                    // The old pane doesn't request release reports. The server can move focus
                    // to the other pane before it runs the press, even without a new view.
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"\x1b[>2u");
                    install_test_mirror(ws, B, Pane::for_terminal(terminal).unwrap());
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                    ws.send_key_with_prefix(
                        RexKey::named("enter"),
                        &[],
                        Some(PhysicalKey { code: 36, pair_release: true }),
                        cx,
                    );
                })
                .unwrap();
        });
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let press = peer.request("client.key");
        assert_eq!(press["payload"]["key"]["action"], "press");
        assert!(press["payload"].get("block_id").is_none());
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["focused_block_id"] = json!(B);
                    snapshot["revision"] = json!(2);
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    TEST_UP.set(Some((36, Modifiers::default())));
                    ws.release_terminal_key();
                    TEST_UP.set(None);
                })
                .unwrap();
        });
        peer.expect_quiet();
        peer.reply(&press, json!({"payload": {}}));
        let release = peer.request("client.key");
        assert_eq!(release["payload"]["key"]["action"], "release");
        assert!(release["payload"].get("block_id").is_none());
        peer.reply(&release, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_cancelled_paste_does_not_pin_later_keys_to_the_old_pane() {
    dropped_paste_does_not_pin_keys("a_cancelled_paste_does_not_pin_later_keys_to_the_old_pane", false);
}

#[::core::prelude::v1::test]
fn a_discarded_paste_reservation_does_not_pin_later_keys_to_the_old_pane() {
    dropped_paste_does_not_pin_keys("a_discarded_paste_reservation_does_not_pin_later_keys_to_the_old_pane", true);
}

fn dropped_paste_does_not_pin_keys(test: &'static str, discarded: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let (send, receive) = oneshot::channel();
        let (report, mut reports) = mpsc::unbounded_channel();
        app.update(|cx| {
            fake_reader(cx, [Selection::Text(fake_source(receive))]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    if discarded {
                        let input = TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), move |msg| {
                            let _ = report.send(msg);
                        });
                        input.write(SESSION, A, b"earlier input");
                        ws.input = Some(input);
                    }
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        let write = discarded.then(|| peer.request("block.method"));
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        if let Some(write) = write {
            peer.reply(&write, json!({"error": {"code": "not_found", "message": "block not found"}}));
            let report = peer.rt.block_on(async { tokio::time::timeout(WAIT, reports.recv()).await.unwrap().unwrap() });
            assert!(report.contains("terminal input was dropped"));
            send.send(Ok(b"not pasted".to_vec())).unwrap();
        } else {
            send.send(Err(PaneClipboardError::Changed)).unwrap();
        }
        app.run_until_parked();
        app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::named("enter"), cx)).unwrap());
        let key = peer.request("client.key");
        assert!(key["payload"].get("block_id").is_none());
        assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&key, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_held_release_does_not_let_focus_overtake_a_queued_key() {
    focus_cannot_overtake_key("a_held_release_does_not_let_focus_overtake_a_queued_key", true);
}

#[::core::prelude::v1::test]
fn a_held_release_does_not_let_focus_overtake_a_direct_key() {
    focus_cannot_overtake_key("a_held_release_does_not_let_focus_overtake_a_direct_key", false);
}

fn focus_cannot_overtake_key(test: &'static str, queued: bool) {
    use crate::workspace::{Ordered, terminal_keys::TEST_UP};
    use rex_core::input::PhysicalKey;
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    peer.install(ws);
                    let (tx, worker) = crate::workspace::ordered_queue::channel();
                    if queued {
                        tx.send(Ordered::Call("fixture.hold".into(), json!({}))).ok().unwrap();
                    }
                    ws.ordered_tx = Some(tx);
                    let _pending = queued.then(|| ws.focus_order.track(ws.accepted_epoch()));
                    let attachments =
                        crate::workspace::Attachments::new(peer.ctl.clone(), ws.accepted_epoch(), SESSION.into());
                    drop(ws.rt.spawn(crate::workspace::ordered_queue::run_ordered(
                        worker,
                        peer.ctl.clone(),
                        attachments,
                        ws.msg_tx.clone(),
                        ws.incarnation(),
                    )));
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"\x1b[>2u");
                    install_test_mirror(ws, B, Pane::for_terminal(terminal).unwrap());
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                    ws.send_key_with_prefix(
                        RexKey::named("f5"),
                        &[],
                        Some(PhysicalKey { code: 71, pair_release: true }),
                        cx,
                    );
                    TEST_UP.set(Some((71, Modifiers::default())));
                    ws.release_terminal_key();
                    TEST_UP.set(None);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                })
                .unwrap();
        });
        if queued {
            let held = peer.request("fixture.hold");
            peer.reply(&held, json!({"payload": {}}));
        }
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let press = peer.request("client.key");
        assert_eq!(press["payload"]["key"]["action"], "press");
        assert_eq!(press["payload"]["key"]["key"], "f5");
        peer.expect_quiet();
        peer.reply(&press, json!({"payload": {}}));
        let release = peer.request("client.key");
        assert_eq!(release["payload"]["key"]["action"], "release");
        peer.reply(&release, json!({"payload": {}}));
        let enter = peer.request("client.key");
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&enter, json!({"payload": {}}));
        let next = peer.request("session.focus_next_pane");
        peer.reply(&next, json!({"payload": {"revision": 3}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn review_returning_to_the_cached_pane_pins_keys_until_the_focus_request_is_sent() {
    with_test_clipboard_workspace(
        module_path!(),
        "review_returning_to_the_cached_pane_pins_keys_until_the_focus_request_is_sent",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, mut worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        peer.install(ws);
                        ws.ordered_tx = Some(tx);
                        ws.focus_pane(B, cx);
                        let _pending = ws.focus_order.track(ws.accepted_epoch());
                        ws.focus_pane(A, cx);
                        assert_eq!(ws.focused_block().as_deref(), Some(A));
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_block");
            assert_eq!(focus["payload"]["block_id"], B);
            let crate::workspace::Ordered::Focus { call, .. } = worker.try_recv().unwrap() else {
                panic!("expected focus back to A to be queued");
            };
            assert_eq!(call.selection(), Some(&FocusRequest::Block(A.into())));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["block_id"], A);
            peer.reply(&focus, json!({"payload": {}}));
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn review_remote_keys_ignore_a_queued_local_pane_choice() {
    with_test_clipboard_workspace(
        module_path!(),
        "review_remote_keys_ignore_a_queued_local_pane_choice",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, _worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.ordered_tx = Some(tx);
                        let _pending = ws.focus_order.track(ws.accepted_epoch());
                        ws.focus_pane(B, cx);
                        for block in [None, Some(A)] {
                            ws.check_remote_send_key(block).unwrap();
                            ws.perform(
                                Plan::Command {
                                    command: Command::SendKey(RexKey::named("enter")),
                                    block: block.map(str::to_owned),
                                },
                                window,
                                cx,
                            )
                            .unwrap();
                        }
                    })
                    .unwrap();
            });
            for expected in [None, Some(A)] {
                let key = peer.request("client.key");
                assert_eq!(key["payload"]["block_id"].as_str(), expected);
                peer.reply(&key, json!({"payload": {}}));
            }
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn review_printable_key_uses_the_receiving_panes_release_mode() {
    use crate::workspace::{
        TypedBy,
        terminal_keys::{TEST_DOWN, TEST_UP},
    };
    use rex_core::input::PhysicalKey;
    with_test_clipboard_workspace(
        module_path!(),
        "review_printable_key_uses_the_receiving_panes_release_mode",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, _worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.ordered_tx = Some(tx);
                        let _pending = ws.focus_order.track(ws.accepted_epoch());
                        let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                        terminal.vt_write(b"\x1b[>2u");
                        install_test_mirror(ws, B, Pane::for_terminal(terminal).unwrap());
                        assert!(!ws.reports_key_releases(A));
                        assert!(ws.reports_key_releases(B));
                        ws.focus_pane(B, cx);
                        ws.remember_typed_key(
                            TypedBy::new(None, false),
                            &KeyDownEvent {
                                keystroke: Keystroke {
                                    key: "a".into(),
                                    key_char: Some("a".into()),
                                    modifiers: Modifiers::default(),
                                },
                                is_held: false,
                                prefer_character_input: false,
                            },
                            Some(PhysicalKey { code: 38, pair_release: true }),
                            cx,
                        );
                        TEST_DOWN.set(Some(38));
                        ws.replace_text_in_range(None, "a", window, cx);
                        TEST_DOWN.set(None);
                        TEST_UP.set(Some((38, Modifiers::default())));
                        ws.release_terminal_key();
                        TEST_UP.set(None);
                    })
                    .unwrap();
            });
            for action in ["press", "release"] {
                let key = peer.request("client.key");
                assert_eq!(key["payload"]["key"]["action"], action);
                assert_eq!(key["payload"]["block_id"], B);
                peer.reply(&key, json!({"payload": {}}));
            }
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_same_socket_session_switch_cancels_the_queued_paste_and_rejects_a_late_view() {
    const NEXT: &str = "next-session";
    with_test_clipboard_workspace(
        module_path!(),
        "a_same_socket_session_switch_cancels_the_queued_paste_and_rejects_a_late_view",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(mixed_clipboard("must not fall back"));
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.open_palette(crate::palette::Mode::Commands, window, cx);
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        accept_palette_paste(ws, window, cx);
                        let connection = ws.accepted_epoch();
                        let control_id = ws.incarnation();
                        let mut old_view = ws.snapshot().raw().clone();
                        old_view["revision"] = json!(2);
                        let (shown, mut applied) = tokio::sync::oneshot::channel();
                        ws.switches.attempt = Some(1);
                        ws.on_msg(
                            Msg::Switched {
                                control_id: ws.incarnation(),
                                attach_outcome: None,
                                connection,
                                seq: 1,
                                session_id: NEXT.into(),
                                view: json!({"revision": 1}),
                                exact: None,
                                shown,
                            },
                            cx,
                        );
                        assert!(matches!(applied.try_recv(), Ok(SwitchHandoff::Shown(_))));
                        ws.on_msg(
                            Msg::View { control_id, connection, session: SESSION.into(), view: old_view.clone() },
                            cx,
                        );
                        assert!(
                            ws.pane_paste_target(None).is_none(),
                            "the old session's unnamed view must not be accepted"
                        );
                        let mut new_view = old_view;
                        new_view["revision"] = json!(3);
                        // Reuse the IDs so validating only the block or socket would redirect the paste.
                        for id in [A, B] {
                            ws.terminals.install_test_follower(id);
                        }
                        ws.theme_delivery.suspend();
                        ws.on_msg(Msg::View { control_id, connection, session: NEXT.into(), view: new_view }, cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap());
            drive(app, &peer);
            let upload = peer.upload_begin_for(NEXT, A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn an_early_view_is_enough_even_if_the_recovery_read_fails() {
    with_test_workspace_using(
        module_path!(),
        "an_early_view_is_enough_even_if_the_recovery_read_fails",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install_with_direct_evidence(ws, peer.ctl.connection() - 1);
                    let connection = ws.accepted_epoch();
                    ws.theme_delivery.suspend();
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["focused_block_id"] = json!(B);
                    view["revision"] = json!(2);
                    for id in [A, B] {
                        ws.terminals.install_test_follower(id);
                    }
                    ws.on_msg(
                        Msg::View { control_id: ws.incarnation(), connection, session: SESSION.into(), view },
                        cx,
                    );
                    assert_eq!(ws.focused_block().as_deref(), Some(B));
                    ws.on_msg(
                        Msg::RecoveredView {
                            control_id: ws.incarnation(),
                            attach_outcome: None,
                            connection,
                            session: SESSION.into(),
                            lease: ShownLease::Confirmed,
                            restoring: false,
                            view: Err("fixture: view unavailable".into()),
                        },
                        cx,
                    );
                    // Notification navigation uses the recovery generation, not the view's arrival order.
                    assert_eq!(ws.last_direct_epoch(), connection);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            let upload = peer.upload_begin(B);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

fn failure_toast(name: &str, failure: fn(&mut Peer, &Value), expected: &'static str) {
    with_test_workspace_then(module_path!(), name, true, move |_, cx| {
        let mut peer = Peer::new();
        let endpoint = format!("http://{}", peer.listener.local_addr().unwrap());
        let workspace = open_test_workspace_at(peer.rt.handle(), &endpoint, cx);
        workspace.update(cx, |_, window, _| window.activate_window()).unwrap();
        cx.write_to_clipboard(mixed_clipboard("must not fall back"));
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                ws.command_in(Command::Paste, window, cx);
            })
            .unwrap();
        let upload = peer.upload_begin(A);
        failure(&mut peer, &upload);
        move |cx: &mut gpui_kit::App| {
            workspace
                .update(cx, |ws, _, _| {
                    let toast = ws.toast.as_ref().expect("failed image paste should show a toast");
                    assert!(toast.danger);
                    assert_eq!(toast.text.as_ref(), expected);
                    assert!(ws.image_paste.start().is_ok());
                })
                .unwrap();
            drop(peer);
        }
    });
}

#[::core::prelude::v1::test]
fn a_size_refusal_shows_the_server_limit_without_retrying() {
    failure_toast(
        "a_size_refusal_shows_the_server_limit_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
        super::SERVER_SIZE,
    );
}

#[::core::prelude::v1::test]
fn an_unsupported_terminal_shows_its_toast_without_retrying() {
    failure_toast(
        "an_unsupported_terminal_shows_its_toast_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "method_not_found", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
        super::UNSUPPORTED,
    );
}

#[::core::prelude::v1::test]
fn a_refusal_does_not_expose_the_server_message_or_paste_fallback_text() {
    failure_toast(
        "a_refusal_does_not_expose_the_server_message_or_paste_fallback_text",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "forbidden", "message": "fixture-only details"}}));
            peer.expect_quiet();
        },
        "Couldn't paste image: Rex refused the upload.",
    );
}

#[::core::prelude::v1::test]
fn a_missing_block_needs_a_live_terminal_without_retrying() {
    failure_toast(
        "a_missing_block_needs_a_live_terminal_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "block_not_found", "message": "fixture"}}));
            peer.expect_quiet();
        },
        super::NEEDS_TERMINAL,
    );
}

#[::core::prelude::v1::test]
fn a_missing_session_needs_a_live_terminal_without_retrying() {
    failure_toast(
        "a_missing_session_needs_a_live_terminal_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "session_not_found", "message": "fixture"}}));
            peer.expect_quiet();
        },
        super::NEEDS_TERMINAL,
    );
}

#[::core::prelude::v1::test]
fn a_disconnect_before_the_ticket_shows_a_disconnection_toast() {
    failure_toast(
        "a_disconnect_before_the_ticket_shows_a_disconnection_toast",
        |peer, _upload| peer.disconnect(),
        super::DISCONNECTED,
    );
}

#[::core::prelude::v1::test]
fn a_lost_final_confirmation_does_not_retry_or_suggest_retrying() {
    failure_toast(
        "a_lost_final_confirmation_does_not_retry_or_suggest_retrying",
        |peer, upload| {
            peer.end_without_confirming(upload);
            peer.expect_quiet();
        },
        super::UNCONFIRMED,
    );
}
