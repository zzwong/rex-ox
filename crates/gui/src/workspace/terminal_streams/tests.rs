use std::time::Duration;

use rex_core::{
    data::{BLOCK_CLOSED, TERMINAL_SUBPROTOCOL},
    stream::{DataMsg, StreamPhase},
};
use serde_json::json;
use tokio::{sync::mpsc, time::timeout};

use super::{FollowerHandle, HashMap, Msg, Pane, TestFollower, record_stream_close};
use crate::workspace::{
    RecoveredDisplay, ShownLease, Workspace,
    creation_tests::{answer, request},
    tests::{
        TestPeer, accept_test_terminal_generation, bootstrap_test_display, bootstrap_test_terminal_peer,
        focused_pane_view, install_test_switch, install_test_terminal_peer,
        install_test_terminal_peer_with_short_reply_deadline, reconnect_test_peer, show_test_snapshot,
        with_test_native_input_workspace, with_test_workspace,
    },
};

async fn expect_data_ticket(peer: &mut TestPeer, block: &str) {
    let ticket = timeout(Duration::from_secs(3), request(peer)).await.unwrap();
    assert_eq!(ticket["method"], "data.connect");
    assert_eq!(
        ticket["payload"],
        json!({
            "session_id": "fixture", "block_id": block,
            "data_ref_id": "terminal", "subprotocol": TERMINAL_SUBPROTOCOL,
        })
    );
}

fn receipt_phases(text: &str) -> Vec<&str> {
    text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect()
}

#[::core::prelude::v1::test]
fn stream_close_preserves_only_the_recorded_snapshot_error() {
    let mut pane = Pane::new(1).unwrap();
    pane.feed(b"not a snapshot");
    let snapshot_error = pane.error.as_ref().unwrap();
    let block = "a".to_owned();
    let why = "stream closed";
    let mut errors = HashMap::from([(block.clone(), snapshot_error.clone())]);

    record_stream_close(&mut errors, block.clone(), why.into(), Some(&pane));
    assert_eq!(&errors[&block], snapshot_error);

    errors.insert(block.clone(), "terminal initialization failed".into());
    record_stream_close(&mut errors, block.clone(), why.into(), Some(&pane));
    assert_eq!(errors[&block], why);

    errors.clear();
    record_stream_close(&mut errors, block.clone(), why.into(), None);
    assert_eq!(errors[&block], why);
}

#[::core::prelude::v1::test]
fn sizing_claims_only_the_shown_pane_and_reads_after_an_unanswered_take() {
    let name = "sizing_claims_only_the_shown_pane_and_reads_after_an_unanswered_take";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace.update(cx, |ws, _, cx| {
            let (rt, mut peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
            let (tx, mut rx) = mpsc::unbounded_channel();
            ws.msg_tx = tx;
            let mut view = json!({"session_id": "fixture", "revision": 1, "active_window_id": "one", "windows": []});
            for (tab, pane) in [("one", "b1"), ("two", "b2")] {
                view["windows"].as_array_mut().unwrap().push(json!({
                    "window_id": tab, "focused_block_id": pane,
                    "layers": [{"blocks": [{"block_id": pane, "flavor": "com.superlogical.terminal.shell", "owner": "peer"}]}],
                }));
                ws.terminals.install_test_follower(pane);
                let mut term = crate::term::Term::new(Pane::new(0).unwrap());
                if tab == "two" {
                    term.requested = Some((80, 24));
                }
                ws.terms.insert(pane.into(), term);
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
            for pane in ["b1", "b2"] {
                ws.want_size(pane, 80, 24, (8, 16), true, cx);
                rt.block_on(async {
                    let take = timeout(short, request(&mut peer)).await.unwrap();
                    assert_eq!(take["method"], "session.own_block");
                    assert_eq!(take["payload"], json!({"session_id": "fixture", "block_ids": [pane], "mode": "take"}));
                    let resize = timeout(short, request(&mut peer)).await.unwrap();
                    assert_eq!(resize["method"], "block.method");
                    assert_eq!(resize["payload"]["block_id"], pane);
                    assert_eq!(resize["payload"]["method"], "resize");
                    if pane == "b1" {
                        answer(&mut peer, &take, json!({"payload": {}})).await;
                        assert!(timeout(Duration::from_millis(50), request(&mut peer)).await.is_err(), "hidden tab must receive no requests");
                    }
                });
                if pane == "b1" {
                    assert_eq!(ws.terms["b2"].requested, Some((80, 24)));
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
            ws.want_size("b2", 80, 24, (8, 16), true, cx);
            assert!(rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err(), "must not replay the unanswered take");
        }).unwrap();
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
                ws.on_data(DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() });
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
                    DataMsg::Chunk { block: "b1".into(), bytes: b"not a snapshot".to_vec() },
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
                let replacement = repair_handle(ws, "b1");
                (rt, peer, msgs, replacement)
            })
            .unwrap();
        window.run_until_parked();

        workspace
            .update(window, |ws, _, _| {
                assert!(repair_handle(ws, "b1").same(&replacement));
                assert!(!ws.terms.contains_key("b1"), "the retired mirror must not replace the restored one");
                assert!(!ws.term_errors.contains_key("b1"));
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
                assert!(ws.terms.contains_key("b1"), "the restored follower's own output still lands");
                assert!(!ws.term_errors.contains_key("b1"));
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
                ws.terms.insert("b1".into(), crate::term::Term::new(Pane::new(1).unwrap()));
                let retired = ws.terminals.test_follower("b1");

                ws.on_view(json!({"session_id": "fixture", "revision": 1, "windows": []}));
                assert!(ws.snapshot().block("b1").is_none());
                assert_eq!(installed(ws), 0);
                assert!(ws.terms.is_empty());
                assert!(ws.close_connection().is_some());

                deliver(ws, &retired, DataMsg::Open { block: "b1".into(), nonce: 2 });
                assert!(ws.terms.is_empty());
                deliver(ws, &retired, DataMsg::Closed { block: "b1".into(), why: BLOCK_CLOSED.into() });
                assert!(ws.terms.is_empty());
                assert!(ws.term_errors.is_empty());
                assert_eq!(installed(ws), 0);
                assert!(
                    rt.block_on(async { timeout(Duration::from_millis(50), request(&mut peer)).await }).is_err(),
                    "retired data must not request a ticket or a repair view"
                );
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
    let data = from.data(message);
    if ws.terminals.sent_by_installed(&data) {
        ws.on_data(data.message);
    }
}

fn shell(id: &str) -> serde_json::Value {
    json!({"block_id": id, "flavor": "com.superlogical.terminal.shell"})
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
                let before = ws.terminals.test_follower("b1").install();
                ws.on_data(DataMsg::Closed { block: "b1".into(), why: "fixture stream failed".into() });
                assert_eq!(ws.term_errors["b1"], "fixture stream failed");
                ws.ensure_stream("b1");
                let mut view = focused_pane_view("com.superlogical.terminal.shell");
                view["revision"] = json!(1);
                ws.on_view(view);
                assert!(follows(ws, "b1"));
                assert_eq!(ws.terminals.test_follower("b1").install(), before);
                assert_quiet(&rt, &mut peer, "an ended follower must not loop through new tickets");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn an_old_inbox_is_ignored_after_a_same_id_restore() {
    old_inbox_is_ignored("an_old_inbox_is_ignored_after_a_same_id_restore", false);
}

#[::core::prelude::v1::test]
fn an_old_inbox_is_ignored_after_a_fresh_client() {
    old_inbox_is_ignored("an_old_inbox_is_ignored_after_a_fresh_client", true);
}

/// Output the old inbox still holds, from every kind of message, after the inbox rotates.
fn old_inbox_is_ignored(name: &str, fresh: bool) {
    with_test_native_input_workspace(module_path!(), name, |workspace, window| {
        let (rt, listener, mut peer, old) = workspace
            .update(window, |ws, window, cx| {
                let (rt, listener, mut peer) = bootstrap_test_terminal_peer(ws);
                ws.ensure_stream("b1");
                rt.block_on(expect_data_ticket(&mut peer, "b1"));
                let old = ws.terminals.test_follower("b1");
                let generation = inbox(ws);
                if !fresh {
                    let source = (ws.accepted_epoch(), std::time::Instant::now(), &*window);
                    let closed = json!({"type":"block_closed", "payload":{"block_id":"b1"}});
                    ws.on_shown_session_event(1, &closed, source, cx);
                    assert!(suppressed(ws, "b1"));
                    let mut restored = focused_pane_view("com.superlogical.terminal.shell");
                    restored["revision"] = json!(5);
                    assert!(install_test_switch(ws, "fixture", restored, cx));
                    assert!(!suppressed(ws, "b1"), "a same-ID restore lifts the tombstone");
                    assert_eq!(inbox(ws), generation + 1);
                    assert!(follows(ws, "b1"));
                    rt.block_on(expect_data_ticket(&mut peer, "b1"));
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
                assert!(!ws.terms.contains_key("b1"), "an old inbox must not replace the mirror (fresh: {fresh})");
                assert!(!ws.term_errors.contains_key("b1"), "fresh: {fresh}");
                ws.terminals.test_follower("b1").send(DataMsg::Open { block: "b1".into(), nonce: 22 });
            })
            .unwrap();
        window.run_until_parked();
        workspace
            .update(window, |ws, _, _| {
                assert!(ws.terms.contains_key("b1"), "the current follower still lands (fresh: {fresh})");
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
                sends.send(DataMsg::Open { block: "b1".into(), nonce: 31 });
                ws.drop_connection(window, cx);
                assert_eq!(installed(ws), 0);
                (rt, peer, sends, handle)
            })
            .unwrap();
        window.run_until_parked();
        workspace
            .update(window, |ws, _, cx| {
                assert!(!ws.terms.contains_key("b1"), "output queued before teardown must not land");
                ws.on_msg(Msg::RepairClosedStream { block: "b1".into(), stream: handle }, cx);
                assert_eq!(installed(ws), 0, "a repair answered after teardown must not reinstall");
                sends.send(DataMsg::Open { block: "b1".into(), nonce: 32 });
            })
            .unwrap();
        window.run_until_parked();
        workspace.update(window, |ws, _, _| assert!(ws.terms.is_empty())).unwrap();
    });
}
