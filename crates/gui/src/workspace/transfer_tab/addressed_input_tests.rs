use super::*;
use crate::workspace::{
    creation_tests::request as read_rpc,
    tests::{
        connect_test_peer, focused_pane_view, install_test_terminal_control, reconnect_test_peer, show_test_snapshot,
    },
};
use rex_core::keys::RexKey;

fn picker(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let (scope, tab) = ws.tab_session_picker_target(Some("w1")).unwrap();
    ws.move_tab_to_chosen_session(scope, tab.to_owned(), "d".into(), cx);
}

#[::core::prelude::v1::test]
fn picker_refuses_keys_until_the_front_tab_move_is_answered() {
    front_tab_input(
        module_path!(),
        "picker_refuses_keys_until_the_front_tab_move_is_answered",
        picker,
        Land::Destination,
    );
}

#[::core::prelude::v1::test]
fn unconfirmed_front_tab_move_addresses_the_visible_pane() {
    front_tab_input(module_path!(), "unconfirmed_front_tab_move_addresses_the_visible_pane", picker, Land::Unconfirmed);
}

#[::core::prelude::v1::test]
fn lost_front_tab_move_reply_addresses_the_visible_pane_after_resume() {
    front_tab_input(
        module_path!(),
        "lost_front_tab_move_reply_addresses_the_visible_pane_after_resume",
        picker,
        Land::Resume,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Land {
    Destination,
    Unconfirmed,
    Resume,
}

fn pane_view(session: &str, revision: u64) -> Value {
    let mut view = focused_pane_view(session::SHELL_FLAVOR);
    view["session_id"] = json!(session);
    view["revision"] = json!(revision);
    view["windows"][0]["layers"][0]["kind"] = json!("tiled");
    view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b1"});
    view
}

pub(super) fn front_tab_input(
    module: &str,
    name: &str,
    trigger: fn(&mut Workspace, &mut Context<Workspace>),
    land: Land,
) {
    with_test_workspace(module, name, move |handle, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (listener, ctl, mut events, peer) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (ctl, events, peer) = connect_test_peer(&listener).await;
            (listener, ctl, events, peer)
        });
        let mut peer = Some(peer);
        handle
            .update(app, |ws, window, cx| {
                install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| ());
                let source = ws.shown_id().to_owned();
                let mut view = pane_view(&source, 2);
                view["windows"].as_array_mut().unwrap().push(json!({"window_id":"other"}));
                show_test_snapshot(ws, view.clone());
                ws.terminals.install_test_follower("b1");
                let _ = ws.displayed.painted(Some("b1".into()));
                load_sessions(ws, &[&source, "d"]);
                let attachments = Attachments::new(ctl.clone(), ctl.connection(), source.clone());
                ws.attachments = Some(attachments.clone());
                let (queue, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(queue);
                let (tx, mut replies) = mpsc::unbounded_channel();
                trigger(ws, cx);
                let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("move was not queued") };
                rt.block_on(async {
                    tokio::join!(job.run(&attachments, &tx, ws.incarnation()), async {
                        let socket = peer.as_mut().unwrap();
                        let id = request(socket, "session.view", json!({"session_id":source})).await;
                        send(socket, json!({"type":"response", "id":id, "seq":0, "payload":view})).await;
                        let rpc = read_rpc(socket).await;
                        assert_eq!(rpc["method"], "session.transfer_window");
                        assert_eq!(rpc["payload"]["window_id"], "w1");
                        assert_eq!(rpc["payload"]["to_session_id"], "d");
                        // Rex has moved the tab and now focuses the remaining tab.
                        ws.send_key(RexKey::typed('x'), cx);
                        assert!(tokio::time::timeout(Duration::from_millis(70), socket.next()).await.is_err());
                        assert_eq!(
                            ws.toast.as_ref().unwrap().text.as_ref(),
                            "Input wasn’t sent while switching sessions."
                        );
                        assert!(ws.main_stage_requires_address());
                        if land == Land::Resume {
                            drop(peer.take());
                        } else {
                            let payload = if land == Land::Destination {
                                json!({"revision":3,"to_revision":5})
                            } else {
                                json!({})
                            };
                            send(socket, json!({"type":"response", "id":rpc["id"], "seq":0, "payload":payload})).await;
                        }
                    });
                });
                if land == Land::Resume {
                    let lost = rt.block_on(events.recv()).unwrap();
                    assert!(matches!(lost, control::Event::Lost(_)));
                    ws.on_event(lost, window, cx);
                    peer = Some(rt.block_on(reconnect_test_peer(&listener, &ctl, true)));
                    ws.on_event(control::Event::Back { connection: ctl.connection(), resumed: true }, window, cx);
                    assert!(ws.main_stage_requires_address());
                    ws.on_msg(
                        Msg::RecoveredView {
                            control_id: ws.incarnation(),
                            connection: ctl.connection(),
                            session: source.clone(),
                            lease: crate::attachments::ShownLease::Confirmed,
                            restoring: false,
                            view: Ok(view.clone()),
                            attach_outcome: None,
                        },
                        cx,
                    );
                }
                ws.on_msg(replies.try_recv().unwrap(), cx);
                let destination = land == Land::Destination;
                if destination {
                    land_view(ws, "d", pane_view("d", 5), cx);
                }
                assert_eq!(ws.main_stage_requires_address(), !destination);
                ws.terminals.install_test_follower("b1");
                ws.send_key(RexKey::typed('z'), cx);
                let socket = peer.as_mut().unwrap();
                let key = rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(2), async {
                        loop {
                            let rpc = read_rpc(socket).await;
                            if rpc["method"] == "client.key" {
                                break rpc;
                            }
                            send(socket, json!({"type":"response","id":rpc["id"],"seq":0,"payload":{}})).await;
                        }
                    })
                    .await
                    .unwrap()
                });
                assert_eq!(key["payload"]["session_id"], if destination { "d" } else { &source });
                assert_eq!(key["payload"]["block_id"].as_str(), (!destination).then_some("b1"));
                assert_eq!(key["payload"]["key"]["text"], "z");
                if !destination {
                    ws.switch_to_tab("d".into(), None);
                    land_view(ws, "d", pane_view("d", 5), cx);
                    assert!(!ws.main_stage_requires_address());
                }
            })
            .unwrap();
        ctl.close();
    });
}

fn land_view(ws: &mut Workspace, session: &str, view: Value, cx: &mut Context<Workspace>) {
    let (shown, mut handoff) = oneshot::channel();
    ws.on_msg(
        Msg::Switched {
            control_id: ws.incarnation(),
            connection: ws.accepted_epoch(),
            seq: ws.switches.attempt.unwrap(),
            session_id: session.into(),
            view,
            exact: None,
            shown,
            attach_outcome: None,
        },
        cx,
    );
    assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(_))));
    if let Some(frame) = ws.displayed.painted(Some("b1".into())) {
        ws.displayed.finish_focus_frame(frame);
    }
}
