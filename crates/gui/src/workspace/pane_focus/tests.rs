use gpui_kit::Modifiers;

use super::{Command, Direction, FocusCall, FocusOrder, FocusRequest, Ordered, Value, command_direction, json};
use crate::workspace::ordered_queue;

#[::core::prelude::v1::test]
fn directional_focus_only_disables_wrap_when_asked() {
    let actions = crate::actions::ClientActions::new();
    let mut args = json!({"direction": "left", "wrap": false});
    let cmd = actions.command("pane.focus", Some(&args)).unwrap();
    assert_eq!(command_direction(&cmd), Some((Direction::Left, false)));
    args["wrap"] = json!(true);
    let cmd = actions.command("pane.focus", Some(&args)).unwrap();
    assert_eq!(command_direction(&cmd), Some((Direction::Left, true)));
    for (key, direction) in [("h", "left"), ("j", "down"), ("k", "up"), ("l", "right")] {
        let row = actions.command(&format!("pane.focus.{direction}"), None).unwrap();
        let stroke = gpui_kit::Keystroke { key: key.into(), key_char: None, modifiers: Modifiers::default() };
        let leader = crate::hints::follow(&stroke, &Value::Null).unwrap();
        for cmd in [row, leader] {
            assert_eq!(cmd, Command::Focus(direction));
            assert_eq!(command_direction(&cmd), Direction::parse(direction).map(|direction| (direction, true)));
        }
    }
}

#[::core::prelude::v1::test]
fn invalid_direction_does_not_submit_or_change_focus() {
    use crate::workspace::tests::*;
    use futures::StreamExt;

    with_test_workspace(module_path!(), "invalid_direction_does_not_submit_or_change_focus", |owner, cx| {
        let (rt, mut peer) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let before = ws.focused_block();
                let navigation = ws.navigation;
                for command in [Command::Focus("sideways"), Command::FocusNoWrap("Right")] {
                    ws.command(command, cx);
                    assert_eq!(ws.focused_block(), before);
                    assert_eq!(ws.navigation, navigation);
                    assert!(ws.local_pane_focus.is_none());
                }
                (rt, peer)
            })
            .unwrap();
        assert!(
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(100), peer.next()).await })
                .is_err()
        );
    });
}

#[::core::prelude::v1::test]
fn explicit_focus_wire_keeps_the_choice_and_its_session() {
    use crate::{anything::Aim, workspace::tests::*};
    use futures::StreamExt;

    for (session, aim, queued, expected) in [
        (
            "fixture",
            Aim::Pane("b1".into()),
            false,
            r#""method":"session.focus_block","payload":{"session_id":"fixture","block_id":"b1"}}"#,
        ),
        (
            "fixture",
            Aim::Tab("w1".into()),
            true,
            r#""method":"session.focus_window","payload":{"session_id":"fixture","window_id":"w1"}}"#,
        ),
        (
            "lab-beta",
            Aim::Tab("other".into()),
            false,
            r#""method":"session.focus_window","payload":{"session_id":"lab-beta","window_id":"other"}}"#,
        ),
    ] {
        with_test_workspace(
            module_path!(),
            "explicit_focus_wire_keeps_the_choice_and_its_session",
            move |owner, cx| {
                let (rt, mut peer) = owner
                    .update(cx, |ws, _, _| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                        let _held = queued.then(|| ws.focus_order.track(ws.accepted_epoch()));
                        if queued {
                            start_ordered_worker(ws, &rt);
                        }
                        ws.switch_to_place(session.into(), Some(aim));
                        (rt, peer)
                    })
                    .unwrap();
                rt.block_on(async {
                    let message = tokio::time::timeout(std::time::Duration::from_secs(2), peer.next())
                        .await
                        .unwrap()
                        .unwrap()
                        .unwrap();
                    assert_focus_wire(&message.into_text().unwrap(), expected);
                });
            },
        );
    }
}

#[::core::prelude::v1::test]
fn tab_choices_wait_for_submission_of_queued_undo_and_focus() {
    let mut order = FocusOrder::default();
    assert!(!order.pending(1));

    let undo_sent = order.track(1);
    assert!(order.pending(1));
    let focus_sent = order.track(1);
    let _ = undo_sent.send(());
    assert!(order.pending(1));
    focus_sent.send(()).unwrap();
    assert!(!order.pending(1));

    let undo_sent = order.track(1);
    undo_sent.send(()).unwrap();
    assert!(!order.pending(1));
}

#[::core::prelude::v1::test]
fn a_float_restore_waits_for_its_resize_and_keeps_a_later_focus_behind_it() {
    let (tx, mut worker) = ordered_queue::channel();
    tx.send(Ordered::Call("session.resize_layer".into(), json!({}))).unwrap();
    let mut order = FocusOrder::default();
    order.queue(
        &tx,
        1,
        FocusCall::mutation("session.set_layer_state", json!({"state":"normal", "focus":true})),
        None,
        false,
    );
    assert!(order.pending(1), "the later focus must use the same queue");
    order.queue(&tx, 1, FocusCall::select("fixture", FocusRequest::NextPane { wrap: true }), None, false);
    assert!(matches!(worker.try_recv(), Ok(Ordered::Call(method, _)) if method == "session.resize_layer"));
    for method in ["session.set_layer_state", "session.focus_next_pane"] {
        assert!(order.pending(1));
        let Ordered::Focus { connection: 1, call, sent: receipt, .. } = worker.try_recv().unwrap() else {
            panic!("expected a queued focus-changing {method}");
        };
        assert_eq!(call.method(), method);
        receipt.send(()).ok();
    }
    assert!(!order.pending(1));
}

#[::core::prelude::v1::test]
fn tab_choices_do_not_wait_for_a_skipped_undo_or_a_stale_connection() {
    let mut order = FocusOrder::default();
    drop(order.track(1));
    assert!(!order.pending(1));

    let old = order.track(1);
    assert!(!order.pending(2));
    assert!(old.send(()).is_err());
}
