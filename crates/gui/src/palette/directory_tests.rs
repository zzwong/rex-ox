use std::time::Duration;

use futures::{SinkExt, StreamExt};
use rex_core::{keys::RexKey, server::permission_endpoint};
use tokio::runtime::Runtime;
use tokio_tungstenite::tungstenite::Message;

use super::{browse_effects::BROWSE_PREFIX_DELAY, captions::NO_RESULTS, *};
use crate::{
    dirs::{PathKind, RecentPath},
    workspace::tests::{
        TestPeer, accept_test_peer, focused_pane_view, install_test_terminal_peer,
        install_test_terminal_peer_with_report, with_test_clipboard_workspace, with_test_clipboard_workspace_at,
    },
};

const PATH: &str = "/fixture/src";
const LIST_DIR: &str = "com.superlogical.terminal.list_dir";

type TestWindow = gpui_kit::WindowHandle<Workspace>;

#[::core::prelude::v1::test]
fn a_complete_listing_keeps_fuzzy_matching_without_another_read() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_complete_listing_keeps_fuzzy_matching_without_another_read",
        |window, app| {
            let (rt, mut peer) = open_browser(window, app, Purpose::Insert);
            let initial = next_request(app, &rt, &mut peer, |req| req["method"] == LIST_DIR);
            assert_eq!(initial["payload"]["args"], json!({"path":"~/", "files":true, "limit":2000}));
            let listing = json!([{"name":"board-notes.txt", "file":true}, {"name":".notes", "file":true}]);
            rt.block_on(respond(&mut peer, &initial, listed(false, listing)));
            wait_for_palette(window, app, &rt, |p, _| p.browse.as_ref().unwrap().listing.is_some());
            edit_browser(window, app, "~/bnt");
            app.read(|cx| {
                let p = window.read(cx).unwrap().palette.as_ref().unwrap();
                assert_eq!(p.chosen_item().unwrap().title, "board-notes.txt");
                assert!(p.browse_hint.is_none());
            });
            edit_browser(window, app, "~/.n");
            app.read(|cx| {
                assert_eq!(window.read(cx).unwrap().palette.as_ref().unwrap().chosen_item().unwrap().title, ".notes")
            });
            finish_debounce(app);
            no_list_request(&rt, &mut peer);
        },
    );
}

#[::core::prelude::v1::test]
fn prefix_reads_coalesce_and_backspace_widens_after_a_stale_reply() {
    with_test_clipboard_workspace(
        module_path!(),
        "prefix_reads_coalesce_and_backspace_widens_after_a_stale_reply",
        |window, app| {
            let (rt, mut peer) = open_browser(window, app, Purpose::Insert);
            let initial = next_request(app, &rt, &mut peer, |req| req["method"] == LIST_DIR);
            // The initial truncation may not be known when typing starts.
            edit_browser(window, app, "~/F");
            rt.block_on(respond(&mut peer, &initial, listed(true, json!([{"name":"Fig", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.browse.as_ref().unwrap().listing.is_some());
            app.advance_clock(BROWSE_PREFIX_DELAY / 2);
            edit_browser(window, app, "~/FI");
            app.run_until_parked();
            app.advance_clock(BROWSE_PREFIX_DELAY / 2);
            app.run_until_parked();
            no_list_request(&rt, &mut peer);
            let stale = prefix_request(app, &rt, &mut peer, "FI");

            edit_browser(window, app, "~/FIN");
            let narrow = prefix_request(app, &rt, &mut peer, "FIN");
            rt.block_on(respond(&mut peer, &narrow, listed(false, json!([{"name":"Final", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.chosen_item().is_some_and(|item| item.title == "Final"));

            // Same directory and prefix as the first request, but a different request sequence.
            edit_browser(window, app, "~/FI");
            let wider = prefix_request(app, &rt, &mut peer, "FI");
            rt.block_on(respond(
                &mut peer,
                &wider,
                listed(true, json!([{"name":"Fig", "file":true}, {"name":"Final", "file":true}])),
            ));
            wait_for_palette(window, app, &rt, |p, _| p.browse_hint == Some("Partial results. Type more of the name."));
            rt.block_on(respond(&mut peer, &stale, listed(false, json!([{"name":"Fiction", "file":true}]))));
            no_list_request(&rt, &mut peer);
            app.run_until_parked();
            app.read(|cx| {
                let p = window.read(cx).unwrap().palette.as_ref().unwrap();
                assert_eq!(p.shown.len(), 2);
                assert_eq!(p.chosen_item().unwrap().title, "Fig");
            });
            edit_browser(window, app, "~/");
            app.read(|cx| {
                let p = window.read(cx).unwrap().palette.as_ref().unwrap();
                assert_eq!(p.item_at(1).unwrap().title, "Fig");
                assert_eq!(p.browse_hint, Some("Partial listing. Type the start of a name to search the server."));
            });
            no_list_request(&rt, &mut peer);
        },
    );
}

#[::core::prelude::v1::test]
fn prefix_replies_distinguish_denied_failed_empty_and_hidden() {
    with_test_clipboard_workspace(
        module_path!(),
        "prefix_replies_distinguish_denied_failed_empty_and_hidden",
        |window, app| {
            let (rt, mut peer) = open_browser(window, app, Purpose::Insert);
            let initial = next_request(app, &rt, &mut peer, |req| req["method"] == LIST_DIR);
            rt.block_on(respond(&mut peer, &initial, listed(true, json!([{"name":".hidden", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.browse_hint.is_some());
            app.read(|cx| assert_eq!(window.read(cx).unwrap().palette.as_ref().unwrap().shown.len(), 1, "only Here"));

            edit_browser(window, app, "~/denied");
            let request = prefix_request(app, &rt, &mut peer, "denied");
            rt.block_on(respond(&mut peer, &request, json!({"path":"/fixture", "status":"denied", "entries":[]})));
            wait_for_palette(window, app, &rt, |p, cx| p.empty_text(cx) == "Not allowed to read this directory");

            edit_browser(window, app, "~/failed");
            let request = prefix_request(app, &rt, &mut peer, "failed");
            rt.block_on(
                peer.send(Message::text(
                    json!({"type":"response", "id":request["id"], "seq":0,
            "error":{"code":"busy", "message":"fixture"}})
                    .to_string(),
                )),
            )
            .unwrap();
            wait_for_palette(window, app, &rt, |p, cx| p.empty_text(cx) == "Could not read this directory");

            edit_browser(window, app, "~/absent");
            let request = prefix_request(app, &rt, &mut peer, "absent");
            rt.block_on(respond(&mut peer, &request, listed(false, json!([]))));
            wait_for_palette(window, app, &rt, |p, cx| p.empty_text(cx) == NO_RESULTS && p.shown.is_empty());

            edit_browser(window, app, "~/.H");
            let request = prefix_request(app, &rt, &mut peer, ".H");
            rt.block_on(respond(&mut peer, &request, listed(false, json!([{"name":".hidden", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.chosen_item().is_some_and(|item| item.title == ".hidden"));
        },
    );
}

#[::core::prelude::v1::test]
fn a_late_prefix_cannot_replace_the_listing_for_a_different_pane() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_late_prefix_cannot_replace_the_listing_for_a_different_pane",
        |window, app| {
            let (rt, mut peer) = open_browser(window, app, Purpose::Insert);
            let initial = next_request(app, &rt, &mut peer, |req| req["method"] == LIST_DIR);
            rt.block_on(respond(&mut peer, &initial, listed(true, json!([]))));
            wait_for_palette(window, app, &rt, |p, _| p.browse_hint.is_some());
            edit_browser(window, app, "~/new");
            let late = prefix_request(app, &rt, &mut peer, "new");
            app.update(|cx| {
                window
                    .update(cx, |ws, _, _| {
                        let mut view = focused_pane_view("com.superlogical.terminal.shell");
                        let tab = &mut view["windows"][0];
                        tab["focused_block_id"] = json!("b2");
                        tab["layers"][0]["blocks"][0]["block_id"] = json!("b2");
                        tab["layers"][0]["blocks"][0]["owner"] = json!("fixture-client");
                        ws.on_view(view);
                        assert_eq!(ws.focused_block().as_deref(), Some("b2"));
                        assert!(ws.path_browser_connection("fixture", "b1").is_none());
                    })
                    .unwrap()
            });
            rt.block_on(respond(&mut peer, &late, listed(false, json!([{"name":"new", "file":true}]))));
            rt.block_on(tokio_wait());
            app.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |ws, win, cx| {
                        assert!(ws.palette.as_ref().unwrap().browse.as_ref().unwrap().narrowed.is_none());
                        ws.browse_field("~/never-sent".into(), win, cx);
                    })
                    .unwrap()
            });
            finish_debounce(app);
            no_list_request(&rt, &mut peer);
            app.update(|cx| {
                window
                    .update(cx, |ws, win, cx| {
                        ws.dismiss_palette(win, cx);
                        ws.open_palette(Mode::Dirs(Purpose::Insert), win, cx);
                    })
                    .unwrap()
            });
            let process = next_request(app, &rt, &mut peer, |req| req["method"] == "com.superlogical.terminal.process");
            assert_eq!(process["payload"]["block_id"], "b2");
        },
    );
}

#[::core::prelude::v1::test]
fn narrowing_a_download_keeps_the_exact_checked_name_and_rejects_the_old_row() {
    with_test_clipboard_workspace(
        module_path!(),
        "narrowing_a_download_keeps_the_exact_checked_name_and_rejects_the_old_row",
        |window, app| {
            let (rt, mut peer) = open_browser(window, app, Purpose::Download);
            let initial = next_request(app, &rt, &mut peer, |req| req["method"] == LIST_DIR);
            rt.block_on(respond(&mut peer, &initial, listed(true, json!([{"name":"A.txt", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.browse_hint.is_some());
            let old = app.update(|cx| {
                window
                    .update(cx, |ws, _, cx| {
                        let p = ws.palette.as_mut().unwrap();
                        p.pick("/fixture/A.txt", cx);
                        RenderedRow::new(p, p.input.read(cx).value(), 1, p.item_at(1).unwrap())
                    })
                    .unwrap()
            });
            edit_browser(window, app, "~/a.");
            let request = prefix_request(app, &rt, &mut peer, "a.");
            rt.block_on(respond(&mut peer, &request, listed(false, json!([{"name":"a.txt", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.item_at(1).is_some_and(|i| i.title == "a.txt"));
            app.update(|cx| {
                window.update(cx, |ws, win, cx| {
            ws.accept_rendered_palette_row(&old, win, cx);
            assert!(ws.pending_action.is_none());
            let p = ws.palette.as_mut().unwrap();
            assert!(!p.item_at(1).unwrap().current, "case-insensitive matching must not check a different file");
            p.selected = 1;
            ws.browse_finish(Step::Pick { path: "/fixture/a.txt".into(), dir: false }, cx);
            assert!(matches!(&ws.pending_action, Some(PendingAction::Run(Action::Dir(Step::Download {dir, names})))
                if dir == "/fixture" && names == &["A.txt"]));
        }).unwrap()
            });
        },
    );
}

#[::core::prelude::v1::test]
fn enter_does_not_write_a_replacement_from_a_refreshed_listing() {
    use crate::palette::tests::install_fixture_term;
    with_test_clipboard_workspace(
        module_path!(),
        "enter_does_not_write_a_replacement_from_a_refreshed_listing",
        |window, app| {
            let (rt, mut peer) = open_browser(window, app, Purpose::Insert);
            let request = next_request(app, &rt, &mut peer, |req| req["method"] == LIST_DIR);
            app.update(|cx| {
                window
                    .update(cx, |ws, _, cx| {
                        install_fixture_term(ws);
                        let p = ws.palette.as_mut().unwrap();
                        p.browse.as_mut().unwrap().show_listing(dirs::parse_listing(
                            dirs::ListQuery::new("~/", ""),
                            &listed(false, json!([{"name":"selected", "file":true}])),
                        ));
                        p.refilter(cx);
                        p.selected = 1;
                    })
                    .unwrap()
            });
            rt.block_on(respond(&mut peer, &request, listed(false, json!([{"name":"replacement", "file":true}]))));
            wait_for_palette(window, app, &rt, |p, _| p.item_at(1).is_some_and(|item| item.title == "replacement"));
            app.update(|cx| {
                window
                    .update(cx, |ws, win, cx| {
                        assert_eq!(ws.palette.as_ref().unwrap().chosen(), None);
                        ws.palette_enter(false, win, cx);
                        assert!(ws.pending_action.is_none());
                        ws.run_pending(win, cx);
                        assert!(ws.test_writes.borrow().is_empty());
                        assert!(ws.palette.is_some());
                    })
                    .unwrap()
            });
        },
    );
}

fn listed(truncated: bool, entries: Value) -> Value {
    json!({"path":"/fixture", "home":"/fixture", "status":"ok", "truncated":truncated, "entries":entries})
}

fn open_browser(window: TestWindow, app: &mut gpui_kit::TestApp, purpose: Purpose) -> (Runtime, TestPeer) {
    app.update(|cx| {
        window
            .update(cx, |ws, win, cx| {
                let peer = install_test_terminal_peer(ws);
                tests::open_fixture_browser(ws, purpose, "review's notes.txt", win, cx);
                ws.palette.as_mut().unwrap().browse.as_mut().unwrap().listing = None;
                ws.browse_field("~/".into(), win, cx);
                peer
            })
            .unwrap()
    })
}

fn edit_browser(window: TestWindow, app: &mut gpui_kit::TestApp, text: &str) {
    app.update(|cx| window.update(cx, |ws, win, cx| ws.browse_field(text.into(), win, cx)).unwrap());
}

fn wait_for_palette(window: TestWindow, app: &gpui_kit::TestApp, rt: &Runtime, check: impl Fn(&Palette, &App) -> bool) {
    for _ in 0..150 {
        rt.block_on(tokio_wait());
        app.run_until_parked();
        if app.read(|cx| window.read(cx).unwrap().palette.as_ref().is_some_and(|p| check(p, cx))) {
            return;
        }
    }
    panic!("the browser did not display the expected result");
}

async fn tokio_wait() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

fn finish_debounce(app: &gpui_kit::TestApp) {
    app.run_until_parked();
    app.advance_clock(BROWSE_PREFIX_DELAY);
    app.run_until_parked();
}

fn prefix_request(app: &mut gpui_kit::TestApp, rt: &Runtime, peer: &mut TestPeer, prefix: &str) -> Value {
    finish_debounce(app);
    let request = next_request(app, rt, peer, |req| req["method"] == LIST_DIR);
    assert_eq!(request["payload"]["args"], json!({"path":"~/", "files":true, "limit":2000, "prefix":prefix}));
    request
}

fn no_list_request(rt: &Runtime, peer: &mut TestPeer) {
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_millis(80), async {
            while let Some(message) = peer.next().await {
                let request: Value = serde_json::from_str(message.unwrap().into_text().unwrap().as_str()).unwrap();
                assert_ne!(request["method"], LIST_DIR, "unexpected list_dir: {request}");
                respond(peer, &request, json!({})).await;
            }
        })
        .await;
    });
}

#[::core::prelude::v1::test]
fn go_to_directory_types_cd_before_keys_entered_during_the_check() {
    check_confirmation("go_to_directory_types_cd_before_keys_entered_during_the_check", Reply::Idle);
}

#[::core::prelude::v1::test]
fn go_to_directory_releases_held_keys_unchanged_when_busy() {
    check_confirmation("go_to_directory_releases_held_keys_unchanged_when_busy", Reply::Busy);
}

#[::core::prelude::v1::test]
fn go_to_directory_releases_held_keys_if_a_pid_is_missing() {
    check_confirmation("go_to_directory_releases_held_keys_if_a_pid_is_missing", Reply::MissingPid);
}

#[::core::prelude::v1::test]
fn go_to_directory_rejects_idle_reply_after_reconnect() {
    check_confirmation("go_to_directory_rejects_idle_reply_after_reconnect", Reply::Reconnect);
}

fn pin_browser_pane(ws: &mut Workspace) {
    let mut view = focused_pane_view("com.superlogical.terminal.shell");
    view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b1"});
    crate::workspace::tests::show_test_snapshot(ws, view);
    crate::workspace::tests::pin_test_quick_tab(ws);
}

fn move_browser_pane(ws: &mut Workspace) {
    let mut view = ws.snapshot().raw().clone();
    let mut other = view["windows"][0].clone();
    other["window_id"] = json!("peer");
    view["windows"][0]["focused_block_id"] = json!("b2");
    view["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!("b2");
    view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b2"});
    view["windows"].as_array_mut().unwrap().push(other);
    crate::workspace::tests::show_test_snapshot(ws, view);
    assert!(ws.is_terminal_block("b1"));
    assert_eq!(ws.main_focused_block(), Some("b2"));
}

#[::core::prelude::v1::test]
fn quick_insert_path_rechecks_the_pane_after_picker_confirmation() {
    with_test_clipboard_workspace(
        module_path!(),
        "quick_insert_path_rechecks_the_pane_after_picker_confirmation",
        |handle, app| {
            app.update(|cx| {
                handle
                    .update(cx, |ws, window, cx| {
                        let (_rt, _peer) = install_test_terminal_peer(ws);
                        tests::install_fixture_term(ws);
                        pin_browser_pane(ws);
                        tests::open_fixture_browser(ws, Purpose::Insert, "review's notes.txt", window, cx);
                        ws.palette_enter_at(true, false, Instant::now(), window, cx);
                        assert!(ws.pending_action.is_some());
                        move_browser_pane(ws);
                        ws.run_pending(window, cx);
                        assert!(ws.test_writes.borrow().is_empty());
                    })
                    .unwrap()
            });
        },
    );
}

#[::core::prelude::v1::test]
fn quick_go_to_directory_rechecks_the_pane_after_process_lookup() {
    check_confirmation("quick_go_to_directory_rechecks_the_pane_after_process_lookup", Reply::Moved);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reply {
    Idle,
    Moved,
    Busy,
    MissingPid,
    Reconnect,
}

fn check_confirmation(name: &str, reply: Reply) {
    with_test_clipboard_workspace_at(module_path!(), name, "http://browser.example.invalid", move |workspace, app| {
        let (rt, listener, mut peer, ctl, host) = app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |err| panic!("{err}"));
                    let ctl = ws.installed_control().unwrap().clone();
                    tests::install_fixture_term(ws);
                    if reply == Reply::Moved {
                        pin_browser_pane(ws);
                    }
                    tests::open_fixture_browser(ws, Purpose::Go, "src", window, cx);
                    ws.palette_enter_at(true, false, Instant::now(), window, cx);
                    ws.run_pending(window, cx);
                    assert!(ws.palette.is_none());
                    (rt, listener, peer, ctl, permission_endpoint(ws.endpoint()).unwrap())
                })
                .unwrap()
        });
        let connection = ctl.connection();
        let process_method = format!("{}process", session::TERMINAL_CREATOR);
        let process = next_request(app, &rt, &mut peer, |req| req["method"] == process_method);
        assert_eq!(process["payload"]["block_id"], "b1");

        let type_key = |app: &mut gpui_kit::TestApp| {
            app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('l'), cx)).unwrap());
        };
        if reply != Reply::Reconnect {
            type_key(app);
        }
        if reply == Reply::Moved {
            app.update(|cx| workspace.update(cx, |ws, _, _| move_browser_pane(ws)).unwrap());
        }
        rt.block_on(async {
            let payload = match reply {
                Reply::Busy => json!({"child":{"pid":1}, "foreground":{"pid":2}}),
                Reply::MissingPid => json!({"child":{"pid":1}}),
                Reply::Idle | Reply::Reconnect | Reply::Moved => json!({"child":{"pid":1}, "foreground":{"pid":1}}),
            };
            respond(&mut peer, &process, payload).await;
        });
        if reply == Reply::Reconnect {
            // Deliver the idle reply, then reconnect without polling the UI task or applying Back to the workspace.
            rt.block_on(peer.close(None)).unwrap();
            drop(peer);
            peer = rt.block_on(accept_test_peer(&listener, true));
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), ctl.wait_up()).await.expect("control did not reconnect");
            });
            assert_ne!(ctl.connection(), connection);
            app.run_until_parked();
            app.update(|cx| assert!(!workspace.read(cx).unwrap().forward_connection_ready()));
            type_key(app);
        }

        let pane_input = |req: &Value| req["method"] == "client.key" || req["payload"]["method"] == "write";
        let first = next_request(app, &rt, &mut peer, pane_input);
        let key = if reply == Reply::Idle {
            assert_eq!(first["payload"]["args"]["data"], dirs::cd_input(PATH), "first pane input: {first}");
            assert!(app.read(|cx| RecentPaths::for_host(cx, Some(&host)).is_empty()));
            rt.block_on(respond(&mut peer, &first, json!({})));
            next_request(app, &rt, &mut peer, pane_input)
        } else {
            first
        };
        assert_eq!(key["method"], "client.key", "expected only the later key, got: {key}");
        assert_eq!(key["payload"]["key"], RexKey::typed('l').to_json());
        app.run_until_parked();
        app.read(|cx| {
            let recent = RecentPaths::for_host(cx, Some(&host));
            if reply == Reply::Idle {
                assert_eq!(recent, [RecentPath { path: PATH.into(), kind: PathKind::Directory }]);
            } else {
                assert!(recent.is_empty());
            }
            let message = match reply {
                Reply::Busy => "A program is running in this pane",
                Reply::MissingPid => "Could not check the pane's foreground process",
                _ => return,
            };
            assert_eq!(workspace.read(cx).unwrap().toast.as_ref().unwrap().text.as_ref(), message);
        });
    });
}

fn next_request(
    app: &mut gpui_kit::TestApp,
    rt: &Runtime,
    peer: &mut TestPeer,
    matches: impl Fn(&Value) -> bool,
) -> Value {
    for _ in 0..150 {
        app.run_until_parked();
        let Ok(message) = rt.block_on(async { tokio::time::timeout(Duration::from_millis(20), peer.next()).await })
        else {
            continue;
        };
        let request: Value = serde_json::from_str(message.unwrap().unwrap().into_text().unwrap().as_str()).unwrap();
        if matches(&request) {
            return request;
        }
        rt.block_on(respond(peer, &request, json!({})));
    }
    panic!("expected request was not sent");
}

async fn respond(peer: &mut TestPeer, request: &Value, payload: Value) {
    let response = json!({"type":"response", "id":request["id"], "seq":0, "payload":payload});
    peer.send(Message::text(response.to_string())).await.unwrap();
}
