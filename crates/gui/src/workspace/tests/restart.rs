use super::*;

#[::core::prelude::v1::test]
fn restart_waits_for_ordered_paste_and_every_addressed_write_reply() {
    use super::creation_tests::{answer, request};
    use crate::updates::{
        idle,
        restart::{self, Blocked},
    };
    let mut app = gpui_kit::TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| {
        restart::Restart::default().install(true, cx);
        idle::install(cx);
    });
    let handle = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let (rt, mut peer) = handle.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    gpui_kit::VisualTestContext::from_window(handle.into(), &app).deactivate_window();
    app.simulate_window_visibility_change(handle.into(), gpui_kit::WindowVisibility::Hidden);
    let check = |app: &mut gpui_kit::TestAppContext, expected: Option<Blocked>| {
        app.update(|cx| {
            assert_eq!(restart::blocked(cx), expected);
            assert_eq!(idle::blocker("Wayland", cx), expected.map(Blocked::reason));
        })
    };
    check(&mut app, None);
    let mut queue = handle
        .update(&mut app, |ws, _, cx| {
            let (tx, rx) = super::ordered_queue::channel();
            ws.ordered_tx = Some(tx);
            ws.queue_pane_paste(Some("b1".into()), super::image_paste::PasteContent::Text("alpha".into()), cx);
            rx
        })
        .unwrap();
    check(&mut app, Some(Blocked::Input));
    drop(queue.try_recv().unwrap());
    check(&mut app, None);
    let input = handle.update(&mut app, |ws, _, _| ws.input.clone().unwrap()).unwrap();
    input.paste("s1", "b1", &"x".repeat(1_100_000), true);
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut bytes = 0;
            while bytes < 1_100_012 {
                let rpc = request(&mut peer).await;
                let chunk = rpc["payload"]["args"]["data"].as_str().unwrap();
                if bytes == 0 {
                    assert!(chunk.starts_with("\x1b[200~") && chunk.len() < 1_100_000);
                }
                bytes += chunk.len();
                check(&mut app, Some(Blocked::Input));
                answer(&mut peer, &rpc, json!({"payload": {}})).await;
            }
            while input.has_pending_input() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    });
    check(&mut app, None);
}

#[::core::prelude::v1::test]
fn restart_waits_for_queued_close_but_not_a_refusal() {
    use super::creation_tests::{answer, request};
    use crate::updates::restart;

    let mut app = gpui_kit::TestAppContext::single();
    app.update(|cx| restart::Restart::default().install(true, cx));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let (rt, mut peer) = window
        .update(&mut app, |ws, _, _| {
            let peer = install_ordered_test_terminal_peer(ws);
            ws.queue_undoable_close(
                ws.accepted_epoch(),
                "block.close",
                json!({"session_id":"fixture", "block_id":"b1"}),
            );
            peer
        })
        .unwrap();
    let blocked = || {
        app.update(|cx| restart::blocked_with(crate::attachments::UndoConsent::through_now(), cx))
            .is_some_and(|reason| reason.reason().contains("Undo Close"))
    };
    assert!(blocked());
    rt.block_on(async {
        let attach = request(&mut peer).await;
        assert_eq!(attach["method"], "session.attach");
        assert!(blocked());
        answer(&mut peer, &attach, json!({"error":{"code":"not_found","message":"gone"}})).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while blocked() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    });
    assert_eq!(app.update(restart::blocked), None);
}

#[::core::prelude::v1::test]
fn late_close_blocks_restart_for_the_full_hold_after_its_reply() {
    use super::creation_tests::{answer, request};
    use crate::{
        attachments::UndoConsent,
        updates::restart::{self, Blocked},
    };
    use tokio::time::{advance, pause, resume, timeout};

    let mut app = gpui_kit::TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| restart::Restart::default().install(true, cx));
    let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let (rt, mut peer, mut replies) = window
        .update(&mut app, |ws, _, _| {
            let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
            let replies = start_ordered_worker(ws, &rt);
            ws.queue_undoable_close(
                ws.accepted_epoch(),
                "session.close_window",
                json!({"session_id":"fixture", "window_id":"other"}),
            );
            (rt, peer, replies)
        })
        .unwrap();
    let wait = Duration::from_secs(5);
    rt.block_on(async {
        let attach = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(attach["method"], "session.attach");
        let view = json!({"session_id":"fixture", "revision":4, "windows":[{"window_id":"w1"},{"window_id":"other"}]});
        answer(&mut peer, &attach, json!({"payload":{"view":view}})).await;
        let close = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(close["method"], "session.close_window");
        assert_eq!(close["payload"]["undoable_for_secs"], 60);
        pause();
        advance(Duration::from_secs(16)).await;
        assert!(matches!(timeout(wait, replies.recv()).await.unwrap(), Some(Msg::Status(_))));
        advance(Duration::from_secs(18)).await;
        let before_reply = UndoConsent::through_now();
        assert_eq!(app.update(restart::blocked), Some(Blocked::UnconfirmedClose));
        assert_eq!(app.update(|cx| restart::blocked_with(before_reply, cx)), None);
        resume();
        // Undo holds the same transaction across its request. The restart
        // check must not wait for that transaction to finish to revoke consent.
        let (gate, connection) =
            window.update(&mut app, |ws, _, _| (ws.attachments.clone().unwrap(), ws.accepted_epoch())).unwrap();
        let busy = gate.begin(connection).await.unwrap();
        answer(&mut peer, &close, json!({"payload":{"revision":5}})).await;
        timeout(wait, async {
            while app.update(|cx| restart::blocked_with(before_reply, cx)).is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("late success must invalidate consent before attachment cleanup");
        let after_reply = UndoConsent::through_now();
        drop(busy);
        timeout(wait, async {
            while app.update(restart::blocked) == Some(Blocked::UnconfirmedClose) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(app.update(|cx| restart::blocked_with(before_reply, cx)), Some(Blocked::UndoClose));
        assert_eq!(app.update(|cx| restart::blocked_with(after_reply, cx)), None);
        pause();
        advance(Duration::from_secs(45)).await;
        assert_eq!(
            app.update(restart::blocked),
            Some(Blocked::UndoClose),
            "the local timeout is not evidence of processing"
        );
        // Keep the mock socket live across the control's 50-second silence
        // limit and check that the worker did not send the close again.
        resume();
        let ctl = window.update(&mut app, |ws, _, _| ws.installed_control().unwrap().clone()).unwrap();
        let read = ctl.request("session.view", json!({"session_id":"fixture"}));
        let next = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(next["method"], "session.view");
        answer(&mut peer, &next, json!({"payload":{"revision":5}})).await;
        timeout(wait, read).await.unwrap().unwrap();
        pause();
        advance(Duration::from_secs(17)).await;
        assert_eq!(app.update(restart::blocked), None);
    });
}

#[::core::prelude::v1::test]
fn restart_waits_for_boolean_undo_at_r31() {
    check_undo_blocker(31, "session.close_window", 60);
}

#[::core::prelude::v1::test]
fn restart_waits_for_timed_pane_undo_at_r33() {
    check_undo_blocker(33, "block.close", 600);
}

#[::core::prelude::v1::test]
fn restart_waits_for_session_undo_without_a_direct_attachment() {
    check_undo_blocker(41, "session.destroy", 600);
}

fn check_undo_blocker(revision: u64, method: &str, seconds: u64) {
    use crate::updates::{idle, restart};
    use rex_core::session::close::UndoHold;

    let mut app = gpui_kit::TestAppContext::single();
    app.update(|cx| {
        restart::Restart::default().install(true, cx);
        idle::install(cx);
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    gpui_kit::VisualTestContext::from_window(window.into(), &app).deactivate_window();
    app.simulate_window_visibility_change(window.into(), gpui_kit::WindowVisibility::Hidden);
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (control, _peer) =
            tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(&listener, false, revision));
        let (ctl, _events) = control.unwrap();
        let connection = ctl.connection();
        let attachments = Attachments::new(ctl.clone(), connection, "fixture".into());
        window
            .update(&mut app, |ws, _, _| {
                install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| panic!("{error}"));
                ws.attachments = Some(attachments.clone());
            })
            .unwrap();
        let blocker = || app.update(|cx| idle::blocker("Wayland", cx));
        assert_eq!(blocker(), None);
        tokio::time::pause();
        let session = if method == "session.destroy" { "other" } else { "fixture" };
        let mut tx = attachments.begin(connection).await.unwrap();
        let payload = tx.socket.undoable_with_hold(json!({"session_id":session}), UndoHold::Extended).unwrap();
        let hold = crate::attachments::close_lease(&payload);
        tx.finish_close(method, session, hold, (Ok(json!({})), None)).await.unwrap();
        drop(tx);
        assert!(blocker().is_some_and(|reason| reason.contains("Undo Close")));
        tokio::time::advance(Duration::from_secs(seconds)).await;
        assert!(blocker().is_some(), "keep the attachment expiry margin");
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(blocker(), None);
    });
}

#[::core::prelude::v1::test]
fn queued_chunks_join_per_block_in_order() {
    use super::terminal_streams::InstallId;

    let install = |b: &str| InstallId::for_test(if b == "a" { 1 } else { 2 });
    let chunk = |b: &str, s: &str| StreamData {
        install: install(b),
        message: DataMsg::Chunk { block: b.into(), bytes: s.as_bytes().to_vec() },
    };
    let bytes = |m: StreamData| match m.message {
        DataMsg::Chunk { block, bytes } => format!("{block}:{}", String::from_utf8(bytes).unwrap()),
        _ => "other".into(),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    for m in [chunk("a", "2"), chunk("a", "3"), chunk("b", "x"), chunk("a", "4")] {
        tx.send(m).unwrap();
    }
    let mut held = None;
    assert_eq!(bytes(join_chunks(chunk("a", "1"), &mut rx, &mut held)), "a:123");
    assert_eq!(bytes(join_chunks(held.take().unwrap(), &mut rx, &mut held)), "b:x");
    assert_eq!(bytes(held.take().unwrap()), "a:4");
    assert!(rx.try_recv().is_err());

    let big = "y".repeat(MAX_JOINED);
    tx.send(chunk("a", "z")).unwrap();
    assert_eq!(bytes(join_chunks(chunk("a", &big), &mut rx, &mut held)).len(), MAX_JOINED + 2);
    assert!(held.is_none());
    assert_eq!(bytes(rx.try_recv().unwrap()), "a:z");

    // A retired follower of the same block never joins its replacement's output.
    let retired = StreamData { install: InstallId::for_test(3), ..chunk("a", "old") };
    tx.send(chunk("a", "new")).unwrap();
    assert_eq!(bytes(join_chunks(retired, &mut rx, &mut held)), "a:old");
    assert_eq!(bytes(held.take().unwrap()), "a:new");
}
