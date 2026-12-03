use super::{Duration, Msg, Stall, channel, control};
use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};

#[::core::prelude::v1::test]
fn an_ordered_queue_stalled_on_the_server_toasts_once_until_it_answers_again() {
    let unanswered = || anyhow::Error::new(control::Unanswered { waited: Duration::from_secs(15) });
    let mut stall = Stall::default();
    assert_eq!(
        stall.toast("block.close", &unanswered()).as_deref(),
        Some("block.close: the Rex server didn't answer within 15s")
    );
    assert_eq!(stall.toast("session.focus_block", &unanswered()), None);
    stall.clear();
    assert!(stall.toast("client.action", &unanswered()).is_some());
}

#[::core::prelude::v1::test]
fn pane_write_overflow_records_one_failure_episode_and_keeps_one_toast() {
    let name = "pane_write_overflow_records_one_failure_episode_and_keeps_one_toast";
    with_test_workspace(module_path!(), name, |workspace, app| {
        workspace
            .update(app, |ws, _, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                let (queue, jobs) = channel();
                ws.ordered_tx = Some(queue.clone());
                let (tx, mut notices) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = tx;
                let _earlier_paste = ws.focus_order.track_pane_input(ws.control_connection);
                let arm = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                ws.start_receipt(arm, cx).unwrap();

                let over_limit = b"fixture-canary".repeat(super::MAX_PANE_WRITE_BYTES / 8);
                ws.write_pane_input("b1", &over_limit);
                ws.write_pane_input("b1", &over_limit);
                assert_eq!(queue.pending(), 0);
                assert!(matches!(notices.try_recv(), Ok(Msg::Status(_))));
                assert!(notices.try_recv().is_err());
                let receipt = ws.copy_receipt().unwrap();
                assert_eq!(receipt.lines().nth(3).unwrap().split_once(' ').unwrap().1, "input not submitted C1");
                assert_eq!(receipt.lines().count(), 4);
                drop(jobs);
            })
            .unwrap();
    });
}
