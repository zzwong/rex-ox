use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::settings::Settings;

async fn buffer_question(ctl: &Control, peer: &mut TestPeer, id: &str) {
    let (answer, ()) = tokio::join!(ctl.call("fixture.barrier", Value::Null), async {
        let request = peer.next().await.unwrap().unwrap().into_text().unwrap();
        let request: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(request["method"], "fixture.barrier");
        for payload in [
            json!({"type":"event", "seq":1, "payload":{"type":"client_prompt_requested", "payload":{
                "call_id":id,"prompt":{"kind":"input"}
            }}}),
            json!({"type":"response", "id":request["id"], "payload":null}),
        ] {
            peer.send(Message::text(payload.to_string())).await.unwrap();
        }
    });
    // The reader dispatched the event before it resolved this call. GPUI has not polled the pump yet.
    answer.unwrap();
}

async fn replies_before_marker(peer: &mut TestPeer, marker: Option<&str>) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut replies = Vec::new();
        while let Some(message) = peer.next().await {
            let message = message.unwrap();
            if message.is_close() {
                break;
            }
            if let Message::Text(text) = message {
                let request: Value = serde_json::from_str(&text).unwrap();
                if request["method"] == "client.reply" {
                    replies.push(request["payload"].clone());
                } else if marker.is_some_and(|method| request["method"] == method) {
                    return replies;
                }
            }
        }
        assert!(marker.is_none(), "peer closed before marker");
        replies
    })
    .await
    .expect("peer did not reach the barrier")
}

#[::core::prelude::v1::test]
fn same_host_session_switch_keeps_the_shown_question_and_focus() {
    with_test_workspace_then(
        module_path!(),
        "same_host_session_switch_keeps_the_shown_question_and_focus",
        true,
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, mut peer) = rt.block_on(test_control_peer());
            workspace
                .update(cx, |ws, _, cx| {
                    ws.rt = rt.handle().clone();
                    crate::workspace::tests::mark_test_attached(ws);
                    crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                    ws.pump_events(events, cx);
                })
                .unwrap();
            rt.block_on(buffer_question(&ctl, &mut peer, "shown"));
            move |cx| {
                let question_focus = workspace
                    .update(cx, |ws, window, cx| {
                        ws.settle_prompts(window, cx);
                        if !ws.has_script_question_card() {
                            ws.open_waiting_question(window, cx);
                        }
                        assert!(ws.has_script_question_card());
                        let question_focus = window.focused(cx).expect("focused question input");
                        assert!(!ws.surface.focus.is_focused(window));
                        ws.switches.attempt = Some(1);
                        let (shown, _) = oneshot::channel();
                        ws.on_msg(
                            Msg::Switched {
                                control_id: ws.incarnation(),
                                attach_outcome: None,
                                connection: ctl.connection(),
                                seq: 1,
                                session_id: "other-session".into(),
                                view: json!({}),
                                exact: None,
                                shown,
                            },
                            cx,
                        );
                        assert!(ws.has_script_question_card());
                        question_focus
                    })
                    .unwrap();
                ctl.send("fixture.switch", Value::Null);
                assert!(rt.block_on(replies_before_marker(&mut peer, Some("fixture.switch"))).is_empty());
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    assert!(question_focus.is_focused(window));
                })
                .unwrap();
                workspace.update(cx, |ws, window, cx| ws.dismiss_palette(window, cx)).unwrap();
                ctl.send("fixture.after", Value::Null);
                assert_eq!(
                    rt.block_on(replies_before_marker(&mut peer, Some("fixture.after"))),
                    vec![rex_core::prompt::reply("shown", &rex_core::prompt::Answer::Cancelled),]
                );
            }
        },
    );
}

#[::core::prelude::v1::test]
fn buffered_question_does_not_follow_the_window_to_another_host() {
    with_test_workspace_then(
        module_path!(),
        "buffered_question_does_not_follow_the_window_to_another_host",
        true,
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (a, b) = rt.block_on(async {
                let a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                (a, b)
            });
            let endpoint = |listener: &tokio::net::TcpListener| format!("http://{}", listener.local_addr().unwrap());
            let (a_addr, b_addr) = (endpoint(&a), endpoint(&b));
            let ((a_ctl, a_events, mut a_peer), (b_ctl, b_events, mut b_peer)) =
                rt.block_on(async { tokio::join!(connect_test_peer(&a), connect_test_peer(&b)) });
            assert_eq!(a_ctl.connection(), b_ctl.connection());
            let settings_path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
            std::fs::write(
                &settings_path,
                json!({"script_questions_version":1, "local_allow_script_questions":false,
                    "remote_hosts":[{"id":"fixture-b","name":"Host B","address":b_addr}]})
                .to_string(),
            )
            .unwrap();
            workspace
                .update(cx, |_, window, cx| {
                    window.replace_root(cx, |window, cx| test_workspace_root_at(rt.handle(), &a_addr, window, cx));
                })
                .unwrap();
            let old_root = workspace.root(cx).unwrap();
            workspace
                .update(cx, |ws, _, cx| {
                    ws.local_server = a_addr;
                    ws.settings = Settings::load_from_path(&settings_path);
                    ws.rt = rt.handle().clone();
                    crate::workspace::tests::mark_test_attached(ws);
                    crate::workspace::tests::bootstrap_test_control(ws, a_ctl.clone(), a_ctl.connection());
                    ws.pump_events(a_events, cx);

                    rt.block_on(async {
                        tokio::join!(
                            buffer_question(&a_ctl, &mut a_peer, "old-host"),
                            buffer_question(&b_ctl, &mut b_peer, "new-host")
                        );
                    });
                    ws.switches.host = Some(PendingHostSwitch {
                        seq: 1,
                        address: b_addr.clone(),
                        remote_control_host: ws.settings.remote_control_source(&ws.local_server, &b_addr),
                        target: session::HostTarget::Default,
                        intent: SwitchIntent::Chosen,
                        handle: rt.spawn(std::future::pending()),
                        sidebar_close: None,
                        notification_raise: None,
                    });
                    ws.on_msg(
                        Msg::HostSwitchReady {
                            folder_notice: None,
                            attach_outcome: None,
                            seq: 1,
                            host_name: "Host B".into(),
                            attached: session::AttachedHost {
                                server: b_addr.clone(),
                                instance_id: None,
                                connection: b_ctl.connection(),
                                ctl: b_ctl.clone(),
                                events: b_events,
                                session_id: "fixture-b".into(),
                                view: json!({}),
                                sessions: Vec::new(),
                                seq: 0,
                            },
                            list_at: Instant::now(),
                        },
                        cx,
                    );
                })
                .unwrap();
            move |cx| {
                assert_ne!(workspace.root(cx).unwrap(), old_root, "the window must have switched hosts");
                workspace
                    .update(cx, |ws, _, cx| {
                        assert_eq!(ws.endpoint(), b_addr);
                        assert_eq!(ws.incarnation(), 1, "the two controls reuse the incarnation as well");
                        ws.on_msg(Msg::Status("The action got unsupported".into()), cx);
                        assert!(ws.question_notices.toast.as_ref().is_some_and(|toast| toast.question_grant.is_some()));
                    })
                    .unwrap();
                b_ctl.send("fixture.after", Value::Null);
                rt.block_on(async {
                    assert!(replies_before_marker(&mut a_peer, None).await.is_empty());
                    assert_eq!(
                        replies_before_marker(&mut b_peer, Some("fixture.after")).await,
                        vec![rex_core::prompt::decline("new-host", "script questions are not allowed from this host")],
                    );
                });
            }
        },
    );
}
