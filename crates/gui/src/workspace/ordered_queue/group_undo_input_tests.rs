use std::time::Duration;

use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{App, EntityInputHandler, KeyDownEvent, Keystroke, Modifiers, WindowHandle};
use rex_core::{control::Control, keys::RexKey, pane::Pane, session::FocusRequest};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, sync::mpsc, task::JoinHandle, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::{channel, run_ordered, tests::bulk_undo::*};
use crate::{
    attachments::Attachments,
    workspace::{
        Msg, Workspace, terminal_keys,
        tests::{
            TestPeer, accept_test_peer, accept_test_terminal_generation, bootstrap_test_display, connect_test_peer,
            install_test_mirror, install_test_terminal_control, seed_test_terminal_follower, show_test_snapshot,
            with_test_workspace,
        },
    },
};

mod edges;
mod lost_reply;

const WAIT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(35);
const TABS: [&str; 4] = ["tab-b", "tab-c", "tab-d", "tab-e"];
const PANES: [&str; 4] = ["pane-b", "pane-c", "pane-d", "pane-e"];

fn block(id: &str) -> Value {
    json!({"block_id": id, "ui":["terminal"]})
}

fn tab(id: &str, focused: Option<&str>, blocks: Vec<Value>) -> Value {
    let leaf = |i: usize| json!({"block_id": blocks[i]["block_id"]});
    let layout = if blocks.len() == 1 {
        leaf(0)
    } else {
        json!({"split":{"direction":"horizontal", "ratio":0.5, "before":leaf(0), "after":leaf(1)}})
    };
    json!({"window_id": id, "focused_block_id": focused, "layers":[{"kind":"tiled", "layout":layout, "blocks":blocks}]})
}

fn view(revision: u64, active: &str, windows: Vec<Value>) -> Value {
    json!({"session_id":SESSION, "revision":revision, "active_window_id":active, "windows": windows})
}

fn origin_view(revision: u64) -> Value {
    view(revision, "tab-a", vec![tab("tab-a", Some("keep-pane"), vec![block("keep-pane")])])
}

struct Lab {
    rt: Runtime,
    ctl: Control,
    listener: tokio::net::TcpListener,
    events: mpsc::UnboundedReceiver<rex_core::control::Event>,
    peer: TestPeer,
    results: mpsc::UnboundedReceiver<Msg>,
    worker: JoinHandle<()>,
}

impl Lab {
    fn start(ws: &mut Workspace, short: bool) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let (ctl, events, peer) = rt.block_on(connect_test_peer(&listener));
        let ctl = if short { ctl.with_short_reply_deadline() } else { ctl };
        install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
        let connection = ctl.connection();
        bootstrap_test_display(ws, SESSION, connection);
        show_test_snapshot(ws, origin_view(10));
        ws.settle_pane_availability();
        let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
        ws.attachments = Some(attachments.clone());
        ws.theme_delivery.suspend();
        let (tx, rx) = channel();
        ws.ordered_tx = Some(tx);
        let (replies, results) = mpsc::unbounded_channel();
        let worker = rt.spawn(run_ordered(rx, ctl.clone(), attachments, replies, ws.incarnation()));
        Self { rt, ctl, listener, events, peer, results, worker }
    }

    fn call(&mut self, method: &str) -> Value {
        let request = self.rt.block_on(next_call(&mut self.peer, WAIT));
        assert_eq!(request["method"], method, "{request}");
        request
    }

    fn undo(&mut self) -> Value {
        let call = self.call("client.undo_close");
        assert_eq!(call["payload"], json!({}));
        call
    }

    fn answer(&mut self, call: &Value, result: Value) {
        self.rt.block_on(reply(&mut self.peer, call, result));
    }

    fn refuse(&mut self, call: &Value, code: &str) {
        self.rt
            .block_on(
                self.peer.send(Message::text(
                    json!({
                        "type":"response", "id":call["id"], "error":{"code":code, "message":"fixture refusal"}
                    })
                    .to_string(),
                )),
            )
            .unwrap();
    }

    fn quiet(&mut self) {
        let unexpected = self.rt.block_on(async { timeout(QUIET, self.peer.next()).await });
        assert!(unexpected.is_err(), "unexpected wire traffic: {unexpected:?}");
    }

    fn key(&mut self, pane: Option<&str>, name: &str, action: &str) -> Value {
        let call = self.call("client.key");
        assert_eq!(call["payload"]["session_id"], SESSION);
        assert_eq!(call["payload"]["block_id"].as_str(), pane, "{call}");
        let wire_name = if name.len() == 1 { format!("key_{name}") } else { name.to_owned() };
        assert_eq!(call["payload"]["key"]["key"], wire_name);
        assert_eq!(call["payload"]["key"]["action"], action);
        self.answer(&call, json!({"handled":false}));
        call
    }

    fn completion(&mut self) -> Msg {
        self.rt.block_on(async {
            while let Some(msg) = timeout(WAIT, self.results.recv()).await.unwrap() {
                if matches!(msg, Msg::UndoFinished { .. }) {
                    return msg;
                }
            }
            panic!("missing UndoFinished");
        })
    }

    fn finished(&mut self) {
        drop(self.completion());
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.ctl.close();
    }
}

type Stage = WindowHandle<Workspace>;

fn mirror(ws: &mut Workspace, pane: &str) {
    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
    terminal.vt_write(b"\x1b[>11u");
    seed_test_terminal_follower(ws, pane);
    install_test_mirror(ws, pane, Pane::for_terminal(terminal).unwrap());
}

fn begin(stage: Stage, app: &mut App, panes: bool, targets: &[&str], short: bool) -> Lab {
    let mut lab = stage
        .update(app, |ws, window, cx| {
            let lab = Lab::start(ws, short);
            mirror(ws, "keep-pane");
            ws.surface.focus.focus(window, cx);
            lab
        })
        .unwrap();
    queue_group(stage, app, &mut lab, panes, targets);
    lab
}

fn queue_group(stage: Stage, app: &mut App, lab: &mut Lab, panes: bool, targets: &[&str]) {
    stage
        .update(app, |ws, _, cx| {
            for target in targets {
                assert!(ws.enqueue_close(close_other(panes, target, lab.ctl.connection(), 1)));
            }
            ws.undo_close(cx);
        })
        .unwrap();
    let (existing, missing) =
        targets.split_at(targets.iter().position(|target| *target == "gone").unwrap_or(targets.len()));
    let snapshot = close_others_view(panes);
    lab.rt.block_on(answer_closes(&mut lab.peer, panes, existing, &snapshot));
    for _ in missing {
        let attach = lab.call("session.attach");
        lab.answer(&attach, json!({"view": snapshot}));
    }
}

fn key_down(stage: Stage, app: &mut App, repeat: bool) {
    stage
        .update(app, |ws, window, cx| {
            terminal_keys::TEST_DOWN.set(Some(71));
            ws.on_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("f5").unwrap(),
                    is_held: repeat,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
            terminal_keys::TEST_DOWN.set(None);
        })
        .unwrap();
}

fn key_up(stage: Stage, app: &mut App) {
    stage
        .update(app, |ws, _, _| {
            terminal_keys::TEST_UP.set(Some((71, Modifiers::default())));
            ws.release_terminal_key();
            terminal_keys::TEST_UP.set(None);
        })
        .unwrap();
}

fn send(stage: Stage, app: &mut App, c: char) {
    stage.update(app, |ws, _, cx| ws.send_key(RexKey::typed(c), cx)).unwrap();
}

fn commit(stage: Stage, app: &mut App, text: &str) {
    stage.update(app, |ws, window, cx| ws.replace_text_in_range(None, text, window, cx)).unwrap();
}

fn paint(ws: &mut Workspace, pane: &str) {
    if let Some(frame) = ws.displayed.painted(Some(pane.into())) {
        ws.displayed.finish_focus_frame(frame);
    }
}

fn apply_intermediate(stage: Stage, app: &mut App, panes: bool) {
    stage
        .update(app, |ws, _, _| {
            paint(ws, "keep-pane");
            mirror(ws, "pane-e");
            let restored = if panes {
                view(11, "tab-a", vec![tab("tab-a", Some("pane-e"), vec![block("keep-pane"), block("pane-e")])])
            } else {
                view(
                    11,
                    "tab-e",
                    vec![
                        tab("tab-a", Some("keep-pane"), vec![block("keep-pane")]),
                        tab("tab-e", Some("pane-e"), vec![block("pane-e")]),
                    ],
                )
            };
            assert!(ws.apply_view(restored));
            assert!(ws.displayed.awaiting_view_paint());
        })
        .unwrap();
}

fn restored(panes: bool, target: &str) -> Value {
    if panes {
        json!({"session_id":SESSION, "window_id":"tab-a", "block_id":target})
    } else {
        json!({"session_id":SESSION, "window_id":target})
    }
}

fn run_group(name: &str, panes: bool, scoped: bool) {
    with_test_workspace(module_path!(), name, move |stage, app| {
        let targets = if panes { &PANES } else { &TABS };
        let mut lab = begin(stage, app, panes, targets, false);
        let first = lab.undo();
        stage
            .update(app, |ws, _, _| {
                assert!(ws.focus_order.pending(ws.accepted_epoch()));
                if scoped {
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["layers"][0]["blocks"][0]["creator_name"] = json!("com.superlogical.fs");
                    show_test_snapshot(ws, view);
                    ws.take_keymap(&json!({"bindings":[{
                        "keys":["f5"], "block_type":"com.superlogical.fs", "action":"com.superlogical.fs.rename"
                    }]}));
                }
            })
            .unwrap();
        key_down(stage, app, false);
        lab.quiet();
        lab.answer(&first, restored(panes, targets[3]));

        let middle = lab.undo();
        apply_intermediate(stage, app, panes);
        key_down(stage, app, true);
        key_up(stage, app);
        commit(stage, app, "b");
        lab.quiet();
        lab.answer(&middle, restored(panes, targets[2]));
        for target in targets[..2].iter().rev() {
            let call = lab.undo();
            lab.quiet();
            lab.answer(&call, restored(panes, target));
        }
        let (method, address) =
            if panes { ("session.focus_block", "block_id") } else { ("session.focus_window", "window_id") };
        let focus = lab.call(method);
        assert_eq!(focus["payload"], json!({"session_id":SESSION, address:if panes {"keep-pane"} else {"tab-a"}}));
        commit(stage, app, "c");
        stage
            .update(app, |ws, window, cx| {
                ws.send_key_with_prefix(RexKey::typed('p'), &["f2".into()], None, cx);
                ws.replace_and_mark_text_in_range(None, "z", None, window, cx);
            })
            .unwrap();
        stage
            .update(app, |ws, _, _| {
                paint(ws, "pane-e");
                ws.submit_focus(FocusRequest::Block("pane-e".into()));
            })
            .unwrap();
        commit(stage, app, "z");
        send(stage, app, 'd');
        lab.quiet();
        lab.answer(&focus, json!({"revision":15}));
        for (key, action) in [("f5", "press"), ("f5", "repeat"), ("f5", "release"), ("b", "press"), ("c", "press")] {
            lab.key(Some("keep-pane"), key, action);
        }
        let prefixed = lab.key(Some("keep-pane"), "p", "press");
        assert_eq!(prefixed["payload"]["prefix"], json!(["f2"]));
        let later = lab.call("session.focus_block");
        assert_eq!(later["payload"], json!({"session_id":SESSION,"block_id":"pane-e"}));
        lab.answer(&later, json!({"revision":16}));
        lab.key(Some("pane-e"), "d", "press");
        lab.finished();
        stage
            .update(app, |ws, _, _| {
                let mut landed = ws.snapshot().raw().clone();
                landed["revision"] = json!(16);
                assert!(ws.apply_view(landed));
                paint(ws, "pane-e");
            })
            .unwrap();
        send(stage, app, 'e');
        lab.key(None, "e", "press");
        lab.quiet();
    });
}

#[test]
fn group_undo_input_waits_for_return_to_the_kept_tab() {
    run_group("group_undo_input_waits_for_return_to_the_kept_tab", false, false);
}

#[test]
fn group_undo_input_waits_for_return_to_the_kept_pane() {
    run_group("group_undo_input_waits_for_return_to_the_kept_pane", true, false);
}

#[test]
fn scoped_f5_waits_for_group_undo_to_restore_its_input_route() {
    run_group("scoped_f5_waits_for_group_undo_to_restore_its_input_route", true, true);
}

#[test]
fn group_undo_input_does_not_change_single_undo_timing() {
    with_test_workspace(module_path!(), "group_undo_input_does_not_change_single_undo_timing", |stage, app| {
        for batch in [false, true] {
            let mut lab = if batch {
                begin(stage, app, false, &["tab-b", "gone"], false)
            } else {
                stage
                    .update(app, |ws, _, cx| {
                        let lab = Lab::start(ws, false);
                        ws.undo_close(cx);
                        lab
                    })
                    .unwrap()
            };
            let first = lab.undo();
            stage.update(app, |ws, _, _| assert!(!ws.focus_order.pending(ws.accepted_epoch()))).unwrap();
            send(stage, app, 's');
            lab.key(None, "s", "press");
            lab.answer(&first, restored(false, "tab-b"));
            lab.finished();
            send(stage, app, 't');
            lab.key(None, "t", "press");
            lab.quiet();
        }
    });
}

#[derive(Clone, Copy, Debug)]
enum End {
    Expired,
    ExpiredMoved,
    Partial,
    RestoredOrigin,
    MixedSessions,
    MissingOrigin,
    MalformedUndo,
    UndoTimeout,
    FocusTimeout,
    UnavailableOrigin,
    CancelledQueue,
    Disconnected,
}

fn run_end(stage: Stage, app: &mut App, end: End) {
    use End::*;
    eprintln!("{end:?}");
    let short = matches!(end, FocusTimeout | UndoTimeout);
    let mut lab = if matches!(end, MissingOrigin) {
        let mut lab = stage
            .update(app, |ws, _, cx| {
                let lab = Lab::start(ws, short);
                show_test_snapshot(ws, view(11, "tab-a", vec![tab("tab-a", None, vec![block("keep-pane")])]));
                for target in &TABS[..2] {
                    assert!(ws.enqueue_close(close_other(false, target, lab.ctl.connection(), 1)));
                }
                ws.undo_close(cx);
                lab
            })
            .unwrap();
        lab.rt.block_on(answer_closes(&mut lab.peer, false, &TABS[..2], &close_others_view(false)));
        lab
    } else {
        begin(stage, app, false, &TABS[..2], short)
    };
    let first = lab.undo();
    send(stage, app, 'x');
    lab.quiet();
    match end {
        CancelledQueue => {
            lab.worker.abort();
            assert!(lab.rt.block_on(&mut lab.worker).unwrap_err().is_cancelled());
        }
        Disconnected => {
            use rex_core::control::Event;
            lab.rt.block_on(lab.peer.close(None)).unwrap();
            lab.rt.block_on(async {
                assert!(matches!(timeout(WAIT, lab.events.recv()).await.unwrap(), Some(Event::Lost(_))));
                lab.peer = accept_test_peer(&lab.listener, true).await;
                assert!(matches!(timeout(WAIT, lab.events.recv()).await.unwrap(), Some(Event::Back { .. })));
            });
            stage.update(app, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
            lab.quiet();
        }
        UndoTimeout => lab.finished(),
        _ => {
            match end {
                Expired | ExpiredMoved => lab.refuse(&first, "not_found"),
                RestoredOrigin => lab.answer(&first, restored(false, "tab-a")),
                MixedSessions => lab.answer(&first, json!({"session_id":"lab-beta", "window_id":"tab-c"})),
                _ => lab.answer(&first, restored(false, "tab-c")),
            }
            let second = lab.undo();
            if matches!(end, ExpiredMoved) {
                apply_intermediate(stage, app, false);
            }
            match end {
                Expired | ExpiredMoved => lab.refuse(&second, "not_found"),
                Partial => lab.refuse(&second, "refused"),
                MalformedUndo => lab.answer(&second, json!({})),
                _ => lab.answer(&second, restored(false, "tab-b")),
            }
            match end {
                Partial | MalformedUndo | UnavailableOrigin | FocusTimeout => {
                    let focus = lab.call("session.focus_window");
                    if matches!(end, UnavailableOrigin) {
                        stage
                            .update(app, |ws, _, cx| {
                                ws.on_block_availability(
                                    ws.accepted_epoch(),
                                    &json!({"block_id":"keep-pane", "availability":{"state":"unavailable"}}),
                                    cx,
                                );
                                assert!(ws.pane_availability("keep-pane").is_some());
                                show_test_snapshot(ws, origin_view(12));
                                ws.settle_pane_availability();
                                assert!(ws.pane_availability("keep-pane").is_none());
                            })
                            .unwrap();
                    }
                    if !matches!(end, FocusTimeout) {
                        lab.answer(&focus, json!({"revision":15}));
                    }
                }
                _ => {}
            }
            lab.finished();
        }
    }
    if matches!(end, Expired | Partial) {
        lab.key(Some("keep-pane"), "x", "press");
    }
    lab.quiet();
    stage
        .update(app, |ws, _, _| {
            show_test_snapshot(ws, origin_view(20));
            paint(ws, "keep-pane");
            ws.settle_pane_availability();
        })
        .unwrap();
    send(stage, app, 'y');
    lab.key(None, "y", "press");
    lab.quiet();
}

#[test]
fn group_undo_input_expired_and_partial_groups_release_safe_keys() {
    with_test_workspace(
        module_path!(),
        "group_undo_input_expired_and_partial_groups_release_safe_keys",
        |stage, app| {
            run_end(stage, app, End::Expired);
            run_end(stage, app, End::Partial);
        },
    );
}

#[test]
fn group_undo_input_discards_keys_when_the_return_is_unsafe() {
    with_test_workspace(module_path!(), "group_undo_input_discards_keys_when_the_return_is_unsafe", |stage, app| {
        for end in [
            End::ExpiredMoved,
            End::RestoredOrigin,
            End::MixedSessions,
            End::MissingOrigin,
            End::UnavailableOrigin,
            End::MalformedUndo,
            End::FocusTimeout,
            End::UndoTimeout,
        ] {
            run_end(stage, app, end);
        }
    });
}

#[test]
fn group_undo_input_does_not_outlive_its_worker_or_connection() {
    with_test_workspace(module_path!(), "group_undo_input_does_not_outlive_its_worker_or_connection", |stage, app| {
        run_end(stage, app, End::CancelledQueue);
        run_end(stage, app, End::Disconnected);
    });
}
