//! Exercises shared session operations and supplies fixtures to the focused session test modules.

use super::*;
use crate::control;

mod attachment;
mod list;
mod pairing;
mod server;

/// Runs Move Pane to New Tab against canned answers, by method.
async fn run_move(answer: impl Fn(&str) -> Result<Value>) -> (Result<()>, Vec<(String, Value)>) {
    let calls = std::cell::RefCell::new(Vec::new());
    use create::Create;
    let result = move_to_new_window_with(
        async {
            calls.borrow_mut().push((NewWindow::METHOD.into(), NewWindow::new("s1", shell_layout(None)).body()));
            answer(NewWindow::METHOD)
                .and_then(|reply| reply["block_ids"][0].as_str().map(str::to_owned).context("missing placeholder"))
        },
        |m, p| {
            calls.borrow_mut().push((m.to_owned(), p));
            std::future::ready(answer(m))
        },
        "s1",
        "b-pane",
    )
    .await;
    (result, calls.into_inner())
}

fn methods(calls: &[(String, Value)]) -> Vec<&str> {
    calls.iter().map(|(m, _)| m.as_str()).collect()
}

#[tokio::test]
async fn move_to_new_tab_moves_beside_a_placeholder_then_closes_it() {
    let (result, calls) =
        run_move(|m| Ok(if m == "session.new_window" { json!({"block_ids": ["b-holder"]}) } else { json!({}) })).await;
    result.unwrap();
    assert_eq!(methods(&calls), ["session.new_window", "session.move_block", "block.close"]);
    assert_eq!(calls[1].1["block_id"], "b-pane");
    assert_eq!(calls[0].1["layout"], shell_layout(None));
    assert_eq!(calls[1].1["anchor_block_id"], "b-holder");
    assert_eq!(calls[2].1["block_id"], "b-holder");
}

fn holder_reply() -> Value {
    json!({"window_id": "holder-window", "block_ids": ["b-holder"], "revision": 1})
}

#[tokio::test]
async fn a_failed_or_unanswered_move_still_closes_only_the_placeholder() {
    let unanswered = || anyhow::Error::new(control::Unanswered { waited: std::time::Duration::from_secs(1) });
    for fail in [unanswered(), anyhow::anyhow!("conflict: the tab is full")] {
        let fail = std::cell::RefCell::new(Some(fail));
        let (result, calls) = run_move(|m| match m {
            "session.new_window" => Ok(holder_reply()),
            "session.move_block" => Err(fail.borrow_mut().take().unwrap()),
            _ => Ok(json!({})),
        })
        .await;
        assert!(result.is_err());
        assert_eq!(methods(&calls), ["session.new_window", "session.move_block", "block.close"]);
        assert_eq!(calls[2].1["block_id"], "b-holder");
    }
}

#[tokio::test]
async fn a_placeholder_reply_cannot_authorize_closing_the_source_pane() {
    let (result, calls) = run_move(|_| Ok(json!({"window_id":"new-tab", "block_ids":["b-pane"], "revision":1}))).await;
    assert!(result.as_ref().is_err_and(is_create_unconfirmed));
    assert_eq!(methods(&calls), ["session.new_window"]);
}

#[tokio::test]
async fn no_tab_means_no_move() {
    let (result, calls) = run_move(|_| Err(anyhow::anyhow!("session_not_found"))).await;
    assert!(result.is_err());
    assert_eq!(methods(&calls), ["session.new_window"]);
}

/// Move into Current Tab: one call per pane, each beside the one before
/// it, so a run of panes keeps its order in the tab they land in.
#[tokio::test]
async fn moving_panes_into_a_window_chains_them_beside_the_anchor() {
    let calls = std::cell::RefCell::new(Vec::new());
    let moved = move_into_window_with(
        |m, p| {
            calls.borrow_mut().push((m.to_owned(), p));
            std::future::ready(Ok(json!({})))
        },
        "s1",
        &["b-one", "b-two"],
        "b-current",
    )
    .await;
    assert_eq!(moved.unwrap(), 2);
    let calls = calls.into_inner();
    assert_eq!(methods(&calls), ["session.move_block", "session.move_block"]);
    assert_eq!(calls[0].1["block_id"], "b-one");
    assert_eq!(calls[0].1["anchor_block_id"], "b-current");
    assert_eq!(calls[0].1["direction"], "horizontal");
    assert_eq!(calls[1].1["block_id"], "b-two");
    assert_eq!(calls[1].1["anchor_block_id"], "b-one");
}

#[tokio::test]
async fn a_pane_that_will_not_move_stops_the_run() {
    let calls = std::cell::RefCell::new(Vec::new());
    let moved = move_into_window_with(
        |m, p| {
            calls.borrow_mut().push((m.to_owned(), p));
            std::future::ready(Err(anyhow::anyhow!("conflict: the tab is full")))
        },
        "s1",
        &["b-one", "b-two"],
        "b-current",
    )
    .await;
    assert!(moved.is_err());
    assert_eq!(methods(&calls.into_inner()), ["session.move_block"]);
}

#[test]
fn shell_cwd_reads_the_shell_not_login_or_the_foreground_program() {
    let linux = json!({
        "child": {"pid": 10, "name": "zsh", "cwd": "/home/u/src"},
        "foreground": {"pid": 11, "name": "vim", "cwd": "/home/u/src/sub"},
        "ancestors": [{"pid": 10, "name": "zsh", "cwd": "/home/u/src"}]
    });
    assert_eq!(shell_cwd(&linux).as_deref(), Some("/home/u/src"));

    let mac = json!({
        "child": {"pid": 1, "name": "login", "cwd": "/"},
        "foreground": {"pid": 2, "name": "zsh", "cwd": "/Users/u/proj"}
    });
    assert_eq!(shell_cwd(&mac).as_deref(), Some("/Users/u/proj"));

    let mac_busy = json!({
        "child": {"pid": 1, "name": "login", "cwd": "/"},
        "foreground": {"pid": 3, "name": "cargo", "cwd": "/Users/u/proj/crate"},
        "ancestors": [{"pid": 2, "name": "zsh", "cwd": "/Users/u/proj"}, {"pid": 1, "name": "login", "cwd": "/"}]
    });
    assert_eq!(shell_cwd(&mac_busy).as_deref(), Some("/Users/u/proj"));

    assert_eq!(shell_cwd(&json!({"child": null, "last_exit": null})), None);
    assert_eq!(shell_cwd(&json!({"child": {"pid": 1, "name": "zsh"}})), None);
}

#[test]
fn shell_layout_only_sends_the_options_supplied() {
    let argv = shell_argv();
    assert_eq!(shell_layout(None), json!({"block": {"flavor": SHELL_FLAVOR}}));
    assert_eq!(shell_layout(Some("/srv"))["block"]["options"], json!({"cwd": "/srv"}));
    assert_eq!(shell_layout_with_command(None, Some(&argv))["block"]["options"], json!({"command": argv}));
    assert_eq!(
        shell_layout_with_command(Some("/srv"), Some(&argv))["block"]["options"],
        json!({"cwd": "/srv", "command": argv}),
    );
}

fn shell_argv() -> Vec<String> {
    ["printf", "<%s>\\n", "two words", ""].map(str::to_owned).to_vec()
}

#[tokio::test]
async fn explicit_sessions_use_command_without_cwd_and_default_creation_does_not() {
    use control::tests::{answer, next_request, serve_one};
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for (label, configured) in [(None, true), (Some("named"), true), (Some("main"), true), (None, false)] {
            let req = next_request(&mut ws).await;
            assert_eq!(req["method"], "session.create");
            assert_eq!(req["payload"]["label"].as_str(), label);
            let layout = &req["payload"]["initial_windows"][0]["layout"];
            assert_eq!(layout["block"]["flavor"], SHELL_FLAVOR);
            if configured {
                assert_eq!(layout["block"]["options"], json!({"command": shell_argv()}));
            } else {
                assert!(layout["block"].get("options").is_none());
            }
            answer(&mut ws, &req, json!({"session_id": "new"})).await;
        }
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    for label in [None, Some("named"), Some("main")] {
        assert_eq!(
            create_session_with_command(&ctl, ctl.connection(), label, Some(&shell_argv())).await.unwrap(),
            "new"
        );
    }
    assert_eq!(create_session(&ctl, None).await.unwrap(), "new");
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn tab_in_another_session_reads_the_destination_view_and_terminal() {
    for reply in [json!({"window_id":"new"}), json!({"window_id":"new", "block_ids":["b"], "revision":4})] {
        tab_in_another_session_with_reply(reply).await;
    }
}

#[tokio::test]
async fn tab_in_another_session_accepts_an_acknowledgement_without_ids() {
    tab_in_another_session_with_reply(json!({})).await;
}

async fn tab_in_another_session_with_reply(reply: Value) {
    let expected_window = reply["window_id"].as_str().map(str::to_owned);
    use control::tests::{answer, next_request, serve_one};
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let view_req = next_request(&mut ws).await;
        assert_eq!(view_req["method"], "session.view");
        assert_eq!(view_req["payload"], json!({"session_id": "other"}));
        answer(&mut ws, &view_req, json!({"view": {
            "session_id": "other", "active_window_id": "w", "windows": [{
                "window_id": "w", "focused_block_id": "b", "layers": [{"blocks": [{"block_id":"b", "flavor": SHELL_FLAVOR, "ui": ["terminal"]}]}]
            }]
        }})).await;
        let cwd_req = next_request(&mut ws).await;
        assert_eq!(cwd_req["method"], format!("{TERMINAL_CREATOR}process"));
        assert_eq!(cwd_req["payload"], json!({"session_id": "other", "block_id": "b", "args": {}}));
        answer(&mut ws, &cwd_req, json!({"child": {"name": "sh", "cwd": "/other"}})).await;
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.new_window");
        assert_eq!(create["payload"]["session_id"], "other");
        assert_eq!(create["payload"]["layout"]["block"]["options"], json!({"cwd":"/other", "command":shell_argv()}));
        answer(&mut ws, &create, reply).await;
    }).await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let window = new_tab_in(&ctl, ctl.connection(), "other", Some(&shell_argv())).await.unwrap();
    assert_eq!(window, expected_window);
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn tab_split_and_float_send_cwd_and_command_in_one_creation() {
    use control::tests::{answer, next_request, serve_one, until_closed};
    use create::{Direction, NewLayer, NewSplit, Side};
    let replies = [
        ("session.new_window", json!({"window_id":"new", "block_ids":["b"], "revision":4})),
        ("session.new_split", json!({"anchor_id":"a", "split_ids":["split"], "block_ids":["b"], "revision":5})),
        ("session.new_layer", json!({"layer_id":"l", "block_ids":["b"], "revision":6})),
    ];
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for (method, reply) in replies {
            let cwd = next_request(&mut ws).await;
            assert_eq!(cwd["method"], format!("{TERMINAL_CREATOR}process"));
            assert_eq!(cwd["payload"], json!({"session_id": "dest", "block_id": "src", "args": {}}));
            answer(&mut ws, &cwd, json!({"child": {"name": "sh", "cwd": "/dest/child"}})).await;
            let create = next_request(&mut ws).await;
            assert_eq!(create["method"], method);
            assert_eq!(create["payload"]["session_id"], "dest");
            assert_eq!(create["payload"]["focus"], true);
            assert_eq!(
                create["payload"]["layout"]["block"]["options"],
                json!({"command": shell_argv(), "cwd": "/dest/child"}),
            );
            answer(&mut ws, &create, reply).await;
        }
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.new_window");
        assert_eq!(create["payload"]["layout"]["block"]["options"], json!({"command": shell_argv()}));
        answer(&mut ws, &create, json!({"window_id":"new", "block_ids":["b"], "revision":7})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let action = || ctl.prepare_creation(ctl.connection()).unwrap();
    let argv = shell_argv();
    let mut window = NewWindow::new("dest", Value::Null);
    window.focus = Some(true);
    assert_eq!(action().with(window).shell_revision(Some("src"), Some(&argv)).await.unwrap(), Some(4));
    let mut split = NewSplit::new("dest", Value::Null, Direction::Horizontal, Side::After);
    split.focus = Some(true);
    assert_eq!(action().with(split).shell_revision(Some("src"), Some(&argv)).await.unwrap(), Some(5));
    let layer = NewLayer {
        session_id: "dest".into(),
        layout: Value::Null,
        bounds: [0.1, 0.1, 0.5, 0.5],
        window_id: None,
        focus: Some(true),
    };
    assert_eq!(action().with(layer).shell_revision(Some("src"), Some(&argv)).await.unwrap(), Some(6));
    assert_eq!(
        action().with(NewWindow::new("dest", Value::Null)).shell_revision(None, Some(&argv)).await.unwrap(),
        Some(7)
    );
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_stalled_cwd_read_still_allows_one_creation_with_argv() {
    use control::tests::{answer, next_request, serve_one};
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert_eq!(next_request(&mut ws).await["method"], format!("{TERMINAL_CREATOR}process"));
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.new_window");
        assert_eq!(create["payload"]["layout"]["block"]["options"], json!({"command": shell_argv()}));
        answer(&mut ws, &create, json!({"window_id": "new"})).await;
        let next = next_request(&mut ws).await;
        assert_eq!(next["method"], "session.list");
        answer(&mut ws, &next, json!({})).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let created = tokio::time::timeout(
        SOURCE_READ_TIMEOUT + std::time::Duration::from_secs(2),
        ctl.prepare_creation(ctl.connection())
            .unwrap()
            .with(NewWindow::new("dest", Value::Null))
            .shell_beside(Some("src"), Some(&shell_argv())),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(created.window_id, "new");
    ctl.call("session.list", json!({})).await.unwrap();
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn losing_the_connection_during_cwd_read_does_not_create_a_terminal() {
    use control::tests::{next_request, serve_one};
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert_eq!(next_request(&mut ws).await["method"], format!("{TERMINAL_CREATOR}process"));
        // Disconnect without returning a directory.
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    assert!(
        ctl.prepare_creation(ctl.connection())
            .unwrap()
            .with(NewWindow::new("dest", Value::Null))
            .shell_beside(Some("src"), Some(&shell_argv()))
            .await
            .is_err()
    );
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_refused_or_unanswered_startup_command_is_not_retried() {
    use control::tests::{answer, next_request, serve_one};
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    for refuse in [true, false] {
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let create = next_request(&mut ws).await;
            assert_eq!(create["method"], "session.new_window");
            if refuse {
                let reply = json!({"type": "response", "id": create["id"], "error": {"code": "bad_request", "message": "refused"}});
                ws.send(Message::text(reply.to_string())).await.unwrap();
            }
            let next = next_request(&mut ws).await;
            assert_eq!(next["method"], "session.list");
            answer(&mut ws, &next, json!({})).await;
        }).await;
        let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
        ctl.answer_within = std::time::Duration::from_millis(250);
        let err = ctl
            .prepare_creation(ctl.connection())
            .unwrap()
            .with(NewWindow::new("dest", Value::Null))
            .shell_beside(None, Some(&shell_argv()))
            .await
            .unwrap_err();
        assert_eq!(control::is_unanswered(&err), !refuse);
        ctl.call("session.list", json!({})).await.unwrap();
        ctl.close();
        peer.await.unwrap();
    }
}

#[test]
fn only_a_label_a_person_set_is_custom() {
    let id = "block:0123456789abcdef";
    let view = |label: &str| {
        json!({"windows": [{"window_id": "w", "layers": [{"blocks": [
            {"block_id": id, "flavor": "com.superlogical.terminal.shell", "label": label}
        ]}]}]})
    };
    assert_eq!(custom_block_label(&view("logs"), id), Some("logs"));
    assert_eq!(custom_block_label(&view("com.superlogical.terminal.shell"), id), None);
    assert_eq!(custom_block_label(&view("shell"), id), None);
    assert_eq!(custom_block_label(&view("Block 89abcdef"), id), None);
    assert_eq!(custom_block_label(&view("Block 9abcdef"), id), Some("Block 9abcdef"));
    assert_eq!(custom_block_label(&view(""), id), None);
}

#[test]
fn generated_window_labels_match_only_the_last_eight_bytes() {
    let default = |id: &str, label: &str| has_default_label(&json!({"window_id": id, "label": label}));
    assert!(default("window:0123456789abcdef", "Window 89abcdef"));
    assert!(!default("window:0123456789abcdef", "Window 789abcdef"));
    assert!(!default("window:é1234567", "Window 1234567"));
}

fn view() -> Value {
    json!({
        "active_window_id": "w2",
        "windows": [
            {"window_id": "w1", "layers": [{"blocks": [{"block_id": "a", "owner": "me"}]}]},
            {"window_id": "w2", "focused_block_id": "c", "layers": [{"blocks": [
                {"block_id": "b", "owner": null}, {"block_id": "c", "owner": "me"}
            ]}]},
        ]
    })
}

#[test]
fn view_helpers_find_windows_and_blocks() {
    let v = view();
    assert_eq!(focused_block(&v).as_deref(), Some("c"));
    assert_eq!(window_of(&v, "a").unwrap()["window_id"], "w1");
    assert_eq!(blocks(&v).count(), 3);
}

#[test]
fn only_terminals_in_the_shown_tab_are_eligible_for_a_sizing_claim() {
    let mut v = json!({"session_id": "s", "active_window_id": "a", "windows": [
        {"window_id": "a", "layers": [{"kind": "tiled", "blocks": [
            {"block_id": "shell", "flavor": SHELL_FLAVOR, "owner": "peer"},
            {"block_id": "listener", "flavor": "com.superlogical.tunnel.listen"},
            {"block_id": "onboarding", "flavor": "com.superlogical.onboarding.onboarding"}
        ]}]},
        {"window_id": "b", "layers": [{"kind": "floating", "blocks": [
            {"block_id": "float", "flavor": SHELL_FLAVOR},
            {"block_id": "legacy"},
            {"block_id": "", "flavor": SHELL_FLAVOR}
        ]}]}
    ]});
    let sizing = PaneSizing::default();
    let eligible = |view: &Value, id: &str| sizing.needs_claim(Some("c-mock"), SessionView::of(view), id);
    assert!(eligible(&v, "shell"));
    for id in ["listener", "onboarding", "float", "legacy", ""] {
        assert!(!eligible(&v, id));
    }
    v["active_window_id"] = json!("b");
    assert!(eligible(&v, "float") && eligible(&v, "legacy"));
    assert!(!eligible(&v, "shell") && !eligible(&v, ""));
}

#[test]
fn tab_anchor_prefers_the_focused_tiled_pane() {
    let focused_tiled = json!({"focused_block_id": "b", "layers": [
        {"kind": "tiled", "blocks": [{"block_id": "a"}, {"block_id": "b"}]}
    ]});
    assert_eq!(tab_anchor(&focused_tiled).as_deref(), Some("b"));

    let focused_floating = json!({"focused_block_id": "f", "layers": [
        {"kind": "tiled", "blocks": [{"block_id": "a"}, {"block_id": "b"}]},
        {"kind": "floating", "blocks": [{"block_id": "f"}]}
    ]});
    assert_eq!(tab_anchor(&focused_floating).as_deref(), Some("a"));

    let only_floating = json!({"focused_block_id": "f", "layers": [
        {"kind": "floating", "blocks": [{"block_id": "f"}]}
    ]});
    assert_eq!(tab_anchor(&only_floating), None);
}

#[test]
fn move_targets_skip_the_panes_own_tab() {
    let v = json!({"windows": [
        {"window_id": "w1", "layers": [{"kind": "tiled", "blocks": [{"block_id": "a"}]}]},
        {"window_id": "w2", "layers": [{"kind": "tiled", "blocks": [{"block_id": "b"}]}]},
        {"window_id": "w3", "layers": [{"kind": "tiled", "blocks": [{"block_id": "c"}]}]},
    ]});
    assert_eq!(move_targets(&v, "b"), vec![(0, "w1".to_owned()), (2, "w3".to_owned())]);
    assert_eq!(move_targets(&v, "gone"), vec![(0, "w1".to_owned()), (1, "w2".to_owned()), (2, "w3".to_owned())]);
}

fn entry(id: &str) -> SessionEntry {
    SessionEntry { id: id.into(), label: id.into() }
}
