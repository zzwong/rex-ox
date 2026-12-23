use std::time::Duration;

use futures::{SinkExt, StreamExt};
use rex_core::session::SessionEntry;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::{
    attachments::Attachments,
    motion::Style,
    onboarding::steps::tests::{draw, drawn, show_walkthrough, with_walkthrough},
    workspace::{
        Command,
        tests::{TestPeer, install_test_terminal_peer, with_test_workspace},
    },
};

fn entry(id: &str, label: &str) -> SessionEntry {
    SessionEntry { id: id.into(), label: label.into() }
}

fn view_of(flavors: &[(&str, &str)]) -> Value {
    let blocks: Vec<Value> = flavors.iter().map(|(id, flavor)| json!({"block_id": id, "flavor": flavor})).collect();
    json!({"active_window_id": "w1", "windows": [{"window_id": "w1", "layers": [{"blocks": blocks}]}]})
}

const SHELL: &str = rex_core::session::SHELL_FLAVOR;

async fn located(sessions: &[SessionEntry], current: &str, views: &[(&str, Value)]) -> anyhow::Result<Reopen> {
    locate(sessions, current, |id| {
        let found = views.iter().find(|(s, _)| *s == id).map(|(_, v)| v.clone());
        async move {
            match found {
                Some(view) => Ok(Some(view)),
                None => Err(anyhow::anyhow!("fixture has no view for {id}")),
            }
        }
    })
    .await
}

#[tokio::test]
async fn reopening_finds_the_walkthrough_by_its_block_not_the_label() {
    // The session named Onboarding kept only the agent's pane; the walkthrough is in a renamed session.
    let sessions = [entry("main", "Main"), entry("left", SESSION_LABEL), entry("renamed", "Setup")];
    let views = [
        ("main", view_of(&[("m1", SHELL)])),
        ("left", view_of(&[("agent", SHELL)])),
        ("renamed", view_of(&[("shell", SHELL), ("walk", FLAVOR)])),
    ];
    let found = located(&sessions, "main", &views).await.unwrap();
    assert_eq!(found, Reopen::Found { session: "renamed".into(), block: "walk".into() });
}

#[tokio::test]
async fn reopening_adds_the_walkthrough_back_to_the_session_named_for_it() {
    let sessions = [entry("main", "Main"), entry("left", SESSION_LABEL)];
    let views = [("main", view_of(&[("m1", SHELL)])), ("left", view_of(&[("agent", SHELL)]))];
    assert_eq!(located(&sessions, "main", &views).await.unwrap(), Reopen::AddTo("left".into()));

    // Of two sessions with the name, the one shown, else the oldest. IDs sort by creation time.
    let sessions = [entry("main", "Main"), entry("b-newer", SESSION_LABEL), entry("a-older", SESSION_LABEL)];
    let views = [
        ("main", view_of(&[("m1", SHELL)])),
        ("b-newer", view_of(&[("agent", SHELL)])),
        ("a-older", view_of(&[("agent", SHELL)])),
    ];
    assert_eq!(located(&sessions, "main", &views).await.unwrap(), Reopen::AddTo("a-older".into()));
    assert_eq!(located(&sessions, "b-newer", &views).await.unwrap(), Reopen::AddTo("b-newer".into()));
}

#[tokio::test]
async fn reopening_creates_the_session_only_when_nothing_holds_or_names_it() {
    let sessions = [entry("main", "Main")];
    let views = [("main", view_of(&[("m1", SHELL)]))];
    assert_eq!(located(&sessions, "main", &views).await.unwrap(), Reopen::New);
    assert_eq!(located(&[], "", &[]).await.unwrap(), Reopen::New);
}

#[tokio::test]
async fn reopening_never_guesses_past_a_session_it_could_not_read() {
    // An unread session may hold the walkthrough, so adding or creating one could make a second.
    let sessions = [entry("main", "Main"), entry("left", SESSION_LABEL)];
    let views = [("left", view_of(&[("agent", SHELL)]))];
    assert!(located(&sessions, "left", &views).await.is_err());
    // A block found elsewhere still wins.
    let views = [("left", view_of(&[("walk", FLAVOR)]))];
    let found = located(&sessions, "main", &views).await.unwrap();
    assert_eq!(found, Reopen::Found { session: "left".into(), block: "walk".into() });
}

#[tokio::test]
async fn reopening_skips_a_session_closed_since_the_list() {
    let sessions = [entry("main", "Main"), entry("gone", SESSION_LABEL)];
    let found = locate(&sessions, "main", |id| async move {
        // The caller reads a not-found reply as no view.
        Ok((id != "gone").then(|| view_of(&[("m1", SHELL)])))
    })
    .await
    .unwrap();
    assert_eq!(found, Reopen::New);
}

const SHORT: Duration = Duration::from_secs(4);

async fn request(peer: &mut TestPeer) -> Value {
    loop {
        let frame = tokio::time::timeout(SHORT, peer.next()).await.expect("no request").unwrap().unwrap();
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn answer(peer: &mut TestPeer, rpc: &Value, payload: Value) {
    let response = json!({"type": "response", "id": rpc["id"], "seq": 2, "payload": payload});
    peer.send(Message::text(response.to_string())).await.unwrap();
}

/// Starts a reopen from session `main` against a server whose views are
/// given, and checks the requests it made up to the attach. Each
/// `session.list` gets the next of `lists`, then the last again.
fn reopen_requests(name: &'static str, lists: Vec<Value>, views: Value, created: Value) {
    with_test_workspace(module_path!(), name, move |handle, app| {
        handle
            .update(app, |ws, window, cx| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                let ctl = ws.installed_control().cloned().unwrap();
                crate::workspace::tests::show_test_session(ws, "main");
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "main".into()));
                ws.sessions.entries = lists[0]["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| entry(s["session_id"].as_str().unwrap(), s["label"].as_str().unwrap()))
                    .collect();
                ws.command_in(Command::Onboarding, window, cx);
                let (mut seen, mut listed) = (Vec::new(), 0);
                rt.block_on(async {
                    loop {
                        let rpc = request(&mut peer).await;
                        let method = rpc["method"].as_str().unwrap().to_owned();
                        seen.push(rpc.clone());
                        match method.as_str() {
                            "session.list" => {
                                let list = &lists[listed.min(lists.len() - 1)];
                                listed += 1;
                                answer(&mut peer, &rpc, list.clone()).await;
                            }
                            "session.view" => {
                                let id = rpc["payload"]["session_id"].as_str().unwrap();
                                answer(&mut peer, &rpc, views[id].clone()).await;
                            }
                            "session.new_window" | "session.create" => answer(&mut peer, &rpc, created.clone()).await,
                            "session.attach" => break,
                            _ => answer(&mut peer, &rpc, json!({})).await,
                        }
                    }
                });
                assert_requests(name, &seen);
            })
            .unwrap();
    });
}

fn methods(seen: &[Value]) -> Vec<&str> {
    seen.iter().map(|rpc| rpc["method"].as_str().unwrap()).filter(|m| *m != "session.view").collect()
}

fn assert_requests(name: &str, seen: &[Value]) {
    let last = seen.last().unwrap();
    match name {
        "a_session_left_with_the_agent_gets_the_walkthrough_back" => {
            assert_eq!(methods(seen), ["session.list", "session.new_window", "session.attach"], "{seen:#?}");
            let window = &seen.iter().find(|rpc| rpc["method"] == "session.new_window").unwrap()["payload"];
            assert_eq!(window["session_id"], "left");
            assert_eq!(window["layout"]["block"]["flavor"], FLAVOR);
            assert_eq!(window["focus"], true);
            assert_eq!(last["payload"]["session_id"], "left");
        }
        "a_walkthrough_in_any_session_is_shown_where_it_is" => {
            assert_eq!(
                methods(seen),
                ["session.list", "com.superlogical.onboarding.set_step", "session.focus_block", "session.attach"],
                "{seen:#?}"
            );
            let focus = &seen.iter().find(|rpc| rpc["method"] == "session.focus_block").unwrap()["payload"];
            assert_eq!((&focus["session_id"], &focus["block_id"]), (&json!("renamed"), &json!("walk")));
            assert_eq!(last["payload"]["session_id"], "renamed");
        }
        "opening_it_again_starts_over" => {
            const SET_STEP: &str = "com.superlogical.onboarding.set_step";
            assert_eq!(methods(seen), ["session.list", SET_STEP, "session.focus_block", "session.attach"], "{seen:#?}");
            let step = &seen.iter().find(|rpc| rpc["method"] == SET_STEP).unwrap()["payload"];
            assert_eq!(*step, json!({"session_id": "left", "block_id": "walk", "args": {"step": ""}}));
        }
        "a_session_a_peer_creates_during_the_list_is_used_not_duplicated" => {
            // The first list predates the peer's create; the second sees it.
            assert_eq!(
                methods(seen),
                [
                    "session.list",
                    "session.list",
                    "com.superlogical.onboarding.set_step",
                    "session.focus_block",
                    "session.attach"
                ],
                "{seen:#?}"
            );
            let focus = &seen.iter().find(|rpc| rpc["method"] == "session.focus_block").unwrap()["payload"];
            assert_eq!((&focus["session_id"], &focus["block_id"]), (&json!("peer"), &json!("walk")));
            assert_eq!(last["payload"]["session_id"], "peer");
        }
        "a_session_is_created_when_the_second_list_still_has_none" => {
            assert_eq!(
                methods(seen),
                ["session.list", "session.list", "session.create", "session.attach"],
                "{seen:#?}"
            );
            let create = &seen.iter().find(|rpc| rpc["method"] == "session.create").unwrap()["payload"];
            assert_eq!(create["label"], SESSION_LABEL);
            assert_eq!(create["initial_windows"][0]["layout"]["block"]["flavor"], FLAVOR);
            assert_eq!(last["payload"]["session_id"], "made");
            // Sessions already read once aren't read again.
            let views = seen.iter().filter(|rpc| rpc["method"] == "session.view").count();
            assert_eq!(views, 1, "{seen:#?}");
        }
        _ => unreachable!("{name}"),
    }
}

#[::core::prelude::v1::test]
fn a_session_left_with_the_agent_gets_the_walkthrough_back() {
    reopen_requests(
        "a_session_left_with_the_agent_gets_the_walkthrough_back",
        vec![
            json!({"sessions": [{"session_id": "main", "label": "Main"}, {"session_id": "left", "label": SESSION_LABEL}]}),
        ],
        json!({"main": view_of(&[("m1", SHELL)]), "left": view_of(&[("agent", SHELL)])}),
        json!({"window_id": "w2", "block_ids": ["walk"]}),
    );
}

#[::core::prelude::v1::test]
fn a_walkthrough_in_any_session_is_shown_where_it_is() {
    reopen_requests(
        "a_walkthrough_in_any_session_is_shown_where_it_is",
        vec![json!({"sessions": [
            {"session_id": "main", "label": "Main"},
            {"session_id": "left", "label": SESSION_LABEL},
            {"session_id": "renamed", "label": "Setup"},
        ]})],
        json!({
            "main": view_of(&[("m1", SHELL)]),
            "left": view_of(&[("agent", SHELL)]),
            "renamed": view_of(&[("walk", FLAVOR)]),
        }),
        json!({}),
    );
}

#[::core::prelude::v1::test]
fn opening_it_again_starts_over() {
    reopen_requests(
        "opening_it_again_starts_over",
        vec![
            json!({"sessions": [{"session_id": "main", "label": "Main"}, {"session_id": "left", "label": SESSION_LABEL}]}),
        ],
        json!({"main": view_of(&[("m1", SHELL)]), "left": view_of(&[("walk", FLAVOR)])}),
        json!({}),
    );
}

#[::core::prelude::v1::test]
fn a_session_a_peer_creates_during_the_list_is_used_not_duplicated() {
    reopen_requests(
        "a_session_a_peer_creates_during_the_list_is_used_not_duplicated",
        vec![
            json!({"sessions": [{"session_id": "main", "label": "Main"}]}),
            json!({"sessions": [{"session_id": "main", "label": "Main"}, {"session_id": "peer", "label": SESSION_LABEL}]}),
        ],
        json!({"main": view_of(&[("m1", SHELL)]), "peer": view_of(&[("walk", FLAVOR)])}),
        json!({"session_id": "made"}),
    );
}

#[::core::prelude::v1::test]
fn a_session_is_created_when_the_second_list_still_has_none() {
    reopen_requests(
        "a_session_is_created_when_the_second_list_still_has_none",
        vec![json!({"sessions": [{"session_id": "main", "label": "Main"}]})],
        json!({"main": view_of(&[("m1", SHELL)])}),
        json!({"session_id": "made"}),
    );
}

#[::core::prelude::v1::test]
fn double_clicking_skip_keeps_the_pending_walkthrough_exit() {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, point, px};

    let name = "double_clicking_skip_keeps_the_pending_walkthrough_exit";
    with_walkthrough(module_path!(), name, Style::Off, |handle, cx| {
        let (rt, mut peer, tx, mut rx) = handle
            .update(cx, |ws, _, _| {
                let (rt, peer) = install_test_terminal_peer(ws);
                show_walkthrough(ws, "");
                let ctl = ws.installed_control().unwrap().clone();
                ws.attachments = Some(Attachments::new(ctl, ws.accepted_epoch(), ws.shown_id().to_owned()));
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                (rt, peer, std::mem::replace(&mut ws.msg_tx, tx), rx)
            })
            .unwrap();
        draw(cx);
        let main = drawn(handle, cx)[2];
        let position = point(main.center().x, main.bottom() + px(20.0));
        cx.simulate_click(position, Default::default());
        let create = rt.block_on(request(&mut peer));
        assert_eq!(create["method"], "session.create");

        // The peer can list another client's session while the create reply is still held.
        handle.update(cx, |ws, _, _| ws.sessions.entries.push(entry("peer", "Lab Peer"))).unwrap();
        let (button, modifiers, click_count) = (MouseButton::Left, Default::default(), 2);
        cx.simulate_event(MouseDownEvent { position, button, modifiers, click_count, first_mouse: false });
        cx.simulate_event(MouseUpEvent { position, button, modifiers, click_count });

        let switched = rt.block_on(async {
            answer(&mut peer, &create, json!({"session_id":"made"})).await;
            let attach = request(&mut peer).await;
            assert_eq!(
                (&attach["method"], &attach["payload"]["session_id"]),
                (&json!("session.attach"), &json!("made"))
            );
            answer(&mut peer, &attach, json!({"view":{"session_id":"made","revision":1,"windows":[]}})).await;
            tokio::time::timeout(SHORT, rx.recv()).await.unwrap().unwrap()
        });
        tx.send(switched).unwrap_or_else(|_| panic!("workspace message pump closed"));
        cx.run_until_parked();
        assert_eq!(handle.update(cx, |ws, _, _| ws.shown_id().to_owned()).unwrap(), "made");
    });
}

#[::core::prelude::v1::test]
fn finishing_closes_the_session_showing_the_walkthrough_whatever_it_is_called() {
    let name = "finishing_closes_the_session_showing_the_walkthrough_whatever_it_is_called";
    with_test_workspace(module_path!(), name, |handle, app| {
        handle
            .update(app, |ws, window, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                let ctl = ws.installed_control().unwrap().clone();
                ws.attachments = Some(Attachments::new(ctl, ws.accepted_epoch(), "renamed".into()));
                // The session named Onboarding holds the migration agent and must stay.
                ws.sessions.entries =
                    vec![entry("main", "Main"), entry("left", SESSION_LABEL), entry("renamed", "Setup")];
                crate::workspace::tests::show_test_session(ws, "renamed");
                crate::workspace::tests::show_test_snapshot(ws, view_of(&[("walk", FLAVOR)]));
                ws.onboarding_return = Some("main".into());
                ws.finish_onboarding(window, cx);
                let done = ws.onboarding_done.as_ref().unwrap();
                assert_eq!((done.session.as_str(), done.block.as_str()), ("renamed", "walk"));
            })
            .unwrap();
    });
}
