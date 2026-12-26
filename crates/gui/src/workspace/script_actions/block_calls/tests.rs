use std::time::Duration;

use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::{App, WindowHandle};
use rex_core::{keys::RexKey, session::FocusRequest};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, sync::mpsc, time::timeout};

use super::TIMED_OUT;
use crate::workspace::{
    Msg, Workspace,
    creation_tests::{answer, request},
    displayed::REFRESH_NOTICE_DELAY,
    ordered_queue,
    presenters::Scope,
    script_actions::tests::{lab_list, press_binding, press_key, show_lab_block},
    tests::{
        TestPeer, accept_test_peer_with_revision, accept_test_terminal_generation,
        bootstrap_test_terminal_peer_with_revision, install_test_mirror, show_test_session, show_test_snapshot,
        start_ordered_worker, with_test_workspace,
    },
};

const WAIT: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(100);

struct Lab {
    rt: Runtime,
    listener: tokio::net::TcpListener,
    /// The newest revision the server supports.
    revision: u64,
    peer: TestPeer,
    messages: mpsc::UnboundedReceiver<Msg>,
    /// What the ordered queue tells the window.
    ordered: mpsc::UnboundedReceiver<Msg>,
}

/// A lab at r69, the last revision where a direct call runs every action of a pane's own type.
fn with_lab(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App, Lab) + 'static) {
    with_lab_at(69, name, test);
}

fn with_lab_at(revision: u64, name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App, Lab) + 'static) {
    with_test_workspace(module_path!(), name, move |handle, cx| {
        let lab = handle
            .update(cx, |ws, _, _| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer_with_revision(ws, revision);
                let ordered = start_ordered_worker(ws, &rt);
                let messages = show_lab_block(ws);
                Lab { rt, listener, revision, peer, messages, ordered }
            })
            .unwrap();
        test(handle, cx, lab);
    });
}

fn run(handle: WindowHandle<Workspace>, cx: &mut App, action: &str) {
    press(handle, cx, action, false);
}

fn press(handle: WindowHandle<Workspace>, cx: &mut App, action: &str, is_held: bool) {
    let name = format!("com.example.lab.{action}");
    handle.update(cx, |ws, window, cx| press_binding(ws, &name, None, is_held, window, cx)).unwrap();
}

/// Runs an action from `init.lua`, which belongs to no pane.
fn press_script(handle: WindowHandle<Workspace>, cx: &mut App, is_held: bool) {
    handle.update(cx, |ws, window, cx| press_binding(ws, "script", None, is_held, window, cx)).unwrap();
}

fn waiting(handle: WindowHandle<Workspace>, cx: &mut App) -> usize {
    handle.update(cx, |ws, _, _| ws.block_calls.waiting.len()).unwrap()
}

/// Whether a request carries what the user pressed. A reconnect also sends reads of its own.
fn is_input(rpc: &Value) -> bool {
    let method = rpc["method"].as_str().unwrap();
    ["block.method", "client.action", "client.key"].contains(&method)
        || ["session.focus_", "fixture."].iter().any(|prefix| method.starts_with(prefix))
}

impl Lab {
    fn next_within(&mut self, wait: Duration) -> Option<Value> {
        let input = async {
            loop {
                let rpc = request(&mut self.peer).await;
                if is_input(&rpc) {
                    return rpc;
                }
            }
        };
        self.rt.block_on(async { timeout(wait, input).await.ok() })
    }

    fn next(&mut self) -> Value {
        self.next_within(WAIT).expect("expected a request")
    }

    fn expect_call(&mut self, method: &str) -> Value {
        let rpc = self.next();
        assert_eq!((&rpc["method"], &rpc["payload"]["method"]), (&json!("block.method"), &json!(method)), "{rpc}");
        rpc
    }

    /// Expects an action of the lab's block type to go to Rex by name.
    fn expect_client_action(&mut self, action: &str, block: &str) -> Value {
        let rpc = self.next();
        let action = format!("com.example.lab.{action}");
        let payload = json!({"action": action, "origin": "key", "session_id": "fixture", "block_id": block});
        assert_eq!((&rpc["method"], &rpc["payload"]), (&json!("client.action"), &payload));
        rpc
    }

    fn quiet(&mut self) {
        let sent = self.next_within(QUIET);
        assert!(sent.is_none(), "unexpected request: {sent:?}");
    }

    fn answer(&mut self, rpc: &Value, result: Value) {
        self.rt.block_on(answer(&mut self.peer, rpc, result));
    }

    /// Takes the window's next message, handing it over when it isn't for the test to read.
    fn deliver(&mut self, handle: WindowHandle<Workspace>, cx: &mut App, wait: Duration) -> Option<Msg> {
        let message = self.rt.block_on(async { timeout(wait, self.messages.recv()).await }).ok()??;
        if !matches!(message, Msg::SubmitSurface(_) | Msg::Creators { .. }) {
            return Some(message);
        }
        let kind = match &message {
            Msg::SubmitSurface(_) => Msg::SubmitSurface(Box::new(|_| {})),
            _ => Msg::DirectionalHold,
        };
        handle.update(cx, |ws, _, cx| ws.on_msg(message, cx)).unwrap();
        Some(kind)
    }

    /// Lets the window learn that a call no longer holds back the next one.
    fn release(&mut self, handle: WindowHandle<Workspace>, cx: &mut App) {
        while !matches!(self.deliver(handle, cx, WAIT).expect("a finished call"), Msg::SubmitSurface(_)) {}
    }

    /// The next notice, or none when the window hears of none.
    fn notice(&mut self, handle: WindowHandle<Workspace>, cx: &mut App, wait: Duration) -> Option<String> {
        loop {
            if let Msg::Status(text) = self.deliver(handle, cx, wait)? {
                return Some(text);
            }
        }
    }

    /// The notice for the ordered queue's next message.
    fn ordered_notice(&mut self, handle: WindowHandle<Workspace>, cx: &mut App) -> Option<String> {
        let message = self.rt.block_on(async { timeout(WAIT, self.ordered.recv()).await }).unwrap().unwrap();
        handle
            .update(cx, |ws, _, cx| {
                ws.on_msg(message, cx);
                ws.toast.take().map(|toast| toast.text.to_string())
            })
            .unwrap()
    }

    /// Answers the read of the creator list that a new connection starts.
    fn answer_list(&mut self, handle: WindowHandle<Workspace>, cx: &mut App) {
        let rpc = self.rt.block_on(async {
            loop {
                let rpc = timeout(WAIT, request(&mut self.peer)).await.expect("a read of the list");
                if rpc["method"] == "block_creator.list" {
                    return rpc;
                }
            }
        });
        self.answer(&rpc, json!({"payload": lab_list()}));
        while handle.update(cx, |ws, _, _| ws.creators.fresh_list(ws.accepted_epoch()).is_none()).unwrap() {
            self.deliver(handle, cx, WAIT).expect("the list");
        }
    }

    /// Lets time pass on a paused clock, then runs whatever came due.
    fn advance(&mut self, by: Duration) {
        self.rt.block_on(async {
            tokio::time::advance(by).await;
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
        });
    }

    /// Hands over what is ready now, without letting a paused clock move. Returns the calls sent.
    fn settle(&mut self, handle: WindowHandle<Workspace>, cx: &mut App) -> usize {
        while let Ok(message) = self.messages.try_recv() {
            handle.update(cx, |ws, _, cx| ws.on_msg(message, cx)).unwrap();
        }
        self.advance(Duration::ZERO);
        let _runtime = self.rt.enter();
        let mut calls = 0;
        while let Some(Some(frame)) = self.peer.next().now_or_never() {
            if let Ok(text) = frame.unwrap().into_text() {
                calls += usize::from(text.as_str().contains("block.method"));
            }
        }
        calls
    }
}

#[test]
fn an_untitled_method_runs_by_name_and_repeats_only_on_its_pane() {
    let name = "an_untitled_method_runs_by_name_and_repeats_only_on_its_pane";
    with_lab_at(74, name, |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        for held in [false, true] {
            press(handle, cx, "untitled", held);
            let rpc = lab.expect_client_action("untitled", "b1");
            lab.answer(&rpc, json!({"payload": {"client_actions": []}}));
            assert_eq!(lab.ordered_notice(handle, cx), None);
        }
        handle
            .update(cx, |ws, _, _| {
                change_view(ws, |view| view["windows"][0]["focused_block_id"] = json!("b2"));
                paint(ws, "b2");
                assert_eq!(ws.typing_pane(), Some("b2"));
            })
            .unwrap();
        press(handle, cx, "untitled", true);
        lab.quiet();
        run(handle, cx, "untitled");
        lab.expect_client_action("untitled", "b2");
    });
}

#[test]
fn a_key_only_action_before_r69_runs_by_name() {
    with_lab_at(31, "a_key_only_action_before_r69_runs_by_name", |handle, cx, mut lab| {
        run(handle, cx, "hush");
        lab.expect_client_action("hush", "b1");
    });
}

#[test]
fn rex_decides_whether_another_pane_types_action_can_run() {
    let name = "rex_decides_whether_another_pane_types_action_can_run";
    with_lab_at(74, name, |handle, cx, mut lab| {
        handle
            .update(cx, |ws, window, cx| {
                press_binding(ws, "com.example.other.go", None, false, window, cx);
            })
            .unwrap();
        let rpc = lab.next();
        assert_eq!(rpc["method"], "client.action");
        assert_eq!(
            rpc["payload"],
            json!({"action":"com.example.other.go","origin":"key","session_id":"fixture","block_id":"b1"})
        );
        lab.answer(&rpc, json!({"error":{"code":"conflict","status":409,"message":"conflict: Choose another pane."}}));
        assert_eq!(lab.ordered_notice(handle, cx).as_deref(), Some("Go: Choose another pane."));
    });
}

#[test]
fn a_mode_key_during_a_plugin_reload_runs_by_name() {
    with_lab_at(74, "a_mode_key_during_a_plugin_reload_runs_by_name", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, window, cx| {
                ws.surface.focus.focus(window, cx);
                ws.take_keymap(&json!({
                    "actions":[{"name":"com.example.lab.ask","kind":"block"}],
                    "modes":[{"name":"lab"}],
                    "bindings":[{"keys":["k"],"mode":"lab","action":"com.example.lab.ask"}]
                }));
                ws.creators.note_block_creators_changed(ws.accepted_epoch(), 74, 2, Some(20)).unwrap();
                ws.key_state.enter("lab", true);
                press_key(ws, "k", false, window, cx);
                assert!(ws.key_state.modes.is_empty());
            })
            .unwrap();
        lab.expect_client_action("ask", "b1");
    });
}

#[test]
fn a_changed_or_unread_list_leaves_the_action_to_rex() {
    with_lab("a_changed_or_unread_list_leaves_the_action_to_rex", |handle, cx, mut lab| {
        let moved = json!({"generation": 9, "creators": [{"name": "com.example.lab", "api": {"methods": {
            "add": {"actions": [{"name": "ten", "args": {"by": 10}}]},
        }}}]});
        let by_rex = |cx: &mut App, lab: &mut Lab, when: &str| {
            run(handle, cx, "ten");
            let rpc = lab.next();
            assert_eq!(rpc["method"], "client.action", "{when}: {rpc}");
            assert_eq!(rpc["payload"]["action"], "com.example.lab.ten");
            lab.answer(&rpc, json!({"payload": {"client_actions": []}}));
        };
        let creators = |cx: &mut App, change: &mut dyn FnMut(&mut Workspace, u64, u64)| {
            handle
                .update(cx, |ws, _, _| {
                    let revision = ws.current_control_revision().unwrap();
                    change(ws, ws.accepted_epoch(), revision);
                })
                .unwrap()
        };

        let mut read = None;
        creators(cx, &mut |ws, connection, revision| {
            read = ws.creators.note_block_creators_changed(connection, revision, 9, Some(20));
        });
        by_rex(cx, &mut lab, "during the read");
        creators(cx, &mut |ws, _, _| {
            let retry = ws.creators.finish(read.unwrap(), None, Err(())).follow_up.unwrap();
            assert!(ws.creators.finish(retry, None, Err(())).follow_up.is_none());
        });
        by_rex(cx, &mut lab, "after the read failed");
        creators(cx, &mut |ws, connection, revision| {
            let read = ws.creators.ensure_fetch(connection, revision).unwrap();
            assert!(ws.creators.finish(read, Some(21), Ok(moved.clone())).applied);
        });
        run(handle, cx, "ten");
        lab.expect_call("add");
    });
}

fn show_two_panes(ws: &mut Workspace) {
    let pane = |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "creator_name": "com.example.lab"});
    let mut view = ws.snapshot().raw().clone();
    view["revision"] = json!(2);
    let layer = &mut view["windows"][0]["layers"][0];
    layer["blocks"] = json!([pane("b1"), pane("b2")]);
    layer["layout"] = json!({"split": {"direction": "horizontal", "ratio": 0.5,
        "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}});
    show_test_snapshot(ws, view);
    for block in ["b1", "b2"] {
        ws.terminals.install_test_follower(block);
        let terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
        install_test_mirror(ws, block, rex_core::pane::Pane::for_terminal(terminal).unwrap());
    }
}

#[test]
fn an_action_after_a_click_goes_to_the_pane_the_text_goes_to() {
    action_follows_click("an_action_after_a_click_goes_to_the_pane_the_text_goes_to", false);
}

#[test]
fn an_action_follows_a_click_while_the_announced_view_is_read() {
    action_follows_click("an_action_follows_a_click_while_the_announced_view_is_read", true);
}

fn action_follows_click(name: &str, announced: bool) {
    with_lab(name, move |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, cx| {
                show_two_panes(ws);
                ws.focus_pane("b2", cx);
                if announced {
                    let session = ws.shown_id().to_owned();
                    ws.displayed.announce(&session, 3);
                    ws.refresh_announced_view();
                }
                assert_eq!(ws.snapshot().active_window().unwrap().focused_block_id(), Some("b1"), "the old view");
            })
            .unwrap();
        run(handle, cx, "ask");
        handle.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('x'), cx)).unwrap();
        let mut seen = Vec::new();
        while seen.len() < 3 {
            let rpc = lab.next();
            seen.push((rpc["method"].as_str().unwrap().to_owned(), rpc["payload"]["block_id"].clone()));
            // The field stays open, so only the click gets an answer.
            if rpc["method"] == "session.focus_block" {
                lab.answer(&rpc, json!({"payload": {"revision": 3}}));
            }
        }
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seen,
            ["block.method", "client.key", "session.focus_block"].map(|method| (method.to_owned(), json!("b2")))
        );
    });
}

mod focus;

#[test]
fn an_action_during_a_session_switch_is_not_sent_to_the_old_pane_directly() {
    with_lab("an_action_during_a_session_switch_is_not_sent_to_the_old_pane_directly", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                ws.switch_to("elsewhere".into());
                assert!(ws.session_input_paused());
            })
            .unwrap();
        run(handle, cx, "ask");
        while let Some(rpc) = lab.next_within(QUIET) {
            assert_ne!(rpc["method"], "block.method", "{rpc}");
        }
    });
}

#[test]
fn a_block_action_waits_for_the_answer_to_the_one_before_it() {
    with_lab("a_block_action_waits_for_the_answer_to_the_one_before_it", |handle, cx, mut lab| {
        for action in ["bump", "ten", "zero"] {
            run(handle, cx, action);
        }
        let first = lab.expect_call("bump");
        assert!(first["payload"].get("args").is_none(), "{first}");
        lab.quiet();
        lab.answer(&first, json!({"payload": {}}));
        lab.release(handle, cx);
        let second = lab.expect_call("bump");
        assert_eq!(second["payload"]["args"], json!({"by": 10}));
        lab.quiet();
        lab.answer(&second, json!({"error": {"code": "conflict", "status": 409, "message": "No."}}));
        lab.release(handle, cx);
        assert_eq!(lab.notice(handle, cx, WAIT).as_deref(), Some("Add Ten: No."));
        let third = lab.expect_call("zero");
        lab.answer(&third, json!({"payload": {}}));
        lab.release(handle, cx);
        lab.quiet();
        run(handle, cx, "ask");
        lab.expect_call("ask");
    });
}

#[test]
fn an_open_field_holds_the_next_block_action_and_nothing_else() {
    with_lab("an_open_field_holds_the_next_block_action_and_nothing_else", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        handle
            .update(cx, |ws, _, cx| {
                show_two_panes(ws);
                ws.send_key(RexKey::typed('x'), cx);
                ws.call_ordered("fixture.after", json!({}));
            })
            .unwrap();
        let mut seen = [0; 3].map(|_| lab.next()["method"].as_str().unwrap().to_owned());
        assert_eq!(waiting(handle, cx), 1);
        seen.sort();
        assert_eq!(seen, ["block.method", "client.key", "fixture.after"]);
        lab.release(handle, cx);
        assert_eq!(lab.expect_call("bump")["payload"]["args"], json!({"by": 10}));
    });
}

#[test]
fn an_unanswered_call_holds_the_next_one_for_250_ms_from_when_it_is_sent() {
    with_lab("an_unanswered_call_holds_the_next_one_for_250_ms_from_when_it_is_sent", |handle, cx, mut lab| {
        let clock = lab.rt.handle().clone();
        let _clock = clock.enter();
        lab.rt.block_on(async { tokio::time::pause() });
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        // The call's own task first runs after this time has passed.
        lab.advance(Duration::from_millis(249));
        assert_eq!((lab.settle(handle, cx), waiting(handle, cx)), (1, 1));
        // Tokio's timers can fire up to a millisecond late.
        lab.advance(Duration::from_millis(2));
        assert_eq!((lab.settle(handle, cx), waiting(handle, cx)), (1, 0));
    });
}

#[test]
fn holding_a_key_on_a_slow_action_leaves_no_backlog() {
    with_lab("holding_a_key_on_a_slow_action_leaves_no_backlog", |handle, cx, mut lab| {
        let clock = lab.rt.handle().clone();
        let _clock = clock.enter();
        lab.rt.block_on(async { tokio::time::pause() });
        let mut calls = 0;
        for tick in 0..100 {
            press(handle, cx, "bump", tick > 0);
            assert!(waiting(handle, cx) <= 1, "tick {tick}");
            for _ in 0..10 {
                lab.advance(Duration::from_millis(5));
                calls += lab.settle(handle, cx);
            }
        }
        // Rex never answers, so five seconds fit one call every 250 ms.
        assert!((18..=21).contains(&calls), "{calls}");
        let mut after = 0;
        for _ in 0..20 {
            lab.advance(Duration::from_millis(50));
            after += lab.settle(handle, cx);
        }
        assert!(after <= 1, "{after} calls after the key was released");
        assert_eq!(waiting(handle, cx), 0);
    });
}

#[test]
fn only_a_held_repeat_of_a_waiting_action_is_dropped() {
    with_lab("only_a_held_repeat_of_a_waiting_action_is_dropped", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        lab.expect_call("ask");
        for (action, is_held, len) in
            [("bump", false, 1), ("bump", true, 1), ("bump", false, 2), ("ten", false, 3), ("ten", true, 3)]
        {
            press(handle, cx, action, is_held);
            assert_eq!(waiting(handle, cx), len, "{action} {is_held}");
        }
    });
}

#[test]
fn a_ninth_waiting_action_is_dropped_and_the_rest_keep_their_order() {
    with_lab("a_ninth_waiting_action_is_dropped_and_the_rest_keep_their_order", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        let mut running = lab.expect_call("ask");
        for action in ["bump", "ten", "bump", "ten", "bump", "ten", "bump", "ten", "zero"] {
            run(handle, cx, action);
        }
        for by in [Value::Null, json!(10)].into_iter().cycle().take(8) {
            lab.answer(&running, json!({"payload": {}}));
            lab.release(handle, cx);
            running = lab.expect_call("bump");
            assert_eq!(running["payload"]["args"]["by"], by, "{running}");
        }
        lab.answer(&running, json!({"payload": {}}));
        lab.release(handle, cx);
        lab.quiet();
    });
}

/// Changes what the window shows while an action waits for the one before it.
fn while_an_action_waits(name: &str, change: fn(&mut Workspace), sent: bool) {
    with_lab(name, move |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        run(handle, cx, "bump");
        run(handle, cx, "ten");
        let first = lab.expect_call("bump");
        handle.update(cx, |ws, _, _| change(ws)).unwrap();
        lab.answer(&first, json!({"payload": {}}));
        lab.release(handle, cx);
        if sent {
            let call = lab.expect_call("bump");
            assert_eq!((&call["payload"]["block_id"], &call["payload"]["args"]), (&json!("b1"), &json!({"by": 10})));
        }
        lab.quiet();
        assert_eq!(waiting(handle, cx), 0);
    });
}

fn change_view(ws: &mut Workspace, change: impl FnOnce(&mut Value)) {
    let mut view = ws.snapshot().raw().clone();
    view["revision"] = json!(3);
    change(&mut view);
    show_test_snapshot(ws, view);
}

#[test]
fn a_waiting_action_is_dropped_when_the_session_changes() {
    let switch = |ws: &mut Workspace| {
        show_test_session(ws, "elsewhere");
        // Only the session tells this pane from the one the key was for.
        change_view(ws, |view| view["session_id"] = json!("elsewhere"));
    };
    while_an_action_waits("a_waiting_action_is_dropped_when_the_session_changes", switch, false);
}

#[test]
fn a_waiting_action_is_dropped_when_its_pane_closes() {
    let close = |ws: &mut Workspace| {
        change_view(ws, |view| {
            let tab = &mut view["windows"][0];
            tab["focused_block_id"] = json!("b2");
            tab["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
            tab["layers"][0]["layout"] = json!({"block_id": "b2"});
        })
    };
    while_an_action_waits("a_waiting_action_is_dropped_when_its_pane_closes", close, false);
}

#[test]
fn a_waiting_action_is_dropped_when_another_pane_is_zoomed() {
    let zoom = |ws: &mut Workspace| {
        change_view(ws, |view| view["windows"][0]["tiled_zoomed_block_id"] = json!("b2"));
    };
    while_an_action_waits("a_waiting_action_is_dropped_when_another_pane_is_zoomed", zoom, false);
}

#[test]
fn a_waiting_action_is_dropped_when_its_pane_moves_to_another_window() {
    let lend = |ws: &mut Workspace| {
        let identity = ws.presenter_identity();
        assert!(ws.presenters.assign(Scope::Tab("w1".into()), identity, ws.displayed.snapshot()).is_some());
    };
    while_an_action_waits("a_waiting_action_is_dropped_when_its_pane_moves_to_another_window", lend, false);
}

#[test]
fn a_waiting_action_stays_on_its_pane_when_focus_moves() {
    let focus = |ws: &mut Workspace| {
        change_view(ws, |view| view["windows"][0]["focused_block_id"] = json!("b2"));
    };
    while_an_action_waits("a_waiting_action_stays_on_its_pane_when_focus_moves", focus, true);
}

#[test]
fn a_waiting_action_never_turns_into_a_client_action() {
    let reload = |ws: &mut Workspace| {
        let (connection, revision) = (ws.accepted_epoch(), ws.current_control_revision().unwrap());
        assert!(ws.creators.note_block_creators_changed(connection, revision, 9, Some(20)).is_some());
    };
    while_an_action_waits("a_waiting_action_never_turns_into_a_client_action", reload, true);
}

/// Reconnects the client's socket, and returns its number before the window hears of it.
fn reconnect(handle: WindowHandle<Workspace>, cx: &mut App, lab: &mut Lab, resumed: bool) -> u64 {
    let ctl = handle.update(cx, |ws, _, _| ws.installed_control().unwrap().clone()).unwrap();
    lab.rt.block_on(async {
        lab.peer.close(None).await.unwrap();
        lab.peer = accept_test_peer_with_revision(&lab.listener, resumed, lab.revision).await;
        timeout(WAIT, ctl.wait_up()).await.unwrap();
    });
    ctl.connection()
}

/// Reconnects as far as the window's own handling, which comes before the session is attached again.
fn come_back(handle: WindowHandle<Workspace>, cx: &mut App, lab: &mut Lab, resumed: bool) {
    let connection = reconnect(handle, cx, lab, resumed);
    handle.update(cx, |ws, _, cx| ws.on_back(connection, resumed, cx)).unwrap();
}

fn attach_again(handle: WindowHandle<Workspace>, cx: &mut App) {
    handle.update(cx, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
}

#[test]
fn a_reconnect_reads_the_list_even_when_none_was_read_before() {
    with_lab("a_reconnect_reads_the_list_even_when_none_was_read_before", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| ws.creators = Default::default()).unwrap();
        come_back(handle, cx, &mut lab, true);
        lab.answer_list(handle, cx);
    });
}

#[test]
fn a_reconnect_empties_the_queue_and_the_next_action_waits_for_nothing() {
    with_lab("a_reconnect_empties_the_queue_and_the_next_action_waits_for_nothing", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        lab.expect_call("ask");
        let connection = reconnect(handle, cx, &mut lab, true);
        // Keep the old call's end for later.
        let (tx, rx) = mpsc::unbounded_channel();
        let mut old = std::mem::replace(&mut lab.messages, rx);
        handle
            .update(cx, |ws, _, cx| {
                ws.msg_tx = tx;
                ws.on_back(connection, true, cx);
            })
            .unwrap();
        assert_eq!(waiting(handle, cx), 0);
        lab.answer_list(handle, cx);
        attach_again(handle, cx);
        run(handle, cx, "zero");
        run(handle, cx, "bump");
        std::mem::swap(&mut old, &mut lab.messages);
        lab.release(handle, cx);
        assert_eq!(waiting(handle, cx), 1, "the old call released the new one");
        std::mem::swap(&mut old, &mut lab.messages);
        let first = lab.expect_call("zero");
        lab.answer(&first, json!({"payload": {}}));
        lab.release(handle, cx);
        lab.expect_call("bump");
    });
}

#[test]
fn a_waiting_action_is_dropped_when_its_connection_is_replaced() {
    with_lab("a_waiting_action_is_dropped_when_its_connection_is_replaced", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        lab.expect_call("ask");
        // The window hears that the call ended before it hears of the new connection.
        reconnect(handle, cx, &mut lab, true);
        lab.release(handle, cx);
        assert_eq!(waiting(handle, cx), 0);
        lab.quiet();
        assert_eq!(lab.notice(handle, cx, QUIET), None);
    });
}

#[test]
fn closing_the_connection_empties_the_queue() {
    with_lab("closing_the_connection_empties_the_queue", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        lab.expect_call("ask");
        handle.update(cx, |ws, window, cx| ws.drop_connection(window, cx)).unwrap();
        assert_eq!(waiting(handle, cx), 0);
        lab.release(handle, cx);
        assert_eq!(lab.notice(handle, cx, QUIET), None);
    });
}

#[test]
fn a_new_client_gets_no_action_before_it_is_attached() {
    with_lab("a_new_client_gets_no_action_before_it_is_attached", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        come_back(handle, cx, &mut lab, false);
        lab.answer_list(handle, cx);
        run(handle, cx, "bump");
        let toast = handle.update(cx, |ws, _, _| ws.toast.take()).unwrap().expect("a notice");
        assert!(toast.text.starts_with("Input wasn’t sent"), "{}", toast.text);
        lab.quiet();
        // The session's own scripts don't depend on the pane, so they still run.
        press_script(handle, cx, false);
        assert_eq!(lab.next()["method"], "client.action");
        attach_again(handle, cx);
        run(handle, cx, "bump");
        lab.expect_call("bump");
    });
}

/// Presses the sequence for an action that opens a field, and checks that a notice refuses it.
fn expect_refusal(handle: WindowHandle<Workspace>, cx: &mut App, when: &str) {
    run(handle, cx, "ask");
    let toast = handle.update(cx, |ws, _, _| ws.toast.take()).unwrap();
    let text = toast.unwrap_or_else(|| panic!("{when}: no notice")).text;
    assert_eq!(text, "Input wasn’t sent while refreshing the session.", "{when}");
}

fn type_x(handle: WindowHandle<Workspace>, cx: &mut App) {
    handle.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('x'), cx)).unwrap();
}

#[test]
fn a_resumed_client_gets_no_action_before_it_is_attached() {
    with_lab("a_resumed_client_gets_no_action_before_it_is_attached", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        come_back(handle, cx, &mut lab, true);
        expect_refusal(handle, cx, "before the list is read");
        lab.answer_list(handle, cx);
        expect_refusal(handle, cx, "with the list read");
        // Typing resumes with the client, so an action left to Rex would hold this key.
        type_x(handle, cx);
        assert_eq!(lab.next()["method"], "client.key");
        lab.quiet();
        run(handle, cx, "unlisted");
        assert!(handle.update(cx, |ws, _, _| ws.toast.take()).unwrap().is_some());
        lab.quiet();
        attach_again(handle, cx);
        run(handle, cx, "ask");
        lab.expect_call("ask");
        type_x(handle, cx);
        assert_eq!(lab.next()["method"], "client.key");
    });
}

#[test]
fn a_relative_move_before_the_client_is_attached_does_not_leave_the_action_to_rex() {
    let name = "a_relative_move_before_the_client_is_attached_does_not_leave_the_action_to_rex";
    with_lab(name, |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        come_back(handle, cx, &mut lab, true);
        lab.answer_list(handle, cx);
        handle
            .update(cx, |ws, _, _| {
                ws.submit_focus(FocusRequest::NextPane { wrap: true });
                assert_eq!((ws.typing_pane(), ws.displayed.awaiting_view_paint()), (None, false));
            })
            .unwrap();
        expect_refusal(handle, cx, "after the move");
        assert_eq!(lab.next()["method"], "session.focus_next_pane");
        lab.quiet();
    });
}

/// Draws the shown view with the focus on `block`.
fn paint(ws: &mut Workspace, block: &str) {
    if let Some(frame) = ws.displayed.painted(Some(block.into())) {
        ws.displayed.finish_focus_frame(frame);
    }
}

#[test]
fn a_reconnect_during_an_unpainted_refresh_does_not_leave_the_action_to_rex() {
    let name = "a_reconnect_during_an_unpainted_refresh_does_not_leave_the_action_to_rex";
    with_lab(name, |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                let session = ws.shown_id().to_owned();
                ws.displayed.announce(&session, 3);
                ws.refresh_announced_view();
            })
            .unwrap();
        come_back(handle, cx, &mut lab, false);
        lab.answer_list(handle, cx);
        for attached in [false, true] {
            if attached {
                attach_again(handle, cx);
            }
            handle
                .update(cx, |ws, _, _| {
                    assert_eq!((ws.typing_pane(), ws.target_block().as_deref()), (None, Some("b1")));
                })
                .unwrap();
            expect_refusal(handle, cx, if attached { "attached" } else { "not attached" });
            type_x(handle, cx);
            lab.quiet();
        }
        handle
            .update(cx, |ws, _, _| {
                change_view(ws, |_| {});
                paint(ws, "b1");
            })
            .unwrap();
        run(handle, cx, "ask");
        lab.expect_call("ask");
        type_x(handle, cx);
        assert_eq!(lab.next()["method"], "client.key");
    });
}

#[test]
fn a_client_action_queued_before_a_reconnect_is_not_sent_after_it() {
    with_lab("a_client_action_queued_before_a_reconnect_is_not_sent_after_it", |handle, cx, mut lab| {
        // A worker that starts later stands in for one still waiting for an earlier answer.
        let (tx, rx) = ordered_queue::channel();
        handle
            .update(cx, |ws, _, _| {
                ws.ordered_tx = Some(tx);
                ws.creators = Default::default();
            })
            .unwrap();
        run(handle, cx, "ten");
        handle.update(cx, |ws, _, _| ws.call_ordered("fixture.after", json!({}))).unwrap();
        reconnect(handle, cx, &mut lab, true);
        let (replies, mut notices) = mpsc::unbounded_channel();
        handle
            .update(cx, |ws, _, _| {
                let (ctl, attachments) = (ws.installed_control().unwrap().clone(), ws.attachments.clone().unwrap());
                ws.rt.spawn(ordered_queue::run_ordered(rx, ctl, attachments, replies, ws.incarnation()));
            })
            .unwrap();
        assert_eq!(lab.next()["method"], "fixture.after", "an ordinary call still uses the new connection");
        lab.quiet();
        let Some(Msg::Status(text)) = notices.try_recv().ok() else { panic!("no notice") };
        assert_eq!(text, "client.action: connection changed");
    });
}

#[test]
fn a_timeout_rex_reports_asks_the_user_to_check_first() {
    with_lab("a_timeout_rex_reports_asks_the_user_to_check_first", |handle, cx, mut lab| {
        for error in [
            json!({"code": "timeout", "message": "timeout: the method took too long"}),
            json!({"code": "internal", "status": 504, "message": "gateway"}),
        ] {
            run(handle, cx, "zero");
            let rpc = lab.expect_call("zero");
            lab.answer(&rpc, json!({"error": error}));
            assert_eq!(lab.notice(handle, cx, WAIT).as_deref(), Some(TIMED_OUT));
        }
    });
}

#[test]
fn a_block_action_cut_off_by_a_lost_connection_is_not_reported() {
    with_lab("a_block_action_cut_off_by_a_lost_connection_is_not_reported", |handle, cx, mut lab| {
        run(handle, cx, "zero");
        lab.expect_call("zero");
        // Only the running call can still send a notice.
        handle.update(cx, |ws, _, _| ws.msg_tx = mpsc::unbounded_channel().0).unwrap();
        lab.rt.block_on(async { lab.peer.close(None).await.unwrap() });
        lab.release(handle, cx);
        let ended = lab.rt.block_on(async { timeout(WAIT, lab.messages.recv()).await });
        assert!(ended.expect("the call ends with its connection").is_none());
    });
}

#[test]
fn the_route_follows_the_revision_of_the_connection() {
    with_lab("the_route_follows_the_revision_of_the_connection", |handle, cx, mut lab| {
        run(handle, cx, "ten");
        lab.expect_call("bump");
        for revision in [70, 73, 69] {
            lab.revision = revision;
            come_back(handle, cx, &mut lab, false);
            lab.answer_list(handle, cx);
            attach_again(handle, cx);
            if revision == 69 {
                run(handle, cx, "ten");
                assert_eq!(lab.expect_call("bump")["payload"]["args"], json!({"by": 10}));
            } else {
                // Rex's list keeps the second one out of `actions`.
                for action in ["ten", "hush"] {
                    run(handle, cx, action);
                    let rpc = lab.expect_client_action(action, "b1");
                    lab.answer(&rpc, json!({"payload": {"client_actions": []}}));
                }
            }
            lab.quiet();
        }
    });
}

#[test]
fn from_r70_actions_and_typing_leave_in_the_order_of_the_keys() {
    with_lab_at(70, "from_r70_actions_and_typing_leave_in_the_order_of_the_keys", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        // A script that takes a while, then two actions, and Rex answers none of them.
        press_script(handle, cx, false);
        assert_eq!(lab.next()["payload"]["action"], "script");
        for action in ["ask", "ten"] {
            run(handle, cx, action);
            lab.expect_client_action(action, "b1");
            type_x(handle, cx);
            assert_eq!(lab.next()["method"], "client.key", "after {action}");
        }
    });
}

#[test]
fn from_r70_typing_follows_an_action_while_another_window_is_open() {
    with_lab_at(73, "from_r70_typing_follows_an_action_while_another_window_is_open", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                change_view(ws, |view| {
                    let mut tab = view["windows"][0].clone();
                    (tab["window_id"], tab["focused_block_id"]) = (json!("w2"), json!("b3"));
                    tab["layers"][0]["blocks"] =
                        json!([{"block_id": "b3", "flavor": "com.superlogical.terminal.shell"}]);
                    tab["layers"][0]["layout"] = json!({"block_id": "b3"});
                    view["windows"].as_array_mut().unwrap().push(tab);
                });
                let identity = ws.presenter_identity();
                assert!(ws.presenters.assign(Scope::Tab("w2".into()), identity, ws.displayed.snapshot()).is_some());
                assert!(ws.keeps_main_tab());
            })
            .unwrap();
        for action in ["ask", "ten"] {
            run(handle, cx, action);
            lab.expect_client_action(action, "b1");
            type_x(handle, cx);
            assert_eq!(lab.next()["method"], "client.key", "after {action}");
        }
        handle
            .update(cx, |ws, window, cx| {
                press_binding(ws, "com.example.lab.bump", Some(json!({"by": 4})), false, window, cx);
                ws.send_key(RexKey::typed('x'), cx);
            })
            .unwrap();
        let rpc = lab.next();
        assert_eq!(rpc["method"], "client.action");
        assert_eq!(rpc["payload"]["args"], json!({"by": 4}));
        assert_eq!(lab.next()["payload"]["key"]["text"], "x");
    });
}

#[test]
fn from_r70_a_resumed_client_also_waits_for_attachment() {
    with_lab_at(73, "from_r70_a_resumed_client_also_waits_for_attachment", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        let connection = reconnect(handle, cx, &mut lab, true);
        expect_refusal(handle, cx, "before the window hears of the new connection");
        lab.quiet();
        handle.update(cx, |ws, _, cx| ws.on_back(connection, true, cx)).unwrap();
        expect_refusal(handle, cx, "resumed but not attached");
        lab.quiet();
        attach_again(handle, cx);
        run(handle, cx, "ask");
        lab.expect_client_action("ask", "b1");
        type_x(handle, cx);
        assert_eq!(lab.next()["method"], "client.key");
    });
}

#[test]
fn from_r70_a_slow_refresh_also_needs_a_typing_destination() {
    with_lab_at(73, "from_r70_a_slow_refresh_also_needs_a_typing_destination", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                paint(ws, "b1");
                let session = ws.shown_id().to_owned();
                ws.displayed.announce(&session, 3);
                ws.refresh_announced_view();
                std::thread::sleep(REFRESH_NOTICE_DELAY);
                assert_eq!((ws.typing_pane(), ws.target_block().as_deref()), (None, Some("b1")), "a slow refresh");
            })
            .unwrap();
        expect_refusal(handle, cx, "no typing destination during the refresh");
        lab.quiet();
        handle
            .update(cx, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                (view["revision"], view["windows"][0]["focused_block_id"]) = (json!(3), json!("b2"));
                ws.on_view(view);
                assert_eq!(
                    (ws.typing_pane(), ws.target_block().as_deref()),
                    (None, Some("b2")),
                    "another client's move"
                );
            })
            .unwrap();
        expect_refusal(handle, cx, "before the move is drawn");
        lab.quiet();
        handle.update(cx, |ws, _, _| paint(ws, "b2")).unwrap();
        run(handle, cx, "ask");
        lab.expect_client_action("ask", "b2");
    });
}

#[test]
fn a_refused_client_action_of_a_block_type_starts_with_its_title() {
    with_lab_at(73, "a_refused_client_action_of_a_block_type_starts_with_its_title", |handle, cx, mut lab| {
        let named = "Ask For A Name needs a counter.";
        for (message, notice) in [
            (
                "conflict: the block is waiting for an answer to its prompt",
                "Ask For A Name: the block is waiting for an answer to its prompt",
            ),
            (named, named),
        ] {
            run(handle, cx, "ask");
            let rpc = lab.expect_client_action("ask", "b1");
            lab.answer(&rpc, json!({"error": {"code": "conflict", "status": 409, "message": message}}));
            assert_eq!(lab.notice(handle, cx, WAIT).as_deref(), Some(notice));
        }
        press_script(handle, cx, false);
        let rpc = lab.next();
        lab.answer(&rpc, json!({"error": {"code": "internal", "message": "The script failed."}}));
        assert_eq!(lab.ordered_notice(handle, cx).as_deref(), Some("internal: The script failed."));
    });
}

#[test]
fn holding_a_key_on_a_slow_client_action_leaves_no_backlog() {
    with_lab_at(73, "holding_a_key_on_a_slow_client_action_leaves_no_backlog", |handle, cx, mut lab| {
        let done = json!({"payload": {"client_actions": []}});
        let own = |cx: &mut App, is_held| press(handle, cx, "bump", is_held);
        let script = |cx: &mut App, is_held| press_script(handle, cx, is_held);
        for press in [&own as &dyn Fn(&mut App, bool), &script] {
            press(cx, false);
            let first = lab.next();
            assert_eq!(first["method"], "client.action");
            (0..20).for_each(|_| press(cx, true));
            lab.quiet();
            // A second press counts, even while the first is unanswered.
            press(cx, false);
            lab.answer(&first, done.clone());
            let second = lab.next();
            (0..20).for_each(|_| press(cx, true));
            lab.quiet();
            lab.answer(&second, done.clone());
            lab.quiet();
            press(cx, true);
            let repeat = lab.next();
            assert_eq!(repeat["payload"], first["payload"]);
            lab.answer(&repeat, done.clone());
        }
    });
}
