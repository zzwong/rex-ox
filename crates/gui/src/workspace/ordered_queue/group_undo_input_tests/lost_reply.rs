use rex_core::control::Event;

use super::*;

fn lost_reply(name: &str, return_focus: bool) {
    with_test_workspace(module_path!(), name, move |stage, app| {
        let mut lab = begin(stage, app, false, &TABS, false);
        let first = lab.undo();
        send(stage, app, 'x');
        lab.quiet();
        lab.answer(&first, restored(false, TABS[3]));
        let second = lab.undo();
        apply_intermediate(stage, app, false);
        send(stage, app, 'z');
        lab.quiet();
        if return_focus {
            lab.answer(&second, restored(false, TABS[2]));
            for target in TABS[..2].iter().rev() {
                let call = lab.undo();
                lab.answer(&call, restored(false, target));
            }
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
                if return_focus {
                    assert_eq!(toast.text.as_ref(), "Reopened 4 tabs");
                    assert_eq!(
                        toast.detail.as_deref(),
                        Some("Keys not sent. Rex did not confirm the return to the starting pane.")
                    );
                } else {
                    assert_eq!(toast.text.as_ref(), "Reopened 1 of 4 tabs. The server did not answer about the rest.");
                }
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
    lost_reply("lost_group_member_reports_only_confirmed_reopens", false);
}

#[test]
fn lost_group_return_reports_all_reopens_and_discarded_keys() {
    lost_reply("lost_group_return_reports_all_reopens_and_discarded_keys", true);
}
