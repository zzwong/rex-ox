use super::*;
use crate::{
    palette::tests::{install_fixture_term, open_fixture_browser, show_fixture_listing},
    workspace::tests::{connect_test_peer, install_test_terminal_control, test_workspace_root_at},
};

const BROWSER_ENDPOINT: &str = "http://browser.example.invalid";

fn open_browser_peer(
    rt: &tokio::runtime::Runtime,
    listener: &tokio::net::TcpListener,
    endpoint: &str,
    cx: &mut App,
) -> (gpui_kit::WindowHandle<Workspace>, crate::workspace::tests::TestPeer) {
    let (ctl, _, peer) = rt.block_on(connect_test_peer(listener));
    let window = cx
        .open_window_sync(Default::default(), |window, cx| {
            cx.new(|cx| {
                let mut ws = test_workspace_root_at(rt.handle(), endpoint, window, cx);
                install_test_terminal_control(&mut ws, ctl, rt.handle().clone(), |err| panic!("{err}"));
                ws
            })
        })
        .unwrap();
    (window, peer)
}

async fn fixture_request(peer: &mut crate::workspace::tests::TestPeer, method: &str) -> Value {
    use futures::StreamExt;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        for _ in 0..32 {
            let msg = peer.next().await.unwrap().unwrap().into_text().unwrap();
            let request: Value = serde_json::from_str(&msg).unwrap();
            let received = request["method"].as_str().unwrap();
            if received == method {
                return request;
            }
            assert!(received == "session.list" || received.starts_with(session::TERMINAL_CREATOR), "{request}");
        }
        panic!("too many requests before {method}");
    })
    .await
    .unwrap_or_else(|_| panic!("missing {method} request"))
}

async fn reply_to_fixture_process(peer: &mut crate::workspace::tests::TestPeer, payload: Value) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    let request = fixture_request(peer, &format!("{}process", session::TERMINAL_CREATOR)).await;
    assert_eq!(request["payload"]["block_id"], "b1");
    let response = json!({"type": "response", "id": request["id"], "seq": 0, "payload": payload});
    peer.send(Message::text(response.to_string())).await.unwrap();
}

async fn fixture_go_write(peer: &mut crate::workspace::tests::TestPeer, app: &mut gpui_kit::TestApp) -> Value {
    tokio::select! {
        write = fixture_request(peer, "block.method") => write,
        never = async {
            loop {
                app.run_until_parked();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        } => never,
    }
}

async fn poll_fixture_ui(app: &mut gpui_kit::TestApp, ready: impl Fn(&App) -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            app.run_until_parked();
            if app.read(&ready) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("expected UI update");
}

async fn acknowledge_fixture_write(
    peer: &mut crate::workspace::tests::TestPeer,
    write: &Value,
    app: &mut gpui_kit::TestApp,
    recorded: impl Fn(&App) -> bool,
) {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    peer.send(Message::text(json!({"type": "response", "id": write["id"], "seq": 0, "payload": {}}).to_string()))
        .await
        .unwrap();
    poll_fixture_ui(app, recorded).await;
}

#[::core::prelude::v1::test]
fn path_browser_does_not_record_or_retry_a_refused_go_write() {
    use crate::workspace::tests::{install_test_terminal_peer_with_report, with_test_clipboard_workspace_at};
    use futures::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;

    with_test_clipboard_workspace_at(
        module_path!(),
        "path_browser_does_not_record_or_retry_a_refused_go_write",
        BROWSER_ENDPOINT,
        |workspace, app| {
            let (tx, mut reports) = tokio::sync::mpsc::unbounded_channel();
            let (rt, mut peer, host) = app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = install_test_terminal_peer_with_report(ws, move |why| {
                            let _ = tx.send(why);
                        });
                        install_fixture_term(ws);
                        open_fixture_browser(ws, Purpose::Go, "src", window, cx);
                        ws.palette_enter_at(true, false, Instant::now(), window, cx);
                        ws.run_pending(window, cx);
                        (rt, peer, permission_endpoint(ws.endpoint()).unwrap())
                    })
                    .unwrap()
            });
            rt.block_on(async {
                reply_to_fixture_process(&mut peer, json!({"child":{"pid":1}, "foreground":{"pid":1}})).await;
                let write = fixture_go_write(&mut peer, app).await;
                assert_eq!(write["payload"]["method"], "write");
                assert_eq!(write["payload"]["args"]["data"], "\x15cd -- '/fixture/src'\r");
                peer.send(Message::text(
                    json!({
                        "type": "response", "id": write["id"], "seq": 0,
                        "error": {"code": "not_found", "message": "write refused"},
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
                assert!(
                    tokio::time::timeout(Duration::from_secs(2), reports.recv())
                        .await
                        .unwrap()
                        .unwrap()
                        .contains("write refused")
                );
                let retry = tokio::time::timeout(Duration::from_millis(100), async {
                    while let Some(frame) = peer.next().await {
                        if let Message::Text(text) = frame.unwrap() {
                            let request: Value = serde_json::from_str(text.as_str()).unwrap();
                            assert_ne!(request["method"], "block.method", "refused Go was retried: {request}");
                        }
                    }
                })
                .await;
                assert!(retry.is_err(), "fixture peer closed unexpectedly");
            });
            app.run_until_parked();
            assert!(app.read(|cx| RecentPaths::for_host(cx, Some(&host)).is_empty()));
        },
    );
}

#[::core::prelude::v1::test]
fn path_browser_only_records_submitted_input_with_its_kind() {
    use crate::workspace::tests::{install_test_terminal_peer_with_report, with_test_clipboard_workspace_at};
    use futures::SinkExt;
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;

    with_test_clipboard_workspace_at(
        module_path!(),
        "path_browser_only_records_submitted_input_with_its_kind",
        BROWSER_ENDPOINT,
        |workspace, app| {
            let (dropped, mut reports) = tokio::sync::mpsc::unbounded_channel();
            let accept = |ws: &mut Workspace, ctrl, window: &mut Window, cx: &mut Context<Workspace>| {
                ws.palette_enter_at(ctrl, false, Instant::now(), window, cx);
                ws.run_pending(window, cx);
            };
            let (rt, _, mut peer, host) = app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, move |why| {
                            let _ = dropped.send(why);
                        });
                        open_fixture_browser(ws, Purpose::Insert, "fixture", window, cx);
                        accept(ws, false, window, cx);
                        assert!(ws.test_writes.borrow().is_empty(), "missing mirror must not send input");

                        install_fixture_term(ws);
                        (rt, listener, peer, permission_endpoint(ws.endpoint()).unwrap())
                    })
                    .unwrap()
            });
            let history = |cx: &App| RecentPaths::for_host(cx, Some(&host));
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        open_fixture_browser(ws, Purpose::Insert, "src", window, cx);
                        accept(ws, false, window, cx);
                        assert_eq!(ws.palette.as_ref().unwrap().query(cx), "~/src/");
                        ws.dismiss_palette(window, cx);
                        open_fixture_browser(ws, Purpose::Insert, "review's notes.txt", window, cx);
                        ws.dismiss_palette(window, cx);
                        open_fixture_browser(ws, Purpose::Insert, "bad\nname.txt", window, cx);
                        accept(ws, false, window, cx);
                        open_fixture_browser(ws, Purpose::Go, "fixture", window, cx);
                        accept(ws, false, window, cx);
                    })
                    .unwrap();
            });
            rt.block_on(async {
                reply_to_fixture_process(&mut peer, json!({"child":{"pid":1}, "foreground":{"pid":2}})).await;
                poll_fixture_ui(app, |cx| {
                    workspace
                        .read(cx)
                        .unwrap()
                        .toast
                        .as_ref()
                        .is_some_and(|toast| toast.text.as_ref() == "A program is running in this pane")
                })
                .await;
            });
            assert!(app.read(history).is_empty(), "busy Go must stay out of Recent");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        assert!(ws.test_writes.borrow().is_empty());
                        ws.write("b1", b"earlier input");
                        open_fixture_browser(ws, Purpose::Insert, "fixture", window, cx);
                        accept(ws, false, window, cx);
                        assert_eq!(ws.test_writes.borrow()[1].1, b"/fixture", "queued behind the previous write");
                    })
                    .unwrap();
            });
            app.run_until_parked();
            assert!(app.read(history).is_empty(), "queue acceptance isn't dispatch");
            rt.block_on(async {
                let first = fixture_request(&mut peer, "block.method").await;
                assert_eq!(first["payload"]["args"]["data"], "earlier input");
                peer.send(Message::text(
                    json!({
                        "type": "response", "id": first["id"], "seq": 0,
                        "error": {"code": "not_found", "message": "write refused"},
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
                assert!(
                    tokio::time::timeout(Duration::from_secs(2), reports.recv())
                        .await
                        .unwrap()
                        .unwrap()
                        .contains("write refused")
                );
            });
            app.run_until_parked();
            assert!(app.read(history).is_empty(), "dropped input must stay out of Recent");

            for (purpose, title, ctrl, wire, path, kind) in [
                (
                    Purpose::Insert,
                    "review's notes.txt",
                    false,
                    "'/fixture/review'\\''s notes.txt'",
                    "/fixture/review's notes.txt",
                    PathKind::File,
                ),
                (Purpose::Insert, "fixture", false, "/fixture", "/fixture", PathKind::Directory),
                (Purpose::Insert, "src", true, "/fixture/src", "/fixture/src", PathKind::Directory),
                (
                    Purpose::Insert,
                    "~/review's notes.txt",
                    false,
                    "'/fixture/review'\\''s notes.txt'",
                    "/fixture/review's notes.txt",
                    PathKind::File,
                ),
                (Purpose::Go, "~/src", true, "\x15cd -- '/fixture/src'\r", "/fixture/src", PathKind::Directory),
            ] {
                app.update(|cx| {
                    workspace
                        .update(cx, |ws, window, cx| {
                            open_fixture_browser(ws, purpose, title, window, cx);
                            accept(ws, ctrl, window, cx);
                        })
                        .unwrap();
                });
                let write = rt.block_on(async {
                    if purpose == Purpose::Go {
                        reply_to_fixture_process(&mut peer, json!({"child":{"pid":1}, "foreground":{"pid":1}})).await;
                        fixture_go_write(&mut peer, app).await
                    } else {
                        fixture_request(&mut peer, "block.method").await
                    }
                });
                assert_eq!(write["payload"]["args"]["data"], wire);
                let expected = RecentPath { path: path.into(), kind };
                rt.block_on(acknowledge_fixture_write(&mut peer, &write, app, |cx| {
                    RecentPaths::for_host(cx, Some(&host)).first() == Some(&expected)
                }));
            }
            let before = app.read(history);
            assert_eq!(
                before.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
                ["/fixture/src", "/fixture/review's notes.txt", "/fixture"]
            );
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        open_fixture_browser(ws, Purpose::Insert, "fixture", window, cx);
                        assert!(ws.palette.as_ref().unwrap().items.iter().any(|row| row.detail.is_some()));
                        ws.settings.recent_paths = false;
                        ws.refresh_status_palette(window, cx);
                        assert!(ws.palette.as_ref().unwrap().items.iter().all(|row| row.detail.is_none()));
                    })
                    .unwrap();
            });
            app.run_until_parked();
            assert_eq!(app.read(history), before);
        },
    );
}

#[::core::prelude::v1::test]
fn path_browser_refresh_preserves_selection() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_clipboard_workspace};
    with_test_clipboard_workspace(module_path!(), "path_browser_refresh_preserves_selection", |workspace, app| {
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let _fixture = install_test_terminal_peer(ws);
                    install_fixture_term(ws);
                    for purpose in [Purpose::Go, Purpose::Insert, Purpose::UploadTo, Purpose::Download] {
                        open_fixture_browser(ws, Purpose::Insert, "src", window, cx);
                        ws.palette.as_mut().unwrap().mode = Mode::Dirs(purpose);
                        ws.settings.recent_paths = !ws.settings.recent_paths;
                        ws.refresh_status_palette(window, cx);
                        assert_eq!(ws.palette.as_ref().unwrap().chosen_item().unwrap().title, "src", "{purpose:?}");
                        ws.dismiss_palette(window, cx);
                    }
                })
                .unwrap();
        });
    });
}

#[::core::prelude::v1::test]
fn path_browser_refresh_keeps_evicted_selection_empty() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_clipboard_workspace_at};
    with_test_clipboard_workspace_at(
        module_path!(),
        "path_browser_refresh_keeps_evicted_selection_empty",
        BROWSER_ENDPOINT,
        |workspace, app| {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        let _fixture = install_test_terminal_peer(ws);
                        install_fixture_term(ws);
                        let host = permission_endpoint(ws.endpoint()).unwrap();
                        let choice = RecentPaths::choice(cx);
                        RecentPaths::record(
                            cx,
                            &host,
                            RecentPath { path: "/fixture/old".into(), kind: PathKind::File },
                            choice,
                        );
                        open_fixture_browser(ws, Purpose::Insert, "~/old", window, cx);
                        for i in 0..5 {
                            let choice = RecentPaths::choice(cx);
                            RecentPaths::record(
                                cx,
                                &host,
                                RecentPath { path: format!("/fixture/new{i}"), kind: PathKind::File },
                                choice,
                            );
                        }
                        ws.refresh_recent_path_rows(&host, cx);
                        assert!(ws.palette.as_ref().unwrap().chosen_item().is_none());
                        ws.refresh_recent_path_rows(&host, cx);
                        let p = ws.palette.as_mut().unwrap();
                        assert!(p.chosen().is_none());
                        let next = p.item_at(1).unwrap().action.clone();
                        p.move_selection(1);
                        assert_eq!(p.chosen(), Some(next));
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn path_browser_receipts_from_different_windows_keep_choice_order() {
    use crate::workspace::tests::{install_test_terminal_peer_with_report, with_test_clipboard_workspace_at};

    with_test_clipboard_workspace_at(
        module_path!(),
        "path_browser_receipts_from_different_windows_keep_choice_order",
        BROWSER_ENDPOINT,
        |first, app| {
            let (rt, mut first_peer, mut second_peer, host) = app.update(|cx| {
                let (rt, listener, first_peer, host) = first
                    .update(cx, |ws, window, cx| {
                        let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |err| panic!("{err}"));
                        install_fixture_term(ws);
                        open_fixture_browser(ws, Purpose::Insert, "review's notes.txt", window, cx);
                        ws.palette_enter_at(false, false, Instant::now(), window, cx);
                        (rt, listener, peer, permission_endpoint(ws.endpoint()).unwrap())
                    })
                    .unwrap();
                let (second, second_peer) = open_browser_peer(&rt, &listener, BROWSER_ENDPOINT, cx);
                second
                    .update(cx, |ws, window, cx| {
                        assert_eq!(permission_endpoint(ws.endpoint()).as_deref(), Some(host.as_str()));
                        install_fixture_term(ws);
                        open_fixture_browser(ws, Purpose::Insert, "src", window, cx);
                        ws.palette_enter_at(true, false, Instant::now(), window, cx);
                        ws.run_pending(window, cx);
                    })
                    .unwrap();
                // Window frames can apply the pending choices out of order, too.
                first.update(cx, |ws, window, cx| ws.run_pending(window, cx)).unwrap();
                (rt, first_peer, second_peer, host)
            });
            let history = |cx: &App| RecentPaths::for_host(cx, Some(&host));
            let earlier = rt.block_on(fixture_request(&mut first_peer, "block.method"));
            let later = rt.block_on(fixture_request(&mut second_peer, "block.method"));
            assert_eq!(earlier["payload"]["args"]["data"], "'/fixture/review'\\''s notes.txt'");
            assert_eq!(later["payload"]["args"]["data"], "/fixture/src");
            assert!(app.read(history).is_empty());

            rt.block_on(acknowledge_fixture_write(&mut second_peer, &later, app, |cx| history(cx).len() == 1));
            assert_eq!(app.read(history)[0].path, "/fixture/src");
            rt.block_on(acknowledge_fixture_write(&mut first_peer, &earlier, app, |cx| history(cx).len() == 2));
            assert_eq!(
                app.read(history).iter().map(|path| path.path.as_str()).collect::<Vec<_>>(),
                ["/fixture/src", "/fixture/review's notes.txt"],
            );
        },
    );
}

#[::core::prelude::v1::test]
fn path_browser_receipt_refreshes_the_recorded_and_evicted_hosts() {
    use crate::workspace::tests::{install_test_terminal_peer_with_report, with_test_clipboard_workspace_at};

    with_test_clipboard_workspace_at(
        module_path!(),
        "path_browser_receipt_refreshes_the_recorded_and_evicted_hosts",
        BROWSER_ENDPOINT,
        |sender, app| {
            let (rt, listener, mut peer, host) = app.update(|cx| {
                sender
                    .update(cx, |ws, _, _| {
                        let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |err| panic!("{err}"));
                        install_fixture_term(ws);
                        (rt, listener, peer, permission_endpoint(ws.endpoint()).unwrap())
                    })
                    .unwrap()
            });
            let has_recent = |p: &Palette| p.items.iter().any(|row| row.detail.as_deref() == Some("Recent"));
            let [(same, _same_peer, _), (evicted, _evicted_peer, evicted_host), (other, _other_peer, _)] =
                app.update(|cx| {
                    [(true, false), (false, true), (false, false)].map(|(same_host, has_history)| {
                        let other;
                        let (peer_listener, endpoint) = if same_host {
                            (&listener, BROWSER_ENDPOINT)
                        } else {
                            other = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
                            let endpoint = if has_history {
                                "http://evicted.example.invalid"
                            } else {
                                "http://other.example.invalid"
                            };
                            (&other, endpoint)
                        };
                        let (handle, peer) = open_browser_peer(&rt, peer_listener, endpoint, cx);
                        let host = handle
                            .update(cx, |ws, window, cx| {
                                let host = permission_endpoint(ws.endpoint()).unwrap();
                                let selected = if has_history {
                                    let path = RecentPath { path: "/fixture/old.txt".into(), kind: PathKind::File };
                                    let choice = RecentPaths::choice(cx);
                                    assert_eq!(RecentPaths::record(cx, &host, path, choice), None);
                                    "~/old.txt"
                                } else {
                                    "review's notes.txt"
                                };
                                open_fixture_browser(ws, Purpose::Insert, selected, window, cx);
                                assert_eq!(has_recent(ws.palette.as_ref().unwrap()), has_history);
                                host
                            })
                            .unwrap();
                        (handle, peer, host)
                    })
                });
            app.update(|cx| {
                for i in 1..dirs::RECENT_HOSTS {
                    let path = RecentPath { path: "/elsewhere".into(), kind: PathKind::Directory };
                    let choice = RecentPaths::choice(cx);
                    assert_eq!(RecentPaths::record(cx, &format!("fixture-{i}"), path, choice), None);
                }
            });
            app.update(|cx| {
                sender
                    .update(cx, |ws, window, cx| {
                        open_fixture_browser(ws, Purpose::Insert, "review's notes.txt", window, cx);
                        ws.palette_enter_at(false, false, Instant::now(), window, cx);
                        ws.run_pending(window, cx);
                    })
                    .unwrap();
            });
            let write = rt.block_on(fixture_request(&mut peer, "block.method"));
            rt.block_on(acknowledge_fixture_write(&mut peer, &write, app, |cx| {
                !RecentPaths::for_host(cx, Some(&host)).is_empty()
            }));
            app.read(|cx| {
                let p = same.read(cx).unwrap().palette.as_ref().unwrap();
                assert!(has_recent(p));
                assert_eq!(p.chosen_item().unwrap().title, "review's notes.txt", "keep the listing row selected");
                assert!(RecentPaths::for_host(cx, Some(&evicted_host)).is_empty());
                let p = evicted.read(cx).unwrap().palette.as_ref().unwrap();
                assert!(!has_recent(p), "the evicted host must lose its stale Recent row");
                assert!(p.chosen_item().is_none(), "evicting the selected row must not select a different path");
                assert!(!has_recent(other.read(cx).unwrap().palette.as_ref().unwrap()));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn path_browser_refuses_old_replies_and_commits_after_reconnect() {
    use crate::workspace::tests::{
        accept_test_peer, accept_test_terminal_generation, install_test_terminal_peer_with_report,
        with_test_workspace_at,
    };
    use futures::StreamExt;
    use std::time::Duration;

    with_test_workspace_at(
        module_path!(),
        "path_browser_refuses_old_replies_and_commits_after_reconnect",
        BROWSER_ENDPOINT,
        |workspace, cx| {
            let (rt, listener, mut peer, ctl, identity, generation, home) = workspace
                .update(cx, |ws, window, cx| {
                    let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |err| panic!("{err}"));
                    install_fixture_term(ws);
                    ws.open_palette(Mode::Dirs(Purpose::Go), window, cx);
                    show_fixture_listing(ws.palette.as_mut().unwrap(), "fixture", cx);
                    let b = ws.palette.as_ref().unwrap().browse.as_ref().unwrap();
                    let (identity, generation, home) = (b.identity.clone(), b.connection.generation, b.home.clone());
                    ws.palette_enter_at(false, false, Instant::now(), window, cx);
                    (rt, listener, peer, ws.installed_control().unwrap().clone(), identity, generation, home)
                })
                .unwrap();
            rt.block_on(fixture_request(&mut peer, &format!("{}process", session::TERMINAL_CREATOR)));
            drop(peer);
            let mut replacement = rt.block_on(async {
                let peer = accept_test_peer(&listener, true).await;
                tokio::time::timeout(Duration::from_secs(2), ctl.wait_up()).await.unwrap();
                peer
            });
            assert_ne!(ctl.connection(), generation);

            workspace
                .update(cx, |ws, window, cx| {
                    accept_test_terminal_generation(ws, false);
                    assert!(ws.path_browser_connection("fixture", "b1").is_none(), "Back does not confirm attachment");
                    accept_test_terminal_generation(ws, true);
                    assert_eq!(ws.path_browser_connection("fixture", "b1").unwrap().generation, ctl.connection());
                    ws.browse_started(&identity, Some(json!({"home": "/late"})), window, cx);
                    ws.browse_listed(
                        &identity,
                        0,
                        dirs::ListQuery::new("~/", ""),
                        Some(json!({"path": "/late", "home": "/late", "status": "ok", "entries": []})),
                        cx,
                    );
                    let b = ws.matching_browse(&identity).unwrap();
                    assert_eq!(b.listing.as_ref().unwrap().path, "/fixture");
                    assert_eq!(b.home, home);
                    ws.browse_field("~/src/".into(), window, cx);
                    assert_eq!(ws.matching_browse(&identity).unwrap().request, 0);
                    ws.run_pending(window, cx);
                    assert!(ws.palette.is_none());
                    assert!(ws.test_writes.borrow().is_empty());
                    assert!(RecentPaths::for_host(cx, permission_endpoint(ws.endpoint()).as_deref()).is_empty());
                })
                .unwrap();
            assert!(
                rt.block_on(async {
                    tokio::time::timeout(Duration::from_millis(100), replacement.next()).await.is_err()
                }),
                "the stale browser sent a request to the replacement socket"
            );
        },
    );
}

#[::core::prelude::v1::test]
fn changing_download_directory_replaces_the_selection_for_enter_and_ctrl_enter() {
    let listing = |path: &str, asked: &str| dirs::Listing {
        query: dirs::ListQuery::new(asked, ""),
        path: path.into(),
        home: "/home/fixture".into(),
        status: "ok".into(),
        truncated: false,
        entries: vec![dirs::Entry { name: "a".into(), file: true }],
    };
    let mut b = Browse {
        identity: Arc::new(()),
        request: 0,
        purpose: Purpose::Download,
        block: "pane-a".into(),
        start: "~/".into(),
        home: String::new(),
        listing: None,
        narrowed: None,
        asked: Some(dirs::ListQuery::new("~/", "")),
        host: None,
        session: "fixture".into(),
        connection: PathBrowserConnection { generation: 1, incarnation: 1, quick_tab: None },
        bound: None,
        picked: Default::default(),
    };
    // A -> B -> A must accept only the newest reply for A.
    b.request = 3;
    let asked = dirs::ListQuery::new("~/", "");
    assert!(!b.accepts_listing(1, &asked, "~/"));
    assert!(b.accepts_listing(3, &asked, "~/"));
    b.show_listing(listing("/home/fixture", "~/"));
    b.picked.insert("a".into());
    let (items, _) = dirs::pick_rows(b.current("~/").unwrap(), "", &b.picked);
    let Action::Dir(pinned @ Step::Download { .. }) = items[0].action.clone() else { panic!("expected pinned row") };
    assert_eq!(b.download_step("~/", pinned.clone()), Some(pinned));

    b.show_listing(listing("/home/fixture/src", "~/src/"));
    let (items, _) = dirs::pick_rows(b.current("~/src/").unwrap(), "", &b.picked);
    assert_eq!(items.len(), 1, "no pinned download row remains");
    assert!(!items[0].current, "a same-named entry isn't ticked");
    let pick = Step::Pick { path: "/home/fixture/src/a".into(), dir: false };
    assert_eq!(items[0].action, Action::Dir(pick.clone()), "Enter only ticks this entry");
    assert_eq!(
        b.download_step("~/src/", pick),
        Some(Step::Download { dir: "/home/fixture/src".into(), names: vec!["a".into()] }),
        "Ctrl+Enter uses the current directory even before ticking again"
    );
}
