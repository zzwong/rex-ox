use super::*;
use crate::workspace::{
    creation_tests::request as read_rpc,
    tests::{focused_pane_view, install_test_terminal_control, show_test_snapshot},
};

#[::core::prelude::v1::test]
fn front_tab_move_does_not_send_keys_to_the_sources_new_focus() {
    typed_during_transfer("front_tab_move_does_not_send_keys_to_the_sources_new_focus", false);
}

#[::core::prelude::v1::test]
fn front_tab_move_replays_keys_to_the_painted_destination() {
    typed_during_transfer("front_tab_move_replays_keys_to_the_painted_destination", true);
}

async fn read_key(peer: &mut TestPeer) -> Value {
    loop {
        let rpc = read_rpc(peer).await;
        if rpc["method"] == "client.key" {
            return rpc;
        }
        send(peer, json!({"type":"response", "id":rpc["id"], "seq":0, "payload":{}})).await;
    }
}

fn typed_during_transfer(name: &str, confirmed: bool) {
    with_test_workspace(module_path!(), name, move |handle, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, _, cx| {
                install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| ());
                let source = ws.shown_id().to_owned();
                let mut view = focused_pane_view(session::SHELL_FLAVOR);
                view["session_id"] = json!(source);
                view["revision"] = json!(2);
                view["windows"][0]["layers"][0]["kind"] = json!("tiled");
                view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b1"});
                view["windows"].as_array_mut().unwrap().push(json!({"window_id":"other"}));
                show_test_snapshot(ws, view.clone());
                ws.terminals.install_test_follower("b1");
                assert!(ws.displayed.painted(Some("b1".into())).is_none());
                load_sessions(ws, &[&source, "d"]);
                let attachments = Attachments::new(ctl.clone(), ctl.connection(), source.clone());
                ws.attachments = Some(attachments.clone());
                let (queue, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(queue);
                let (tx, mut replies) = mpsc::unbounded_channel();
                ws.send_adjacent_tab_move(true, cx).unwrap();
                let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("move was not queued") };
                rt.block_on(async {
                    tokio::join!(job.run(&attachments, &tx, ws.incarnation()), async {
                        let id = request(&mut peer, "session.view", json!({"session_id":source})).await;
                        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":view})).await;
                        let id = request(
                            &mut peer,
                            "session.transfer_window",
                            json!({
                                "session_id":source, "window_id":"w1", "to_session_id":"d", "focus":false
                            }),
                        )
                        .await;
                        // Rex has applied the transfer; it would route an unaddressed key to the other tab.
                        ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
                        assert!(
                            tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err(),
                            "key sent while the transfer was unanswered"
                        );
                        let payload = if confirmed { json!({"revision":3, "to_revision":5}) } else { json!({}) };
                        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":payload})).await;
                    });
                });
                ws.on_msg(replies.try_recv().unwrap(), cx);
                if !confirmed {
                    assert!(ws.toast.as_ref().unwrap().text.contains(NOT_CONFIRMED));
                    ws.send_key(rex_core::keys::RexKey::typed('z'), cx);
                    let key = rt
                        .block_on(async { tokio::time::timeout(Duration::from_secs(2), read_key(&mut peer)).await })
                        .unwrap();
                    assert_eq!(key["payload"]["session_id"], source);
                    assert_eq!(key["payload"]["block_id"], "b1", "readback is still outstanding");
                    assert_eq!(key["payload"]["key"]["text"], "z", "the held key was not discarded");
                    return;
                }
                let mut view = focused_pane_view(session::SHELL_FLAVOR);
                view["session_id"] = json!("d");
                view["revision"] = json!(5);
                view["windows"][0]["layers"][0]["kind"] = json!("tiled");
                view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b1"});
                let (shown, mut handoff) = oneshot::channel();
                ws.on_msg(
                    Msg::Switched {
                        control_id: ws.incarnation(),
                        connection: ctl.connection(),
                        seq: ws.switches.attempt.unwrap(),
                        session_id: "d".into(),
                        view,
                        exact: None,
                        shown,
                        attach_outcome: None,
                    },
                    cx,
                );
                assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(_))));
                ws.terminals.install_test_follower("b1");
                assert_eq!(ws.chosen_pane(), Some("b1"));
                ws.send_key(rex_core::keys::RexKey::typed('y'), cx);
                let early =
                    rt.block_on(async { tokio::time::timeout(Duration::from_millis(70), read_key(&mut peer)).await });
                assert!(early.is_err(), "sent before paint: {early:?}");
                let frame = ws.displayed.painted(Some("b1".into())).unwrap();
                ws.displayed.finish_focus_frame(frame);
                ws.finish_tab_move_keys(cx);
                for text in ["x", "y"] {
                    let key = rt
                        .block_on(async { tokio::time::timeout(Duration::from_secs(2), read_key(&mut peer)).await })
                        .unwrap();
                    assert_eq!(key["payload"]["session_id"], "d");
                    assert_eq!(key["payload"]["block_id"], "b1");
                    assert_eq!(key["payload"]["key"]["text"], text);
                    rt.block_on(send(&mut peer, json!({"type":"response", "id":key["id"], "seq":0, "payload":{}})));
                }
            })
            .unwrap();
        ctl.close();
    });
}
