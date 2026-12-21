use rex_core::control::Event;

use super::*;

fn lost_reply(name: &str, panes: bool, confirmed: usize, expired: bool, notice: &'static str) {
    with_test_workspace(module_path!(), name, move |stage, app| {
        let targets = if panes { &PANES } else { &TABS };
        let return_focus = confirmed == targets.len();
        let mut lab = begin(stage, app, panes, targets, false);
        let mut call = lab.undo();
        send(stage, app, 'x');
        lab.quiet();
        for (index, target) in targets.iter().rev().take(confirmed).enumerate() {
            lab.answer(&call, restored(panes, target));
            if index + 1 < targets.len() {
                call = lab.undo();
                if index == 0 {
                    apply_intermediate(stage, app, panes);
                    send(stage, app, 'z');
                    lab.quiet();
                }
            }
        }
        if expired {
            lab.refuse(&call, "not_found");
            lab.undo();
        }
        if return_focus {
            let call = lab.call("session.focus_window");
            assert_eq!(call["payload"], json!({"session_id": SESSION, "window_id": "tab-a"}));
            lab.quiet();
        }
        let connection = lab.ctl.connection();
        lab.rt.block_on(async {
            lab.peer.close(None).await.unwrap();
            assert!(matches!(timeout(WAIT, lab.events.recv()).await.unwrap(), Some(Event::Lost(_))));
        });
        let completed = lab.completion();
        let reconnect = |lab: &mut Lab, app: &mut App| {
            lab.rt.block_on(async {
                lab.peer = accept_test_peer(&lab.listener, true).await;
                assert!(matches!(timeout(WAIT, lab.events.recv()).await.unwrap(), Some(Event::Back { .. })));
            });
            stage.update(app, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
            lab.quiet();
        };
        if return_focus {
            reconnect(&mut lab, app);
        }
        stage
            .update(app, |ws, _, cx| {
                assert!(!ws.current_control(connection));
                ws.on_msg(completed, cx);
                let toast = ws.toast.as_ref().expect("lost reply must still show an undo outcome");
                assert_eq!(toast.text.as_ref(), notice);
                assert_eq!(
                    toast.detail.as_deref(),
                    return_focus.then_some("Keys not sent. Rex did not confirm the return to the starting pane.")
                );
                assert!(toast.danger);
            })
            .unwrap();
        if !return_focus {
            reconnect(&mut lab, app);
        }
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
    });
}

#[test]
fn lost_group_member_reports_only_confirmed_reopens() {
    lost_reply(
        "lost_group_member_reports_only_confirmed_reopens",
        false,
        1,
        false,
        "Reopened 1 of 4 tabs. Undo Close stopped because Rex did not answer.",
    );
}

#[test]
fn lost_group_member_after_expiry_reports_only_confirmed_reopens() {
    lost_reply(
        "lost_group_member_after_expiry_reports_only_confirmed_reopens",
        false,
        1,
        true,
        "Reopened 1 of 4 tabs. Undo Close stopped because Rex did not answer.",
    );
}

#[test]
fn lost_first_group_member_reports_zero_reopens() {
    lost_reply(
        "lost_first_group_member_reports_zero_reopens",
        false,
        0,
        false,
        "Reopened 0 of 4 tabs. Undo Close stopped because Rex did not answer.",
    );
}

#[test]
fn lost_last_group_member_reports_partial_reopens() {
    lost_reply(
        "lost_last_group_member_reports_partial_reopens",
        true,
        3,
        false,
        "Reopened 3 of 4 panes. Undo Close stopped because Rex did not answer.",
    );
}

#[test]
fn lost_group_return_reports_all_reopens_and_discarded_keys() {
    lost_reply("lost_group_return_reports_all_reopens_and_discarded_keys", false, 4, false, "Reopened 4 tabs");
}

fn refused_return(name: &str, waiting: bool) {
    with_test_workspace(module_path!(), name, move |stage, app| {
        let mut lab = begin(stage, app, false, &TABS[..2], false);
        let first = lab.undo();
        if waiting {
            send(stage, app, 'x');
        }
        lab.quiet();
        lab.answer(&first, restored(false, TABS[1]));
        let second = lab.undo();
        lab.answer(&second, restored(false, TABS[0]));
        let focus = lab.call("session.focus_window");
        lab.refuse(&focus, "refused");
        let completed = lab.completion();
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
        stage
            .update(app, |ws, _, cx| {
                ws.on_msg(completed, cx);
                let toast = ws.toast.as_ref().expect("refused return must still show an undo outcome");
                assert_eq!(toast.text.as_ref(), "Reopened 2 tabs");
                assert_eq!(
                    toast.detail.as_deref(),
                    waiting.then_some("Keys not sent. Rex did not confirm the return to the starting pane.")
                );
                assert_eq!(toast.danger, waiting);
            })
            .unwrap();
    });
}

#[test]
fn refused_group_return_reports_discarded_keys() {
    refused_return("refused_group_return_reports_discarded_keys", true);
}

#[test]
fn refused_group_return_without_waiting_keys_reports_only_reopens() {
    refused_return("refused_group_return_without_waiting_keys_reports_only_reopens", false);
}
