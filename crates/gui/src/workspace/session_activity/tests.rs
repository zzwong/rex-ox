use super::{Pane, TerminalMethod, TerminalSample, json, tab_terminal_title};

#[::core::prelude::v1::test]
fn a_terminal_title_reply_belongs_only_to_its_client_and_connection() {
    let reply = |client: &str, connection, seq, title| TerminalSample {
        client: client.into(),
        connection,
        session: "s".into(),
        block: "b".into(),
        method: TerminalMethod::Title,
        value: json!({"title": title}),
        seq,
    };
    let mut activity = crate::activity::Activity::default();
    reply("observer", 2, 50, "Old host").apply("workspace", 2, &mut activity);
    assert!(activity.titles("b").is_none());
    reply("workspace", 1, 51, "Old connection").apply("workspace", 2, &mut activity);
    assert!(activity.titles("b").is_none());
    reply("workspace", 2, 1, "Current title").apply("workspace", 2, &mut activity);
    assert_eq!(activity.titles("b").unwrap().control.as_ref().unwrap().text, "Current title");
}

#[::core::prelude::v1::test]
fn handoff_title_is_used_only_until_the_pane_is_ready() {
    let cached = || Some("Observed title");
    assert_eq!(tab_terminal_title(None, cached).as_deref(), Some("Observed title"));
    let waiting = Pane::new(1).unwrap();
    assert_eq!(tab_terminal_title(Some(&waiting), cached).as_deref(), Some("Observed title"));

    let terminal =
        ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 12, rows: 3, max_scrollback: 0 }).unwrap();
    let mut ready = Pane::for_terminal(terminal).unwrap();
    ready.feed_local(b"\x1b]2;Live title\x07");
    assert_eq!(tab_terminal_title(Some(&ready), cached).as_deref(), Some("Live title"));
    ready.feed_local(b"\x1b]2;\x07");
    assert_eq!(tab_terminal_title(Some(&ready), cached), None);
}

#[::core::prelude::v1::test]
fn a_plugin_pane_and_its_tab_use_the_flavor_title_until_renamed() {
    use crate::workspace::tests::{
        bootstrap_test_terminal_peer_with_revision, focused_pane_view, show_test_snapshot, with_test_workspace,
    };

    let name = "a_plugin_pane_and_its_tab_use_the_flavor_title_until_renamed";
    with_test_workspace(module_path!(), name, |handle, cx| {
        handle
            .update(cx, |ws, _, _| {
                let (_rt, _, _peer) = bootstrap_test_terminal_peer_with_revision(ws, 74);
                let mut view = focused_pane_view("org.example.notes");
                let pane = &mut view["windows"][0]["layers"][0]["blocks"][0];
                pane["creator_name"] = json!("org.example");
                pane["ui"] = json!(["terminal"]);
                pane["client_api_revision"] = json!(74);
                pane["label"] = json!("notes");
                show_test_snapshot(ws, view.clone());
                let fetch = ws.creators.ensure_fetch(ws.accepted_epoch(), 74).unwrap();
                let list = json!({"creators":[{"name":"org.example", "plugin":"lab", "flavors":[
                    {"flavor":"org.example.timer", "title":"Timer"},
                    {"flavor":"org.example.notes", "title":"Lab Notes"}
                ]}]});
                assert!(ws.creators.finish(fetch, Some(1), Ok(list)).applied);
                assert_eq!(ws.block_presentation("b1").title, "Lab Notes");
                assert_eq!(ws.tab_title_by_id("w1"), "Lab Notes");
                view["windows"][0]["layers"][0]["blocks"][0]["label"] = json!("Draft");
                show_test_snapshot(ws, view);
                assert_eq!(ws.block_presentation("b1").title, "Draft");
                assert_eq!(ws.tab_title_by_id("w1"), "Draft");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn resolved_title_uses_the_handoff_cache_until_the_mirror_is_ready() {
    use crate::workspace::tests::{feed_test_terminal, install_test_mirror, with_test_workspace};

    with_test_workspace(module_path!(), "resolved_title_uses_the_handoff_cache_until_the_mirror_is_ready", |ws, cx| {
        ws.update(cx, |ws, _, _| {
            ws.activity.carry_mirror_title("session", "pane", Some("Cached title".into()));
            let title = |ws: &crate::workspace::Workspace| ws.resolved_terminal_title("pane", None, Some("View title"));
            assert_eq!(title(ws).as_deref(), Some("Cached title"));

            install_test_mirror(ws, "pane", Pane::new(1).unwrap());
            assert_eq!(title(ws).as_deref(), Some("Cached title"));

            let terminal =
                ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 12, rows: 3, max_scrollback: 0 })
                    .unwrap();
            let mut ready = Pane::for_terminal(terminal).unwrap();
            ready.feed_local(b"\x1b]2;Live title\x07");
            install_test_mirror(ws, "pane", ready);
            assert_eq!(title(ws).as_deref(), Some("Live title"));

            feed_test_terminal(ws, "pane", b"\x1b]2;\x07");
            assert_eq!(title(ws).as_deref(), Some("View title"));
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_restored_session_in_the_sidebar_reads_its_terminal_names_again() {
    use std::time::{Duration, Instant};

    use rex_core::session::SessionEntry;
    use tokio::{sync::mpsc, time::timeout};

    use crate::{
        sidebar::SessionTabsState,
        workspace::{
            creation_tests::{answer, request},
            tests::{install_test_terminal_peer, with_test_workspace},
        },
    };

    let name = "a_restored_session_in_the_sidebar_reads_its_terminal_names_again";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                let (tx, mut msgs) = mpsc::unbounded_channel();
                ws.msg_tx = tx;
                let entry = |id: &str| SessionEntry { id: id.into(), label: id.into() };
                ws.sessions.load(vec![entry("fixture"), entry("other")], 1, ws.sessions.epoch());
                let front = json!({"foreground": {"pid": 7, "name": "sh", "cwd": "/home/test"}, "home": "/home/test"});
                ws.activity.load_front("other", "b2", &front, 1);

                let connection = ws.accepted_epoch();
                let destroyed = json!({"type": "session_destroyed", "payload": {"session_id": "other"}});
                ws.on_server_event(2, &destroyed, (connection, Instant::now(), window), cx);
                // Undo Close brings the session back under the same IDs while
                // the window stays on the session it shows.
                let created =
                    json!({"type": "session_created", "payload": {"session": {"session_id": "other", "label": "other"}}});
                ws.on_server_event(3, &created, (connection, Instant::now(), window), cx);

                let pane = json!({"block_id": "b2", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]});
                let tab = json!({"window_id": "tab", "focused_block_id": "b2",
                    "layers": [{"kind": "tiled", "layout": {"block_id": "b2"}, "blocks": [pane]}]});
                let view = json!({"session_id": "other", "revision": 4, "active_window_id": "tab", "windows": [tab]});
                rt.block_on(async {
                    let read = timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                    assert_eq!(read["method"], "session.view");
                    assert_eq!(read["payload"]["session_id"], "other");
                    answer(&mut peer, &read, json!({"payload": view})).await;
                });
                let msg = rt.block_on(async { timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap() });
                ws.on_msg(msg, cx);

                rt.block_on(async {
                    for _ in 0..2 {
                        let read = timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                        assert_eq!(read["payload"]["block_id"], "b2");
                        let reply = match read["payload"]["method"].as_str() {
                            Some("process") => front.clone(),
                            Some("title") => json!({"title": ""}),
                            other => panic!("unexpected read {other:?}"),
                        };
                        answer(&mut peer, &read, json!({"payload": reply})).await;
                    }
                });
                for _ in 0..2 {
                    let msg =
                        rt.block_on(async { timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap() });
                    ws.on_msg(msg, cx);
                }
                let Some(SessionTabsState::Loaded { tabs, .. }) = ws.sidebar_state.tabs_of("other") else {
                    panic!("the restored session's tabs did not load");
                };
                let name = tabs[0].name_after_handoff(0, &ws.activity, ws.settings.prefer_generated);
                assert_eq!(name, "sh ~");
            })
            .unwrap();
    });
}
