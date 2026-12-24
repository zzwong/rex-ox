use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use gpui_kit::{App, WindowHandle};
use rex_core::{keys::RexKey, session::FocusRequest};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio_tungstenite::tungstenite::Message;

use super::super::{
    Workspace,
    presenter_window::PresenterWindow,
    terminal_keys::HeldKeys,
    tests::{TestPeer, accept_test_later_handshake, bootstrap_test_terminal_peer, with_test_workspace},
};

/// Fixture: tab `one` has `pane` beside `shell`; tab `two` has `plugin`, which this client cannot draw.
fn view(revision: u64, pane: Option<Value>, plugin: Option<Value>) -> Value {
    let row = |id: &str, flavor: &str, availability: Option<Value>| {
        let mut row = json!({"block_id": id, "flavor": flavor});
        if let Some(availability) = availability {
            row["availability"] = availability;
        }
        row
    };
    json!({"session_id": "fixture", "revision": revision, "active_window_id": "one", "windows": [
        {"window_id": "one", "focused_block_id": "pane", "layers": [{"kind": "tiled",
            "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "pane"}, "after": {"block_id": "shell"}}},
            "blocks": [row("pane", "com.superlogical.terminal.shell", pane),
                       row("shell", "com.superlogical.terminal.shell", None)]}]},
        {"window_id": "two", "focused_block_id": "plugin", "layers": [{"kind": "tiled",
            "layout": {"block_id": "plugin"},
            "blocks": [row("plugin", "example.lab.pane", plugin)]}]}
    ]})
}

fn crashed() -> Value {
    json!({"state": "unavailable", "reason": "plugin_crashed", "message": "the plugin crashed",
           "retry_at": "2026-12-17T15:01:48.742922594-05:00"})
}

fn availability_event(block: &str, availability: Option<Value>) -> Value {
    let mut payload = json!({"block_id": block});
    if let Some(availability) = availability {
        payload["availability"] = availability;
    }
    json!({"type": "session_event", "payload": {"session_id": "fixture",
        "event": {"type": "block_availability_changed", "payload": payload}}})
}

fn deliver(owner: WindowHandle<Workspace>, cx: &mut App, connection: Option<u64>, event: Value) {
    owner
        .update(cx, |ws, window, cx| {
            let connection = connection.unwrap_or_else(|| ws.accepted_epoch());
            ws.on_server_event(1, &event, (connection, Instant::now(), window), cx);
        })
        .unwrap();
}

/// Returns input and view requests, answering and skipping others such as terminal streams.
async fn next_request(peer: &mut TestPeer) -> Value {
    loop {
        let frame = peer.next().await.unwrap().unwrap();
        let Message::Text(text) = frame else { continue };
        let request: Value = serde_json::from_str(&text).unwrap();
        if matches!(request["method"].as_str(), Some("client.key" | "block.method" | "session.view")) {
            return request;
        }
        let reply = json!({"type": "response", "id": request["id"], "seq": 0, "payload": {}});
        peer.send(Message::text(reply.to_string())).await.unwrap();
    }
}

fn next(rt: &Runtime, peer: &mut TestPeer) -> Value {
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), next_request(peer)).await })
        .expect("nothing reached the server")
}

fn any_next(rt: &Runtime, peer: &mut TestPeer) -> Value {
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let frame = peer.next().await.unwrap().unwrap();
                if let Message::Text(text) = frame {
                    return serde_json::from_str(&text).unwrap();
                }
            }
        })
        .await
        .expect("nothing reached the server")
    })
}

fn answer(rt: &Runtime, peer: &mut TestPeer, request: &Value, payload: Value) {
    rt.block_on(async {
        let reply = json!({"type": "response", "id": request["id"], "seq": 0, "payload": payload});
        peer.send(Message::text(reply.to_string())).await.unwrap();
    });
}

fn two_pane_view(revision: u64, focused: &str, pane: Option<Value>) -> Value {
    let mut first = view(revision, pane, None);
    first["windows"][0]["focused_block_id"] = json!(focused);
    first
}

fn nothing_sent(rt: &Runtime, peer: &mut TestPeer) {
    let sent = rt.block_on(async { tokio::time::timeout(Duration::from_millis(150), next_request(peer)).await });
    assert!(sent.is_err(), "unexpected request: {sent:?}");
}

fn typed_key(request: &Value) -> &str {
    assert_eq!(request["method"], "client.key", "{request}");
    request["payload"]["key"]["text"].as_str().unwrap()
}

fn type_key(owner: WindowHandle<Workspace>, cx: &mut App, c: char) {
    owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed(c), cx)).unwrap();
}

fn attach(owner: WindowHandle<Workspace>, cx: &mut App, first: Value) -> (Runtime, TestPeer) {
    owner
        .update(cx, |ws, _, _| {
            let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
            assert!(ws.apply_view(first));
            (rt, peer)
        })
        .unwrap()
}

#[::core::prelude::v1::test]
fn a_failure_while_visible_discards_typing_and_recovery_reads_the_row_again() {
    with_test_workspace(
        module_path!(),
        "a_failure_while_visible_discards_typing_and_recovery_reads_the_row_again",
        |owner, cx| {
            let (rt, mut peer) = attach(owner, cx, view(1, None, None));
            type_key(owner, cx, 'a');
            assert_eq!(typed_key(&next(&rt, &mut peer)), "a");

            deliver(owner, cx, None, availability_event("pane", Some(crashed())));
            owner
                .update(cx, |ws, _, _| {
                    let availability = ws.pane_availability("pane").expect("the event shows at once");
                    assert_eq!(availability.message.as_deref(), Some("the plugin crashed"));
                    assert_eq!(ws.stage_focused_block(), Some("pane"));
                    assert!(ws.snapshot().block("pane").is_some());
                    assert!(ws.pane_availability("shell").is_none());
                })
                .unwrap();
            type_key(owner, cx, 'x');
            nothing_sent(&rt, &mut peer);

            // A view read before the failure, at the same revision, does not undo it.
            owner.update(cx, |ws, _, _| ws.on_view(view(1, None, None))).unwrap();
            assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_some()).unwrap());

            deliver(owner, cx, None, availability_event("pane", None));
            assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_none()).unwrap());
            let refresh = next(&rt, &mut peer);
            assert_eq!(refresh["method"], "session.view");
            // The refreshed row carries what changed with the recovery.
            let mut recovered = view(2, None, None);
            recovered["windows"][0]["layers"][0]["blocks"][0]["title"] = json!("Lab Alpha restored");
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.apply_view(recovered));
                    assert_eq!(ws.snapshot().block("pane").unwrap().raw()["title"], "Lab Alpha restored");
                    assert!(ws.pane_availability("pane").is_none());
                })
                .unwrap();
            type_key(owner, cx, 'z');
            // The key typed while the pane was down never arrives.
            assert_eq!(typed_key(&next(&rt, &mut peer)), "z");
            nothing_sent(&rt, &mut peer);
        },
    );
}

#[::core::prelude::v1::test]
fn a_pane_that_starts_unavailable_takes_no_input_and_its_removal_clears_it() {
    with_test_workspace(
        module_path!(),
        "a_pane_that_starts_unavailable_takes_no_input_and_its_removal_clears_it",
        |owner, cx| {
            let (rt, mut peer) = attach(owner, cx, view(1, Some(json!({"state": "starting"})), Some(crashed())));
            owner
                .update(cx, |ws, _, _| {
                    // An unfamiliar or quiet state is still unavailable.
                    assert!(ws.pane_availability("pane").is_some());
                    assert!(ws.pane_availability("plugin").is_some());
                    assert_eq!(ws.stage_focused_block(), Some("pane"));
                })
                .unwrap();
            type_key(owner, cx, 'x');
            nothing_sent(&rt, &mut peer);

            deliver(
                owner,
                cx,
                None,
                json!({"type": "session_event", "payload": {"session_id": "fixture",
                "event": {"type": "block_closed", "payload": {"block_id": "plugin"}}}}),
            );
            let mut removed = view(2, Some(json!({"state": "starting"})), None);
            removed["windows"].as_array_mut().unwrap().pop();
            owner
                .update(cx, |ws, _, _| {
                    // The last view still carries the row until a newer view replaces it.
                    assert!(ws.pane_availability("plugin").is_some());
                    assert!(ws.apply_view(removed));
                    assert!(ws.pane_availability("plugin").is_none());
                    assert!(ws.pane_availability("pane").is_some());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn late_events_from_a_replaced_connection_or_another_session_change_nothing() {
    with_test_workspace(
        module_path!(),
        "late_events_from_a_replaced_connection_or_another_session_change_nothing",
        |owner, cx| {
            let (rt, mut peer) = attach(owner, cx, view(1, None, None));
            let live = owner.update(cx, |ws, _, _| ws.accepted_epoch()).unwrap();
            deliver(owner, cx, Some(live + 1), availability_event("pane", Some(crashed())));
            let mut other = availability_event("pane", Some(crashed()));
            other["payload"]["session_id"] = json!("other");
            deliver(owner, cx, None, other);
            assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_none()).unwrap());
            type_key(owner, cx, 'a');
            assert_eq!(typed_key(&next(&rt, &mut peer)), "a");

            // A report on the old socket gives way once another handshake is accepted.
            deliver(owner, cx, None, availability_event("plugin", Some(crashed())));
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.pane_availability("plugin").is_some());
                    accept_test_later_handshake(ws);
                    assert_ne!(ws.accepted_epoch(), live);
                    assert!(ws.pane_availability("plugin").is_none());
                })
                .unwrap();
            deliver(owner, cx, Some(live), availability_event("pane", Some(crashed())));
            assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_none()).unwrap());
        },
    );
}

#[::core::prelude::v1::test]
fn a_reconnect_and_its_view_keep_the_pane_unavailable() {
    with_test_workspace(module_path!(), "a_reconnect_and_its_view_keep_the_pane_unavailable", |owner, cx| {
        let (rt, mut peer) = attach(owner, cx, view(1, None, None));
        owner
            .update(cx, |ws, _, _| {
                assert!(ws.apply_view(view(2, Some(crashed()), None)));
                assert!(ws.pane_availability("pane").is_some());
            })
            .unwrap();
        type_key(owner, cx, 'x');
        nothing_sent(&rt, &mut peer);
        owner
            .update(cx, |ws, _, _| {
                accept_test_later_handshake(ws);
                // The replaced connection's reports are gone; the view still says unavailable.
                assert!(ws.pane_availability("pane").is_some());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_pane_in_its_own_window_shows_the_state_and_takes_no_input() {
    with_test_workspace(module_path!(), "a_pane_in_its_own_window_shows_the_state_and_takes_no_input", |owner, cx| {
        let (rt, mut peer) = attach(owner, cx, view(1, None, None));
        let presenter: WindowHandle<PresenterWindow> =
            owner.update(cx, |ws, _, cx| ws.open_test_presenter("one", cx).downcast().unwrap()).unwrap();
        presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
        deliver(owner, cx, None, availability_event("pane", Some(crashed())));
        owner
            .update(cx, |ws, _, _| {
                let mut surfaces = 0;
                ws.for_each_surface(|ws| {
                    surfaces += 1;
                    assert!(ws.pane_availability("pane").is_some());
                });
                assert_eq!(surfaces, 2, "the main window and the presenter");
            })
            .unwrap();
        let target = presenter.update(cx, |this, _, cx| this.input_target(cx)).unwrap().expect("presenter target");
        assert_eq!(target.block, "pane");
        let send = |cx: &mut App, c: char| {
            owner
                .update(cx, |ws, _, cx| {
                    let mut held = HeldKeys::default();
                    ws.send_surface_key(&mut held, Some(target.clone()), RexKey::typed(c), &[], None, cx);
                })
                .unwrap();
        };
        send(cx, 'x');
        nothing_sent(&rt, &mut peer);
        deliver(owner, cx, None, availability_event("pane", None));
        assert_eq!(next(&rt, &mut peer)["method"], "session.view");
        send(cx, 'z');
        assert_eq!(typed_key(&next(&rt, &mut peer)), "z");
    });
}

#[::core::prelude::v1::test]
fn relative_focus_away_from_an_unavailable_pane_leaves_typing_for_the_new_pane() {
    with_test_workspace(
        module_path!(),
        "relative_focus_away_from_an_unavailable_pane_leaves_typing_for_the_new_pane",
        |owner, cx| {
            let (rt, mut peer) = attach(owner, cx, two_pane_view(1, "pane", Some(crashed())));
            owner
                .update(cx, |ws, _, cx| {
                    ws.submit_focus(FocusRequest::NextPane { wrap: true });
                    ws.send_key(RexKey::typed('x'), cx);
                })
                .unwrap();
            let focus = any_next(&rt, &mut peer);
            assert_eq!(focus["method"], "session.focus_next_pane");
            answer(&rt, &mut peer, &focus, json!({"revision": 2}));
            let key = next(&rt, &mut peer);
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["key"]["text"], "x");
            assert!(key["payload"].get("block_id").is_none());
            answer(&rt, &mut peer, &key, json!({}));
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.apply_view(two_pane_view(2, "shell", Some(crashed()))));
                })
                .unwrap();
            nothing_sent(&rt, &mut peer);
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_toward_an_unavailable_pane_discards_typing() {
    // Rex moves to a pane hidden by zoom too.
    for zoomed in [None, Some("shell")] {
        with_test_workspace(
            module_path!(),
            "relative_focus_toward_an_unavailable_pane_discards_typing",
            move |owner, cx| {
                let mut first = two_pane_view(1, "shell", Some(crashed()));
                first["windows"][0]["tiled_zoomed_block_id"] = json!(zoomed);
                let (rt, mut peer) = attach(owner, cx, first);
                owner
                    .update(cx, |ws, _, cx| {
                        ws.submit_focus(FocusRequest::NextPane { wrap: true });
                        ws.send_key(RexKey::typed('x'), cx);
                    })
                    .unwrap();
                let focus = any_next(&rt, &mut peer);
                assert_eq!(focus["method"], "session.focus_next_pane");
                answer(&rt, &mut peer, &focus, json!({"revision": 2}));
                nothing_sent(&rt, &mut peer);
                owner
                    .update(cx, |ws, _, _| {
                        assert!(ws.apply_view(two_pane_view(2, "pane", Some(crashed()))));
                        assert!(ws.pane_availability("pane").is_some());
                    })
                    .unwrap();
                nothing_sent(&rt, &mut peer);
            },
        );
    }
}

#[::core::prelude::v1::test]
fn a_newer_view_clears_a_reported_failure() {
    with_test_workspace(module_path!(), "a_newer_view_clears_a_reported_failure", |owner, cx| {
        let (rt, mut peer) = attach(owner, cx, view(1, None, None));
        deliver(owner, cx, None, availability_event("pane", Some(crashed())));
        assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_some()).unwrap());
        owner.update(cx, |ws, _, _| assert!(ws.apply_view(view(2, None, None)))).unwrap();
        assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_none()).unwrap());
        type_key(owner, cx, 'a');
        assert_eq!(typed_key(&next(&rt, &mut peer)), "a");
    });
}

#[::core::prelude::v1::test]
fn block_closed_forgets_a_reported_failure_before_the_next_view() {
    with_test_workspace(module_path!(), "block_closed_forgets_a_reported_failure_before_the_next_view", |owner, cx| {
        let (rt, mut peer) = attach(owner, cx, view(1, None, None));
        deliver(owner, cx, None, availability_event("pane", Some(crashed())));
        assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_some()).unwrap());
        deliver(
            owner,
            cx,
            None,
            json!({"type": "session_event", "payload": {"session_id": "fixture",
                "event": {"type": "block_closed", "payload": {"block_id": "pane"}}}}),
        );
        assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_none()).unwrap());
        type_key(owner, cx, 'a');
        assert_eq!(typed_key(&next(&rt, &mut peer)), "a");
    });
}

#[::core::prelude::v1::test]
fn a_reported_failure_stays_while_the_control_is_down_at_r42() {
    with_test_workspace(module_path!(), "a_reported_failure_stays_while_the_control_is_down_at_r42", |owner, cx| {
        let (rt, peer, ctl) = owner
            .update(cx, |ws, _, _| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (connected, peer) = rt.block_on(async {
                    tokio::join!(
                        rex_core::control::Control::connect(&endpoint),
                        crate::workspace::tests::accept_test_peer_with_revision(&listener, false, 42)
                    )
                });
                let (ctl, _events) = connected.unwrap();
                crate::workspace::tests::install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |err| {
                    panic!("{err}")
                });
                assert!(ws.apply_view(view(1, None, None)));
                (rt, peer, ctl)
            })
            .unwrap();
        deliver(owner, cx, None, availability_event("pane", Some(crashed())));
        assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_some()).unwrap());

        drop(peer);
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while ctl.is_up() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        });
        owner
            .update(cx, |ws, _, _| {
                assert!(!ws.is_connected());
                assert!(ws.pane_availability("pane").is_some(), "the card stays while the control is down");
                ws.on_view(view(1, None, None));
                assert!(ws.pane_availability("pane").is_some(), "an older view does not clear the report");
            })
            .unwrap();

        owner.update(cx, |ws, _, _| accept_test_later_handshake(ws)).unwrap();
        owner
            .update(cx, |ws, _, _| {
                assert!(ws.apply_view(view(2, None, None)));
                assert!(ws.pane_availability("pane").is_none());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_new_control_at_an_older_revision_drops_the_old_controls_report() {
    with_test_workspace(
        module_path!(),
        "a_new_control_at_an_older_revision_drops_the_old_controls_report",
        |owner, cx| {
            let _old = attach(owner, cx, view(1, None, None));
            deliver(owner, cx, None, availability_event("pane", Some(crashed())));
            assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_some()).unwrap());
            let (rt, mut peer) = owner
                .update(cx, |ws, _, _| {
                    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                    let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
                    let endpoint = format!("http://{}", listener.local_addr().unwrap());
                    let (connected, peer) = rt.block_on(async {
                        tokio::join!(
                            rex_core::control::Control::connect(&endpoint),
                            crate::workspace::tests::accept_test_peer_with_revision(&listener, false, 41)
                        )
                    });
                    let (ctl, _events) = connected.unwrap();
                    assert_eq!(ctl.connection(), 1);
                    crate::workspace::tests::install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| {
                        panic!("{error}")
                    });
                    assert!(ws.apply_view(view(1, None, None)));
                    assert!(ws.pane_availability("pane").is_none());
                    (rt, peer)
                })
                .unwrap();
            type_key(owner, cx, 'a');
            assert_eq!(typed_key(&next(&rt, &mut peer)), "a");
        },
    );
}

#[::core::prelude::v1::test]
fn a_new_control_at_the_same_revision_drops_the_old_controls_report() {
    with_test_workspace(
        module_path!(),
        "a_new_control_at_the_same_revision_drops_the_old_controls_report",
        |owner, cx| {
            let _old = attach(owner, cx, view(1, None, None));
            deliver(owner, cx, None, availability_event("pane", Some(crashed())));
            assert!(owner.update(cx, |ws, _, _| ws.pane_availability("pane").is_some()).unwrap());
            let (rt, mut peer) = owner
                .update(cx, |ws, _, _| {
                    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                    let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
                    let endpoint = format!("http://{}", listener.local_addr().unwrap());
                    let (connected, peer) = rt.block_on(async {
                        tokio::join!(
                            rex_core::control::Control::connect(&endpoint),
                            crate::workspace::tests::accept_test_peer_with_revision(&listener, false, 47)
                        )
                    });
                    let (ctl, _events) = connected.unwrap();
                    assert_eq!(ctl.connection(), 1);
                    crate::workspace::tests::install_test_terminal_control(ws, ctl, rt.handle().clone(), |error| {
                        panic!("{error}")
                    });
                    assert!(ws.apply_view(view(1, None, None)));
                    assert!(ws.pane_availability("pane").is_none());
                    (rt, peer)
                })
                .unwrap();
            type_key(owner, cx, 'a');
            assert_eq!(typed_key(&next(&rt, &mut peer)), "a");
        },
    );
}

#[::core::prelude::v1::test]
fn an_available_main_window_pane_has_one_accessible_node() {
    use crate::motion::Style;
    use crate::workspace::tests::{install_test_terminal_peer, show_test_snapshot, with_test_native_input_workspace};

    with_test_native_input_workspace(
        module_path!(),
        "an_available_main_window_pane_has_one_accessible_node",
        |workspace, cx| {
            cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(600.0)));
            let _fixture = workspace
                .update(cx, |ws, _, _| {
                    let (rt, peer) = install_test_terminal_peer(ws);
                    ws.motion = Style::Off;
                    let mut first = two_pane_view(1, "pane", None);
                    first["windows"][0]["layers"][0]["blocks"][0]["title"] = json!("Lab Alpha");
                    show_test_snapshot(ws, first);
                    (rt, peer)
                })
                .unwrap();
            cx.simulate_accessibility_activation();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                let labelled = tree["nodes"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|node| &node["aria"])
                    .filter(|aria| aria["label"] == "Lab Alpha")
                    .count();
                assert_eq!(labelled, 1, "expected one node for an available pane in {tree}");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_main_window_unavailable_pane_describes_its_state_without_a_visible_header() {
    use crate::motion::Style;
    use crate::settings::HeaderMode;
    use crate::workspace::tests::{install_test_terminal_peer, show_test_snapshot, with_test_native_input_workspace};

    with_test_native_input_workspace(
        module_path!(),
        "a_main_window_unavailable_pane_describes_its_state_without_a_visible_header",
        |workspace, cx| {
            cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(600.0)));
            let _fixture = workspace
                .update(cx, |ws, _, _| {
                    let (rt, peer) = install_test_terminal_peer(ws);
                    ws.motion = Style::Off;
                    ws.settings.pane_headers = HeaderMode::Hidden;
                    let mut first = two_pane_view(1, "pane", Some(crashed()));
                    first["windows"][0]["layers"][0]["blocks"][0]["title"] = json!("Lab Alpha");
                    show_test_snapshot(ws, first);
                    (rt, peer)
                })
                .unwrap();
            cx.simulate_accessibility_activation();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                let pane = tree["nodes"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|node| &node["aria"])
                    .find(|aria| aria["role"] == "Group" && aria["label"] == "Lab Alpha")
                    .unwrap_or_else(|| panic!("no main-window pane node in {tree}"));
                assert_eq!(pane["description"], "Pane unavailable. The plugin crashed.");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_presented_unavailable_pane_describes_its_state_on_the_accessibility_tree() {
    use crate::motion::Style;
    use crate::workspace::tests::{install_test_terminal_peer, show_test_snapshot, with_test_native_input_workspace};

    with_test_native_input_workspace(
        module_path!(),
        "a_presented_unavailable_pane_describes_its_state_on_the_accessibility_tree",
        |workspace, cx| {
            cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(600.0)));
            let (presenter, _rt, _peer) = workspace
                .update(cx, |ws, _, cx| {
                    let (rt, peer) = install_test_terminal_peer(ws);
                    ws.motion = Style::Off;
                    let mut first = two_pane_view(1, "pane", Some(crashed()));
                    first["windows"][0]["layers"][0]["blocks"][0]["title"] = json!("Lab Alpha");
                    show_test_snapshot(ws, first);
                    (ws.open_test_presenter("one", cx), rt, peer)
                })
                .unwrap();
            let app = cx.cx.clone();
            let mut presenter = gpui_kit::VisualTestContext::from_window(presenter, &app);
            presenter.update(|window, _| window.activate_window());
            presenter.simulate_accessibility_activation();
            presenter.run_until_parked();
            presenter.update(|window, cx| {
                window.draw(cx).clear(cx);
                let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                let pane = tree["nodes"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|node| &node["aria"])
                    .find(|aria| aria["label"] == "Lab Alpha")
                    .unwrap_or_else(|| panic!("no pane node in {tree}"));
                assert_eq!(pane["description"], "Pane unavailable. The plugin crashed.");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn an_unavailable_pane_is_offered_no_size_until_a_newer_view_restores_it() {
    with_test_workspace(
        module_path!(),
        "an_unavailable_pane_is_offered_no_size_until_a_newer_view_restores_it",
        |owner, cx| {
            let (rt, mut peer) = attach(owner, cx, view(1, None, None));
            owner
                .update(cx, |ws, _, cx| {
                    ws.terminals.install_test_follower("pane");
                    let pane = rex_core::pane::Pane::new(0).unwrap();
                    crate::workspace::tests::install_test_mirror(ws, "pane", pane);
                    ws.on_view(view(2, Some(crashed()), None));
                    ws.want_size("pane", 80, 24, (8, 16), true, cx);
                })
                .unwrap();
            nothing_sent(&rt, &mut peer);
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_view(view(3, None, None));
                    ws.want_size("pane", 80, 24, (8, 16), true, cx);
                })
                .unwrap();
            let request = next(&rt, &mut peer);
            assert!(
                matches!(request["method"].as_str(), Some("session.own_block" | "block.method")),
                "no size request after recovery: {request}"
            );
        },
    );
}
