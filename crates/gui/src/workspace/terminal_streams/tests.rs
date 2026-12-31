use std::time::Duration;

use rex_core::{
    data::{BLOCK_CLOSED, TERMINAL_SUBPROTOCOL},
    stream::{DataMsg, StreamPhase},
};
use serde_json::json;
use tokio::{sync::mpsc, time::timeout};

use rex_core::pane::Pane;

use super::{FollowerHandle, Msg, TestFollower};
use crate::workspace::{
    RecoveredDisplay, ShownLease, Workspace,
    creation_tests::{answer, request},
    tests::{
        TestPeer, accept_test_terminal_generation, bootstrap_test_display, bootstrap_test_terminal_peer,
        focused_pane_view, install_test_mirror, install_test_switch, install_test_terminal_peer,
        install_test_terminal_peer_with_short_reply_deadline, reconnect_test_peer, show_test_snapshot,
        test_terminal_snapshot, with_test_native_input_workspace, with_test_workspace,
    },
};

async fn expect_data_ticket(peer: &mut TestPeer, block: &str) {
    expect_session_data_ticket(peer, "fixture", block).await;
}

async fn expect_session_data_ticket(peer: &mut TestPeer, session: &str, block: &str) {
    let ticket = timeout(Duration::from_secs(3), request(peer)).await.unwrap();
    assert_eq!(ticket["method"], "data.connect");
    assert_eq!(
        ticket["payload"],
        json!({
            "session_id": session, "block_id": block,
            "data_ref_id": "terminal", "subprotocol": TERMINAL_SUBPROTOCOL,
        })
    );
}

fn receipt_phases(text: &str) -> Vec<&str> {
    text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect()
}

#[::core::prelude::v1::test]
fn fragments_live_output_and_a_new_open_have_distinct_effects() {
    let name = "fragments_live_output_and_a_new_open_have_distinct_effects";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let from = ws.terminals.install_test_follower("b1");
                let chunk = |bytes: &[u8]| DataMsg::Chunk { block: "b1".into(), bytes: bytes.to_vec() };
                let open = |nonce| DataMsg::Open { block: "b1".into(), nonce };
                let close = |why: &str| DataMsg::Closed { block: "b1".into(), why: why.into() };
                deliver(ws, &from, chunk(b"orphan bytes"));
                assert!(!ws.terminals.contains("b1"));
                deliver(ws, &from, open(1));
                let snapshot = test_terminal_snapshot(20, 3, b"\x1b]2;fixture title\x07");
                let (prefix, rest) = snapshot.split_at(snapshot.len() / 2);
                deliver(ws, &from, chunk(prefix));
                assert!(!ws.terminals.get("b1").unwrap().pane.ready());
                assert_eq!(ws.term_error("b1"), None);
                deliver(ws, &from, chunk(rest));
                let ready = ws.terminals.get("b1").unwrap().view_stamp().unwrap();
                assert_eq!(ws.terminals.get("b1").unwrap().pane.title().as_deref(), Some("fixture title"));

                // A resumed transport delivers another chunk, without a new Open.
                deliver(ws, &from, chunk(b"\x1b]2;continued\x07"));
                assert_eq!(ws.terminals.get("b1").unwrap().pane.title().as_deref(), Some("continued"));
                assert!(ready.same_screen_geometry(ws.terminals.get("b1").unwrap().view_stamp().unwrap()));
                deliver(ws, &from, open(2));
                assert!(!ws.terminals.get("b1").unwrap().pane.ready());
                deliver(ws, &from, chunk(b"not a snapshot"));
                let why = ws.term_error("b1").unwrap().to_owned();
                assert!(why.starts_with("snapshot did not decode:"), "{why}");
                for reason in ["transport ended", "transport ended again"] {
                    deliver(ws, &from, close(reason));
                    assert_eq!(ws.term_error("b1"), Some(why.as_str()));
                    assert!(!ws.terminals.get("b1").unwrap().pane.ready());
                    assert_eq!(installed(ws), 1);
                }
                deliver(ws, &from, open(3));
                assert_eq!(ws.term_error("b1"), None);
                deliver(ws, &from, chunk(&snapshot));
                assert!(!ready.same_screen_geometry(ws.terminals.get("b1").unwrap().view_stamp().unwrap()));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn sizing_claims_only_the_shown_pane_and_reads_after_an_unanswered_take() {
    let name = "sizing_claims_only_the_shown_pane_and_reads_after_an_unanswered_take";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, cx| {
                let (rt, mut peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                let (tx, mut rx) = mpsc::unbounded_channel();
                ws.msg_tx = tx;
                let mut view =
                    json!({"session_id": "fixture", "revision": 1, "active_window_id": "one", "windows": []});
                for (tab, pane) in [("one", "b1"), ("two", "b2")] {
                    view["windows"].as_array_mut().unwrap().push(json!({
                    "window_id": tab, "focused_block_id": pane,
                    "layers": [{"kind":"tiled", "layout":{"block_id":pane},
                        "blocks": [{"block_id": pane, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "peer"}]}],
                }));
                    ws.terminals.install_test_follower(pane);
                    let mirror = Pane::new(0).unwrap();
                    if tab == "two" {
                        ws.terminals.install_sized_fixture(pane, mirror, (80, 24));
                    } else {
                        install_test_mirror(ws, pane, mirror);
                    }
                }
                bootstrap_test_display(ws, "fixture", 0);
                ws.on_view(view.clone());
                ws.want_size("b1", 80, 24, (8, 16), true, cx);
                accept_test_terminal_generation(ws, true);
                assert!(ws.displayed.mark_destroyed("fixture"));
                ws.want_size("b1", 80, 24, (8, 16), true, cx);
                ws.displayed.begin_same_id_attach("fixture", 1);
                assert_eq!(ws.displayed.restore_on_back(ws.accepted_epoch()), (true, false));
                assert_eq!(
                    ws.displayed.recover_current(ws.accepted_epoch(), true, ShownLease::Confirmed, true),
                    Ok(RecoveredDisplay::Restored),
                );
                ws.displayed.announce("fixture", 2);
                ws.want_size("b1", 80, 24, (8, 16), true, cx);
                assert!(rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err());

                let short = Duration::from_secs(3);
                view["revision"] = json!(2);
                ws.on_view(view.clone());
                ws.want_size("b2", 82, 25, (8, 16), true, cx);
                assert!(rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err());
                for pane in ["b1", "b2"] {
                    let cell = if pane == "b2" { (8, 20) } else { (8, 16) };
                    ws.want_size(pane, 80, 24, cell, true, cx);
                    rt.block_on(async {
                        let take = timeout(short, request(&mut peer)).await.unwrap();
                        assert_eq!(take["method"], "session.own_block");
                        assert_eq!(
                            take["payload"],
                            json!({"session_id": "fixture", "block_ids": [pane], "mode": "take"})
                        );
                        let resize = timeout(short, request(&mut peer)).await.unwrap();
                        assert_eq!(resize["method"], "block.method");
                        assert_eq!(resize["payload"]["block_id"], pane);
                        assert_eq!(resize["payload"]["method"], "resize");
                        if pane == "b1" {
                            answer(&mut peer, &take, json!({"payload": {}})).await;
                            assert!(
                                timeout(Duration::from_millis(50), request(&mut peer)).await.is_err(),
                                "hidden tab must receive no requests"
                            );
                        }
                    });
                    if pane == "b1" {
                        assert_eq!(ws.terminals.get("b2").unwrap().requested_grid(), Some((80, 24)));
                        view["revision"] = json!(3);
                        view["active_window_id"] = json!("two");
                        ws.on_view(view.clone());
                    }
                }

                // Leave the second take unanswered so the workspace has to read the view.
                let reconciled = rt.block_on(async {
                    let read = timeout(short, request(&mut peer)).await.unwrap();
                    assert_eq!(read["method"], "session.view");
                    assert_eq!(read["payload"], json!({"session_id": "fixture"}));
                    view["revision"] = json!(4);
                    view["windows"][1]["layers"][0]["blocks"][0]["owner"] = json!(null);
                    answer(&mut peer, &read, json!({"payload": view})).await;
                    timeout(short, rx.recv()).await.unwrap().unwrap()
                });
                assert!(matches!(&reconciled, Msg::View { session, .. } if session == "fixture"));
                ws.on_msg(reconciled, cx);
                assert_eq!(ws.view_floor(), 4);
                ws.want_size("b2", 80, 24, (8, 20), true, cx);
                assert!(
                    rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err(),
                    "must not replay the unanswered take"
                );
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn repair_retires_receipt_probe() {
    with_test_workspace(module_path!(), "repair_retires_receipt_probe", |workspace, cx| {
        workspace
            .update(cx, |ws, _, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                let old = ws.terminals.test_observer("b1");
                let handle = repair_handle(ws, "b1");
                let destination = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                ws.start_receipt(destination, cx).unwrap();
                old(StreamPhase::TransportSilent);
                ws.repair_closed_stream("b1".into(), handle);
                let live = ws.terminals.test_observer("b1");
                old(StreamPhase::Resumed);
                live(StreamPhase::SnapshotOpened);
                assert_eq!(
                    receipt_phases(&ws.copy_receipt().unwrap()),
                    ["connected C1", "S1 data transport silent", "S2 snapshot stream opened"]
                );
                ws.clear_receipt();
                live(StreamPhase::Ended);
                ws.start_receipt(destination, cx).unwrap();
                old(StreamPhase::Resumed);
                live(StreamPhase::WaitingForControl);
                assert_eq!(receipt_phases(&ws.copy_receipt().unwrap()), ["connected C1", "S1 waiting for control"]);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn stale_repair_keeps_the_replacement_stream_and_receipt() {
    let name = "stale_repair_keeps_the_replacement_stream_and_receipt";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, cx| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                let (tx, mut rx) = mpsc::unbounded_channel();
                ws.msg_tx = tx;
                ws.ensure_stream("b1");
                assert_eq!(installed(ws), 1);
                let old_handle = repair_handle(ws, "b1");
                let old_observer = ws.terminals.test_observer("b1");
                let destination = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                ws.start_receipt(destination, cx).unwrap();
                old_observer(StreamPhase::TransportSilent);

                // Hold the ticket replies so transport retries cannot obscure the repair's requests.
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let from = ws.terminals.test_follower("b1");
                deliver(ws, &from, DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() });
                let repair = rt.block_on(async {
                    let short = Duration::from_secs(3);
                    let read = timeout(short, request(&mut peer)).await.unwrap();
                    assert_eq!(read["method"], "session.view");
                    assert_eq!(read["payload"], json!({"session_id": "fixture"}));
                    let view = focused_pane_view("com.superlogical.terminal.shell");
                    answer(&mut peer, &read, json!({"payload": view})).await;
                    timeout(short, rx.recv()).await.unwrap().unwrap()
                });
                assert!(matches!(&repair, Msg::RepairClosedStream { block, stream }
                    if block == "b1" && stream.same(&old_handle)));
                ws.on_msg(repair, cx);
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                assert_eq!(installed(ws), 1);
                let replacement = repair_handle(ws, "b1");
                assert!(!replacement.same(&old_handle));
                let replacement_observer = ws.terminals.test_observer("b1");
                old_observer(StreamPhase::Resumed);
                replacement_observer(StreamPhase::SnapshotOpened);
                let receipt = ws.copy_receipt().unwrap();
                assert_eq!(
                    receipt_phases(&receipt),
                    ["connected C1", "S1 data transport silent", "S2 snapshot stream opened"]
                );

                ws.on_msg(Msg::RepairClosedStream { block: "b1".into(), stream: old_handle }, cx);
                assert_eq!(installed(ws), 1);
                assert!(repair_handle(ws, "b1").same(&replacement));
                assert!(
                    rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err(),
                    "stale repair must not request another ticket or view"
                );
                assert!(matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
                old_observer(StreamPhase::Ended);
                assert_eq!(ws.copy_receipt().unwrap(), receipt);
                replacement_observer(StreamPhase::Resumed);
                assert_eq!(
                    receipt_phases(&ws.copy_receipt().unwrap()),
                    ["connected C1", "S1 data transport silent", "S2 snapshot stream opened", "S2 resumed"]
                );
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_retired_followers_queued_output_skips_the_restored_follower() {
    let name = "a_retired_followers_queued_output_skips_the_restored_follower";
    with_test_native_input_workspace(module_path!(), name, |workspace, window| {
        let (rt, mut peer, mut msgs, replacement) = workspace
            .update(window, |ws, _, _| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                let (msg_tx, msgs) = mpsc::unbounded_channel();
                ws.msg_tx = msg_tx;
                let generation = inbox(ws);
                ws.ensure_stream("b1");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let retired = ws.terminals.test_follower("b1");

                // The pump can't run until this update returns, so the retired
                // follower's output is still queued when the block comes back.
                for message in [
                    DataMsg::Open { block: "b1".into(), nonce: 11 },
                    DataMsg::Chunk { block: "b1".into(), bytes: b"\x1b]2;retired title\x07".to_vec() },
                    DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() },
                ] {
                    retired.send(message);
                }
                ws.on_view(json!({"session_id": "fixture", "revision": 1, "windows": []}));
                assert!(!follows(ws, "b1"));
                assert!(!suppressed(ws, "b1"));

                let mut restored = focused_pane_view("com.superlogical.terminal.shell");
                restored["revision"] = json!(2);
                ws.on_view(restored);
                assert_ne!(ws.terminals.test_follower("b1").install(), retired.install());
                assert_eq!(inbox(ws), generation);
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let mut pane = Pane::new(12).unwrap();
                pane.feed(&test_terminal_snapshot(20, 3, b"\x1b]2;live title\x07one\r\ntwo\r\nthree\r\nfour\r\nfive"));
                pane.scroll_to_top();
                install_test_mirror(ws, "b1", pane);
                ws.terminals.present("b1").unwrap().smooth_scroll(-0.5);
                let fraction = |ws: &Workspace| ws.terminals.get("b1").unwrap().view_stamp().unwrap().fraction();
                assert_eq!(fraction(ws), 0.5);
                // Check invalidation in this turn: the next draw can align the fraction itself.
                for message in [
                    DataMsg::Open { block: "b1".into(), nonce: 11 },
                    DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() },
                ] {
                    deliver(ws, &retired, message);
                    assert_eq!(fraction(ws), 0.5, "stale Open/Closed must not align scroll");
                }
                let replacement = repair_handle(ws, "b1");
                (rt, peer, msgs, replacement)
            })
            .unwrap();
        window.run_until_parked();

        workspace
            .update(window, |ws, _, _| {
                assert!(repair_handle(ws, "b1").same(&replacement));
                let term = ws.terminals.get("b1").unwrap();
                assert!(term.pane.ready(), "the retired mirror must not replace the restored one");
                assert!(term.pane.scrolled().is_some());
                assert_eq!(
                    term.pane.title().as_deref(),
                    Some("live title"),
                    "stale bytes must not feed the replacement"
                );
                assert_eq!(ws.term_error("b1"), None);
                assert!(
                    rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err(),
                    "retired output must not load activity or read a view for a repair"
                );
                assert!(matches!(msgs.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
                ws.terminals.test_follower("b1").send(DataMsg::Open { block: "b1".into(), nonce: 12 });
            })
            .unwrap();
        window.run_until_parked();

        workspace
            .update(window, |ws, _, _| {
                assert!(!ws.terminals.get("b1").unwrap().pane.ready(), "the installed Open replaces the ready mirror");
                assert_eq!(ws.term_error("b1"), None);
                rt.block_on(async {
                    for method in ["program_status", "process", "title"] {
                        let read = timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                        assert_eq!(read["method"], "block.method");
                        assert_eq!(
                            read["payload"],
                            json!({
                                "session_id": "fixture", "block_id": "b1", "method": method, "args": {},
                            })
                        );
                    }
                });
                assert_quiet(&rt, &mut peer, "only the installed Open loads activity, once");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn late_open_and_close_are_ignored_for_a_retired_block() {
    let name = "late_open_and_close_are_ignored_for_a_retired_block";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                install_test_mirror(ws, "b1", Pane::new(1).unwrap());
                let retired = ws.terminals.test_follower("b1");

                ws.on_view(json!({"session_id": "fixture", "revision": 1, "windows": []}));
                assert!(ws.snapshot().block("b1").is_none());
                assert_eq!(installed(ws), 0);
                assert!(!ws.terminals.contains("b1"));
                assert!(ws.close_connection().is_some());

                deliver(ws, &retired, DataMsg::Open { block: "b1".into(), nonce: 2 });
                assert!(!ws.terminals.contains("b1"));
                deliver(ws, &retired, DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() });
                assert!(!ws.terminals.contains("b1"));
                assert!(ws.term_error("b1").is_none());
                assert_eq!(installed(ws), 0);
                assert!(
                    rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err(),
                    "retired data must not request a ticket or a repair view"
                );
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn an_open_after_undo_close_lets_the_block_load_activity_again() {
    let name = "an_open_after_undo_close_lets_the_block_load_activity_again";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let front = json!({"foreground": {"pid": 7, "name": "sh", "cwd": "/home/test"}, "home": "/home/test"});
                ws.activity.load_front("fixture", "b1", &front, 1);
                ws.activity.forget_session("fixture");

                // Undo Close brings the session back with the same block IDs.
                let from = ws.terminals.install_test_follower("b1");
                deliver(ws, &from, DataMsg::Open { block: "b1".into(), nonce: 1 });
                ws.activity.load_front("fixture", "b1", &front, 2);
                assert_eq!(ws.resolved_terminal_title("b1", None, None).as_deref(), Some("sh ~"));
            })
            .unwrap();
    });
}

fn follows(ws: &Workspace, block: &str) -> bool {
    ws.terminals.follows(block)
}

fn installed(ws: &Workspace) -> usize {
    ws.terminals.installed_count()
}

fn suppressed(ws: &Workspace, block: &str) -> bool {
    ws.terminals.is_suppressed(block)
}

fn inbox(ws: &Workspace) -> u64 {
    ws.terminals.inbox_generation()
}

fn repair_handle(ws: &Workspace, block: &str) -> FollowerHandle {
    ws.terminals.repair_handle(block).unwrap()
}

/// Applies a message the way the pump does, dropping it unless its follower is installed.
fn deliver(ws: &mut Workspace, from: &TestFollower, message: DataMsg) {
    ws.on_data(from.data(message), std::convert::identity);
}

fn shell(id: &str) -> serde_json::Value {
    json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]})
}

/// Two tabs, the second hidden, with a terminal each and a non-terminal pane.
fn two_tab_view(revision: u64) -> serde_json::Value {
    json!({"session_id": "fixture", "revision": revision, "active_window_id": "w1", "windows": [
        {"window_id": "w1", "focused_block_id": "b1", "layers": [{"blocks": [shell("b1"), {"block_id": "c3", "flavor": "custom"}]}]},
        {"window_id": "w2", "focused_block_id": "b2", "layers": [{"blocks": [shell("b2")]}]},
    ]})
}

fn assert_quiet(rt: &tokio::runtime::Runtime, peer: &mut TestPeer, why: &str) {
    assert!(rt.block_on(async { timeout(Duration::from_millis(50), request(peer)).await }).is_err(), "{why}");
}

#[::core::prelude::v1::test]
fn hidden_output_updates_the_mirror_but_only_a_changed_title_requests_paint() {
    let name = "hidden_output_updates_the_mirror_but_only_a_changed_title_requests_paint";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                bootstrap_test_display(ws, "fixture", 1);
                show_test_snapshot(ws, two_tab_view(1));
                let from = ws.terminals.install_test_follower("b2");
                let chunk = |bytes: &[u8]| from.data(DataMsg::Chunk { block: "b2".into(), bytes: bytes.to_vec() });
                let open = from.data(DataMsg::Open { block: "b2".into(), nonce: 1 });
                assert_eq!(ws.on_data(open, std::convert::identity).as_deref(), Some("b2"));
                let snapshot = test_terminal_snapshot(30, 5, b"initial");
                assert!(ws.on_data(chunk(&snapshot), std::convert::identity).is_some());
                assert!(ws.on_data(chunk(b"\x1b[?2004h"), std::convert::identity).is_none());
                assert!(ws.terminals.get("b2").unwrap().pane.bracketed_paste());
                assert!(ws.on_data(chunk(b"\x1b]2;Lab"), std::convert::identity).is_none());
                assert!(ws.on_data(chunk(b" Alpha\x07"), std::convert::identity).is_some());
                assert_eq!(ws.terminals.get("b2").unwrap().pane.title().as_deref(), Some("Lab Alpha"));
                assert!(ws.on_data(chunk(b"\x1b]2;Lab Alpha\x07"), std::convert::identity).is_none());
                assert!(ws.on_data(chunk(b"background"), std::convert::identity).is_none());
                assert!(ws.on_data(chunk(b"\x1b]2;\x07"), std::convert::identity).is_some());
                assert_eq!(ws.terminals.get("b2").unwrap().pane.title(), None);

                let mut next = two_tab_view(2);
                next["active_window_id"] = json!("w2");
                show_test_snapshot(ws, next);
                assert_eq!(ws.on_data(chunk(b"foreground"), std::convert::identity).as_deref(), Some("b2"));
                let close = from.data(DataMsg::Closed { block: "b2".into(), why: "ended".into() });
                assert!(ws.on_data(close, std::convert::identity).is_some());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn scrollback_survives_hidden_output_and_a_fresh_client_per_pane() {
    let name = "scrollback_survives_hidden_output_and_a_fresh_client_per_pane";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                bootstrap_test_display(ws, "fixture", 1);
                show_test_snapshot(ws, two_tab_view(1));
                let open = |ws: &mut Workspace, block: &str, text: &[u8]| {
                    let from = ws.terminals.install_test_follower(block);
                    deliver(ws, &from, DataMsg::Open { block: block.into(), nonce: 1 });
                    let bytes = test_terminal_snapshot(20, 3, text);
                    deliver(ws, &from, DataMsg::Chunk { block: block.into(), bytes });
                    from
                };
                let history = b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive";
                let first = open(ws, "b1", history);
                open(ws, "b2", history);
                ws.terminals.present("b1").unwrap().scroll_rows(-2);
                let mut next = two_tab_view(2);
                next["active_window_id"] = json!("w2");
                show_test_snapshot(ws, next);
                deliver(ws, &first, DataMsg::Chunk { block: "b1".into(), bytes: b"\r\nsix".to_vec() });
                let position = |ws: &Workspace, block: &str| ws.terminals.get(block).unwrap().pane.scrolled();
                assert_eq!(position(ws, "b1"), Some((3, 4)));
                let _inbox = ws.terminals.fresh_client();
                let later = b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven";
                open(ws, "b2", later);
                open(ws, "b1", later);
                deliver(ws, &first, DataMsg::Open { block: "b1".into(), nonce: 2 });
                show_test_snapshot(ws, two_tab_view(3));
                assert_eq!(position(ws, "b1"), Some((4, 5)));
                assert_eq!(position(ws, "b2"), None, "the other tab was following live output");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn leaving_copy_mode_after_reopen_restores_the_entry_row_not_the_copy_cursor() {
    let name = "leaving_copy_mode_after_reopen_restores_the_entry_row_not_the_copy_cursor";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, cx| {
                bootstrap_test_display(ws, "fixture", 1);
                show_test_snapshot(ws, two_tab_view(1));
                let from = ws.terminals.install_test_follower("b1");
                let open = || DataMsg::Open { block: "b1".into(), nonce: 1 };
                let chunk = |text| DataMsg::Chunk { block: "b1".into(), bytes: test_terminal_snapshot(20, 3, text) };
                for exit_early in [false, true] {
                    deliver(ws, &from, open());
                    deliver(ws, &from, chunk(b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive"));
                    let mut term = ws.terminals.present("b1").unwrap();
                    term.scroll_edge(false);
                    term.scroll_rows(-1);
                    ws.surface.copy = term.enter_copy_mode("b1");
                    term.scroll_edge(true);
                    deliver(ws, &from, open());
                    let snapshot = chunk(b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix");
                    if exit_early {
                        let copy = ws.surface.copy.take().unwrap();
                        ws.leave_copy_mode(copy, cx);
                        deliver(ws, &from, snapshot);
                    } else {
                        deliver(ws, &from, snapshot);
                        ws.terminals.present("b1").unwrap().scroll_rows(1);
                        let copy = ws.surface.copy.take().unwrap();
                        ws.leave_copy_mode(copy, cx);
                    }
                    assert_eq!(ws.terminals.get("b1").unwrap().pane.scrolled(), Some((2, 4)));
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn copy_entry_tracks_a_surviving_row_after_reconnect_and_history_eviction() {
    let name = "copy_entry_tracks_a_surviving_row_after_reconnect_and_history_eviction";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, cx| {
                bootstrap_test_display(ws, "fixture", 1);
                show_test_snapshot(ws, two_tab_view(1));
                let from = ws.terminals.install_test_follower("b1");
                let open = || DataMsg::Open { block: "b1".into(), nonce: 1 };
                let chunk = |bytes| DataMsg::Chunk { block: "b1".into(), bytes };
                let lines: String = (0..=9000).map(|i| format!("line {i}\r\n")).collect();
                let mut snapshot = test_terminal_snapshot(12, 3, lines.as_bytes());
                deliver(ws, &from, open());
                deliver(ws, &from, chunk(snapshot.clone()));
                let mut term = ws.terminals.present("b1").unwrap();
                term.scroll_rows(-1000);
                let before = term.pane.terminal().unwrap().scrollbar().unwrap().offset;
                ws.surface.copy = term.enter_copy_mode("b1");
                term.scroll_edge(false);

                deliver(ws, &from, open());
                for i in 9001..11600 {
                    snapshot.extend_from_slice(format!("line {i}\r\n").as_bytes());
                }
                deliver(ws, &from, chunk(snapshot));
                let copy = ws.surface.copy.take().unwrap();
                ws.leave_copy_mode(copy, cx);
                let pane = &ws.terminals.get("b1").unwrap().pane;
                assert!(pane.terminal().unwrap().scrollbar().unwrap().offset < before);
                assert_eq!(pane.scrolled().unwrap().0, 1000 + 2599);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn every_terminal_in_the_view_is_followed_once_including_hidden_tabs() {
    let name = "every_terminal_in_the_view_is_followed_once_including_hidden_tabs";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                assert_eq!(installed(ws), 0);
                ws.on_view(two_tab_view(1));
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                rt.block_on(expect_data_ticket(&mut peer, "b2"));
                assert!(follows(ws, "b1") && follows(ws, "b2") && !follows(ws, "c3"));
                assert_eq!(installed(ws), 2);
                let generation = inbox(ws);

                // A redraw, an equal view and a newer one each ask again.
                for block in ["b1", "b2", "b1"] {
                    ws.ensure_stream(block);
                }
                ws.on_view(two_tab_view(1));
                ws.on_view(two_tab_view(2));
                assert_eq!(installed(ws), 2);
                assert_eq!(inbox(ws), generation, "a view never rotates the inbox");
                assert_quiet(&rt, &mut peer, "an installed follower must not start again");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn missing_nonterminal_closed_or_uncontrolled_blocks_get_no_follower() {
    let name = "missing_nonterminal_closed_or_uncontrolled_blocks_get_no_follower";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                // No control: the shown view alone starts nothing.
                bootstrap_test_display(ws, "fixture", 0);
                show_test_snapshot(ws, two_tab_view(1));
                ws.ensure_stream("b1");
                assert_eq!(installed(ws), 0);

                let (rt, mut peer) = install_test_terminal_peer(ws);
                show_test_snapshot(ws, two_tab_view(1));
                for block in ["missing", "c3"] {
                    ws.ensure_stream(block);
                }
                assert_eq!(installed(ws), 0);
                assert_quiet(&rt, &mut peer, "an ineligible block must not request a ticket");

                ws.ensure_stream("b2");
                rt.block_on(expect_data_ticket(&mut peer, "b2"));
                let source = (ws.accepted_epoch(), std::time::Instant::now(), &*window);
                ws.on_shown_session_event(1, &json!({"type":"block_closed", "payload":{"block_id":"b2"}}), source, cx);
                assert!(suppressed(ws, "b2"));
                assert!(!follows(ws, "b2"));
                // A frame drawn before the view without the block arrives.
                ws.ensure_stream("b2");
                ws.on_view(two_tab_view(2));
                assert!(!follows(ws, "b2"));
                assert!(suppressed(ws, "b2"), "an ordinary view keeps the tombstone");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                assert_quiet(&rt, &mut peer, "a closed block must not get a new follower");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn an_ended_follower_stays_installed_and_shows_why() {
    let name = "an_ended_follower_stays_installed_and_shows_why";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let before = ws.terminals.test_follower("b1");
                for why in ["fixture stream failed", "fixture stream ended again"] {
                    deliver(ws, &before, DataMsg::Closed { block: "b1".into(), why: why.into() });
                    assert_eq!(ws.term_error("b1"), Some(why));
                }
                ws.ensure_stream("b1");
                let mut view = focused_pane_view("com.superlogical.terminal.shell");
                view["revision"] = json!(1);
                ws.on_view(view);
                assert!(follows(ws, "b1"));
                assert_eq!(ws.terminals.test_follower("b1").install(), before.install());
                assert_quiet(&rt, &mut peer, "an ended follower must not loop through new tickets");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn fresh_and_resumed_back_keep_the_mirror_but_only_resume_keeps_its_error() {
    let name = "fresh_and_resumed_back_keep_the_mirror_but_only_resume_keeps_its_error";
    with_test_native_input_workspace(module_path!(), name, |workspace, window| {
        let (rt, listener, mut peer) = workspace
            .update(window, |ws, _, _| {
                let peer = bootstrap_test_terminal_peer(ws);
                let mut view = focused_pane_view("com.superlogical.terminal.shell");
                let layer = &mut view["windows"][0]["layers"][0];
                layer["kind"] = json!("tiled");
                layer["layout"] = json!({"block_id":"b1"});
                show_test_snapshot(ws, view);
                peer
            })
            .unwrap();
        for resumed in [true, false] {
            let (ctl, stamp, generation, install) = workspace
                .update(window, |ws, _, cx| {
                    let from = ws.terminals.install_test_follower("b1");
                    let mut pane = Pane::new(1).unwrap();
                    pane.feed(&test_terminal_snapshot(20, 3, b"kept mirror"));
                    ws.terminals.install_sized_fixture("b1", pane, (20, 3));
                    deliver(ws, &from, DataMsg::Closed { block: "b1".into(), why: "fixture ended".into() });
                    ws.terminals.control_closed("gone");
                    ws.want_size("b1", 40, 10, (8, 16), false, cx);
                    assert_eq!(ws.terminals.pending_grid("b1"), Some((40, 10)));
                    (
                        ws.installed_control().unwrap().clone(),
                        ws.terminals.get("b1").unwrap().view_stamp().unwrap(),
                        inbox(ws),
                        from.install(),
                    )
                })
                .unwrap();
            drop(peer);
            peer = rt.block_on(reconnect_test_peer(&listener, &ctl, resumed));
            workspace
                .update(window, |ws, window, cx| {
                    ws.on_event(rex_core::control::Event::Back { connection: ctl.connection(), resumed }, window, cx);
                    assert_eq!(inbox(ws), generation + u64::from(!resumed));
                    assert_eq!(installed(ws), usize::from(resumed));
                    if resumed {
                        assert_eq!(ws.terminals.test_follower("b1").install(), install);
                    }
                    assert_eq!(ws.terminals.pending_grid("b1"), Some((40, 10)));
                    assert_eq!(suppressed(ws, "gone"), resumed);
                    assert_eq!(ws.term_error("b1"), resumed.then_some("fixture ended"));
                    assert!(stamp.same_screen_geometry(ws.terminals.get("b1").unwrap().view_stamp().unwrap()));
                    assert_eq!(ws.terminals.get("b1").unwrap().requested_grid(), None);
                })
                .unwrap();
        }
        workspace.update(window, |ws, _, _| ws.installed_control().unwrap().close()).unwrap();
    });
}

#[::core::prelude::v1::test]
fn an_old_inbox_is_ignored_after_a_same_id_restore() {
    old_inbox_is_ignored("an_old_inbox_is_ignored_after_a_same_id_restore", Some("fixture"));
}

#[::core::prelude::v1::test]
fn an_old_inbox_is_ignored_after_switching_sessions_with_a_reused_block_id() {
    old_inbox_is_ignored("an_old_inbox_is_ignored_after_switching_sessions_with_a_reused_block_id", Some("other"));
}

#[::core::prelude::v1::test]
fn an_old_inbox_is_ignored_after_a_fresh_client() {
    old_inbox_is_ignored("an_old_inbox_is_ignored_after_a_fresh_client", None);
}

fn seed_ready_mirror_with_error(ws: &mut Workspace, from: &TestFollower) {
    let mut pane = Pane::new(1).unwrap();
    pane.feed(&test_terminal_snapshot(20, 3, b"fixture mirror"));
    assert!(pane.ready());
    install_test_mirror(ws, "b1", pane);
    let why = "fixture stream ended";
    deliver(ws, from, DataMsg::Closed { block: "b1".into(), why: why.into() });
    assert_eq!(ws.term_error("b1"), Some(why));
}

/// Output the old inbox still holds, from every kind of message, after the inbox rotates.
fn old_inbox_is_ignored(name: &str, destination: Option<&'static str>) {
    let fresh = destination.is_none();
    with_test_native_input_workspace(module_path!(), name, |workspace, window| {
        let (rt, listener, mut peer, old) = workspace
            .update(window, |ws, window, cx| {
                let (rt, listener, mut peer) = bootstrap_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let old = ws.terminals.test_follower("b1");
                let generation = inbox(ws);
                if let Some(destination) = destination {
                    seed_ready_mirror_with_error(ws, &old);
                    if destination == "fixture" {
                        let source = (ws.accepted_epoch(), std::time::Instant::now(), &*window);
                        let closed = json!({"type":"block_closed", "payload":{"block_id":"b1"}});
                        ws.on_shown_session_event(1, &closed, source, cx);
                        assert!(suppressed(ws, "b1"));
                        assert!(!follows(ws, "b1"), "block_closed must retire the follower");
                        assert!(!ws.terminals.contains("b1"), "block_closed must retire the mirror");
                        assert_eq!(ws.term_error("b1"), None, "block_closed must clear the error");
                    }
                    let mut restored = focused_pane_view("com.superlogical.terminal.shell");
                    restored["revision"] = json!(5);
                    assert!(install_test_switch(ws, destination, restored, cx));
                    assert_eq!(ws.shown_id(), destination);
                    assert!(!suppressed(ws, "b1"), "a same-ID restore lifts the tombstone");
                    assert_eq!(inbox(ws), generation + 1);
                    assert!(follows(ws, "b1"));
                    rt.block_on(expect_session_data_ticket(&mut peer, destination, "b1"));
                }
                (rt, listener, peer, old)
            })
            .unwrap();
        if fresh {
            let ctl = workspace.update(window, |ws, _, _| ws.installed_control().unwrap().clone()).unwrap();
            drop(peer);
            peer = rt.block_on(reconnect_test_peer(&listener, &ctl, false));
            workspace
                .update(window, |ws, window, cx| {
                    let generation = inbox(ws);
                    ws.on_event(rex_core::control::Event::Back { connection: 2, resumed: false }, window, cx);
                    assert_eq!(inbox(ws), generation + 1);
                    assert_eq!(installed(ws), 0, "a fresh client drops every follower");
                    let mut view = focused_pane_view("com.superlogical.terminal.shell");
                    view["session_id"] = json!("fixture");
                    view["revision"] = json!(1);
                    assert!(ws.apply_view(view));
                    assert!(follows(ws, "b1"));
                })
                .unwrap();
        }
        workspace
            .update(window, |_, _, _| {
                old.send(DataMsg::Open { block: "b1".into(), nonce: 21 });
                old.send(DataMsg::Chunk { block: "b1".into(), bytes: b"not a snapshot".to_vec() });
                old.send(DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() });
            })
            .unwrap();
        window.run_until_parked();
        workspace
            .update(window, |ws, _, _| {
                assert!(follows(ws, "b1"));
                assert!(!ws.terminals.contains("b1"), "an old inbox must not replace the mirror (fresh: {fresh})");
                assert!(ws.term_error("b1").is_none(), "fresh: {fresh}");
                ws.terminals.test_follower("b1").send(DataMsg::Open { block: "b1".into(), nonce: 22 });
            })
            .unwrap();
        window.run_until_parked();
        workspace
            .update(window, |ws, _, _| {
                assert!(ws.terminals.contains("b1"), "the current follower still lands (fresh: {fresh})");
                ws.installed_control().unwrap().close();
            })
            .unwrap();
        drop((rt, listener, peer));
    });
}

#[::core::prelude::v1::test]
fn teardown_with_output_and_a_repair_outstanding_leaves_nothing_to_revive() {
    let name = "teardown_with_output_and_a_repair_outstanding_leaves_nothing_to_revive";
    with_test_native_input_workspace(module_path!(), name, |workspace, window| {
        let (_rt, _peer, sends, handle) = workspace
            .update(window, |ws, window, cx| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let (sends, handle) = (ws.terminals.test_follower("b1"), repair_handle(ws, "b1"));
                seed_ready_mirror_with_error(ws, &sends);
                sends.send(DataMsg::Open { block: "b1".into(), nonce: 31 });
                ws.drop_connection(window, cx);
                assert_eq!(installed(ws), 0);
                assert!(!ws.terminals.contains("b1"), "teardown must retire the installed mirror");
                assert_eq!(ws.term_error("b1"), None, "teardown must clear the recorded error");
                (rt, peer, sends, handle)
            })
            .unwrap();
        window.run_until_parked();
        workspace
            .update(window, |ws, _, cx| {
                assert!(!ws.terminals.contains("b1"), "output queued before teardown must not land");
                ws.on_msg(Msg::RepairClosedStream { block: "b1".into(), stream: handle }, cx);
                assert_eq!(installed(ws), 0, "a repair answered after teardown must not reinstall");
                sends.send(DataMsg::Open { block: "b1".into(), nonce: 32 });
            })
            .unwrap();
        window.run_until_parked();
        workspace.update(window, |ws, _, _| assert!(!ws.terminals.contains("b1"))).unwrap();
    });
}
