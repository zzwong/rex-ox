use super::*;
use crate::{
    palette::Action,
    workspace::file_transfer::tests::{label, titles},
};

fn exit_during_drag(name: &str, change: HostChange) {
    use crate::workspace::tests::drag_resize::{
        down, input, motion, next_request, reply, request, request_method, up, with_divider_using,
    };
    use gpui_kit::{MouseButton, point, px};
    use serde_json::json;

    with_divider_using(module_path!(), name, move |handle, cx, rt, mut peer, mut ordered| {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("fixture.txt");
        std::fs::write(&file, "fixture").unwrap();
        let plan = UploadPlan::new(&[file], LIMITS).unwrap();
        let commit = Arc::new(TransferCommit::default());
        let copying = Progress { phase: Phase::Copying, done: 0, total: 1 };
        let (_tx, progress) = watch::channel(copying);
        handle
            .update(cx, |ws, _, _| {
                let ctl = Arc::new(ws.installed_control().unwrap().clone());
                let connection = ws.accepted_epoch();
                let session = ws.shown_id().to_owned();
                let task = rt.spawn({
                    let (ctl, commit, session) = (ctl.clone(), commit.clone(), session.clone());
                    async move {
                        let target = fs_transfer::Target {
                            ctl: &ctl,
                            connection,
                            server: "unused.invalid",
                            session: &session,
                            working_dir: "/fixture",
                        };
                        fs_transfer::upload_with_commit(target, &plan, None, &commit, |_| {})
                            .await
                            .map(|upload| Outcome::Uploaded(upload.path))
                    }
                });
                ws.file_transfer.job = Some(Job {
                    id: ws.file_transfer.next(),
                    connection,
                    label: label(Direction::Upload),
                    state: State::Running {
                        progress,
                        seen: copying,
                        commit: commit.clone(),
                        settling: false,
                        stopping: None,
                        task: TransferTask::new(task, commit.clone()),
                    },
                });
            })
            .unwrap();
        rt.block_on(async {
            let id = request(&mut peer, "block_creator.list", json!({})).await;
            reply(&mut peer, id, json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})).await;
            let id = request_method(&mut peer, "session.new_block").await["id"].clone();
            reply(&mut peer, id, json!({"block_id":"transfer-block"})).await;
            request_method(&mut peer, "com.superlogical.fs.upload_begin").await;
        });
        assert_eq!(commit.block_id(), Some("transfer-block"));
        let presenter = handle
            .update(cx, |ws, _, cx| {
                let tab = ws.snapshot().active_window_id().unwrap().to_owned();
                ws.open_test_presenter(&tab, cx)
            })
            .unwrap();
        let grab = handle.read(cx).unwrap().surface.placement.dividers[0].bounds.center();
        let at = point(grab.x + px(25.), grab.y);
        input(handle, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
        handle
            .update(cx, |ws, window, cx| {
                match change {
                    HostChange::CloseWindow => assert!(ws.defer_transfer_close(window, cx)),
                    HostChange::Quit => ws.request_transfer_quit(window, cx),
                    _ => unreachable!(),
                }
                assert!(ws.palette.is_some());
                assert!(presenter.update(cx, |_, _, _| ()).is_ok(), "a vetoed exit must leave the presenter open");
                assert!(!ws.transfer_exit_pending(cx));
                assert!(ws.surface.drag.is_some(), "showing the confirmation is not a commitment");
                assert_eq!(ws.ordered_tx.as_ref().unwrap().pending(), 1);
                ws.palette.as_mut().unwrap().move_selection(1);
                ws.palette_accept(window, cx);
            })
            .unwrap();
        input(handle, cx, [up(at)]);
        assert!(ordered.try_recv().is_err(), "release before the next frame must not submit");
        assert!(handle.read(cx).unwrap().transfer_exit_pending(cx));
        rt.block_on(async {
            // Keep the block.close reply held so the window is still present for dispatch.
            loop {
                let call = next_request(&mut peer).await;
                match call["method"].as_str() {
                    Some("session.list") => (),
                    Some("block.close") => {
                        assert_eq!(call["payload"], json!({"session_id":"s", "block_id":"transfer-block"}));
                        break;
                    }
                    _ => panic!("unexpected request while closing the transfer: {call}"),
                }
            }
        });
        input(
            handle,
            cx,
            [motion(at, Some(MouseButton::Left)), up(at), down(grab), motion(at, Some(MouseButton::Left)), up(at)],
        );
        assert!(handle.read(cx).unwrap().surface.drag.is_none());
        assert!(ordered.try_recv().is_err(), "exit must cancel the old drag and block new ones");
    });
}

#[::core::prelude::v1::test]
fn drag_resize_close_cancels_only_on_commit_and_blocks_recapture_during_cleanup() {
    exit_during_drag(
        "drag_resize_close_cancels_only_on_commit_and_blocks_recapture_during_cleanup",
        HostChange::CloseWindow,
    );
}

#[::core::prelude::v1::test]
fn drag_resize_quit_cancels_only_on_commit_and_blocks_recapture_during_cleanup() {
    exit_during_drag("drag_resize_quit_cancels_only_on_commit_and_blocks_recapture_during_cleanup", HostChange::Quit);
}

#[::core::prelude::v1::test]
fn closing_or_quitting_asks_first_in_either_transfer_direction() {
    for (direction, running, noun) in [
        (Direction::Upload, "An upload is running", "upload"),
        (Direction::Download, "A download is running", "download"),
    ] {
        for (change, label, verb) in [
            (HostChange::CloseWindow, "Close Anyway", "Closing this window"),
            (HostChange::Quit, "Quit Anyway", "Quitting"),
        ] {
            let page = Page::Leave { direction, change };
            let (rows, field) = page.rows();
            assert_eq!(titles(&page), ["Keep Going", label]);
            assert_eq!(rows[0].action, Action::Back);
            assert_eq!(rows[1].action, Action::Transfer(Choice::Leave));
            assert_eq!(field, running);
            assert_eq!(page.detail(), Some((vec![], format!("{verb} stops the current {noun}."))));
        }
    }
}

fn exit_while_creating(name: &str, change: HostChange, release: bool) {
    use crate::workspace::tests::{
        drag_resize::{next_request, reply, request, request_method},
        install_test_terminal_peer, with_test_workspace,
    };
    use futures::StreamExt;
    use serde_json::json;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), name, move |handle, cx| {
        let downloads = tempfile::tempdir().unwrap();
        let (rt, mut peer, mut result) = handle
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer(ws);
                let binding = Binding {
                    connection: ws.accepted_epoch(),
                    client: ws.installed_control().unwrap().client_id.clone(),
                    server: ws.endpoint().to_owned(),
                    session: ws.shown_id().to_owned(),
                    block: ws.focused_block().unwrap(),
                    host: "Fixture".into(),
                    home: String::new(),
                };
                let what = What::Download { names: vec!["sample.bin".into()], to: downloads.path().to_owned() };
                ws.run_transfer(Offer { id: 0, binding, dir: "/fixture".into(), what }, cx);
                let State::Running { task, .. } = &ws.file_transfer.job.as_ref().unwrap().state else {
                    panic!("expected a running download");
                };
                (rt, peer, task.result.clone())
            })
            .unwrap();
        let create = rt.block_on(async {
            let id = request(&mut peer, "block_creator.list", json!({})).await;
            reply(&mut peer, id, json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})).await;
            request_method(&mut peer, "session.new_block").await["id"].clone()
        });
        assert_eq!(downloads.path().read_dir().unwrap().count(), 1);

        let confirmed_at = Instant::now();
        let cleanup = handle
            .update(cx, |ws, window, cx| {
                match change {
                    HostChange::CloseWindow => assert!(ws.defer_transfer_close(window, cx)),
                    HostChange::Quit => ws.request_transfer_quit(window, cx),
                    _ => unreachable!(),
                }
                ws.palette.as_mut().unwrap().move_selection(1);
                ws.palette_accept(window, cx);
                assert!(ws.transfer_exit_pending(cx));
                cx.global::<TransferExits>().closing.get(&handle.window_id()).cloned()
            })
            .unwrap();

        rt.block_on(async {
            if release {
                reply(&mut peer, create, json!({"block_id":"transfer-block"})).await;
                let close = loop {
                    let call = next_request(&mut peer).await;
                    if call["method"] != "session.list" {
                        break call;
                    }
                };
                assert_eq!(close["method"], "block.close");
                assert_eq!(close["payload"], json!({"session_id":"fixture", "block_id":"transfer-block"}));
                assert!(tokio::time::timeout(Duration::from_millis(40), &mut result).await.is_err());
                reply(&mut peer, close["id"].clone(), json!({})).await;
            }
            if let Some(cleanup) = cleanup {
                tokio::time::timeout(EXIT_CLOSE_LIMIT + Duration::from_secs(1), cleanup).await.unwrap();
            }
            let outcome = tokio::time::timeout(EXIT_CLOSE_LIMIT + Duration::from_secs(1), result).await.unwrap();
            if release {
                assert_eq!(outcome, Some(Outcome::Cancelled));
            } else {
                assert_eq!(outcome, Some(Outcome::BlockUnconfirmed));
                assert!(confirmed_at.elapsed() >= EXIT_CLOSE_LIMIT);
            }
            assert_eq!(downloads.path().read_dir().unwrap().count(), 0);

            let unexpected = tokio::time::timeout(Duration::from_millis(40), async {
                while let Some(message) = peer.next().await {
                    if let Message::Text(text) = message.unwrap() {
                        let call: serde_json::Value = serde_json::from_str(&text).unwrap();
                        if call["method"] != "session.list" {
                            return Some(call);
                        }
                    }
                }
                None
            })
            .await;
            assert!(!matches!(unexpected, Ok(Some(_))), "{unexpected:?}");
        });
    });
}

#[::core::prelude::v1::test]
fn restart_waits_for_download_after_publication_starts() {
    use crate::workspace::tests::{
        drag_resize::{reply, request, request_method},
        install_test_terminal_peer, with_test_workspace,
    };
    use futures::{SinkExt, StreamExt};
    use serde_json::json;
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    with_test_workspace(module_path!(), "restart_waits_for_download_after_publication_starts", |handle, cx| {
        let source = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("sample.bin"), b"fixture").unwrap();
        let archive = std::process::Command::new("tar")
            .args(["--format=ustar", "-cf", "-", "sample.bin"])
            .current_dir(source.path())
            .output()
            .unwrap();
        assert!(archive.status.success());
        let (published, publication) = tokio::sync::oneshot::channel();
        let (rt, mut peer) = handle
            .update(cx, |ws, _, _| {
                let (rt, peer) = install_test_terminal_peer(ws);
                let ctl = ws.installed_control().unwrap().clone();
                let connection = ctl.connection();
                let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                rt.spawn(async move {
                    let (stream, _) = listener.accept().await.unwrap();
                    #[allow(clippy::result_large_err)]
                    let protocol = |req: &Request, mut response: Response| {
                        response
                            .headers_mut()
                            .insert("Sec-WebSocket-Protocol", req.headers()["Sec-WebSocket-Protocol"].clone());
                        Ok(response)
                    };
                    let mut data = tokio_tungstenite::accept_hdr_async(stream, protocol).await.unwrap();
                    data.next().await.unwrap().unwrap();
                    let mut welcome = vec![0x81];
                    welcome.extend([9; 16]);
                    welcome.extend([0; 3]);
                    welcome.extend(0u32.to_le_bytes());
                    welcome.extend(1u64.to_le_bytes());
                    data.send(Message::binary(welcome)).await.unwrap();
                    data.send(Message::binary(archive.stdout)).await.unwrap();
                    data.send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() })))
                        .await
                        .unwrap();
                    let _ = data.next().await;
                });
                let commit = Arc::new(TransferCommit::tracking_download_writes());
                let dst = downloads.path().to_owned();
                let run = commit.clone();
                let task = rt.spawn(async move {
                    let target = fs_transfer::Target {
                        ctl: &ctl,
                        connection,
                        server: &endpoint,
                        session: "fixture",
                        working_dir: "/fixture",
                    };
                    let result =
                        fs_transfer::download_with_commit(target, &["sample.bin".into()], &dst, "Sample", run, |_| {})
                            .await;
                    published.send(result.map(|download| download.path)).unwrap();
                    std::future::pending().await
                });
                let seen = Progress { phase: Phase::Finishing, done: 7, total: 7 };
                let (_, progress) = watch::channel(seen);
                ws.file_transfer.job = Some(Job {
                    id: ws.file_transfer.next(),
                    connection,
                    label: label(Direction::Download),
                    state: State::Running {
                        progress,
                        seen,
                        commit: commit.clone(),
                        settling: false,
                        stopping: None,
                        task: TransferTask::new(task, commit),
                    },
                });
                (rt, peer)
            })
            .unwrap();
        rt.block_on(async {
            let id = request(&mut peer, "block_creator.list", json!({})).await;
            reply(&mut peer, id, json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})).await;
            let id = request_method(&mut peer, "session.new_block").await["id"].clone();
            reply(&mut peer, id, json!({"block_id":"transfer-block"})).await;
            let id = request_method(&mut peer, "com.superlogical.fs.download_begin").await["id"].clone();
            reply(&mut peer, id, json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw","roots":1,"entries":1,"size":7})).await;
            let published = tokio::time::timeout(Duration::from_secs(3), publication).await.unwrap().unwrap().unwrap();
            assert_eq!(std::fs::read(published).unwrap(), b"fixture");
        });
        handle
            .update(cx, |ws, _, cx| {
                assert!(ws.file_transfer.job.as_ref().unwrap().settling());
                assert!(ws.file_transfer.host_change_page(HostChange::Quit).is_none());
                assert!(ws.restart_blocked_by_transfer(cx), "restart must wait until the running job settles");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn close_window_waits_for_pending_transfer_creation_and_close() {
    exit_while_creating("close_window_waits_for_pending_transfer_creation_and_close", HostChange::CloseWindow, true);
}

#[::core::prelude::v1::test]
fn quit_leaves_unanswered_transfer_creation_unconfirmed() {
    exit_while_creating("quit_leaves_unanswered_transfer_creation_unconfirmed", HostChange::Quit, false);
}
