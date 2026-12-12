use std::time::Duration;

use rex_core::keys::RexKey;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{Command, quick_view, show_test_snapshot, with_test_workspace};
use crate::workspace::{
    ActionOrigin, Msg,
    creation_tests::{answer, request},
    tests::{bootstrap_test_terminal_peer, pin_test_quick_tab, seed_test_terminal_follower, start_ordered_worker},
};

#[test]
fn quick_queued_dock_checks_both_pane_roles_and_the_anchor_tab() {
    blocked_queue("quick_queued_dock_checks_both_pane_roles_and_the_anchor_tab", Job::Dock);
}

#[test]
fn quick_queued_action_checks_server_tab_and_pane_focus() {
    blocked_queue("quick_queued_action_checks_server_tab_and_pane_focus", Job::Action);
}

#[test]
fn quick_queued_binding_key_checks_server_tab_and_pane_focus() {
    blocked_queue("quick_queued_binding_key_checks_server_tab_and_pane_focus", Job::Key);
}

#[test]
fn quick_queued_close_checks_minimize_and_zoom_in_the_attachment() {
    blocked_queue("quick_queued_close_checks_minimize_and_zoom_in_the_attachment", Job::Close);
}

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Dock,
    Action,
    Key,
    Close,
}

fn layout(job: Job, revision: u64) -> Value {
    let mut view = quick_view();
    view["session_id"] = json!("fixture");
    view["revision"] = json!(revision);
    let main = &mut view["windows"][0];
    main["layers"].as_array_mut().unwrap().push(json!({
        "layer_id":"card-layer", "kind":"floating", "bounds":[0.1,0.1,0.4,0.4],
        "layout":{"block_id":"card"}, "blocks":[{"block_id":"card"}]
    }));
    if matches!(job, Job::Dock | Job::Close) {
        main["focused_block_id"] = json!("card");
    }
    view
}

fn blocked_queue(name: &str, job: Job) {
    with_test_workspace(module_path!(), name, move |handle, cx| {
        let (rt, mut peer, mut replies) = handle
            .update(cx, |ws, _, _| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let replies = start_ordered_worker(ws, &rt);
                for block in ["left", "card", "hidden"] {
                    seed_test_terminal_follower(ws, block);
                }
                show_test_snapshot(ws, layout(job, 1));
                pin_test_quick_tab(ws);
                (rt, peer, replies)
            })
            .unwrap();
        // The final pass uses the same command and worker without a peer change.
        for pass in 0..=2 {
            let revision = 2 + 2 * pass;
            handle
                .update(cx, |ws, window, cx| {
                    show_test_snapshot(ws, layout(job, revision));
                    ws.call_ordered("fixture.hold", json!({}));
                    match job {
                        Job::Dock => ws.command(Command::FloatPane, cx),
                        Job::Close => ws.command(Command::ClosePane, cx),
                        Job::Action => {
                            ws.run_action("fixture.script", None, ActionOrigin::Key(None), false, window, cx)
                        }
                        Job::Key => ws.send_forwarded_binding(RexKey::typed('x'), &[], None, None, cx),
                    }
                    ws.call_ordered("fixture.after", json!({}));
                })
                .unwrap();
            let wait = Duration::from_secs(3);
            let hold = rt.block_on(async { timeout(wait, request(&mut peer)).await.unwrap() });
            assert_eq!(hold["method"], "fixture.hold");
            let mut next = layout(job, revision + 1);
            match (job, pass) {
                (Job::Dock, 0) => {
                    let windows = next["windows"].as_array_mut().unwrap();
                    let (main, peer) = windows.split_at_mut(1);
                    std::mem::swap(&mut main[0]["layers"][0], &mut peer[0]["layers"][0]);
                    peer[0]["focused_block_id"] = json!("left");
                }
                (Job::Dock, 1) => {
                    next["windows"][0]["layers"][0]["kind"] = json!("floating");
                    next["windows"][0]["layers"][1]["kind"] = json!("tiled");
                }
                (Job::Key | Job::Action, 0) => next["active_window_id"] = json!("peer"),
                (Job::Key | Job::Action, 1) => next["windows"][0]["focused_block_id"] = json!("card"),
                (Job::Close, 0) => {
                    next["windows"][0]["layers"][1]["state"] = json!("minimized");
                    next["windows"][0]["focused_block_id"] = json!("left");
                }
                (Job::Close, 1) => next["windows"][0]["zoomed_block_id"] = json!("left"),
                _ => {}
            }
            if job != Job::Close {
                handle.update(cx, |ws, _, _| show_test_snapshot(ws, next.clone())).unwrap();
            }
            rt.block_on(async {
                answer(&mut peer, &hold, json!({"payload":{}})).await;
                if job == Job::Close {
                    let attach = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(attach["method"], "session.attach");
                    answer(&mut peer, &attach, json!({"payload":{"view":next}})).await;
                }
                let mut submitted = false;
                let rpc = timeout(wait, async {
                    loop {
                        tokio::select! {
                            Some(msg) = replies.recv() => {
                                if matches!(msg, Msg::SubmitSurface(_)) {
                                    submitted = true;
                                    handle.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
                                }
                            }
                            rpc = request(&mut peer) => break rpc,
                        }
                    }
                })
                .await
                .unwrap();
                if pass < 2 {
                    assert_eq!(rpc["method"], "fixture.after", "stale request: {rpc}");
                    answer(&mut peer, &rpc, json!({"payload":{}})).await;
                } else {
                    let (method, block) = match job {
                        Job::Dock => {
                            assert_eq!(rpc["payload"]["anchor_block_id"], "left");
                            ("session.move_block", "card")
                        }
                        Job::Close => ("block.close", "card"),
                        Job::Action => ("client.action", "left"),
                        Job::Key => ("client.key", "left"),
                    };
                    assert_eq!(rpc["method"], method, "unchanged target: {rpc}");
                    assert_eq!(rpc["payload"]["block_id"], block);
                }
                assert!(submitted, "the job must reach the UI submission check");
            });
        }
    });
}
