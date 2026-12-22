use super::{tests::*, *};
use crate::settings::Settings;
use futures::{SinkExt, StreamExt};
use rex_core::{server, tunnel};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

const SHORT: Duration = Duration::from_secs(4);

#[::core::prelude::v1::test]
fn a_live_session_switch_neither_sends_nor_holds_input_for_an_uncertain_destination() {
    let name = "a_live_session_switch_neither_sends_nor_holds_input_for_an_uncertain_destination";
    workspace_case(name, |ws, _, cx, rt, _, mut peer, _, _| {
        let source = ws.shown_id().to_owned();
        ws.switch_to("destination".into());
        let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "destination");

        ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
        assert!(ws.toast.take().unwrap().text.starts_with("Input wasn’t sent"));
        ws.switch_to("another".into());
        ws.queue_pane_paste(None, image_paste::PasteContent::Text("fixture".into()), cx);
        assert!(ws.toast.take().unwrap().text.starts_with("Input wasn’t sent"));
        assert!(ws.switches.reconnect_input.is_none());
        assert!(rt.block_on(timeout_request(&mut peer)).is_none());

        // Explicitly returning to the shown session restores input even
        // while its superseded attachment is waiting for a reply.
        ws.switch_to(source.clone());
        ws.send_key(rex_core::keys::RexKey::typed('y'), cx);
        let key = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["session_id"], source);
        assert_eq!(key["payload"]["key"]["text"], "y");
    });
}

#[::core::prelude::v1::test]
fn composition_from_a_pending_switch_cannot_commit_after_cancel_or_landing() {
    use gpui_kit::EntityInputHandler;

    let name = "composition_from_a_pending_switch_cannot_commit_after_cancel_or_landing";
    workspace_case(name, |ws, window, cx, rt, _, mut peer, _, _| {
        ws.switch_to("destination".into());
        let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(attach["method"], "session.attach");
        ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
        assert!(ws.surface.marked_text.is_some());
        assert!(ws.escape_session_switch(cx));
        assert!(ws.surface.marked_text.is_none());
        ws.replace_text_in_range(None, "é", window, cx);
        assert!(rt.block_on(timeout_request(&mut peer)).is_none());

        ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
        ws.replace_and_mark_text_in_range(None, "", None, window, cx);
        ws.reset_surface_for_switch(true);
        assert!(ws.surface.marked_text.is_none());
        ws.replace_text_in_range(None, "é", window, cx);
        assert!(rt.block_on(timeout_request(&mut peer)).is_none());
        ws.replace_text_in_range(None, "x", window, cx);
        let key = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(key["payload"]["key"]["text"], "x");
    });
}

#[::core::prelude::v1::test]
fn cancelling_a_tab_jump_before_attach_prevents_a_late_focus_request() {
    let name = "cancelling_a_tab_jump_before_attach_prevents_a_late_focus_request";
    workspace_case(name, |ws, _, cx, rt, _, mut peer, _, _| {
        ws.go_to_anything_tab("destination".into(), "tab".into(), cx);
        let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(attach["method"], "session.attach");
        assert!(ws.escape_session_switch(cx));
        rt.block_on(async {
            answer(
                &mut peer,
                &attach,
                json!({"payload":{"view":{
                    "session_id":"destination", "revision":3, "windows":[{"window_id":"tab"}]
                }}}),
            )
            .await;
            let detach = timeout(SHORT, request(&mut peer)).await.unwrap();
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "destination");
            answer(&mut peer, &detach, json!({"payload":{}})).await;
            assert!(timeout_request(&mut peer).await.is_none());
        });
    });
}

#[::core::prelude::v1::test]
fn a_refused_switch_discards_an_unfinished_composition() {
    use gpui_kit::EntityInputHandler;

    let name = "a_refused_switch_discards_an_unfinished_composition";
    workspace_case(name, |ws, window, cx, rt, _, mut peer, _, mut rx| {
        ws.switch_to("destination".into());
        let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(attach["method"], "session.attach");
        ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
        let private = "private.example.invalid /private/folder program-output";
        rt.block_on(answer(&mut peer, &attach, json!({"error":{"code":"busy","message":private}})));
        ws.on_msg(rt.block_on(message(&mut rx)), cx);
        let toast = ws.toast.as_ref().unwrap();
        assert!(toast.text.contains(private));
        assert!(toast.accessible_message.is_none());
        assert_eq!(ws.switch_result_notice(true, cx).unwrap().1, "Session switch failed");
        assert!(!ws.is_switching());
        assert!(ws.surface.marked_text.is_none());
        ws.replace_text_in_range(None, "é", window, cx);
        assert!(rt.block_on(timeout_request(&mut peer)).is_none());
    });
}

#[::core::prelude::v1::test]
fn background_creation_keeps_the_shown_terminal_writable() {
    workspace_case("background_creation_keeps_the_shown_terminal_writable", |ws, _, cx, rt, _, mut peer, _, _| {
        ws.spawn_session_switch(None, |_| std::future::pending());
        assert!(ws.is_switching());
        ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
        let key = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["session_id"], ws.shown_id());
        assert_eq!(key["payload"]["key"]["text"], "x");
    });
}

#[::core::prelude::v1::test]
fn switch_input_survives_a_lost_attach_reply_without_resending_unanswered_input() {
    let name = "switch_input_survives_a_lost_attach_reply_without_resending_unanswered_input";
    workspace_case(name, |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
        let session = ws.shown_id().to_owned();
        let tx = ws.msg_tx.clone();
        let (ordered, jobs) = ordered_queue::channel();
        ws.ordered_tx = Some(ordered);
        rt.spawn(run_ordered(
            jobs,
            ws.installed_control().cloned().unwrap(),
            ws.attachments.clone().unwrap(),
            tx.clone(),
            ws.incarnation(),
        ));
        let mut view = ws.snapshot().raw().clone();
        view["session_id"] = json!(session);
        view["revision"] = json!(2);
        ws.terminals.install_test_follower("b1");

        ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
        let unanswered = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(unanswered["payload"]["key"]["text"], "x");
        ws.switch_to("destination".into());
        let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "destination");
        drop(peer);
        let lost = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
        assert!(matches!(lost, control::Event::Lost(_)));
        ws.on_event(lost, window, cx);
        ws.send_key(rex_core::keys::RexKey::typed('j'), cx);
        ws.queue_pane_paste(None, image_paste::PasteContent::Text("paste".into()), cx);

        let mut peer = rt.block_on(accept_test_peer(&listener, true));
        let back = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
        ws.on_event(back, window, cx);
        let mut received = Vec::new();
        loop {
            let msg = rt.block_on(message_while_answering(&mut rx, &mut peer, |rpc| {
                let payload = &rpc["payload"];
                match rpc["method"].as_str().unwrap() {
                    "session.attach" => panic!("repeated the switch attach: {rpc}"),
                    "session.attach_all" => return restored_inventory(&session),
                    "session.view" => return json!({"payload": view}),
                    "client.key" => {
                        assert_eq!(payload["session_id"], session);
                        received.push(payload["key"]["text"].as_str().unwrap().to_owned());
                    }
                    "block.method" if payload["method"] == "write" => {
                        assert_eq!((&payload["session_id"], &payload["block_id"]), (&json!(session), &json!("b1")));
                        received.push(payload["args"]["data"].as_str().unwrap().to_owned());
                        tx.send(Msg::Note("received paste".into())).unwrap();
                    }
                    _ => {}
                }
                json!({"payload": {}})
            }));
            if matches!(&msg, Msg::Note(text) if text == "received paste") {
                break;
            }
            ws.on_msg(msg, cx);
        }
        assert_eq!(received, ["j", "paste"]);
        assert!(ws.switches.reconnect_input.is_none(), "the waiting input is still held");
        assert!(!ws.switch_input_waiting());
        // Activity hydration reads the session again on its own lane after a
        // reconnect, so the connection is not silent once the paste is answered.
        // Watch it for a repeat of the input or the attach, which is what the
        // switch must not do.
        rt.block_on(async {
            let _ = timeout(Duration::from_millis(150), async {
                loop {
                    let rpc = request(&mut peer).await;
                    let payload = &rpc["payload"];
                    assert_ne!(rpc["method"], "session.attach", "repeated the switch attach: {rpc}");
                    match rpc["method"].as_str().unwrap() {
                        "client.key" => panic!("sent the waiting input again: {rpc}"),
                        "block.method" if payload["method"] == "write" => {
                            panic!("wrote the waiting paste again: {rpc}")
                        }
                        _ => answer(&mut peer, &rpc, json!({"payload": {}})).await,
                    }
                }
            })
            .await;
        });
    });
}

#[::core::prelude::v1::test]
fn abandoning_switch_input_records_a_local_discard() {
    workspace_case("abandoning_switch_input_records_a_local_discard", |ws, window, cx, rt, _, mut peer, _, _| {
        let destination = ws.receipt_destination(window.window_handle().window_id(), cx.entity_id());
        ws.start_receipt(destination, cx).unwrap();
        ws.switches.reconnect_input = Some(Vec::new());
        ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
        ws.queue_pane_paste(None, image_paste::PasteContent::Text("fixture-canary".into()), cx);
        ws.recover_switch_input(false, cx);
        assert!(rt.block_on(timeout_request(&mut peer)).is_none());

        let receipt = ws.copy_receipt().unwrap();
        assert_eq!(receipt.lines().count(), 4);
        assert_eq!(receipt.lines().last().unwrap().split_once(' ').unwrap().1, "waiting input discarded C1");
    });
}

pub(super) async fn request(peer: &mut TestPeer) -> Value {
    loop {
        let frame = peer.next().await.unwrap().unwrap();
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

pub(super) async fn answer(peer: &mut TestPeer, rpc: &Value, result: Value) {
    let mut response = json!({"type":"response", "id":rpc["id"], "seq":2});
    response.as_object_mut().unwrap().extend(result.as_object().unwrap().clone());
    peer.send(Message::text(response.to_string())).await.unwrap();
}

async fn gone(peer: &mut TestPeer, rpc: &Value) {
    answer(peer, rpc, json!({"error":{"code":"session_not_found", "message":"fixture session gone"}})).await;
}

async fn message(rx: &mut mpsc::UnboundedReceiver<Msg>) -> Msg {
    timeout(SHORT, rx.recv()).await.expect("workspace message timed out").unwrap()
}

async fn message_while_answering(
    rx: &mut mpsc::UnboundedReceiver<Msg>,
    peer: &mut TestPeer,
    mut response: impl FnMut(&Value) -> Value,
) -> Msg {
    timeout(SHORT, async {
        loop {
            tokio::select! {
                msg = rx.recv() => break msg.unwrap(),
                rpc = request(peer) => answer(peer, &rpc, response(&rpc)).await,
            }
        }
    })
    .await
    .expect("workspace message timed out")
}

fn install_creation_peer(ws: &mut Workspace, rt: &tokio::runtime::Runtime, ctl: &Control) {
    install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
    ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), ws.shown_id().to_owned()));
}

fn workspace_case(
    name: &str,
    run: impl FnOnce(
        &mut Workspace,
        &mut Window,
        &mut Context<Workspace>,
        &tokio::runtime::Runtime,
        TcpListener,
        TestPeer,
        mpsc::UnboundedReceiver<control::Event>,
        mpsc::UnboundedReceiver<Msg>,
    ) + 'static,
) {
    workspace_case_with(name, None, |ctl| ctl, run);
}

fn short_deadline_workspace_case(
    name: &str,
    run: impl FnOnce(
        &mut Workspace,
        &mut Window,
        &mut Context<Workspace>,
        &tokio::runtime::Runtime,
        TcpListener,
        TestPeer,
        mpsc::UnboundedReceiver<control::Event>,
        mpsc::UnboundedReceiver<Msg>,
    ) + 'static,
) {
    workspace_case_with(name, None, Control::with_short_reply_deadline, run);
}

fn workspace_case_with(
    name: &str,
    endpoint: Option<&'static str>,
    prepare: impl FnOnce(Control) -> Control + 'static,
    run: impl FnOnce(
        &mut Workspace,
        &mut Window,
        &mut Context<Workspace>,
        &tokio::runtime::Runtime,
        TcpListener,
        TestPeer,
        mpsc::UnboundedReceiver<control::Event>,
        mpsc::UnboundedReceiver<Msg>,
    ) + 'static,
) {
    workspace_case_then(name, endpoint, prepare, run, |_, _, _| {});
}

/// `after` runs once the case's update and the work it deferred are done,
/// with whatever the case returned.
fn workspace_case_then<R: 'static>(
    name: &str,
    endpoint: Option<&'static str>,
    prepare: impl FnOnce(Control) -> Control + 'static,
    run: impl FnOnce(
        &mut Workspace,
        &mut Window,
        &mut Context<Workspace>,
        &tokio::runtime::Runtime,
        TcpListener,
        TestPeer,
        mpsc::UnboundedReceiver<control::Event>,
        mpsc::UnboundedReceiver<Msg>,
    ) -> R
    + 'static,
    after: impl FnOnce(R, WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace(module_path!(), name, move |_, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let transport = format!("http://{}", listener.local_addr().unwrap());
        let window = open_test_workspace_at(rt.handle(), endpoint.unwrap_or(&transport), app);
        let (ctl, events, peer) = rt.block_on(connect_test_peer(&listener));
        let ctl = prepare(ctl);
        let result = window
            .update(app, |ws, window, cx| {
                install_creation_peer(ws, &rt, &ctl);
                ws.bind_clipboard("fixture-run", ctl.connection(), cx);
                let (tx, rx) = mpsc::unbounded_channel();
                ws.msg_tx = tx;
                run(ws, window, cx, &rt, listener, peer, events, rx)
            })
            .unwrap();
        after(result, window, app);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn missing_shown_session_probes_once_and_ignores_late_absence_after_switch() {
    workspace_case(
        "missing_shown_session_probes_once_and_ignores_late_absence_after_switch",
        |ws, _, cx, rt, _, mut peer, _, mut rx| {
            let session = ws.shown_id().to_owned();
            let connection = ws.accepted_epoch();
            assert!(ws.sessions.load(Vec::new(), 1, ws.sessions.epoch()));
            ws.check_shown();
            let probe = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
            assert_eq!(probe["method"], "session.view");
            assert_eq!(probe["payload"], json!({"session_id": session}));
            for (epoch, id) in [(connection + 1, session.as_str()), (connection, "other")] {
                ws.on_msg(Msg::Probed { connection: epoch, session: id.into(), gone: true }, cx);
                ws.check_shown();
            }
            assert!(rt.block_on(timeout_request(&mut peer)).is_none(), "stale replies must not clear the probe");
            assert!(!ws.was_destroyed());

            assert!(install_test_switch(ws, "destination", json!({"session_id":"destination", "revision":1}), cx));
            rt.block_on(gone(&mut peer, &probe));
            let reply = rt.block_on(message(&mut rx));
            assert!(matches!(&reply, Msg::Probed { session: id, gone: true, .. } if id == &session));
            ws.on_msg(reply, cx);
            assert_eq!(ws.shown_id(), "destination");
            assert!(!ws.was_destroyed() && !ws.is_switching());
            assert!(rt.block_on(timeout_request(&mut peer)).is_none());
        },
    );
}

#[derive(Clone, Copy, PartialEq)]
enum Fresh {
    /// The server still lists another session.
    Other,
    /// The launch session is the host's last one.
    Last,
    /// Another session remains, but another client is attached to this one.
    Attached,
    /// The last session, but a detached program still runs in it.
    Detached,
    /// The launched pane was moved to another session, shown in this
    /// window, and exits there as its last tab.
    Moved,
}

#[::core::prelude::v1::test]
fn a_command_exit_without_typing_ends_its_session_when_another_remains() {
    assert_command_exit_cleanup(
        "a_command_exit_without_typing_ends_its_session_when_another_remains",
        true,
        Fresh::Other,
    );
}

#[::core::prelude::v1::test]
fn a_command_exit_keeps_its_session_while_another_client_is_attached() {
    assert_command_exit_cleanup(
        "a_command_exit_keeps_its_session_while_another_client_is_attached",
        true,
        Fresh::Attached,
    );
}

#[::core::prelude::v1::test]
fn a_command_exit_in_the_last_session_closes_only_the_window() {
    assert_command_exit_cleanup("a_command_exit_in_the_last_session_closes_only_the_window", false, Fresh::Last);
}

#[::core::prelude::v1::test]
fn a_command_exit_closes_only_the_window_when_the_other_session_just_ended() {
    assert_command_exit_cleanup(
        "a_command_exit_closes_only_the_window_when_the_other_session_just_ended",
        true,
        Fresh::Last,
    );
}

#[::core::prelude::v1::test]
fn a_command_exit_keeps_the_window_while_a_detached_program_runs() {
    assert_command_exit_cleanup(
        "a_command_exit_keeps_the_window_while_a_detached_program_runs",
        false,
        Fresh::Detached,
    );
}

#[::core::prelude::v1::test]
fn a_launched_pane_moved_to_another_session_ends_nothing_there() {
    assert_command_exit_cleanup("a_launched_pane_moved_to_another_session_ends_nothing_there", true, Fresh::Moved);
}

/// `cached_other`: the window's session list still shows another session.
fn assert_command_exit_cleanup(name: &str, cached_other: bool, fresh: Fresh) {
    let run = move |ws: &mut Workspace,
                    window: &mut Window,
                    cx: &mut Context<Workspace>,
                    rt: &tokio::runtime::Runtime,
                    listener: TcpListener,
                    _: TestPeer,
                    _: mpsc::UnboundedReceiver<control::Event>,
                    mut rx: mpsc::UnboundedReceiver<Msg>| {
        let shell = crate::launch_request::Shell {
            command: Some(vec!["htop".into()]),
            cwd: Some("/lab/alpha".into()),
            launched: true,
            ..Default::default()
        };
        assert_eq!(ClosesWith::for_opening(&Opening::NewSession(Box::default())), ClosesWith::Never);
        // A blank --title leaves every value empty but is still a launch.
        let blank = crate::launch_request::Shell { launched: true, ..Default::default() };
        assert_eq!(ClosesWith::for_opening(&Opening::NewSession(Box::new(blank))), ClosesWith::Created);
        ws.start_opening(Opening::NewSession(Box::new(shell)));
        let view_of = |session: &str, revision: u64, windows: Value| json!({"session_id":session, "revision":revision, "windows":windows});
        let view = |revision: u64, windows: Value| view_of("launched", revision, windows);
        let one = view(5, json!([{"window_id":"tab", "layers":[{"blocks":[{"block_id":"pane"}]}]}]));
        let launched = json!({"session_id":"launched", "label":"Lab Alpha"});
        let other = json!({"session_id":"other", "label":"Lab Beta"});
        let others: Vec<Value> = if cached_other { vec![other.clone()] } else { Vec::new() };
        let (mut peer, attached) = rt.block_on(async {
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                let rpc = request(&mut peer).await;
                assert_eq!(rpc["method"], "session.bootstrap");
                answer(&mut peer, &rpc, json!({"payload":{"attach_all":{"sessions":others}}})).await;
                let rpc = request(&mut peer).await;
                assert_eq!(rpc["method"], "session.create");
                answer(&mut peer, &rpc, json!({"payload":{"session_id":"launched"}})).await;
                let rpc = request(&mut peer).await;
                assert_eq!(rpc["method"], "session.attach");
                answer(&mut peer, &rpc, json!({"payload":{"view":one}})).await;
                peer
            };
            tokio::join!(server, message(&mut rx))
        });
        assert!(matches!(attached, Msg::Attached { .. }));
        ws.on_msg(attached, cx);
        assert_eq!(ws.shown_id(), "launched");
        assert_eq!(ws.closes_with_session, ClosesWith::Session { id: "launched".into(), block: Some("pane".into()) });
        let mut listed = vec![SessionEntry { id: "launched".into(), label: "Lab Alpha".into() }];
        if cached_other {
            listed.push(SessionEntry { id: "other".into(), label: "Lab Beta".into() });
        }
        assert!(ws.sessions.load(listed, 2, ws.sessions.epoch()));
        // The emptied session: the launch session, or where its pane went.
        let (emptied, revision) = if fresh == Fresh::Moved {
            let pane = json!([{"window_id":"moved", "layers":[{"blocks":[{"block_id":"pane"}]}]}]);
            assert!(install_test_switch(ws, "other", view_of("other", 7, pane), cx));
            ("other", 8)
        } else {
            ("launched", 6)
        };
        while rx.try_recv().is_ok() {}
        // Long after the last key press: only the launch makes this exit the user's.
        ws.on_block_event(1, &json!({"name":"child_exited", "block_id":"pane"}), (0, Instant::now(), window), cx);
        assert!(ws.apply_view(view_of(emptied, revision, json!([]))));
        let sessions: Vec<Value> =
            [launched].into_iter().chain((!matches!(fresh, Fresh::Last | Fresh::Detached)).then_some(other)).collect();
        let mut clients = vec![json!({"client_id":ws.installed_control().unwrap().client_id})];
        clients.extend((fresh == Fresh::Attached).then(|| json!({"client_id":"peer"})));
        let blocks =
            if fresh == Fresh::Detached { json!([{"block_id":"helper", "placement":"detached"}]) } else { json!([]) };
        let (methods, kept) = rt.block_on(async {
            let (mut methods, mut kept) = (Vec::new(), None);
            let _ = timeout(Duration::from_millis(600), async {
                loop {
                    tokio::select! {
                        msg = rx.recv() => {
                            if let Some(msg @ Msg::LaunchSessionKept { .. }) = msg {
                                kept = Some(msg);
                            }
                        }
                        rpc = request(&mut peer) => {
                            let method = rpc["method"].as_str().unwrap().to_owned();
                            let reply = match method.as_str() {
                                "session.list" => json!({"sessions":sessions}),
                                "session.list_clients" => json!({"clients":clients}),
                                "session.list_blocks" => json!({"blocks":blocks}),
                                "session.view" => view_of(emptied, revision, json!([])),
                                _ => json!({}),
                            };
                            answer(&mut peer, &rpc, json!({"payload":reply})).await;
                            methods.push(method);
                        }
                    }
                }
            })
            .await;
            (methods, kept)
        });
        if fresh == Fresh::Attached {
            assert_eq!(methods.last().map(String::as_str), Some("session.list_clients"), "{methods:?}");
        } else if fresh != Fresh::Moved {
            assert!(methods.iter().any(|m| m == "session.list_blocks"), "the fresh checks ran: {methods:?}");
        }
        assert_eq!(methods.iter().any(|m| m == "session.destroy"), fresh == Fresh::Other, "{methods:?}");
        assert_eq!(kept.is_some(), fresh == Fresh::Last);
        if let Some(Msg::LaunchSessionKept { connection, session, revision }) = kept {
            assert_eq!(revision, 6);
            // A close checked against another empty revision is stale.
            let stale = Msg::LaunchSessionKept { connection, session: session.clone(), revision: revision + 1 };
            ws.on_msg(stale, cx);
            assert!(ws.closes_with("launched"));
            ws.on_msg(Msg::LaunchSessionKept { connection, session, revision }, cx);
        }
        fresh == Fresh::Last
    };
    workspace_case_then(
        name,
        None,
        |ctl| ctl,
        run,
        |closes, window, app| {
            // Close Window runs as deferred work, after the case's update.
            let open = window.update(app, |_, _, _| ()).is_ok();
            assert_eq!(open, !closes, "the window is open: {open}");
        },
    );
}

#[::core::prelude::v1::test]
fn quick_split_exit_does_not_close_the_window() {
    quick_attachment_view("quick_split_exit_does_not_close_the_window", "shown");
}

#[::core::prelude::v1::test]
fn quick_refused_view_does_not_supply_the_original_tab() {
    quick_attachment_view("quick_refused_view_does_not_supply_the_original_tab", "different");
}

#[::core::prelude::v1::test]
fn quick_first_key_waits_for_the_accepted_attempt_and_original_tab() {
    with_test_workspace(
        module_path!(),
        "quick_first_key_waits_for_the_accepted_attempt_and_original_tab",
        |handle, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, mut peer) = rt.block_on(test_control_peer());
            handle
                .update(cx, |ws, _, cx| {
                    ws.start_opening(Opening::QuickTerminal);
                    ws.send_key(rex_core::keys::RexKey::typed('a'), cx);
                    ws.pending_attach.as_mut().unwrap().suspend();
                    ws.start_opening(Opening::QuickTerminal);
                    ws.send_key(rex_core::keys::RexKey::typed('b'), cx);
                    let id = ws.pending_attach.as_ref().unwrap().active_id().unwrap();
                    ws.rt = rt.handle().clone();
                    quick_session::load_target(ws.endpoint())
                        .unwrap()
                        .remember_attached("shown", Some("original"))
                        .unwrap();
                    let view = json!({"session_id":"shown", "revision":1, "active_window_id":"peer", "windows":[
                        {"window_id":"original", "focused_block_id":"left", "layers":[{"kind":"tiled",
                            "layout":{"block_id":"left"}, "blocks":[{"block_id":"left"}]}]},
                        {"window_id":"peer", "focused_block_id":"other", "layers":[{"kind":"tiled",
                            "layout":{"block_id":"other"}, "blocks":[{"block_id":"other"}]}]}
                    ]});
                    let attachment = Attachment {
                        quick: Some(quick_session::load_target(ws.endpoint()).unwrap()),
                        connection: ctl.connection(),
                        ctl,
                        events,
                        session_id: "shown".into(),
                        view,
                        sessions: vec![],
                        seq: 0,
                        list_at: Instant::now(),
                        instance_id: None,
                    };
                    ws.on_msg(Msg::Attached { id, attachment, notice: None, attach_outcome: None }, cx);
                })
                .unwrap();
            rt.block_on(async {
                timeout(SHORT, async {
                    loop {
                        let rpc = request(&mut peer).await;
                        answer(&mut peer, &rpc, json!({"payload":{}})).await;
                        if rpc["method"] == "client.key" {
                            assert_eq!(rpc["payload"]["block_id"], "left");
                            assert_eq!(rpc["payload"]["key"]["text"], "b", "{rpc}");
                            break;
                        }
                    }
                })
                .await
                .unwrap();
            });
        },
    );
}

fn quick_attachment_view(name: &str, view_session: &'static str) {
    with_test_workspace(module_path!(), name, move |workspace, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, events, _peer) = rt.block_on(test_control_peer());
        workspace
            .update(app, |ws, window, cx| {
                ws.start_opening(Opening::QuickTerminal);
                let id = ws.pending_attach.as_ref().unwrap().active_id().unwrap();
                ws.rt = rt.handle().clone();
                let view = json!({"session_id":view_session,"revision":2,"active_window_id":"tab",
                "windows":[{"window_id":"tab","layers":[{"blocks":[{"block_id":"left"},{"block_id":"right"}]}]}]});
                let attachment = Attachment {
                    quick: Some(quick_session::load_target(ws.endpoint()).unwrap()),
                    connection: ctl.connection(),
                    ctl,
                    events,
                    session_id: "shown".into(),
                    view,
                    sessions: vec![],
                    seq: 0,
                    list_at: Instant::now(),
                    instance_id: None,
                };
                ws.on_msg(Msg::Attached { id, attachment, notice: None, attach_outcome: None }, cx);
                if view_session == "shown" {
                    ws.on_shown_session_event(
                        1,
                        &json!({"type":"block_closed","payload":{"block_id":"left"}}),
                        (ws.accepted_epoch(), Instant::now(), window),
                        cx,
                    );
                }
            })
            .unwrap();
        let ws = workspace.read(app).unwrap();
        assert_eq!(ws.shown_id(), "shown");
        assert!(!ws.was_destroyed());
        let tab = (view_session == "shown").then_some("tab");
        assert_eq!(quick_session::load_target(ws.endpoint()).unwrap().attached(), Some(("shown", tab)));
    });
}

#[::core::prelude::v1::test]
fn quick_destroy_event_closes_without_a_successor() {
    quick_loss("quick_destroy_event_closes_without_a_successor", true);
}

#[::core::prelude::v1::test]
fn quick_current_missing_probe_closes_without_a_successor() {
    quick_loss("quick_current_missing_probe_closes_without_a_successor", false);
}

fn quick_loss(name: &str, event: bool) {
    workspace_case_then(
        name,
        None,
        |ctl| ctl,
        move |ws, window, cx, rt, _, mut peer, _, mut rx| {
            ws.role = WorkspaceRole::Quick;
            let session = ws.shown_id().to_owned();
            quick_session::load_target(ws.endpoint()).unwrap().remember_attached(&session, None).unwrap();
            let other = SessionEntry { id: "other".into(), label: "main".into() };
            assert!(ws.sessions.load(vec![other], 1, ws.sessions.epoch()));
            if event {
                ws.on_server_event(
                    1,
                    &json!({"type":"session_destroyed", "payload":{"session_id":session}}),
                    (ws.accepted_epoch() + 1, Instant::now(), window),
                    cx,
                );
                assert!(!ws.was_destroyed());
                destroy_test_shown(ws, window, cx);
            } else {
                ws.check_shown();
                let probe = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
                assert_eq!(probe["method"], "session.view");
                ws.on_msg(
                    Msg::Probed { connection: ws.accepted_epoch() + 1, session: session.clone(), gone: true },
                    cx,
                );
                assert!(!ws.was_destroyed());
                rt.block_on(gone(&mut peer, &probe));
                ws.on_msg(rt.block_on(message(&mut rx)), cx);
            }
            assert!(ws.was_destroyed());
            let rows = [SessionEntry { id: session, label: "renamed".into() }];
            assert_eq!(
                quick_session::load_target(ws.endpoint()).unwrap().choose_target(&rows).unwrap(),
                InitialSession::Create(Some("quick-terminal"))
            );
            assert!(rt.block_on(timeout_request(&mut peer)).is_none());
        },
        |(), window, app| assert!(window.read(app).is_err()),
    );
}

#[::core::prelude::v1::test]
fn a_window_opened_for_a_command_closes_with_its_session() {
    assert_closed_session_successor("a_window_opened_for_a_command_closes_with_its_session", true);
}

#[::core::prelude::v1::test]
fn another_window_replaces_its_closed_last_session() {
    assert_closed_session_successor("another_window_replaces_its_closed_last_session", false);
}

fn assert_closed_session_successor(name: &str, closes: bool) {
    workspace_case(name, move |ws, _, cx, rt, _, mut peer, _, mut rx| {
        let session = ws.shown_id().to_owned();
        if closes {
            ws.closes_with_session = ClosesWith::Session { id: session.clone(), block: None };
        }
        assert!(ws.sessions.load(Vec::new(), 1, ws.sessions.epoch()));
        ws.check_shown();
        let probe = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        rt.block_on(gone(&mut peer, &probe));
        let reply = rt.block_on(message(&mut rx));
        assert!(matches!(&reply, Msg::Probed { session: id, gone: true, .. } if id == &session));
        ws.on_msg(reply, cx);
        let next = rt.block_on(timeout_request(&mut peer));
        if closes {
            assert!(next.is_none(), "a closing window replaced its session: {next:?}");
            assert_eq!(ws.closes_with_session, ClosesWith::Never);
        } else {
            assert_eq!(next.unwrap()["method"], "session.create");
        }
    });
}

#[::core::prelude::v1::test]
fn restored_inventory_does_not_cancel_an_explicit_switch() {
    workspace_case("restored_inventory_does_not_cancel_an_explicit_switch", |ws, window, cx, rt, _, mut peer, _, _| {
        let session = ws.shown_id().to_owned();
        destroy_test_shown(ws, window, cx);
        ws.switch_to("destination".into());
        let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "destination");
        let waiting = ws.switches.attempt;
        ws.set_sessions(
            vec![SessionEntry { id: session.clone(), label: "Restored".into() }],
            2,
            ws.sessions.epoch(),
            Instant::now(),
        );
        assert!(waiting.is_some() && ws.switches.attempt == waiting);
        assert!(ws.was_destroyed());
        assert_eq!(ws.shown_id(), session);
        assert!(rt.block_on(timeout_request(&mut peer)).is_none());
    });
}

#[::core::prelude::v1::test]
fn same_id_undo_needs_attach_before_reviving_the_shown_view() {
    workspace_case(
        "same_id_undo_needs_attach_before_reviving_the_shown_view",
        |ws, window, cx, rt, _, mut peer, _, mut rx| {
            let session = ws.shown_id().to_owned();
            let connection = ws.accepted_epoch();
            let old_label = ws.session_label();
            destroy_test_shown(ws, window, cx);
            ws.on_msg(
                Msg::UndoFinished {
                    control_id: ws.incarnation(),
                    connection,
                    navigation: ws.navigation,
                    outcome: UndoOutcome::Restored { session: session.clone(), tab: None },
                    keys_discarded: false,
                    settled: watch::channel(()).0,
                },
                cx,
            );
            let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], session);
            ws.set_sessions(
                vec![SessionEntry { id: session.clone(), label: "Restored".into() }],
                2,
                ws.sessions.epoch(),
                Instant::now(),
            );
            assert!(ws.was_destroyed() && ws.is_switching());
            assert_eq!(ws.session_label(), old_label);
            assert!(rt.block_on(timeout_request(&mut peer)).is_none());
            rt.block_on(answer(
                &mut peer,
                &attach,
                json!({"payload":{"view":{
                    "session_id":session, "revision":3, "label":"Restored", "windows":[]
                }}}),
            ));
            let reply = rt.block_on(message(&mut rx));
            assert!(matches!(&reply, Msg::Switched { session_id, .. } if session_id == &session));
            ws.on_msg(reply, cx);
            assert_eq!(
                (ws.shown_id(), ws.last_direct_epoch(), ws.session_label()),
                (session.as_str(), connection, "Restored".into())
            );
            assert!(!ws.was_destroyed() && !ws.is_switching());
            // Same-ID handoff must not send another attach, claim, disown, or detach.
            assert!(rt.block_on(timeout_request(&mut peer)).is_none());
        },
    );
}

#[::core::prelude::v1::test]
fn pending_same_socket_undo_reply_must_not_revive_a_second_destroy() {
    workspace_case(
        "pending_same_socket_undo_reply_must_not_revive_a_second_destroy",
        |ws, window, cx, rt, _, mut peer, _, mut rx| {
            let session = ws.shown_id().to_owned();
            let connection = ws.accepted_epoch();
            let old_label = ws.session_label();
            destroy_test_shown(ws, window, cx);
            ws.on_msg(
                Msg::UndoFinished {
                    control_id: ws.incarnation(),
                    connection,
                    navigation: ws.navigation,
                    outcome: UndoOutcome::Restored { session: session.clone(), tab: None },
                    keys_discarded: false,
                    settled: watch::channel(()).0,
                },
                cx,
            );
            let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], session);
            ws.set_sessions(
                vec![SessionEntry { id: session.clone(), label: "Restored".into() }],
                2,
                ws.sessions.epoch(),
                Instant::now(),
            );
            rt.block_on(answer(
                &mut peer,
                &attach,
                json!({"payload":{"view":{
                    "session_id":session, "revision":3, "label":"From held reply", "windows":[]
                }}}),
            ));
            let held = rt.block_on(message(&mut rx));
            assert!(matches!(&held, Msg::Switched { session_id, .. } if session_id == &session));
            ws.on_event(
                control::Event::Server {
                    connection,
                    seq: 3,
                    received_at: Instant::now(),
                    event: json!({"type":"session_destroyed", "payload":{"session_id":session}}),
                },
                window,
                cx,
            );
            assert!(ws.was_destroyed());
            ws.on_msg(held, cx);
            assert_eq!((ws.was_destroyed(), ws.session_label()), (true, old_label));
            assert!(!ws.is_switching());
            // The missing-session probe still runs; the late reply must not trigger another attach.
            let probe = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
            assert_eq!(probe["method"], "session.view");
            assert_eq!(probe["payload"], json!({"session_id": session}));
            assert!(rt.block_on(timeout_request(&mut peer)).is_none());
        },
    );
}

#[::core::prelude::v1::test]
fn a_refused_attach_after_undo_is_not_sent_again() {
    workspace_case("a_refused_attach_after_undo_is_not_sent_again", |ws, window, cx, rt, _, mut peer, _, mut rx| {
        refuse_attach_after_undo(ws, window, cx, rt, &mut peer, &mut rx);
        ws.switch_to(ws.shown_id().to_owned());
        let rpc = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
        assert_eq!(rpc["method"], "session.attach", "a fresh choice can attach");
    });
}

fn refuse_attach_after_undo(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    rt: &tokio::runtime::Runtime,
    peer: &mut TestPeer,
    rx: &mut mpsc::UnboundedReceiver<Msg>,
) {
    let session = ws.shown_id().to_owned();
    destroy_test_shown(ws, window, cx);
    let inventory = vec![SessionEntry { id: session.clone(), label: "Restored".into() }];
    ws.on_msg(
        Msg::UndoFinished {
            control_id: ws.incarnation(),
            connection: 1,
            navigation: ws.navigation,
            outcome: UndoOutcome::Restored { session: session.clone(), tab: None },
            keys_discarded: false,
            settled: watch::channel(()).0,
        },
        cx,
    );
    ws.set_sessions(inventory.clone(), 1, ws.sessions.epoch(), Instant::now());
    rt.block_on(async {
        let rpc = timeout(SHORT, request(peer)).await.unwrap();
        assert_eq!(rpc["method"], "session.attach");
        assert_eq!(rpc["payload"]["session_id"], session);
        answer(peer, &rpc, json!({"error":{"code":"forbidden", "message":"fixture refusal"}})).await;
    });
    let failed = rt.block_on(message(rx));
    assert!(matches!(failed, Msg::SwitchFailed { .. }));
    ws.on_msg(failed, cx);
    ws.set_sessions(inventory, 2, ws.sessions.epoch(), Instant::now());
    let extra = rt.block_on(timeout_request(peer));
    assert!(extra.is_none(), "a failed attach sent another request: {extra:?}");
    assert!(ws.was_destroyed(), "a failure must not make the old view live");
}

#[::core::prelude::v1::test]
fn restored_session_becomes_usable_when_reconnect_attaches_it() {
    reconnect_after_undo("restored_session_becomes_usable_when_reconnect_attaches_it", false, true);
}

#[::core::prelude::v1::test]
fn restored_session_gets_a_direct_attach_even_when_the_connection_resumes() {
    reconnect_after_undo("restored_session_gets_a_direct_attach_even_when_the_connection_resumes", true, true);
}

#[::core::prelude::v1::test]
fn a_second_attach_refusal_after_undo_does_not_loop_on_reconnect() {
    reconnect_after_undo("a_second_attach_refusal_after_undo_does_not_loop_on_reconnect", true, false);
}

fn reconnect_after_undo(name: &str, resumed: bool, accepted: bool) {
    workspace_case(name, move |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
        refuse_attach_after_undo(ws, window, cx, rt, &mut peer, &mut rx);
        drop(peer);
        let mut peer = rt.block_on(async {
            assert!(matches!(events.recv().await, Some(control::Event::Lost(_))));
            accept_test_peer(&listener, resumed).await
        });
        let back = rt.block_on(events.recv()).unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, resumed: r } if r == resumed));
        ws.on_event(back, window, cx);
        let session = ws.shown_id().to_owned();
        let mut direct_requests = Vec::new();
        loop {
            let msg =
                rt.block_on(message_while_answering(&mut rx, &mut peer, |rpc| match rpc["method"].as_str().unwrap() {
                    "session.attach_all" => {
                        json!({"payload":{"sessions":[{"session_id":session, "label":"Restored"}]}})
                    }
                    "session.list_clients" => {
                        direct_requests.push("list_clients");
                        assert_eq!(rpc["payload"]["session_id"], session);
                        json!({"payload":{"clients":[]}})
                    }
                    "session.attach" => {
                        direct_requests.push("attach");
                        assert_eq!(rpc["payload"]["session_id"], session);
                        if accepted {
                            json!({"payload":{"view":{"session_id":session,"revision":3,"label":"Restored"}}})
                        } else {
                            json!({"error":{"code":"forbidden", "message":"fixture refusal"}})
                        }
                    }
                    _ => json!({"payload":{}}),
                }));
            let listed = matches!(&msg, Msg::Sessions(..));
            ws.on_msg(msg, cx);
            if listed {
                break;
            }
        }
        assert_eq!(ws.was_destroyed(), !accepted, "only the successful reconnect attach revives the shown session");
        if accepted {
            assert_eq!((ws.last_direct_epoch(), ws.session_label()), (2, "Restored".into()));
            assert!(!ws.tab_pick_blocked());
        }
        assert!(!ws.is_switching());
        assert_eq!(direct_requests, if resumed { &["list_clients", "attach"][..] } else { &["attach"][..] });
    });
}

async fn resume_undo(
    listener: &TcpListener,
    peer: TestPeer,
    events: &mut mpsc::UnboundedReceiver<control::Event>,
    connection: u64,
) -> (TestPeer, control::Event, control::Event) {
    drop(peer);
    let lost = timeout(SHORT, events.recv()).await.unwrap().unwrap();
    assert!(matches!(lost, control::Event::Lost(_)));
    let peer = accept_test_peer(listener, true).await;
    let back = timeout(SHORT, events.recv()).await.unwrap().unwrap();
    assert!(matches!(back, control::Event::Back { connection: c, resumed: true } if c == connection));
    (peer, lost, back)
}

fn restored_inventory(session: &str) -> Value {
    json!({"payload":{"sessions":[{"session_id":session, "label":"Restored"}]}})
}

#[::core::prelude::v1::test]
fn resumed_undo_checks_direct_attachment_after_an_unanswered_recovery_attach() {
    short_deadline_workspace_case(
        "resumed_undo_checks_direct_attachment_after_an_unanswered_recovery_attach",
        |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
            refuse_attach_after_undo(ws, window, cx, rt, &mut peer, &mut rx);
            ws.start_receipt(ws.receipt_destination(window.window_handle().window_id(), cx.entity_id()), cx).unwrap();
            let (mut peer, lost, back) = rt.block_on(resume_undo(&listener, peer, &mut events, 2));
            ws.on_event(lost, window, cx);
            ws.on_event(back, window, cx);
            let session = ws.shown_id().to_owned();
            let timed_out = rt.block_on(async {
                timeout(SHORT, async {
                    loop {
                        tokio::select! {
                            msg = rx.recv() => {
                                if let msg @ Msg::RecoveredView { .. } = msg.unwrap() {
                                    break msg;
                                }
                            }
                            rpc = request(&mut peer) => match rpc["method"].as_str().unwrap() {
                                "session.attach" => assert_eq!(rpc["payload"]["session_id"], session),
                                "session.attach_all" => answer(&mut peer, &rpc, restored_inventory(&session)).await,
                                "session.list_clients" => answer(&mut peer, &rpc, json!({"payload":{"clients":[]}})).await,
                                _ => answer(&mut peer, &rpc, json!({"payload":{}})).await,
                            }
                        }
                    }
                }).await.unwrap()
            });
            assert!(matches!(&timed_out, Msg::RecoveredView { lease: ShownLease::Unanswered, view: Err(_), .. }));
            ws.on_msg(timed_out, cx);
            loop {
                let msg = rt.block_on(message(&mut rx));
                let listed = matches!(&msg, Msg::Sessions(..));
                ws.on_msg(msg, cx);
                if listed {
                    break;
                }
            }
            let (mut peer, lost, back) = rt.block_on(resume_undo(&listener, peer, &mut events, 3));
            ws.on_event(lost, window, cx);
            ws.on_event(back, window, cx);
            let mut checked = false;
            loop {
                let msg = rt.block_on(message_while_answering(&mut rx, &mut peer, |rpc| {
                    match rpc["method"].as_str().unwrap() {
                        "session.attach_all" => restored_inventory(&session),
                        "session.list_clients" => {
                            assert_eq!(rpc["payload"]["session_id"], session);
                            checked = true;
                            json!({"payload":{"clients":[{"client_id":"fixture"}]}})
                        }
                        "session.attach" => panic!("repeated the unanswered attach without reading direct attachment"),
                        "session.view" => json!({"payload":{"session_id":session,"revision":4,"label":"Restored"}}),
                        _ => json!({"payload":{}}),
                    }
                }));
                let listed = matches!(&msg, Msg::Sessions(..));
                ws.on_msg(msg, cx);
                if listed {
                    break;
                }
            }
            assert!(checked);
            assert!(!ws.was_destroyed());
            assert_eq!((ws.last_direct_epoch(), ws.session_label()), (3, "Restored".into()));
            let text = ws.copy_receipt().unwrap();
            let rows: Vec<_> = text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect();
            assert_eq!(
                rows,
                [
                    "connected C1",
                    "control lost C1",
                    "back C2 handshake resumed",
                    "A1 recovery start",
                    "A1 attach no reply: deadline",
                    "A1 lease unconfirmed",
                    "A1 view unavailable",
                    "control lost C2",
                    "back C3 handshake resumed",
                    "A2 recovery start",
                    "A2 lease confirmed",
                    "A2 view installed",
                ]
            );
        },
    );
}

#[::core::prelude::v1::test]
fn fresh_recovery_receipt_confirms_attachment_before_pane_sizing() {
    workspace_case(
        "fresh_recovery_receipt_confirms_attachment_before_pane_sizing",
        |ws, window, cx, rt, listener, peer, mut events, mut rx| {
            ws.start_receipt(ws.receipt_destination(window.window_handle().window_id(), cx.entity_id()), cx).unwrap();
            drop(peer);
            let lost = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
            let mut peer = rt.block_on(accept_test_peer(&listener, false));
            let back = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
            assert!(matches!(back, control::Event::Back { connection: 2, resumed: false }));
            ws.on_event(lost, window, cx);
            ws.on_event(back, window, cx);
            let session = ws.shown_id().to_owned();
            let mut calls = Vec::new();
            loop {
                let msg = rt.block_on(message_while_answering(&mut rx, &mut peer, |rpc| {
                    let method = rpc["method"].as_str().unwrap();
                    match method {
                        "session.attach_all" => restored_inventory(&session),
                        "session.attach" => {
                            calls.push("attach");
                            assert_eq!(rpc["payload"]["session_id"], session);
                            json!({"payload":{"view":{"session_id":session,"revision":3,"windows":[
                                {"window_id":"tab","layers":[{"blocks":[{"block_id":"pane","owner":"peer"}]}]}
                            ]}}})
                        }
                        "session.own_block" => panic!("pane sizing must wait for attachment handoff"),
                        _ => json!({"payload":{}}),
                    }
                }));
                let recovered = matches!(msg, Msg::RecoveredView { .. });
                ws.on_msg(msg, cx);
                if recovered {
                    break;
                }
            }
            assert_eq!(calls, ["attach"]);
            let text = ws.copy_receipt().unwrap();
            let rows: Vec<_> = text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect();
            assert_eq!(
                rows,
                [
                    "connected C1",
                    "control lost C1",
                    "back C2 handshake fresh",
                    "A1 recovery start",
                    "A1 attach replied",
                    "A1 lease confirmed",
                    "A1 view installed"
                ]
            );
        },
    );
}

#[::core::prelude::v1::test]
fn fresh_recovery_receipt_keeps_the_attach_outcome_when_control_drops_again() {
    workspace_case(
        "fresh_recovery_receipt_keeps_the_attach_outcome_when_control_drops_again",
        |ws, window, cx, rt, listener, peer, mut events, mut rx| {
            ws.start_receipt(ws.receipt_destination(window.window_handle().window_id(), cx.entity_id()), cx).unwrap();
            drop(peer);
            let lost = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
            let mut peer = rt.block_on(accept_test_peer(&listener, false));
            let back = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
            assert!(matches!(back, control::Event::Back { connection: 2, resumed: false }));
            ws.on_event(lost, window, cx);
            ws.on_event(back, window, cx);
            loop {
                let msg = rt.block_on(message_while_answering(&mut rx, &mut peer, |_| json!({"payload":{}})));
                let keymap = matches!(msg, Msg::Keymap { .. });
                ws.on_msg(msg, cx);
                if keymap {
                    break;
                }
            }
            let session = ws.shown_id().to_owned();
            rt.block_on(async {
                timeout(SHORT, async {
                    loop {
                        let rpc = request(&mut peer).await;
                        match rpc["method"].as_str().unwrap() {
                            "session.attach_all" => answer(&mut peer, &rpc, restored_inventory(&session)).await,
                            "session.attach" => {
                                assert_eq!(rpc["payload"]["session_id"], session);
                                break;
                            }
                            _ => answer(&mut peer, &rpc, json!({"payload":{}})).await,
                        }
                    }
                })
                .await
                .unwrap();
            });
            drop(peer);
            let lost = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
            assert!(matches!(lost, control::Event::Lost(_)));
            ws.on_event(lost, window, cx);
            loop {
                let msg = rt.block_on(message(&mut rx));
                let recovered = matches!(
                    msg,
                    Msg::RecoveredView {
                        attach_outcome: Some(session::AttachOutcome::ConnectionLost),
                        view: Err(_),
                        ..
                    }
                );
                ws.on_msg(msg, cx);
                if recovered {
                    break;
                }
            }
            let receipt = ws.copy_receipt().unwrap();
            let rows: Vec<_> = receipt.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect();
            assert_eq!(
                rows,
                [
                    "connected C1",
                    "control lost C1",
                    "back C2 handshake fresh",
                    "A1 recovery start",
                    "control lost C2",
                    "A1 attach no reply: connection lost",
                    "A1 view unavailable",
                ]
            );
        },
    );
}

#[::core::prelude::v1::test]
fn destruction_wins_over_a_recovered_restore_view() {
    workspace_case(
        "destruction_wins_over_a_recovered_restore_view",
        |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
            refuse_attach_after_undo(ws, window, cx, rt, &mut peer, &mut rx);
            let (mut peer, lost, back) = rt.block_on(resume_undo(&listener, peer, &mut events, 2));
            ws.on_event(lost, window, cx);
            ws.on_event(back, window, cx);
            let session = ws.shown_id().to_owned();
            let previous_label = ws.session_label();
            let destroyed = rt
                .block_on(async {
                    timeout(SHORT, async {
                        loop {
                            let rpc = request(&mut peer).await;
                            let reply = match rpc["method"].as_str().unwrap() {
                                "session.attach_all" => restored_inventory(&session),
                                "session.list_clients" => json!({"payload":{"clients":[]}}),
                                "session.attach" => {
                                    peer.send(Message::text(
                                        json!({"type":"event", "seq":3, "payload": {
                                            "type":"session_destroyed", "payload":{"session_id":session},
                                        }})
                                        .to_string(),
                                    ))
                                    .await
                                    .unwrap();
                                    answer(&mut peer, &rpc, json!({"payload":{"view":{
                                        "session_id":session,"revision":3,"label":"Stale","windows":[
                                            {"window_id":"tab","layers":[{"blocks":[{"block_id":"pane","owner":"peer"}]}]}
                                        ]
                                    }}})).await;
                                    break events.recv().await.unwrap();
                                }
                                _ => json!({"payload":{}}),
                            };
                            answer(&mut peer, &rpc, reply).await;
                        }
                    })
                    .await
                })
                .unwrap();
            ws.on_event(destroyed, window, cx);
            loop {
                let msg = rt.block_on(message(&mut rx));
                let recovered = matches!(&msg, Msg::RecoveredView { view: Ok(_), .. });
                ws.on_msg(msg, cx);
                if recovered {
                    break;
                }
            }
            assert!(ws.was_destroyed());
            assert_eq!((ws.last_direct_epoch(), ws.session_label()), (1, previous_label));
        },
    );
}

#[::core::prelude::v1::test]
fn a_refused_successor_attach_is_not_repeated_on_the_same_connection() {
    workspace_case(
        "a_refused_successor_attach_is_not_repeated_on_the_same_connection",
        |ws, window, cx, rt, _, mut peer, _, mut rx| {
            destroy_test_shown(ws, window, cx);
            assert!(ws.sessions.load(
                vec![SessionEntry { id: "next".into(), label: "Next".into() }],
                1,
                ws.sessions.epoch()
            ));
            ws.shown_session_closed();
            rt.block_on(async {
                let attach = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(attach["method"], "session.attach");
                assert_eq!(attach["payload"]["session_id"], "next");
                answer(&mut peer, &attach, json!({"error":{"code":"forbidden", "message":"fixture refusal"}})).await;
            });
            let failed = rt.block_on(message(&mut rx));
            assert!(matches!(failed, Msg::SwitchFailed { .. }));
            ws.on_msg(failed, cx);
            rt.block_on(async {
                let probe = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(probe["method"], "session.view");
                gone(&mut peer, &probe).await;
            });
            ws.on_msg(rt.block_on(message(&mut rx)), cx);
            let extra = rt.block_on(timeout_request(&mut peer));
            assert!(extra.is_none(), "a failed successor attach sent another request: {extra:?}");
        },
    );
}

async fn timeout_request(peer: &mut TestPeer) -> Option<Value> {
    timeout(Duration::from_millis(150), request(peer)).await.ok()
}

#[::core::prelude::v1::test]
fn new_session_notices_a_lost_create_reply_on_normal_close() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    workspace_case(
        "new_session_notices_a_lost_create_reply_on_normal_close",
        |ws, window, cx, rt, _, mut peer, mut events, mut rx| {
            ws.new_session();
            rt.block_on(async {
                assert_eq!(timeout(SHORT, request(&mut peer)).await.unwrap()["method"], "session.create");
                peer.send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() })))
                    .await
                    .unwrap();
            });
            let gone = rt.block_on(events.recv()).unwrap();
            assert!(matches!(gone, control::Event::Gone(_)));
            ws.on_event(gone, window, cx);
            ws.on_msg(rt.block_on(message(&mut rx)), cx);
            assert!(ws.toast.as_ref().is_some_and(|toast| toast.wrap && toast.text.as_ref() == SESSION_NOTICE));
            assert!(ws.pending_create_notices.is_empty());
        },
    );
}

#[::core::prelude::v1::test]
fn rex_open_notices_a_lost_dial_block_reply() {
    with_test_clipboard_workspace(module_path!(), "rex_open_notices_a_lost_dial_block_reply", |_, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let workspace = app.update(|cx| open_test_workspace_at(rt.handle(), &endpoint, cx));
        app.update(|cx| workspace.update(cx, |_, window, _| window.activate_window()).unwrap());
        let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
        app.update(|app| {
            workspace
                .update(app, |ws, _, cx| {
                    install_creation_peer(ws, &rt, &ctl);
                    let epoch = ctl.connection();
                    let path = Settings::settings_path().unwrap();
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(
                        &path,
                        json!({
                            "remote_control": true, "remote_control_grants_version": 1,
                            "remote_hosts": [{"id": "build", "name": "Build Lab", "address": ws.endpoint()}],
                        })
                        .to_string(),
                    )
                    .unwrap();
                    let settings = Settings::load_from_path_checked(&path).unwrap();
                    let host = settings.remote_control_source(&ws.local_server, ws.endpoint()).unwrap();
                    ws.settings = Settings::set_remote_control_grant(&path, &host, true).unwrap();
                    ws.remote_control = remote_control::State::new(&ws.settings, &ws.local_server, ws.endpoint());
                    ws.open_requested(
                        epoch,
                        &json!({
                            "call_id":"fixture-call", "action":"client.url.open", "origin":"cli",
                            "args":{"url":"http://localhost:48123/check"}, "session_id":ws.shown_id(),
                            "requester":{"info":{"kind":"cli","name":"rex"},
                                         "principal":{"kind":"peer","transport":"unix","uid":1000}}
                        }),
                        cx,
                    );
                })
                .unwrap();
        });
        app.run_until_parked();
        rt.block_on(async {
            let preflight = timeout(SHORT, request(&mut peer)).await.unwrap();
            assert_eq!(preflight["method"], "block_creator.list");
            answer_forward_preflight(&mut peer, &preflight).await;
        });
        // The preflight result crosses back to GPUI before the create is started.
        let create = drive_until(app, &rt, |_| rt.block_on(timeout_request(&mut peer)));
        assert_eq!(create["method"], "session.new_block");
        assert_eq!(create["payload"]["flavor"], tunnel::DIAL);
        drop(peer);
        let lost = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
        assert!(matches!(lost, control::Event::Lost(_)));
        app.update(|app| workspace.update(app, |ws, window, cx| ws.on_event(lost, window, cx)).unwrap());
        drive_until(app, &rt, |app| app.update(|app| workspace.read(app).unwrap().toast.is_some().then_some(())));
        app.update(|app| {
            let ws = workspace.read(app).unwrap();
            assert!(matches!(ws.status(), Link::Lost(_)));
            assert!(ws.forwards.is_empty());
            let toast = ws.toast.as_ref().unwrap();
            assert!(toast.danger && toast.wrap);
            assert_eq!(toast.text.as_ref(), "Rex didn't confirm the link, so it didn't open. You can try again.");
        });
        ctl.close();
    });
}

pub(super) fn drive_until<T>(
    app: &mut gpui_kit::TestApp,
    rt: &tokio::runtime::Runtime,
    mut probe: impl FnMut(&mut gpui_kit::TestApp) -> Option<T>,
) -> T {
    let end = Instant::now() + SHORT;
    loop {
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(2)).await });
        app.run_until_parked();
        if let Some(value) = probe(app) {
            return value;
        }
        assert!(Instant::now() < end, "workspace did not report the result");
    }
}

async fn answer_forward_preflight(peer: &mut TestPeer, rpc: &Value) {
    let payload = if rpc["method"] == "block_creator.list" {
        json!({"creators":[{"flavors":[{"flavor":"com.superlogical.tunnel.dial"}]}]})
    } else if rpc["method"] == "session.attach_all" {
        json!({"sessions":[{"session_id":"fixture", "label":"Fixture"}]})
    } else {
        json!({})
    };
    answer(peer, rpc, json!({"payload":payload})).await;
}

fn forward_across_reconnect(name: &str, pending_create: bool, resumed: bool) {
    with_test_clipboard_workspace(module_path!(), name, move |_, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let workspace = app.update(|cx| open_test_workspace_at(rt.handle(), &endpoint, cx));
        app.update(|cx| workspace.update(cx, |_, window, _| window.activate_window()).unwrap());
        let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
        let gate = app.update(|app| {
            workspace
                .update(app, |ws, _, _| {
                    install_creation_peer(ws, &rt, &ctl);
                    ws.forward_gate.clone()
                })
                .unwrap()
        });
        let start = |app: &mut gpui_kit::TestApp| {
            app.update(|app| {
                workspace.update(app, |ws, _, cx| ws.start_forward("127.0.0.1".into(), 5173, cx)).unwrap();
            })
        };
        if pending_create {
            start(app);
            app.run_until_parked();
            rt.block_on(async {
                let preflight = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(preflight["method"], "block_creator.list");
                answer_forward_preflight(&mut peer, &preflight).await;
                let create = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(create["method"], "session.new_block");
            });
        }
        drop(peer);
        let mut peer = rt.block_on(async {
            assert!(matches!(events.recv().await, Some(control::Event::Lost(_))));
            if pending_create {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            accept_test_peer(&listener, resumed).await
        });
        let back = rt.block_on(events.recv()).unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, resumed: r } if r == resumed));
        let gate = gate.try_lock().ok();
        if !pending_create {
            assert!(gate.is_some());
            start(app);
            app.run_until_parked(); // The action saw generation 1, the supervisor already sees 2.
        }
        app.update(|app| workspace.update(app, |ws, window, cx| ws.on_event(back, window, cx)).unwrap());
        drop(gate);
        app.run_until_parked();
        let mut creates = 0;
        let mut inventories = 0;
        rt.block_on(async {
            let _ = timeout(Duration::from_millis(200), async {
                loop {
                    let rpc = request(&mut peer).await;
                    match rpc["method"].as_str().unwrap() {
                        "session.new_block" => creates += 1,
                        "session.list_blocks" => inventories += 1,
                        _ => {}
                    }
                    answer_forward_preflight(&mut peer, &rpc).await;
                }
            })
            .await;
        });
        app.run_until_parked();
        assert_eq!(creates, 0, "an old action must not create on the new generation");
        if pending_create {
            assert_eq!(inventories, usize::from(resumed), "only the original server can reconcile this block");
            app.update(|app| {
                workspace
                    .update(app, |ws, _, _| {
                        let toast = ws.toast.as_ref().unwrap();
                        assert!(toast.danger && toast.wrap);
                        assert_eq!(
                            toast.text.as_ref(),
                            "Port forward not started. Rex didn't confirm it, so nothing is listening on this computer. You can try again."
                        );
                    })
                    .unwrap()
            });
        }
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn forward_port_does_not_migrate_before_back() {
    forward_across_reconnect("forward_port_does_not_migrate_before_back", false, true);
}

#[::core::prelude::v1::test]
fn forward_port_notices_a_lost_create_reply_after_back() {
    forward_across_reconnect("forward_port_notices_a_lost_create_reply_after_back", true, true);
}

#[::core::prelude::v1::test]
fn forward_port_does_not_send_old_session_inventory_to_a_fresh_client() {
    forward_across_reconnect("forward_port_does_not_send_old_session_inventory_to_a_fresh_client", true, false);
}

#[::core::prelude::v1::test]
fn an_unanswered_replacement_is_not_created_again_on_an_empty_reconnect() {
    short_deadline_workspace_case(
        "an_unanswered_replacement_is_not_created_again_on_an_empty_reconnect",
        |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
            let session = ws.shown_id().to_owned();
            ws.on_msg(
                Msg::Sessions(
                    vec![SessionEntry { id: session.clone(), label: "last".into() }],
                    0,
                    ws.sessions.epoch(),
                    Instant::now(),
                ),
                cx,
            );
            ws.on_event(
                control::Event::Server {
                    connection: 1,
                    seq: 1,
                    received_at: Instant::now(),
                    event: json!({
                        "type":"session_destroyed", "payload":{"session_id":session}
                    }),
                },
                window,
                cx,
            );
            rt.block_on(async {
                let probe = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(probe["method"], "session.view");
                gone(&mut peer, &probe).await;
            });
            ws.on_msg(rt.block_on(message(&mut rx)), cx);
            let mut creates = 0;
            let unconfirmed = rt.block_on(async {
                let create = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(create["method"], "session.create");
                creates += 1;
                // Keep the old socket open until the deadline, with no create reply.
                timeout(SHORT, rx.recv()).await.unwrap().unwrap()
            });
            assert!(
                matches!(&unconfirmed, Msg::SessionCreateUnconfirmed { text, .. } if text.starts_with("Rex did not confirm the new session."))
            );
            ws.on_msg(unconfirmed, cx);
            ws.on_msg(rt.block_on(message(&mut rx)), cx); // SwitchFailed
            drop(peer);
            let mut peer = rt.block_on(async {
                assert!(matches!(events.recv().await, Some(control::Event::Lost(_))));
                accept_test_peer(&listener, false).await
            });
            let back = rt.block_on(events.recv()).unwrap();
            assert!(matches!(back, control::Event::Back { connection: 2, resumed: false }));
            ws.on_event(back, window, cx);

            // Let actual reconnect reads drive the GUI through the fresh empty
            // list and a second session_not_found probe, not just a state reset.
            let mut probed = false;
            while !probed {
                let msg = rt.block_on(message_while_answering(&mut rx, &mut peer, |rpc| {
                    match rpc["method"].as_str().unwrap() {
                        "session.attach_all" => json!({"payload":{"sessions":[]}}),
                        "session.attach" | "session.view" => {
                            json!({"error":{"code":"session_not_found", "message":"fixture session gone"}})
                        }
                        "session.create" => {
                            creates += 1;
                            json!({"payload":{}})
                        }
                        _ => json!({"payload":{}}),
                    }
                }));
                probed = matches!(&msg, Msg::Probed { connection: 2, gone: true, .. });
                ws.on_msg(msg, cx);
            }
            rt.block_on(async {
                let _ = timeout(Duration::from_millis(150), async {
                    loop {
                        let rpc = request(&mut peer).await;
                        if rpc["method"] == "session.create" {
                            creates += 1;
                        }
                        answer(&mut peer, &rpc, json!({"payload":{}})).await;
                    }
                })
                .await;
            });
            assert_eq!(creates, 1, "an empty server is not permission to replay the replacement");
        },
    );
}

const SESSION_NOTICE: &str = "The connection dropped before Rex confirmed the new session. It may have been created, so check the sidebar before trying again.";
const TAB_NOTICE: &str = "The connection dropped before Rex confirmed the new tab. It may have been created, so check the sidebar before trying again.";

fn lost_create_notice(new_tab: bool, name: &str) {
    workspace_case(name, move |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
        let (method, notice) = if new_tab {
            ws.new_tab_in("other".into(), cx);
            rt.block_on(async {
                let view = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(view["method"], "session.view");
                answer(&mut peer, &view, json!({"payload":{}})).await;
            });
            ("session.new_window", TAB_NOTICE)
        } else {
            ws.new_session();
            ("session.create", SESSION_NOTICE)
        };
        rt.block_on(async {
            assert_eq!(timeout(SHORT, request(&mut peer)).await.unwrap()["method"], method);
        });
        drop(peer);
        let lost = rt.block_on(events.recv()).unwrap();
        assert!(matches!(lost, control::Event::Lost(_)));
        ws.on_event(lost, window, cx);
        let mut msg = Some(rt.block_on(message(&mut rx)));
        if !new_tab {
            ws.on_msg(msg.take().unwrap(), cx);
            ws.on_msg(rt.block_on(message(&mut rx)), cx); // SwitchFailed
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), SESSION_NOTICE);
            assert!(ws.pending_create_notices.is_empty());
        }
        let _peer = rt.block_on(accept_test_peer(&listener, true));
        let back = rt.block_on(events.recv()).unwrap();
        assert!(matches!(back, control::Event::Back { connection: 2, .. }));
        ws.on_event(back, window, cx);
        // Exercise both orders: the create result may reach the UI before or after Back.
        if let Some(msg) = msg {
            assert!(matches!(msg, Msg::NewTabIn { .. }));
            ws.on_msg(msg, cx);
        }
        assert!(ws.toast.as_ref().is_some_and(|toast| toast.danger && toast.wrap && toast.text.as_ref() == notice));
        assert!(ws.pending_create_notices.is_empty());
    });
}

#[::core::prelude::v1::test]
fn new_session_notices_a_lost_create_reply_on_reconnect() {
    lost_create_notice(false, "new_session_notices_a_lost_create_reply_on_reconnect");
}

#[::core::prelude::v1::test]
fn new_session_notices_a_lost_create_reply_while_the_remote_host_stays_offline() {
    workspace_case(
        "new_session_notices_a_lost_create_reply_while_the_remote_host_stays_offline",
        |ws, window, cx, rt, listener, mut peer, mut events, mut rx| {
            assert!(!server::is_local(ws.endpoint()));
            ws.new_session();
            rt.block_on(async {
                assert_eq!(timeout(SHORT, request(&mut peer)).await.unwrap()["method"], "session.create");
            });
            drop(peer);
            // The notice doesn't have to wait for the workspace to drain the socket event.
            ws.on_msg(rt.block_on(message(&mut rx)), cx);
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), SESSION_NOTICE);
            let lost = rt.block_on(async { timeout(SHORT, events.recv()).await.unwrap().unwrap() });
            assert!(matches!(lost, control::Event::Lost(_)));
            ws.on_event(lost, window, cx);
            // Accept a reconnect attempt, but do not let a handshake complete.
            let _pending = rt.block_on(async { timeout(SHORT, listener.accept()).await.unwrap().unwrap() });
            assert!(matches!(ws.status(), Link::Lost(_)));
            assert!(events.try_recv().is_err(), "neither Back nor Gone was delivered");
            assert!(ws.toast.as_ref().is_some_and(|t| t.danger && t.wrap && t.text.as_ref() == SESSION_NOTICE));
            assert!(ws.pending_create_notices.is_empty());
        },
    );
}

#[::core::prelude::v1::test]
fn new_tab_in_session_notices_a_lost_create_reply_on_reconnect() {
    lost_create_notice(true, "new_tab_in_session_notices_a_lost_create_reply_on_reconnect");
}

const TEST_LOCAL: &str = "unix:///lab/this-computer.sock";

fn session_folder_case(name: &str, endpoint: &'static str, set_folder: bool, use_folder: bool, onboarding: bool) {
    workspace_case_with(
        name,
        Some(endpoint),
        |ctl| ctl,
        move |ws, _, _, rt, _, mut peer, _, _| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().to_str().unwrap();
            ws.local_server = TEST_LOCAL.into();
            if set_folder {
                ws.settings.new_session_default_folder = path.into();
            }
            if onboarding {
                ws.new_session_after_onboarding();
            } else {
                ws.create_session("Lab Alpha".into());
            }
            let rpc = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
            assert_eq!(rpc["method"], "session.create");
            assert_eq!(rpc["payload"]["label"].as_str(), (!onboarding).then_some("Lab Alpha"));
            assert!(rpc["payload"].get("cwd").is_none());
            let options = &rpc["payload"]["initial_windows"][0]["layout"]["block"]["options"];
            assert_eq!(options.get("cwd").and_then(Value::as_str), use_folder.then_some(path));
        },
    );
}

#[::core::prelude::v1::test]
fn new_session_sends_the_default_folder_to_this_computer() {
    session_folder_case("new_session_sends_the_default_folder_to_this_computer", TEST_LOCAL, true, true, false);
}

#[::core::prelude::v1::test]
fn new_session_omits_the_default_folder_on_another_host() {
    session_folder_case(
        "new_session_omits_the_default_folder_on_another_host",
        "unix:///lab/remote.sock",
        true,
        false,
        false,
    );
}

#[::core::prelude::v1::test]
fn new_session_omits_cwd_when_default_folder_is_empty() {
    session_folder_case("new_session_omits_cwd_when_default_folder_is_empty", TEST_LOCAL, false, false, false);
}

#[::core::prelude::v1::test]
fn session_after_onboarding_does_not_send_the_default_folder() {
    session_folder_case("session_after_onboarding_does_not_send_the_default_folder", TEST_LOCAL, true, false, true);
}

#[::core::prelude::v1::test]
fn missing_session_folder_is_omitted_and_named_in_a_notice() {
    workspace_case_with(
        "missing_session_folder_is_omitted_and_named_in_a_notice",
        Some(TEST_LOCAL),
        |ctl| ctl,
        |ws, _, cx, rt, _, mut peer, _, mut rx| {
            let dir = tempfile::tempdir().unwrap();
            let missing = dir.path().join("Lab Alpha").display().to_string();
            ws.local_server = TEST_LOCAL.into();
            ws.settings.new_session_default_folder = missing.clone();
            ws.new_session();
            rt.block_on(async {
                let rpc = timeout(SHORT, request(&mut peer)).await.unwrap();
                assert_eq!(rpc["method"], "session.create");
                assert!(rpc["payload"]["initial_windows"][0]["layout"]["block"]["options"].get("cwd").is_none());
                answer(&mut peer, &rpc, json!({"payload": {"session_id": "new"}})).await;
            });
            ws.on_msg(rt.block_on(message(&mut rx)), cx);
            let toast = ws.toast.as_ref().unwrap();
            assert!(toast.wrap);
            assert_eq!(
                toast.text.as_ref(),
                format!(
                    "Default folder “{missing}” isn’t available. The session starts in the server's default folder."
                )
            );
            let attach = rt.block_on(async { timeout(SHORT, request(&mut peer)).await.unwrap() });
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "new");
        },
    );
}

#[::core::prelude::v1::test]
fn new_session_shows_the_server_refusal_in_a_toast() {
    workspace_case("new_session_shows_the_server_refusal_in_a_toast", |ws, _, cx, rt, _, mut peer, _, mut rx| {
        ws.new_session();
        rt.block_on(async {
            let rpc = timeout(SHORT, request(&mut peer)).await.unwrap();
            assert_eq!(rpc["method"], "session.create");
            answer(&mut peer, &rpc, json!({"error":{"code":"bad_request", "message":"Cannot start fixture shell"}}))
                .await;
        });
        ws.on_msg(rt.block_on(message(&mut rx)), cx);
        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Cannot start fixture shell");
    });
}
