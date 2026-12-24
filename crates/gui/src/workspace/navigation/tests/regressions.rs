use super::*;
use crate::workspace::{
    AttemptKey, Command, ShownLease, ordered_queue,
    switching::SessionTarget,
    tests::{destroy_test_shown, install_test_switch},
};
use tokio::runtime::{Builder, Runtime};

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

fn install(
    ws: &mut Workspace,
    rt: &Runtime,
    ctl: &control::Control,
) -> (ordered_queue::OrderedRx, mpsc::UnboundedReceiver<Msg>) {
    install_at(ws, rt, ctl, view("s", "t2", "c", 1), DirectAttachment::Confirmed)
}

fn install_at(
    ws: &mut Workspace,
    rt: &Runtime,
    ctl: &control::Control,
    snapshot: Value,
    direct: DirectAttachment,
) -> (ordered_queue::OrderedRx, mpsc::UnboundedReceiver<Msg>) {
    install_navigation_peer(ws, ctl, snapshot, direct);
    ws.rt = rt.handle().clone();
    crate::workspace::tests::mark_test_attached(ws);
    let (tx, worker) = ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    let (tx, rx) = mpsc::unbounded_channel();
    ws.msg_tx = tx;
    (worker, rx)
}

fn next_step(worker: &mut ordered_queue::OrderedRx) -> Navigate {
    let Ordered::Navigate(job) = worker.try_recv().expect("expected an ordered navigation step") else {
        panic!("not a navigation step");
    };
    job
}

fn land(
    ws: &mut Workspace,
    step: &Navigate,
    target: Location,
    cursor: u64,
    revision: u64,
    cx: &mut Context<Workspace>,
) {
    let (shown, mut receipt) = oneshot::channel();
    let view = view(&target.session, &target.tab, &target.pane, revision);
    ws.on_msg(Msg::NavigateFinished(step.stamp, Update::View { target, cursor: Some(cursor), view, shown }), cx);
    assert!(matches!(receipt.try_recv(), Ok(SwitchHandoff::Shown(_))));
}

#[::core::prelude::v1::test]
fn accepted_back_acknowledges_the_destination_badge() {
    use crate::badge::BadgeController;
    with_test_workspace(module_path!(), "accepted_back_acknowledges_the_destination_badge", |handle, app| {
        BadgeController::install(tokio::sync::watch::channel(0).0, app);
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) = install(ws, &rt, &ctl);
                ws.surface.window_active = true;
                ws.activity.apply(
                    "other",
                    "x",
                    "program_status_changed",
                    &json!({"id":"job", "record":{"state":"blocked"}}),
                );
                ws.command_in(Command::NavigateBack, window, cx);
                let back = next_step(&mut worker);
                let mut view = view("other", "t1", "x", 2);
                view["windows"][0]["layers"][0]["blocks"][0]["flavor"] = json!(session::SHELL_FLAVOR);
                let (shown, mut receipt) = oneshot::channel();
                ws.on_msg(
                    Msg::NavigateFinished(
                        back.stamp,
                        Update::View { target: place("other", "t1", "x"), cursor: Some(12), view, shown },
                    ),
                    cx,
                );
                assert!(matches!(receipt.try_recv(), Ok(SwitchHandoff::Shown(_))));
                assert!(cx.global::<BadgeController>().has_acknowledgement("other", "x"));
            })
            .unwrap();
        ctl.close();
    });
}

async fn next_msg(rx: &mut mpsc::UnboundedReceiver<Msg>) -> Msg {
    tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap()
}

#[::core::prelude::v1::test]
fn dispatched_back_and_forward_reach_the_peer() {
    with_test_workspace(module_path!(), "dispatched_back_and_forward_reach_the_peer", |handle, app| {
        let rt = runtime();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (worker, mut rx) = install(ws, &rt, &ctl);
                let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
                rt.spawn(ordered_queue::run_ordered(worker, ctl.clone(), gate, ws.msg_tx.clone(), ws.incarnation()));
                let (c, b) = (place("s", "t2", "c"), place("s", "t1", "b"));
                ws.command_in(Command::NavigateBack, window, cx);
                let update = rt.block_on(async {
                    reply(&mut peer, "server.focus_history.reverse", json!({}), reverse_reply(12, &b)).await;
                    reply(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "t1", "b", 2)).await;
                    next_msg(&mut rx).await
                });
                ws.on_msg(update, cx);
                assert_eq!(ws.location(), Some(b));
                ws.command_in(Command::NavigateForward, window, cx);
                let update = rt.block_on(async {
                    let mut before = view("s", "t1", "b", 2);
                    before["windows"].as_array_mut().unwrap().push(view("s", "t2", "c", 2)["windows"][0].clone());
                    reply(&mut peer, "session.view", json!({"session_id":"s"}), before).await;
                    reply(&mut peer, "session.focus_block", json!({"session_id":"s", "block_id":"c"}), json!({})).await;
                    reply(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "t2", "c", 3)).await;
                    next_msg(&mut rx).await
                });
                ws.on_msg(update, cx);
                assert_eq!(ws.location(), Some(c));
                rt.block_on(quiet(&mut peer));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn other_session_go_invalidates_back_before_its_tab_read_answers() {
    with_test_workspace(
        module_path!(),
        "other_session_go_invalidates_back_before_its_tab_read_answers",
        |handle, app| {
            let rt = runtime();
            let (ctl, _, mut peer) = rt.block_on(test_control_peer());
            handle
                .update(app, |ws, window, cx| {
                    let (mut worker, mut rx) = install(ws, &rt, &ctl);
                    ws.command_in(Command::NavigateBack, window, cx);
                    let mut back = next_step(&mut worker);
                    ws.run_tab_action("other".into(), "chosen".into(), crate::tab_menu::Item::Go, window, cx);
                    let read = rt.block_on(request(&mut peer, "session.view", json!({"session_id":"other"})));
                    assert!(!back.is_live(), "Go must supersede Back before the peer answers");
                    let (shown, mut receipt) = oneshot::channel();
                    ws.on_msg(
                        Msg::NavigateFinished(
                            back.stamp,
                            Update::View {
                                target: place("previous", "t1", "b"),
                                cursor: Some(12),
                                view: view("previous", "t1", "b", 2),
                                shown,
                            },
                        ),
                        cx,
                    );
                    assert!(receipt.try_recv().is_err());
                    rt.block_on(answer(&mut peer, read, view("other", "different", "d", 1)));
                    let msg = rt.block_on(next_msg(&mut rx));
                    ws.on_msg(msg, cx);
                    assert_eq!(ws.location(), Some(place("s", "t2", "c")));
                    assert!(!ws.can_navigate(true));
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn back_supersedes_a_new_tab_reply_in_another_session() {
    with_test_workspace(module_path!(), "back_supersedes_a_new_tab_reply_in_another_session", |handle, app| {
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) = install(ws, &rt, &ctl);
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                ws.new_tab_in("other".into(), cx);
                let older = ws.navigation;
                ws.command_in(Command::NavigateBack, window, cx);
                let step = next_step(&mut worker);
                land(ws, &step, place("s", "t1", "b"), 12, 2, cx);
                ws.on_msg(
                    Msg::NewTabIn {
                        control_id: ws.incarnation(),
                        connection: ctl.connection(),
                        navigation: older,
                        session: "other".into(),
                        result: Ok(Some("new".into())),
                    },
                    cx,
                );
                assert!(!ws.is_switching());
                assert!(ws.can_navigate(true));
            })
            .unwrap();
        ctl.close();
    });
}

#[tokio::test]
async fn rejected_handoff_leaves_completion_to_the_gui() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let target = place("s", "t1", "b");
    let (back, _keep) = job(ctl.connection(), place("s", "t2", "c"), Step::Reverse(None));
    tokio::join!(back.run(&gate, &tx), async {
        reply(&mut peer, "server.focus_history.reverse", json!({}), reverse_reply(12, &target)).await;
        reply(&mut peer, "session.view", json!({"session_id":"s"}), view("s", "t1", "b", 2)).await;
        drop(landed(&mut rx, &target, Some(12)).await);
    });
    assert!(rx.try_recv().is_err(), "the worker sent a second completion for one step");
    ctl.close();
}

#[::core::prelude::v1::test]
fn late_completion_cannot_consume_the_retry_after_a_gone_target() {
    with_test_workspace(
        module_path!(),
        "late_completion_cannot_consume_the_retry_after_a_gone_target",
        |handle, app| {
            let rt = runtime();
            let (ctl, _, _peer) = rt.block_on(test_control_peer());
            handle
                .update(app, |ws, window, cx| {
                    let (mut worker, _) = install(ws, &rt, &ctl);
                    ws.command_in(Command::NavigateBack, window, cx);
                    let first = next_step(&mut worker);
                    let (shown, _) = oneshot::channel();
                    ws.on_msg(
                        Msg::NavigateFinished(
                            first.stamp,
                            Update::View {
                                target: place("s", "t1", "gone"),
                                cursor: Some(12),
                                view: view("s", "t2", "c", 2),
                                shown,
                            },
                        ),
                        cx,
                    );
                    let next = next_step(&mut worker);
                    assert_eq!(next.step, Step::Reverse(Some(12)));
                    assert_eq!(next.stamp.ticket, first.stamp.ticket);
                    ws.on_msg(Msg::NavigateFinished(first.stamp, Update::Skipped(Some(12))), cx);
                    land(ws, &next, place("s", "t1", "a"), 11, 3, cx);
                    assert!(ws.can_navigate(true));
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[tokio::test]
async fn a_cached_target_in_a_session_with_null_windows_is_skipped() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (forward, _keep) = job(ctl.connection(), place("s", "t2", "c"), Step::Replay(place("other", "t1", "gone")));
    tokio::join!(forward.run(&gate, &tx), async {
        reply(
            &mut peer,
            "session.attach",
            json!({"session_id":"other"}),
            json!({"view":{"session_id":"other", "revision":2, "windows":null}}),
        )
        .await;
        reply(&mut peer, "session.detach", json!({"session_id":"other"}), json!({})).await;
        assert!(matches!(update(&mut rx).await, Update::Skipped(None)));
    });
    ctl.close();
}

#[::core::prelude::v1::test]
fn empty_first_back_does_not_seed_the_next_walk() {
    with_test_workspace(module_path!(), "empty_first_back_does_not_seed_the_next_walk", |handle, app| {
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) = install(ws, &rt, &ctl);
                ws.command_in(Command::NavigateBack, window, cx);
                let empty = next_step(&mut worker);
                ws.on_msg(Msg::NavigateFinished(empty.stamp, Update::Empty), cx);
                ws.on_view(view("s", "t1", "b", 2));
                ws.command_in(Command::NavigateBack, window, cx);
                let back = next_step(&mut worker);
                land(ws, &back, place("s", "t2", "c"), 12, 3, cx);
                ws.command_in(Command::NavigateForward, window, cx);
                assert_eq!(next_step(&mut worker).step, Step::Replay(place("s", "t1", "b")));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn back_requires_confirmed_recovery_not_just_a_view() {
    with_test_workspace(module_path!(), "back_requires_confirmed_recovery_not_just_a_view", |handle, app| {
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) =
                    install_at(ws, &rt, &ctl, view("s", "t2", "c", 1), DirectAttachment::AwaitingRecovery);
                ws.start_receipt(ws.receipt_destination(window.window_handle().window_id(), cx.entity_id()), cx)
                    .unwrap();
                let attempt = AttemptKey::Recovery { connection: ctl.connection(), control_id: ws.incarnation() };
                for lease in [ShownLease::NeedsAttach, ShownLease::Unanswered] {
                    ws.connection_receipt.start_attempt(attempt);
                    ws.on_msg(
                        Msg::RecoveredView {
                            control_id: ws.incarnation(),
                            attach_outcome: None,
                            connection: ctl.connection(),
                            session: "s".into(),
                            lease,
                            restoring: false,
                            view: Ok(view("s", "t2", "c", 2)),
                        },
                        cx,
                    );
                    assert!(!ws.can_navigate(false));
                    ws.command_in(Command::NavigateBack, window, cx);
                    assert!(worker.try_recv().is_err());
                }
                ws.connection_receipt.start_attempt(attempt);
                ws.on_msg(
                    Msg::RecoveredView {
                        control_id: ws.incarnation(),
                        attach_outcome: None,
                        connection: ctl.connection(),
                        session: "s".into(),
                        lease: ShownLease::Confirmed,
                        restoring: false,
                        view: Err("confirmed attachment; read failed".into()),
                    },
                    cx,
                );
                assert!(ws.can_navigate(false));
                let text = ws.copy_receipt().unwrap();
                let rows: Vec<_> = text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect();
                assert_eq!(
                    rows,
                    [
                        "connected C1",
                        "A1 recovery start",
                        "A1 lease unconfirmed",
                        "A1 view installed",
                        "A2 recovery start",
                        "A2 lease unconfirmed",
                        "A2 view installed",
                        "A3 recovery start",
                        "A3 lease confirmed",
                        "A3 view unavailable",
                    ]
                );
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn fallback_after_destroy_cancels_back_but_keeps_surviving_forward() {
    with_test_workspace(
        module_path!(),
        "fallback_after_destroy_cancels_back_but_keeps_surviving_forward",
        |handle, app| {
            use crate::workspace::creation_tests::{answer, request};

            let rt = runtime();
            let (ctl, _, mut peer) = rt.block_on(test_control_peer());
            handle
                .update(app, |ws, window, cx| {
                    let (mut worker, mut rx) = install(ws, &rt, &ctl);
                    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                    ws.command_in(Command::NavigateBack, window, cx);
                    let back = next_step(&mut worker);
                    land(ws, &back, place("other", "t1", "x"), 12, 2, cx);
                    assert!(ws.can_navigate(true));
                    ws.command_in(Command::NavigateBack, window, cx);
                    let mut held = next_step(&mut worker);
                    ws.sessions.load(
                        vec![session::SessionEntry { id: "s".into(), label: "Survivor".into() }],
                        1,
                        ws.sessions.epoch(),
                    );
                    ws.on_server_event(
                        2,
                        &json!({"type":"session_destroyed", "payload":{"session_id":"other"}}),
                        (ctl.connection(), std::time::Instant::now(), window),
                        cx,
                    );
                    assert!(!held.is_live());
                    let probed = rt.block_on(async {
                        let rpc = tokio::time::timeout(Duration::from_secs(2), request(&mut peer)).await.unwrap();
                        assert_eq!(rpc["method"], "session.view");
                        assert_eq!(rpc["payload"], json!({"session_id":"other"}));
                        answer(
                            &mut peer,
                            &rpc,
                            json!({"error":{"code":"session_not_found","message":"fixture session gone"}}),
                        )
                        .await;
                        next_msg(&mut rx).await
                    });
                    assert!(matches!(&probed, Msg::Probed { session, gone: true, .. } if session == "other"));
                    ws.on_msg(probed, cx);
                    let (shown, _receipt) = oneshot::channel();
                    ws.on_msg(
                        Msg::Switched {
                            control_id: ws.incarnation(),
                            attach_outcome: None,
                            connection: ctl.connection(),
                            seq: ws.switches.attempt.unwrap(),
                            session_id: "s".into(),
                            view: view("s", "t1", "b", 3),
                            exact: None,
                            shown,
                        },
                        cx,
                    );
                    assert!(ws.can_navigate(true));
                    ws.command_in(Command::NavigateForward, window, cx);
                    assert_eq!(next_step(&mut worker).step, Step::Replay(place("s", "t2", "c")));
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn minimizing_no_floats_keeps_forward() {
    with_test_workspace(module_path!(), "minimizing_no_floats_keeps_forward", |handle, app| {
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) = install(ws, &rt, &ctl);
                ws.command_in(Command::NavigateBack, window, cx);
                let back = next_step(&mut worker);
                land(ws, &back, place("s", "t1", "b"), 12, 2, cx);
                let before = ws.navigation;
                ws.command_in(Command::MinimizeFloats, window, cx);
                assert_eq!(ws.navigation, before);
                assert!(ws.can_navigate(true));
                assert!(worker.try_recv().is_err());
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn clicking_the_focused_pane_cancels_a_pending_back() {
    with_test_workspace(module_path!(), "clicking_the_focused_pane_cancels_a_pending_back", |handle, app| {
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) = install(ws, &rt, &ctl);
                ws.command_in(Command::NavigateBack, window, cx);
                let mut pending = next_step(&mut worker);
                ws.focus_pane("c", cx);
                assert!(!pending.is_live(), "the focused pane is a deliberate choice too");
                assert!(worker.try_recv().is_err(), "selecting the same pane needs no focus RPC");
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn ignored_session_creation_does_not_supersede_the_pending_creation() {
    with_test_workspace(
        module_path!(),
        "ignored_session_creation_does_not_supersede_the_pending_creation",
        |handle, app| {
            let rt = runtime();
            let (ctl, _, _peer) = rt.block_on(test_control_peer());
            handle
                .update(app, |ws, window, cx| {
                    let _fixture = install(ws, &rt, &ctl);
                    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                    ws.command_in(Command::NewSession, window, cx);
                    let ticket = ws.navigation;
                    let switch = ws.switches.attempt.unwrap();
                    ws.command_in(Command::NewSession, window, cx);
                    ws.create_session("Ignored".into());
                    assert_eq!(ws.navigation, ticket);
                    assert_eq!(ws.switches.attempt, Some(switch));
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn remote_session_choice_supersedes_back() {
    with_test_workspace(module_path!(), "remote_session_choice_supersedes_back", |handle, app| {
        let rt = runtime();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (mut worker, _) = install(ws, &rt, &ctl);
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                ws.command_in(Command::NavigateBack, window, cx);
                let mut held = next_step(&mut worker);
                ws.perform(
                    crate::remote::Plan::Command { command: Command::SelectSession("other".into(), None), block: None },
                    window,
                    cx,
                )
                .unwrap();
                assert!(!held.is_live());
                assert!(ws.is_switching());
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn tab_number_targets_the_current_session_after_a_switch_is_cancelled() {
    with_test_workspace(
        module_path!(),
        "tab_number_targets_the_current_session_after_a_switch_is_cancelled",
        |handle, app| {
            let rt = runtime();
            let (ctl, _, _peer) = rt.block_on(test_control_peer());
            handle
                .update(app, |ws, window, cx| {
                    let mut snapshot = view("s", "t2", "c", 1);
                    snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({"block_id":"d"}));
                    snapshot["windows"].as_array_mut().unwrap().push(view("s", "t1", "b", 1)["windows"][0].clone());
                    let _fixture = install_at(ws, &rt, &ctl, snapshot, DirectAttachment::Confirmed);
                    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                    ws.switch_to("other".into());
                    ws.focus_pane("d", cx);
                    assert!(
                        ws.switches.next.is_some(),
                        "focusing a pane in the shown session queues behind the old switch"
                    );
                    ws.command_in(Command::GoToTabNumber(2), window, cx);
                    assert!(ws.switches.tab.is_none());
                    let Some((session, SessionTarget::Show(Some(crate::anything::Aim::Tab(tab))))) = &ws.switches.next
                    else {
                        panic!("expected a concrete tab resolved from the shown order");
                    };
                    assert_eq!((session.as_str(), tab.as_str()), ("s", "t1"));
                })
                .unwrap();
            ctl.close();
        },
    );
}

async fn answer_pick(peer: &mut TestPeer, session: &str, error: Option<&str>) {
    if session != "s" {
        let attached = json!({"view": view(session, "chosen", "y", 1)});
        reply(peer, "session.attach", json!({"session_id":session}), attached).await;
    }
    let request = request(peer, "session.focus_window", json!({"session_id":session,"window_id":"chosen"})).await;
    match error {
        Some(code) => {
            let response = json!({"type":"response", "id":request["id"], "seq":0,
                "error":{"code":code, "message":"fixture refusal"}});
            peer.send(Message::text(response.to_string())).await.unwrap();
        }
        None => answer(peer, request, json!({})).await,
    }
}

#[::core::prelude::v1::test]
fn anything_tab_reports_absence_only_after_confirmation() {
    with_test_workspace(module_path!(), "anything_tab_reports_absence_only_after_confirmation", |handle, app| {
        let rt = runtime();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, _, cx| {
                let mut snapshot = view("s", "t2", "c", 1);
                snapshot["windows"].as_array_mut().unwrap().push(view("s", "chosen", "y", 1)["windows"][0].clone());
                let (_, mut rx) = install_at(ws, &rt, &ctl, snapshot, DirectAttachment::Confirmed);
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                for (session, code, present, notice) in [
                    ("s", Some("busy"), true, "Could not select that tab. Try again."),
                    ("s", Some("window_not_found"), false, "That tab has closed or moved."),
                    ("other", Some("window_not_found"), true, "Could not select that tab. Try again."),
                    ("other", Some("window_not_found"), false, "That tab has closed or moved."),
                    ("other", None, true, "Could not select that tab. Try again."),
                ] {
                    ws.go_to_place(session.into(), crate::anything::Aim::Tab("chosen".into()), cx);
                    let args = json!({"session_id":session});
                    let msg = rt.block_on(async {
                        answer_pick(&mut peer, session, code).await;
                        if code != Some("busy") {
                            let mut confirmed = view(session, "substitute", "x", 2);
                            if present {
                                let chosen = view(session, "chosen", "y", 1);
                                confirmed["windows"].as_array_mut().unwrap().push(chosen["windows"][0].clone());
                            }
                            reply(&mut peer, "session.view", args.clone(), confirmed).await;
                        }
                        next_msg(&mut rx).await
                    });
                    ws.on_msg(msg, cx);
                    assert_eq!(ws.location(), Some(place("s", "t2", "c")));
                    assert!(!ws.is_switching());
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), notice);
                    rt.block_on(async {
                        if session != "s" {
                            reply(&mut peer, "session.detach", args, json!({})).await;
                            assert!(matches!(next_msg(&mut rx).await, Msg::SwitchFailed { error: None, .. }));
                        }
                        quiet(&mut peer).await;
                    });
                }
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn anything_tab_does_not_take_over_restore() {
    with_test_workspace(module_path!(), "anything_tab_does_not_take_over_restore", |handle, app| {
        handle
            .update(app, |ws, window, cx| {
                assert!(install_test_switch(ws, "s", view("s", "chosen", "y", 1), cx));
                destroy_test_shown(ws, window, cx);
                ws.displayed.begin_same_id_attach("s", 1);
                ws.switches.reconnect();
                assert_eq!(ws.displayed.restore_on_back(2), (true, false));
                ws.switches.attempt = Some(7);
                let navigation = ws.navigation;
                ws.go_to_anything_tab("s".into(), "chosen".into(), cx);
                assert_eq!(ws.navigation, navigation);
                assert_eq!(ws.switches.attempt, Some(7));
                assert!(ws.switches.next.is_none());
                assert!(ws.was_destroyed());
                assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Could not select that tab. Try again.");
                assert_eq!(
                    ws.displayed.recover_current(2, true, crate::attachments::ShownLease::Confirmed, true),
                    Ok(crate::workspace::RecoveredDisplay::Restored),
                );
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn anything_tab_confirms_after_two_unrelated_changes() {
    with_test_workspace(module_path!(), "anything_tab_confirms_after_two_unrelated_changes", |handle, app| {
        let rt = runtime();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let (_, mut rx) = install(ws, &rt, &ctl);
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                // An in-flight sidebar refresh coalesces these notifications separately from the exact-tab read.
                assert!(ws.sidebar_state.schedule_refresh("other", u64::MAX));
                ws.go_to_anything_tab("other".into(), "chosen".into(), cx);
                let args = json!({"session_id":"other"});
                rt.block_on(answer_pick(&mut peer, "other", None));
                for revision in 2..=4 {
                    let msg = rt.block_on(async {
                        reply(&mut peer, "session.view", args.clone(), view("other", "chosen", "y", revision)).await;
                        next_msg(&mut rx).await
                    });
                    ws.on_server_event(
                        revision,
                        &json!({"type":"session_event", "payload":{"session_id":"other", "event":{
                            "type":"session_view_changed", "payload":{"revision": (revision + 1).min(4)}
                        }}}),
                        (ctl.connection(), std::time::Instant::now(), window),
                        cx,
                    );
                    ws.on_msg(msg, cx);
                    assert_eq!(ws.shown_id(), if revision < 4 { "s" } else { "other" });
                }
                assert!(!ws.is_switching());
                assert_eq!(ws.location(), Some(place("other", "chosen", "y")));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn cancelled_session_switch_does_not_claim_a_held_session() {
    with_test_workspace(module_path!(), "cancelled_session_switch_does_not_claim_a_held_session", |handle, app| {
        let rt = runtime();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, _, cx| {
                let (_worker, mut rx) = install(ws, &rt, &ctl);
                let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
                let _hold = rt.block_on(async {
                    gate.begin(ctl.connection()).await.unwrap().keep_for_forward("other", "dial".into())
                });
                ws.attachments = Some(gate);
                ws.switch_to("other".into());
                let attach = rt.block_on(request(&mut peer, "session.attach", json!({"session_id":"other"})));
                ws.focus_pane("c", cx);
                let handoff = rt.block_on(async {
                    answer(&mut peer, attach, json!({"view":view("other", "t1", "x", 2)})).await;
                    tokio::select! {
                        msg = next_msg(&mut rx) => msg,
                        frame = peer.next() => panic!("unexpected frame before acceptance: {frame:?}"),
                    }
                });
                assert!(matches!(handoff, Msg::Switched { .. }));
                ws.on_msg(handoff, cx);
                assert_eq!(ws.location(), Some(place("s", "t2", "c")));
                rt.block_on(quiet(&mut peer));
            })
            .unwrap();
        ctl.close();
    });
}

#[tokio::test]
async fn restoring_the_shown_session_does_not_retake_ownership() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let restored = async {
        let mut tx = gate.begin(ctl.connection()).await.unwrap();
        assert_eq!(tx.attach_without_ownership("s").await.unwrap()["session_id"], "s");
        tx.shown("s").await;
    };
    tokio::join!(restored, async {
        reply(&mut peer, "session.attach", json!({"session_id":"s"}), json!({"view":view("s", "t1", "a", 2)})).await;
        quiet(&mut peer).await;
    });
    ctl.close();
}

#[tokio::test]
async fn cancelled_back_attach_does_not_claim_a_held_session() {
    let (ctl, _, mut peer) = test_control_peer().await;
    let gate = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let hold = gate.begin(ctl.connection()).await.unwrap().keep_for_forward("other", "dial".into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let target = place("other", "t1", "x");
    let (back, keep) = job(ctl.connection(), place("s", "t2", "c"), Step::Reverse(None));
    tokio::join!(back.run(&gate, &tx), async {
        reply(&mut peer, "server.focus_history.reverse", json!({}), reverse_reply(12, &target)).await;
        let attach = request(&mut peer, "session.attach", json!({"session_id":"other"})).await;
        drop(keep);
        answer(&mut peer, attach, json!({"view":view("other", "t1", "x", 2)})).await;
        quiet(&mut peer).await;
    });
    assert!(rx.try_recv().is_err());
    ctl.close();
    drop(hold);
}
