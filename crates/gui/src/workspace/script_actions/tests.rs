use std::time::Duration;

use gpui_kit::{Context, KeyDownEvent, Keystroke, Window};
use rex_core::control::Control;
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::timeout};

use super::{ActionOrigin, script_action};
use crate::workspace::{
    Attachment, Msg, Workspace,
    creation_tests::{answer, request},
    tests::{
        TestPeer, bootstrap_test_terminal_peer_with_revision, focused_pane_view, install_test_terminal_peer_using,
        pin_test_quick_tab, script_question_keys::request_question, show_test_snapshot, start_ordered_worker,
        test_control_peer, with_test_workspace, with_test_workspace_using,
    },
};

#[::core::prelude::v1::test]
fn script_returned_actions_skip_local_only_and_custom_schemes() {
    let actions = crate::actions::ClientActions::new();
    let list = [
        json!({"action": "client.agents.setup"}),
        json!({"action": "client.update.install"}),
        json!({"action": "client.update.accept_when_idle"}),
        json!({"action": "client.tab.goto", "args": {"index": 2}}),
        json!({"action": "client.agents.setup", "args": [true]}),
        json!({"action": crate::setting_actions::CUSTOM_SCHEMES_ACTION, "args": {"value": "always_open"}}),
    ];
    let allowed: Vec<_> = list.iter().filter_map(|action| script_action(&actions, action)).collect();
    assert_eq!(allowed, [("client.tab.goto", Some(&json!({"index": 2})))]);
}

#[::core::prelude::v1::test]
fn servers_cannot_choose_the_ssh_agent() {
    use crate::setting_actions::{SSH_AGENT, SSH_AGENT_SOCKET};
    let actions = crate::actions::ClientActions::new();
    let socket = json!({"value": "/var/tmp/example.sock"});
    let agent = json!({"value": "system"});
    for (name, args) in [(SSH_AGENT_SOCKET, &socket), (SSH_AGENT, &agent)] {
        assert_eq!(script_action(&actions, &json!({"action": name, "args": args})), None, "{name}");
        let chosen = actions.command(name, Some(args)).unwrap();
        assert!(super::chooses_ssh_agent(&chosen), "{name}");
    }
    let picker = actions.command(SSH_AGENT, None).unwrap();
    assert!(!super::chooses_ssh_agent(&picker));
}

const WAIT: Duration = Duration::from_secs(3);

/// Shows a pane of the lab block type, and has the window's cached list publish its actions.
pub(super) fn show_lab_block(ws: &mut Workspace) -> mpsc::UnboundedReceiver<Msg> {
    show_pane(ws, "com.example.lab");
    let connection = ws.accepted_epoch();
    let revision = ws.current_control_revision().unwrap();
    let fetch = ws.creators.ensure_fetch(connection, revision).unwrap();
    let mut list = lab_list();
    if revision < 69 {
        list["creators"][0]["api"]["methods"]["hush"] = json!({});
    }
    assert!(ws.creators.finish(fetch, Some(1), Ok(list)).applied);
    let (tx, rx) = mpsc::unbounded_channel();
    ws.msg_tx = tx;
    rx
}

pub(super) fn lab_list() -> Value {
    json!({"creators": [
        {"name": "com.example.lab", "host_id": "host-a", "api": {"methods": {
            "ask": {"actions": [{"name": "ask", "title": "Ask For A Name"}]},
            "zero": {"actions": [{"name": "zero", "title": "Reset Count"}]},
            "bump": {"actions": [{"name": "bump", "title": "Add One"},
                                 {"name": "ten", "title": "Add Ten", "args": {"by": 10}}]},
            "hush": {"action": {"title": "Ask Quietly"}},
            "untitled": {},
            "sort": {"actions": [{"name": "sort_any", "title": "Sort"}]},
        }}},
        {"name": "com.example.other", "api": {"methods": {"go": {"actions": [{"name": "go", "title": "Go"}]}}}},
        {"name": "com.superlogical.fs", "api": {"methods": {
            "rename": {"actions": [{"name": "rename", "title": "Rename"}]},
            "filter": {"actions": [{"name": "filter", "title": "Filter This Folder"}]},
        }}},
    ]})
}

fn show_pane(ws: &mut Workspace, creator: &str) {
    let mut view = focused_pane_view("com.example.lab.counter");
    view["session_id"] = json!(ws.shown_id());
    view["revision"] = json!(1);
    view["windows"][0]["layers"][0]["blocks"][0]["creator_name"] = json!(creator);
    let layer = &mut view["windows"][0]["layers"][0];
    layer["kind"] = json!("tiled");
    layer["layout"] = json!({"block_id": "b1"});
    show_test_snapshot(ws, view);
}

async fn next(peer: &mut TestPeer) -> Value {
    timeout(WAIT, request(peer)).await.expect("expected a request")
}

pub(super) fn press_key(
    ws: &mut Workspace,
    key: &'static str,
    held: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let event =
        KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), is_held: held, prefer_character_input: false };
    ws.on_key_down(&event, window, cx);
}

pub(super) fn press_binding(
    ws: &mut Workspace,
    action: &str,
    args: Option<Value>,
    held: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if !held {
        ws.surface.focus.focus(window, cx);
        let kind = if action.contains('.') { "block" } else { "lua" };
        ws.take_keymap(&json!({
            "actions": [{"name": action, "kind": kind, "repeats": true}],
            "bindings": [{"keys": ["ctrl+b", "k"], "action": action, "args": args}],
        }));
        press_key(ws, "ctrl-b", false, window, cx);
        assert_eq!(ws.key_state.pending.len(), 1);
    }
    press_key(ws, "k", held, window, cx);
    assert!(ws.key_state.pending.is_empty());
}

fn question_after_keys(name: &str, action: Option<&'static str>, type_after: bool, quick: bool) {
    with_test_workspace_using(module_path!(), name, true, move |handle, cx| {
        handle
            .update(cx, |ws, window, cx| {
                let (rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, 73);
                let _ordered = start_ordered_worker(ws, &rt);
                let _notices = show_lab_block(ws);
                ws.local_server = ws.endpoint().to_owned();
                if quick {
                    pin_test_quick_tab(ws);
                    assert!(window.is_window_active());
                }
                ws.note_pane_key();
                if let Some(action) = action {
                    press_binding(ws, action, None, false, window, cx);
                }
                if type_after {
                    ws.note_pane_key();
                }
                request_question(ws, json!({"kind":"input"}), window, cx);
                let opens = action.is_some() && !type_after;
                assert_eq!(ws.has_script_question_card(), opens);
                assert_eq!(ws.has_waiting_question(), !opens);
            })
            .unwrap();
    });
}

#[test]
fn pane_action_key_opens_a_question_after_typing() {
    question_after_keys("pane_action_key_opens_a_question_after_typing", Some("com.example.lab.ask"), false, false);
}

#[test]
fn script_action_key_opens_a_question_after_typing() {
    question_after_keys("script_action_key_opens_a_question_after_typing", Some("script"), false, false);
}

#[test]
fn quick_terminal_action_key_opens_a_question_after_typing() {
    question_after_keys(
        "quick_terminal_action_key_opens_a_question_after_typing",
        Some("com.example.lab.ask"),
        false,
        true,
    );
}

#[test]
fn typing_without_an_action_defers_a_question() {
    question_after_keys("typing_without_an_action_defers_a_question", None, false, false);
}

#[test]
fn typing_after_an_action_defers_a_question() {
    question_after_keys("typing_after_an_action_defers_a_question", Some("script"), true, false);
}

#[test]
fn a_block_action_runs_as_one_method_call_on_its_pane() {
    with_test_workspace(module_path!(), "a_block_action_runs_as_one_method_call_on_its_pane", |handle, cx| {
        for (action, call) in
            [("ask", json!({"method": "ask"})), ("ten", json!({"method": "bump", "args": {"by": 10}}))]
        {
            let (rt, mut peer, session, _notices) = handle
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 69);
                    ws.creators = Default::default();
                    ws.block_calls = Default::default();
                    let notices = show_lab_block(ws);
                    let name = format!("com.example.lab.{action}");
                    press_binding(ws, &name, None, false, window, cx);
                    (rt, peer, ws.shown_id().to_owned(), notices)
                })
                .unwrap();
            rt.block_on(async {
                let rpc = next(&mut peer).await;
                let mut expected = call;
                (expected["session_id"], expected["block_id"]) = (json!(session), json!("b1"));
                assert_eq!((&rpc["method"], &rpc["payload"]), (&json!("block.method"), &expected));
                assert!(timeout(Duration::from_millis(150), request(&mut peer)).await.is_err());
            });
        }
    });
}

#[test]
fn only_a_key_runs_an_action_as_a_method() {
    with_test_workspace(module_path!(), "only_a_key_runs_an_action_as_a_method", |handle, cx| {
        let (rt, mut peer, _ordered) = handle
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 69);
                let ordered = start_ordered_worker(ws, &rt);
                let _notices = show_lab_block(ws);
                press_binding(ws, "com.example.lab.hush", None, false, window, cx);
                ws.run_action("com.example.lab.ask", None, ActionOrigin::Palette, false, window, cx);
                (rt, peer, ordered)
            })
            .unwrap();
        rt.block_on(async {
            let mut seen = [next(&mut peer).await, next(&mut peer).await];
            seen.sort_by_key(|rpc| rpc["method"].to_string());
            assert_eq!((&seen[0]["method"], &seen[0]["payload"]["method"]), (&json!("block.method"), &json!("hush")));
            assert_eq!(
                (&seen[1]["method"], &seen[1]["payload"]["origin"]),
                (&json!("client.action"), &json!("palette"))
            );
        });
    });
}

#[test]
fn a_pane_on_another_host_runs_the_session_servers_action_at_every_revision() {
    let name = "a_pane_on_another_host_runs_the_session_servers_action_at_every_revision";
    with_test_workspace(module_path!(), name, |handle, cx| {
        for revision in [69, 73] {
            let (rt, mut peer, _notices) = handle
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, revision);
                    ws.creators = Default::default();
                    ws.block_calls = Default::default();
                    let notices = show_lab_block(ws);
                    let mut view = ws.snapshot().raw().clone();
                    view["revision"] = json!(2);
                    let row = &mut view["windows"][0]["layers"][0]["blocks"][0];
                    (row["host"], row["host_id"]) = (json!("host:lab-beta"), json!("host-b"));
                    show_test_snapshot(ws, view);
                    press_binding(ws, "com.example.lab.ten", None, false, window, cx);
                    (rt, peer, notices)
                })
                .unwrap();
            rt.block_on(async {
                let rpc = next(&mut peer).await;
                assert_eq!(rpc["method"], "block.method", "r{revision}");
                assert_eq!((&rpc["payload"]["method"], &rpc["payload"]["args"]), (&json!("bump"), &json!({"by": 10})));
            });
        }
    });
}

#[test]
fn only_a_browser_on_another_host_needs_its_own_keys_for_missing_arguments() {
    let name = "only_a_browser_on_another_host_needs_its_own_keys_for_missing_arguments";
    with_test_workspace(module_path!(), name, |handle, cx| {
        let (rt, mut peer, _notices, _ordered) = handle
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                let ordered = start_ordered_worker(ws, &rt);
                let notices = show_lab_block(ws);
                for remote in [true, false] {
                    let mut view = ws.snapshot().raw().clone();
                    view["revision"] = json!(if remote { 2 } else { 3 });
                    let row = &mut view["windows"][0]["layers"][0]["blocks"][0];
                    row["creator_name"] = json!("com.superlogical.fs");
                    row["flavor"] = json!(crate::block_view::FILE_BROWSER);
                    row["host"] = json!(remote.then_some("host:lab-beta"));
                    show_test_snapshot(ws, view);
                    for (method, key) in [("rename", "r"), ("filter", "/")] {
                        let action = format!("com.superlogical.fs.{method}");
                        press_binding(ws, &action, None, false, window, cx);
                        let notice = ws.toast.take().map(|t| t.text);
                        if remote {
                            assert!(notice.unwrap().contains(&format!("default: {key}")));
                        } else {
                            assert!(notice.is_none());
                        }
                    }
                    if remote {
                        let args = Some(json!({"name": "beta.txt"}));
                        press_binding(ws, "com.superlogical.fs.rename", args, false, window, cx);
                    }
                }
                (rt, peer, notices, ordered)
            })
            .unwrap();
        rt.block_on(async {
            let mut calls = Vec::new();
            for _ in 0..3 {
                let rpc = next(&mut peer).await;
                assert_eq!(rpc["method"], "client.action", "{rpc}");
                calls.push((rpc["payload"]["action"].clone(), rpc["payload"]["args"].clone()));
                answer(&mut peer, &rpc, json!({"payload": {"client_actions": []}})).await;
            }
            assert!(calls.contains(&(json!("com.superlogical.fs.rename"), json!({"name": "beta.txt"}))));
            for action in ["com.superlogical.fs.rename", "com.superlogical.fs.filter"] {
                assert!(calls.contains(&(json!(action), Value::Null)));
            }
            assert!(timeout(Duration::from_millis(100), request(&mut peer)).await.is_err());
        });
    });
}

#[test]
fn actions_the_panes_type_does_not_publish_stay_client_actions() {
    with_test_workspace(module_path!(), "actions_the_panes_type_does_not_publish_stay_client_actions", |handle, cx| {
        let cases = [
            // From r70 this one goes out immediately, ahead of any queued requests.
            ("com.example.lab", "com.example.lab.ten", Some(json!({"by": 4}))),
            ("com.example.lab", "com.example.other.go", None),
            ("com.example.lab", "com.example.lab.unlisted", Some(json!({"by": 5}))),
            // A method can have actions without one of its own name.
            ("com.example.lab", "com.example.lab.sort", None),
            ("com.example.lab", "script", None),
            ("com.superlogical.terminal", "com.example.lab.ask", None),
        ];
        for revision in [69, 73] {
            let (rt, mut peer, session, _ordered) = handle
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, revision);
                    ws.creators = Default::default();
                    let ordered = start_ordered_worker(ws, &rt);
                    let _notices = show_lab_block(ws);
                    for (creator, action, args) in cases.clone() {
                        show_pane(ws, creator);
                        press_binding(ws, action, args, false, window, cx);
                    }
                    // The next connection has read no list yet.
                    ws.creators = Default::default();
                    show_pane(ws, "com.example.lab");
                    press_binding(ws, "com.example.lab.ask", None, false, window, cx);
                    (rt, peer, ws.shown_id().to_owned(), ordered)
                })
                .unwrap();
            rt.block_on(async {
                for (_, action, args) in cases.clone().into_iter().chain([("", "com.example.lab.ask", None)]) {
                    let rpc = next(&mut peer).await;
                    assert_eq!(rpc["method"], "client.action", "r{revision}: {rpc}");
                    let mut expected =
                        json!({"action": action, "origin": "key", "session_id": session, "block_id": "b1"});
                    if let Some(args) = args {
                        expected["args"] = args;
                    }
                    assert_eq!(rpc["payload"], expected, "r{revision}");
                    answer(&mut peer, &rpc, json!({"payload": {"client_actions": []}})).await;
                }
            });
        }
    });
}

#[test]
fn a_refused_block_action_shows_rexs_own_sentence() {
    with_test_workspace(module_path!(), "a_refused_block_action_shows_rexs_own_sentence", |handle, cx| {
        let (rt, mut peer, mut notices) = handle
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 69);
                let notices = show_lab_block(ws);
                press_binding(ws, "com.example.lab.zero", None, false, window, cx);
                (rt, peer, notices)
            })
            .unwrap();
        rt.block_on(async {
            let rpc = next(&mut peer).await;
            let refusal = json!({"code": "conflict", "status": 409, "message": "conflict: The count is already zero."});
            answer(&mut peer, &rpc, json!({"error": refusal})).await;
            assert!(matches!(timeout(WAIT, notices.recv()).await.unwrap(), Some(Msg::SubmitSurface(_))));
            let Some(Msg::Status(text)) = timeout(WAIT, notices.recv()).await.unwrap() else { panic!("no notice") };
            assert_eq!(text, "Reset Count: The count is already zero.");
        });
    });
}

#[test]
fn a_block_action_past_its_deadline_is_neither_reported_nor_repeated() {
    with_test_workspace(
        module_path!(),
        "a_block_action_past_its_deadline_is_neither_reported_nor_repeated",
        |handle, cx| {
            let (rt, mut peer, mut notices) = handle
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) =
                        install_test_terminal_peer_using(ws, 69, Control::with_short_reply_deadline, |error| {
                            panic!("{error}")
                        });
                    let notices = show_lab_block(ws);
                    press_binding(ws, "com.example.lab.ask", None, false, window, cx);
                    // Only the running call can still send a notice.
                    ws.msg_tx = mpsc::unbounded_channel().0;
                    (rt, peer, notices)
                })
                .unwrap();
            rt.block_on(async {
                assert_eq!(next(&mut peer).await["method"], "block.method");
                assert!(matches!(timeout(WAIT, notices.recv()).await.unwrap(), Some(Msg::SubmitSurface(_))));
                assert!(timeout(WAIT, notices.recv()).await.expect("the call ends at its deadline").is_none());
                assert!(timeout(Duration::from_millis(150), request(&mut peer)).await.is_err());
            });
        },
    );
}

#[test]
fn the_quick_terminal_runs_a_block_action_only_on_its_own_pane() {
    with_test_workspace(module_path!(), "the_quick_terminal_runs_a_block_action_only_on_its_own_pane", |handle, cx| {
        let (rt, mut peer, _notices) = handle
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer_with_revision(ws, 69);
                let notices = show_lab_block(ws);
                pin_test_quick_tab(ws);
                press_binding(ws, "com.example.lab.ask", None, false, window, cx);
                // Another client moves the server's focus to a tab this window doesn't show.
                let mut away = ws.snapshot().raw().clone();
                away["revision"] = json!(2);
                away["active_window_id"] = json!("w2");
                away["windows"].as_array_mut().unwrap().push(json!({"window_id": "w2", "focused_block_id": "b2",
                        "layers": [{"blocks": [{"block_id": "b2", "creator_name": "com.example.lab"}]}]}));
                show_test_snapshot(ws, away);
                for args in [None, Some(json!({"by": 4}))] {
                    press_binding(ws, "com.example.lab.bump", args, false, window, cx);
                    assert_eq!(ws.toast.take().unwrap().text, "Input wasn’t sent while refreshing the session.");
                }
                (rt, peer, notices)
            })
            .unwrap();
        rt.block_on(async {
            let rpc = next(&mut peer).await;
            assert_eq!((&rpc["payload"]["block_id"], &rpc["payload"]["method"]), (&json!("b1"), &json!("ask")));
            assert!(timeout(Duration::from_millis(150), request(&mut peer)).await.is_err());
        });
    });
}

#[test]
fn attaching_reads_the_published_actions_without_waiting_for_a_feature_to_ask() {
    with_test_workspace(
        module_path!(),
        "attaching_reads_the_published_actions_without_waiting_for_a_feature_to_ask",
        |handle, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, mut peer) = rt.block_on(test_control_peer());
            handle
                .update(cx, |ws, _, cx| {
                    ws.rt = rt.handle().clone();
                    let mut view = focused_pane_view("com.example.lab.counter");
                    view["session_id"] = json!("shown");
                    view["revision"] = json!(1);
                    let attachment = Attachment {
                        quick: None,
                        connection: ctl.connection(),
                        ctl,
                        events,
                        session_id: "shown".into(),
                        view,
                        sessions: Vec::new(),
                        seq: 1,
                        list_at: std::time::Instant::now(),
                        instance_id: None,
                    };
                    assert!(ws.finish_attached(attachment, cx));
                })
                .unwrap();
            // Nothing is answered, so no other reply can have prompted the read.
            rt.block_on(async { while next(&mut peer).await["method"] != "block_creator.list" {} });
        },
    );
}
