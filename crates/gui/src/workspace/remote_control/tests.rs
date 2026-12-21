use super::*;
use crate::workspace::tests::{
    TestPeer, accept_test_peer, connect_test_peer, focused_pane_view, open_test_workspace_at, reconnect_test_peer,
    test_control_peer, with_test_clipboard_workspace_at,
};
use futures::{SinkExt, StreamExt};
use std::path::{Path, PathBuf};
use tokio::{runtime::Runtime, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;

const LOCAL: &str = "/lab/local.sock";
const BUILD: &str = "ssh://build/lab/local.sock";

fn profile(path: &Path, global: bool) -> Settings {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let value =
        json!({"remote_control": global, "remote_hosts": [{"id": "build-id", "name": "Build host", "address": BUILD}]});
    std::fs::write(path, value.to_string()).unwrap();
    crate::settings::remote_control::migrate(path, LOCAL).unwrap();
    let settings = Settings::load_from_path(path);
    let local = settings.remote_control_source(LOCAL, LOCAL).unwrap();
    Settings::set_remote_control_grant(path, &local, false).unwrap()
}

#[::core::prelude::v1::test]
fn the_global_and_host_grant_are_both_required() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for global in [false, true] {
        let settings = profile(&path, global);
        let local = settings.remote_control_source(LOCAL, LOCAL).unwrap();
        let remote = settings.remote_control_source(LOCAL, BUILD).unwrap();
        for host in [&local, &remote] {
            let address = if host == &local { LOCAL } else { BUILD };
            for allowed in [false, true] {
                let settings = Settings::set_remote_control_grant(&path, host, allowed).unwrap();
                assert_eq!(authorize(&settings, Some(host), LOCAL, address).is_ok(), global && allowed);
            }
        }
        assert!(authorize(&settings, Some(&local), LOCAL, BUILD).is_err());
        assert!(authorize(&settings, Some(&remote), LOCAL, "https://unknown.test").is_err());
        assert!(authorize(&settings, None, LOCAL, BUILD).is_err());
    }
}

#[::core::prelude::v1::test]
fn the_notice_uses_local_and_sanitized_text() {
    let requester = json!({"info":{"kind":"app","name":"D\u{202e}emo\n\u{001b} · UI"}, "principal":{"kind":"tailscale","login":"private@example.test"}});
    let text = notice("Build host", &requester, "Split Pane");
    assert_eq!(text, "Build host · Demo  UI (Tailscale) · Split Pane");
    assert_eq!(
        notice("Build host", &Value::Null, "Split Pane"),
        "Build host · Unknown requester (Unknown identity) · Split Pane"
    );
    let paired = json!({"info": {"kind": "cli"},
        "principal": {"kind": "paired_device", "transport": "pairing", "display": "Private fixture name"}});
    assert_eq!(notice("Build host", &paired, "Split Pane"), "Build host · CLI (Unknown identity) · Split Pane");
}

fn two_panes() -> Value {
    let mut view = focused_pane_view("com.superlogical.terminal.shell");
    view["session_id"] = json!("s1");
    view["windows"][0]["layers"][0]["blocks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"block_id": "b2", "flavor": "com.superlogical.terminal.shell"}));
    view
}

fn attach(ws: &mut Workspace, rt: &Handle, ctl: Control, settings: &Settings, address: &str) {
    ws.local_server = LOCAL.into();
    assert_eq!(ws.endpoint(), address);
    ws.settings = settings.clone();
    ws.remote_control = State::new(settings, LOCAL, address);
    ws.rt = rt.clone();
    let connection = ctl.connection();
    crate::workspace::tests::bootstrap_test_control(ws, ctl, connection);
    crate::workspace::tests::mark_test_attached(ws);
    crate::workspace::tests::show_test_session(ws, "s1");
    crate::workspace::tests::show_test_snapshot(ws, two_panes());
}

fn run(ws: &mut Workspace, id: &str, action: &str, args: Value, requester: Value, cx: &mut Context<Workspace>) {
    ws.perform_requested(
        ws.accepted_epoch(),
        &json!({
            "call_id": id, "action": action, "args": args, "session_id": "s1", "block_id": "b1", "requester": requester,
        }),
        cx,
    );
}

fn receive(rt: &Runtime, peer: &mut TestPeer) -> Value {
    rt.block_on(async {
        let msg = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
        serde_json::from_str(msg.to_text().unwrap()).unwrap()
    })
}

fn reply_only(rt: &Runtime, peer: &mut TestPeer, id: &str, code: &str) -> Value {
    let request = receive(rt, peer);
    assert_eq!(request["method"], "client.reply", "{request}");
    assert_eq!(request["payload"]["call_id"], id);
    assert_eq!(request["payload"]["error"]["code"], code);
    request
}

async fn send_call_event(
    peer: &mut TestPeer,
    events: &mut mpsc::UnboundedReceiver<control::Event>,
    seq: u64,
    kind: &str,
    payload: &Value,
) -> control::Event {
    let envelope = json!({"type":"event", "seq":seq, "payload":{"type":kind, "payload":payload}});
    peer.send(Message::text(envelope.to_string())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap()
}

fn expect_no_request(rt: &Runtime, peer: &mut TestPeer) {
    rt.block_on(async {
        if let Ok(frame) = tokio::time::timeout(Duration::from_millis(75), peer.next()).await {
            panic!("unexpected frame: {frame:?}");
        }
    });
}

enum DeclineCase {
    Fast,
    Expired,
    Reconnect,
}

fn callback() -> (&'static str, Value) {
    (
        "client_call_requested",
        json!({"call_id":"remote-call", "server":"Lab Beta", "method":"session.list", "payload":{}}),
    )
}

fn unrouted_perform() -> (&'static str, Value) {
    ("client_perform_requested", json!({"call_id":"perform", "action":"fixture.unrouted", "timeout_ms":10000}))
}

fn expect_unsupported_event(name: &str, (kind, mut payload): (&str, Value), case: DeclineCase) {
    with_remote_workspace_at(name, LOCAL, |owner, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
        let original = ctl.connection();
        let settings = profile(&Settings::settings_path().unwrap(), false);
        app.update(|cx| owner.update(cx, |ws, _, _| attach(ws, rt.handle(), ctl.clone(), &settings, LOCAL)).unwrap());
        let mut dispatch = |event| {
            app.update(|cx| owner.update(cx, |ws, window, cx| ws.on_event(event, window, cx)).unwrap());
        };
        let mut event = rt.block_on(send_call_event(&mut peer, &mut events, 1, kind, &payload));
        if matches!(case, DeclineCase::Reconnect) {
            drop(peer);
            peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
            assert!(matches!(events.try_recv().unwrap(), control::Event::Lost(_)));
            assert!(matches!(events.try_recv().unwrap(), control::Event::Back { connection, resumed: true }
                if connection == ctl.connection() && connection != original));
            // The socket can already be live before the frontend drains the held event.
            dispatch(event);
            expect_no_request(&rt, &mut peer);
            payload["call_id"] = json!("fresh-call");
            event = rt.block_on(send_call_event(&mut peer, &mut events, 2, kind, &payload));
        }
        dispatch(event);
        let reply = reply_only(&rt, &mut peer, payload["call_id"].as_str().unwrap(), "not_supported");
        if matches!(case, DeclineCase::Expired) {
            let expired = json!({"type":"response", "id":reply["id"], "error":{"code":"not_found"}});
            rt.block_on(peer.send(Message::text(expired.to_string()))).unwrap();
        }
        expect_no_request(&rt, &mut peer);
    });
}

#[::core::prelude::v1::test]
fn declines_cross_server_callback() {
    expect_unsupported_event("declines_cross_server_callback", callback(), DeclineCase::Fast);
}

#[::core::prelude::v1::test]
fn declines_unrouted_perform() {
    expect_unsupported_event("declines_unrouted_perform", unrouted_perform(), DeclineCase::Fast);
}

#[::core::prelude::v1::test]
fn callback_decline_stays_on_the_receiving_connection() {
    expect_unsupported_event("callback_decline_stays_on_the_receiving_connection", callback(), DeclineCase::Reconnect);
}

#[::core::prelude::v1::test]
fn perform_decline_stays_on_the_receiving_connection() {
    expect_unsupported_event(
        "perform_decline_stays_on_the_receiving_connection",
        unrouted_perform(),
        DeclineCase::Reconnect,
    );
}

#[::core::prelude::v1::test]
fn callback_decline_is_not_resubmitted_after_not_found() {
    expect_unsupported_event("callback_decline_is_not_resubmitted_after_not_found", callback(), DeclineCase::Expired);
}

#[::core::prelude::v1::test]
fn perform_decline_is_not_resubmitted_after_not_found() {
    expect_unsupported_event(
        "perform_decline_is_not_resubmitted_after_not_found",
        unrouted_perform(),
        DeclineCase::Expired,
    );
}

fn reconnect_peer(rt: &Runtime) -> (Control, u64, TestPeer) {
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, mut events, first) = connect_test_peer(&listener).await;
        let original = ctl.connection();
        drop(first);
        let second = accept_test_peer(&listener, true).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let control::Event::Back { resumed: true, connection } = events.recv().await.unwrap() {
                    assert_ne!(original, connection);
                    assert_eq!(ctl.connection(), connection);
                    break;
                }
            }
        })
        .await
        .unwrap();
        (ctl, original, second)
    })
}

fn zoomed(rt: &Runtime, peer: &mut TestPeer, call_id: &str) -> Value {
    let mut requests = [receive(rt, peer), receive(rt, peer)];
    requests.sort_by(|a, b| a["method"].as_str().cmp(&b["method"].as_str()));
    assert_eq!(requests[0]["method"], "client.reply");
    assert_eq!(requests[0]["payload"], json!({"call_id": call_id, "result": null}));
    assert_eq!(requests[1]["method"], "session.zoom_block");
    assert_eq!(requests[1]["payload"], json!({"session_id":"s1", "block_id":"b1"}));
    let [_, zoom] = requests;
    zoom
}

fn grant_fixture() -> (PathBuf, Settings, HostIdentity) {
    let path = Settings::settings_path().unwrap();
    let settings = profile(&path, true);
    let local = settings.remote_control_source(LOCAL, LOCAL).unwrap();
    let remote = settings.remote_control_source(LOCAL, BUILD).unwrap();
    Settings::set_remote_control_grant(&path, &local, true).unwrap();
    let settings = Settings::set_remote_control_grant(&path, &remote, true).unwrap();
    (path, settings, remote)
}

fn with_remote_workspace_at(
    name: &str,
    endpoint: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_at(module_path!(), name, endpoint, test);
}

#[::core::prelude::v1::test]
fn remote_control_and_palette_cannot_request_release_metadata() {
    with_remote_workspace_at("remote_control_and_palette_cannot_request_release_metadata", LOCAL, |owner, app| {
        // Any release check here fails the test.
        crate::updates::CHECK_FIXTURE.set(Some(|| panic!("a remote call requested release metadata")));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, mut events, mut peer) = rt.block_on(test_control_peer());
        let (_, settings, _) = grant_fixture();
        app.update(|cx| owner.update(cx, |ws, _, _| attach(ws, rt.handle(), ctl, &settings, LOCAL)).unwrap());

        for (seq, (action, supported)) in [
            ("client.about", true),
            ("client.palette.toggle", true),
            ("client.update.check", false),
            ("client.update.install", false),
            ("client.update.accept_when_idle", false),
            ("Check for updates", false),
            ("Check for Updates…", false),
        ]
        .into_iter()
        .enumerate()
        {
            let payload = json!({"call_id":action, "action":action, "requester":{"info":{"kind":"cli"}}});
            let event = rt.block_on(send_call_event(
                &mut peer,
                &mut events,
                seq as u64 + 1,
                "client_perform_requested",
                &payload,
            ));
            app.update(|cx| owner.update(cx, |ws, window, cx| ws.on_event(event, window, cx)).unwrap());
            let reply = loop {
                let request = receive(&rt, &mut peer);
                // A palette refresh still uses Rex control, separate from the release feed.
                let payload = match request["method"].as_str() {
                    Some("session.list") => json!([{"id":"s1", "label":"Lab Alpha"}]),
                    Some("session.view") => two_panes(),
                    Some("block_creator.list") => json!({"creators":[]}),
                    Some("client.reply") => break request,
                    _ => panic!("unexpected control request: {request}"),
                };
                let response = json!({"type":"response", "id":request["id"], "seq":0, "payload":payload});
                rt.block_on(peer.send(Message::text(response.to_string()))).unwrap();
            };
            assert_eq!(reply["payload"]["call_id"], action);
            if supported {
                assert_eq!(reply["payload"], json!({"call_id":action, "result":null}));
            } else if matches!(action, "client.update.install" | "client.update.accept_when_idle") {
                assert_eq!(reply["payload"]["error"]["code"], "refused");
            } else {
                assert_eq!(reply["payload"]["error"]["code"], "not_supported");
            }
        }
        assert!(app.windows().iter().any(|window| window.downcast::<crate::about::AboutWindow>().is_some()));
        app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.update(|cx| {
            gpui_kit::AppContext::update_window(cx, owner.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                for key in ["u", "p", "d", "a", "t", "e"] {
                    window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
                }
            })
            .unwrap();
        });
        let candidate = app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    let palette = ws.palette.as_mut().unwrap();
                    assert_eq!(palette.mode, crate::palette::Mode::Commands);
                    assert_eq!(palette.query(cx), "update");
                    // Inspect the first filtered row even if selection was cleared.
                    palette.selected = 0;
                    palette.chosen()
                })
                .unwrap()
        });
        app.update(|cx| {
            gpui_kit::AppContext::update_window(cx, owner.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(gpui_kit::Keystroke::parse("enter").unwrap(), cx);
                window.draw(cx).clear(cx);
            })
            .unwrap();
        });
        app.run_until_parked();
        assert_eq!(candidate, None, "the update query must not offer a palette command");
    });
}

#[::core::prelude::v1::test]
fn show_pane_window_is_session_scoped_and_checks_the_final_target() {
    use gpui_kit::{Bounds, point, px, size};
    with_remote_workspace_at("show_pane_window_is_session_scoped_and_checks_the_final_target", LOCAL, |owner, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let (_, settings, _) = grant_fixture();
        let mut view = two_panes();
        view["windows"][0]["layers"][0]["layout"] = json!({"block_id":"b1"});
        view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
        view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
            "layer_id":"float", "kind":"floating", "layout":{"block_id":"b2"}, "bounds":[0.1,0.1,0.7,0.7],
            "blocks":[{"block_id":"b2","flavor":"com.superlogical.terminal.shell"}]
        }));
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    attach(ws, rt.handle(), ctl, &settings, LOCAL);
                    crate::workspace::tests::bootstrap_test_display(ws, "s1", ws.accepted_epoch());
                    crate::workspace::tests::show_test_snapshot(ws, view.clone());
                    let area = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                    ws.surface.placement = crate::split::place_window(&view["windows"][0], area, ws.gap());
                })
                .unwrap()
        });
        for (id, session, block) in
            [("foreign", "elsewhere", "b2"), ("stale", "s1", "vanished"), ("tiled", "s1", "b1"), ("valid", "s1", "b2")]
        {
            app.update(|cx| {
                owner
                    .update(cx, |ws, _, cx| {
                        ws.surface.target = Some("b1".into());
                        ws.perform_requested(
                            ws.accepted_epoch(),
                            &json!({
                                "call_id":id, "action":crate::commands::SHOW_PANE_WINDOW_ACTION,
                                "session_id":session, "block_id":block, "requester":{"info":{"kind":"cli"}}
                            }),
                            cx,
                        );
                    })
                    .unwrap()
            });
            if id == "valid" {
                let response = receive(&rt, &mut peer);
                assert_eq!(response["method"], "client.reply");
                assert_eq!(response["payload"], json!({"call_id":"valid", "result":null}));
            } else {
                let response = receive(&rt, &mut peer);
                assert_eq!(response["method"], "client.reply");
                assert_eq!(response["payload"]["call_id"], id);
                assert_eq!(response["payload"]["error"]["code"], "refused");
                if id == "tiled" {
                    assert_eq!(response["payload"]["error"]["message"], "Float the pane first");
                }
            }
            app.update(|cx| {
                owner
                    .update(cx, |ws, _, _| {
                        assert_eq!(ws.lent_pane_presenter("b2").is_some(), id == "valid");
                        assert!(ws.lent_pane_presenter("b1").is_none());
                    })
                    .unwrap()
            });
        }
    });
}

#[::core::prelude::v1::test]
fn two_windows_route_same_host_mutations_and_refuse_cross_host_and_invalid_actions() {
    with_remote_workspace_at(
        "two_windows_route_same_host_mutations_and_refuse_cross_host_and_invalid_actions",
        LOCAL,
        |first, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (local, _events_a, mut a) = rt.block_on(test_control_peer());
            let (build, _events_b, mut b) = rt.block_on(test_control_peer());
            let (_path, settings, _) = grant_fixture();
            let second = app.update(|cx| {
                let second = open_test_workspace_at(rt.handle(), BUILD, cx);
                first.update(cx, |ws, _, _| attach(ws, rt.handle(), local, &settings, LOCAL)).unwrap();
                second.update(cx, |ws, _, _| attach(ws, rt.handle(), build, &settings, BUILD)).unwrap();
                second
            });
            for (id, principal) in [
                ("peer", json!({"kind":"peer","transport":"unix","uid":1000})),
                ("tailnet", json!({"kind":"tailscale"})),
                ("anonymous", json!({"kind":"anonymous"})),
                ("unknown", json!({"kind":"new-kind"})),
                ("missing", Value::Null),
                ("pairing", json!({"kind":"paired_device","transport":"pairing"})),
            ] {
                let (window, peer) = if id == "peer" { (first, &mut a) } else { (second, &mut b) };
                app.update(|cx| {
                    window
                        .update(cx, |ws, _, cx| {
                            run(
                                ws,
                                id,
                                "pane.zoom",
                                Value::Null,
                                json!({"info":{"kind":"cli"},"principal":principal}),
                                cx,
                            )
                        })
                        .unwrap()
                });
                zoomed(&rt, peer, id);
            }
            app.update(|cx| {
                second
                    .update(cx, |ws, _, cx| {
                        assert_eq!(ws.remote_control.notices.len(), 4);
                        assert_eq!(
                            ws.remote_control.notices[3].1.as_ref(),
                            "Build host · CLI (Unknown identity) · Zoom Pane"
                        );
                        for (id, action, args) in [
                            ("explicit", "client.host.switch", json!({"host":"This Computer"})),
                            ("cross-new", "session.new.on_host", json!({"host":LOCAL})),
                            ("implicit", "session.new.on_host", json!({})),
                            ("collision", "session.select", json!({"session_id":"s1","window_id":"w1","host":LOCAL})),
                            ("schema", "pane.split", json!({"direction":"invalid"})),
                            ("local-only", "pane.upload", Value::Null),
                        ] {
                            let paired = json!({"info": {"kind": "cli"},
                                "principal": {"kind": "paired_device", "transport": "pairing"}});
                            run(ws, id, action, args, paired, cx);
                        }
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["focused_block_id"] = json!("b2");
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        run(ws, "not-focused", "pane.send_key", json!({"key":"a"}), Value::Null, cx);
                        assert_eq!(ws.remote_control.notices.len(), 4);
                    })
                    .unwrap();
            });
            for id in ["explicit", "cross-new", "implicit", "collision", "schema", "local-only", "not-focused"] {
                reply_only(&rt, &mut b, id, "refused");
            }
            app.update(|cx| first.update(cx, |ws, _, _| assert_eq!(ws.remote_control.notices.len(), 1)).unwrap());
        },
    );
}

#[::core::prelude::v1::test]
fn presenter_refuses_relative_requests_and_runs_an_addressed_request_once() {
    with_remote_workspace_at(
        "presenter_refuses_relative_requests_and_runs_an_addressed_request_once",
        LOCAL,
        |owner, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            let (path, settings, _) = grant_fixture();
            let (messages, _receive) = tokio::sync::mpsc::unbounded_channel();
            app.update(|cx| {
                let presenter = owner
                    .update(cx, |ws, _, cx| {
                        attach(ws, rt.handle(), ctl.clone(), &settings, LOCAL);
                        let mut view = ws.snapshot().raw().clone();
                        super::super::tests::bootstrap_test_display(ws, "s1", ctl.connection());
                        let layer = &mut view["windows"][0]["layers"][0];
                        layer["kind"] = json!("tiled");
                        layer["layout"] = json!({"block_id":"b1"});
                        layer["blocks"].as_array_mut().unwrap().truncate(1);
                        let mut main = view["windows"][0].clone();
                        main["window_id"] = json!("main");
                        main["focused_block_id"] = json!("main-pane");
                        main["layers"][0]["layout"] = json!({"block_id":"main-pane"});
                        main["layers"][0]["blocks"][0]["block_id"] = json!("main-pane");
                        let mut hidden = main.clone();
                        hidden["window_id"] = json!("hidden");
                        hidden["focused_block_id"] = json!("hidden-pane");
                        hidden["layers"][0]["layout"] = json!({"block_id":"hidden-pane"});
                        hidden["layers"][0]["blocks"][0]["block_id"] = json!("hidden-pane");
                        view["windows"].as_array_mut().unwrap().extend([main, hidden]);
                        view["active_window_id"] = json!("main");
                        super::super::tests::show_test_snapshot(ws, view);
                        for pane in ["b1", "main-pane", "hidden-pane"] {
                            super::super::tests::seed_test_terminal_follower(ws, pane);
                        }
                        let (tx, rx) = ordered_queue::channel();
                        ws.ordered_tx = Some(tx);
                        rt.spawn(ordered_queue::run_ordered(
                            rx,
                            ctl.clone(),
                            crate::attachments::Attachments::new(ctl.clone(), ctl.connection(), "s1".into()),
                            messages,
                            ws.incarnation(),
                        ));
                        ws.open_test_presenter("w1", cx)
                    })
                    .unwrap();
                presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
                owner
                    .update(cx, |ws, _, cx| {
                        for (id, action) in [
                            ("implicit-pane", "pane.zoom"),
                            ("implicit-tab", "client.tab.close"),
                            ("implicit-show", crate::commands::SHOW_TAB_WINDOW_ACTION),
                        ] {
                            ws.perform_requested(
                                ws.accepted_epoch(),
                                &json!({"call_id":id,"action":action,"session_id":"s1"}),
                                cx,
                            );
                        }
                        run(ws, "addressed", "pane.zoom", Value::Null, Value::Null, cx);
                    })
                    .unwrap();
            });
            reply_only(&rt, &mut peer, "implicit-pane", "refused");
            reply_only(&rt, &mut peer, "implicit-tab", "refused");
            reply_only(&rt, &mut peer, "implicit-show", "refused");
            let shown = zoomed(&rt, &mut peer, "addressed");
            rt.block_on(peer.send(tokio_tungstenite::tungstenite::Message::text(
                json!({"type":"response", "id":shown["id"], "seq":0, "payload":{"revision":2}}).to_string(),
            )))
            .unwrap();
            let extra = rt.block_on(async { tokio::time::timeout(Duration::from_millis(150), peer.next()).await });
            assert!(extra.is_err(), "unexpected frame after one addressed dispatch: {extra:?}");
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        let refusal = |ws: &Workspace, request: Value| {
                            ws.remote_plan(&request, &settings, false, None).err().map(|why| why.code)
                        };
                        let rename = refusal(ws, json!({"action":"client.tab.rename", "session_id":"s1"}));
                        let hidden = ws
                            .perform(
                                Plan::Command { command: Command::Zoom, block: Some("hidden-pane".into()) },
                                window,
                                cx,
                            )
                            .err()
                            .map(|why| why.code);
                        ws.perform(
                            Plan::Command { command: Command::Zoom, block: Some("main-pane".into()) },
                            window,
                            cx,
                        )
                        .unwrap();
                        ws.restore_tab_window(Some("w1"), cx).unwrap();
                        let implicit_key = json!({"action":"pane.send_key", "session_id":"s1", "args":{"key":"a"}});
                        let restoring = ws.remote_plan(&implicit_key, &settings, false, None).err();
                        assert!(restoring.as_ref().is_some_and(|why| why.message.contains("restored tab")));
                        let restoring = restoring.map(|why| why.code);
                        assert_eq!(
                            [rename, hidden, restoring],
                            [Some(Code::Refused); 3],
                            "relative rename, hidden target, relative input during Restore"
                        );
                    })
                    .unwrap()
            });
            let main = receive(&rt, &mut peer);
            assert_eq!(main["method"], "session.zoom_block");
            assert_eq!(main["payload"]["block_id"], "main-pane");
            let source = settings.remote_control_source(LOCAL, LOCAL).unwrap();
            Settings::set_remote_control_grant(&path, &source, false).unwrap();
            app.update(|cx| {
                owner
                    .update(cx, |ws, _, cx| {
                        run(ws, "denied", "pane.zoom", Value::Null, Value::Null, cx);
                    })
                    .unwrap()
            });
            reply_only(&rt, &mut peer, "denied", "refused");
        },
    );
}

#[::core::prelude::v1::test]
fn queued_requests_are_refused_on_the_original_socket_after_focus_revocation_or_replacement() {
    with_remote_workspace_at(
        "queued_requests_are_refused_on_the_original_socket_after_focus_revocation_or_replacement",
        BUILD,
        |first, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (original, _events_a, mut a) = rt.block_on(test_control_peer());
            let (other, _events_b, mut b) = rt.block_on(test_control_peer());
            let (replacement, _events_c, mut c) = rt.block_on(test_control_peer());
            let (path, settings, remote) = grant_fixture();
            let second = app.update(|cx| {
                let second = open_test_workspace_at(rt.handle(), BUILD, cx);
                first.update(cx, |ws, _, _| attach(ws, rt.handle(), original, &settings, BUILD)).unwrap();
                second.update(cx, |ws, _, _| attach(ws, rt.handle(), other, &settings, BUILD)).unwrap();
                second
            });
            app.update(|cx| {
                first
                    .update(cx, |ws, _, cx| {
                        run(ws, "focus", "pane.zoom", Value::Null, Value::Null, cx);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["focused_block_id"] = json!("b2");
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    })
                    .unwrap()
            });
            reply_only(&rt, &mut a, "focus", "refused");
            app.update(|cx| {
                first
                    .update(cx, |ws, _, cx| {
                        crate::workspace::tests::show_test_snapshot(ws, two_panes());
                        run(ws, "first-revoked", "pane.zoom", Value::Null, Value::Null, cx);
                    })
                    .unwrap();
                second
                    .update(cx, |ws, _, cx| {
                        run(ws, "second-revoked", "pane.zoom", Value::Null, Value::Null, cx);
                        Settings::set_remote_control_grant(&path, &remote, false).unwrap();
                    })
                    .unwrap();
            });
            reply_only(&rt, &mut a, "first-revoked", "refused");
            reply_only(&rt, &mut b, "second-revoked", "refused");
            Settings::set_remote_control_grant(&path, &remote, true).unwrap();
            app.update(|cx| {
                first
                    .update(cx, |ws, window, cx| {
                        run(ws, "replaced", "pane.zoom", Value::Null, Value::Null, cx);
                        window.replace_root(cx, |window, cx| {
                            let mut ws = Workspace::build_base(
                                rt.handle().clone(),
                                LOCAL.into(),
                                LOCAL.into(),
                                Default::default(),
                                None,
                                false,
                                window,
                                cx,
                            );
                            attach(&mut ws, rt.handle(), replacement, &settings, LOCAL);
                            ws
                        });
                    })
                    .unwrap()
            });
            reply_only(&rt, &mut a, "replaced", "refused");
            assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(50), c.next()).await }).is_err());
            app.update(|cx| {
                second
                    .update(cx, |ws, window, cx| {
                        assert!(ws.remote_control.notices.is_empty());
                        run(ws, "gone", "pane.zoom", Value::Null, Value::Null, cx);
                        window.remove_window();
                    })
                    .unwrap()
            });
            reply_only(&rt, &mut b, "gone", "internal");
        },
    );
}

fn workspace_peer(
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp, &Runtime, &mut TestPeer, Settings),
) {
    workspace_peer_at(name, LOCAL, test);
}

fn workspace_peer_at(
    name: &str,
    endpoint: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp, &Runtime, &mut TestPeer, Settings),
) {
    with_remote_workspace_at(name, endpoint, |window, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let (_, settings, _) = grant_fixture();
        app.update(|cx| window.update(cx, |ws, _, _| attach(ws, rt.handle(), ctl, &settings, endpoint)).unwrap());
        test(window, app, &rt, &mut peer, settings);
    });
}

#[::core::prelude::v1::test]
fn server_keys_and_script_results_leave_the_ssh_agent_alone() {
    workspace_peer("server_keys_and_script_results_leave_the_ssh_agent_alone", |window, app, _, _, settings| {
        use crate::{setting_actions::SSH_AGENT_SOCKET, workspace::ActionOrigin};

        let path = Settings::settings_path().unwrap();
        let before = std::fs::read(&path).unwrap();
        let socket = json!({"value": "/var/tmp/example.sock"});
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    ws.client_actions(vec![json!({"action": SSH_AGENT_SOCKET, "args": socket})], cx);
                    for origin in [ActionOrigin::Key(None), ActionOrigin::Palette] {
                        ws.run_action(SSH_AGENT_SOCKET, Some(socket.clone()), origin, false, window, cx);
                    }
                })
                .unwrap()
        });
        app.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        app.update(|cx| window.update(cx, |ws, _, _| assert_eq!(ws.settings, settings)).unwrap());
    });
}

#[::core::prelude::v1::test]
fn refused_settings_have_no_side_effects_but_an_allowed_setting_is_saved() {
    workspace_peer(
        "refused_settings_have_no_side_effects_but_an_allowed_setting_is_saved",
        |window, app, rt, peer, settings| {
            use crate::setting_actions::{CUSTOM_SCHEMES_ACTION, STARTUP_COMMAND_ACTION};

            let path = Settings::settings_path().unwrap();
            let before = std::fs::read(&path).unwrap();
            app.update(|cx| {
                window
                    .update(cx, |ws, _, cx| {
                        for (id, action, value) in [
                            ("startup", STARTUP_COMMAND_ACTION, "fixture-shell"),
                            ("links", CUSTOM_SCHEMES_ACTION, "always_open"),
                            ("ssh", crate::setting_actions::SSH_AGENT_SOCKET, "/var/tmp/example.sock"),
                        ] {
                            run(ws, id, action, json!({"value": value}), Value::Null, cx);
                        }
                    })
                    .unwrap()
            });
            for id in ["startup", "links", "ssh"] {
                reply_only(rt, peer, id, "refused");
            }
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(50), peer.next()).await }).is_err());
            app.update(|cx| {
                window
                    .update(cx, |ws, _, cx| {
                        assert!(ws.remote_control.notices.is_empty());
                        assert_eq!(ws.settings, settings);
                        run(
                            ws,
                            "tint",
                            "client.setting.interface.appearance.tint",
                            json!({"value": !settings.tint_with_theme}),
                            Value::Null,
                            cx,
                        );
                    })
                    .unwrap()
            });
            let reply = receive(rt, peer);
            assert_eq!(reply["method"], "client.reply");
            assert_eq!(reply["payload"], json!({"call_id":"tint", "result":null}));
            assert_eq!(Settings::load_from_path(&path).tint_with_theme, !settings.tint_with_theme);
        },
    );
}

#[::core::prelude::v1::test]
fn a_tab_lookup_cannot_apply_after_navigating_away_and_back() {
    workspace_peer("a_tab_lookup_cannot_apply_after_navigating_away_and_back", |window, app, rt, peer, settings| {
        let payload = json!({"action":"session.select", "args":{"session_id":"s2", "window_id":"w2"}});
        let mut view = two_panes();
        view["session_id"] = json!("s2");
        view["windows"][0]["window_id"] = json!("w2");
        view["revision"] = json!(1);
        app.update(|cx| {
            let pending = window
                .update(cx, |ws, _, cx| {
                    assert_eq!(ws.remote_plan(&payload, &settings, true, None).unwrap().1.as_deref(), Some("s2"));
                    let pending = Pending {
                        call: Call {
                            ctl: ws.installed_control().cloned().unwrap(),
                            connection: ws.accepted_epoch(),
                            rt: rt.handle().clone(),
                            id: "lookup".into(),
                        },
                        destination: Destination::capture(ws, cx.entity_id()),
                        payload,
                    };
                    // The location can match again without reviving the pending request.
                    ws.navigation += 2;
                    assert!(ws.remote_plan(&pending.payload, &settings, false, Some(("s2", &view))).is_ok());
                    pending
                })
                .unwrap();
            pending.finish(window, Some(("s2", Some(&view))), cx);
        });
        let reply = receive(rt, peer);
        assert_eq!(reply["method"], "client.reply");
        assert_eq!(reply["payload"], remote::reply("lookup", Err(&refused(MOVED))));
        assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(50), peer.next()).await }).is_err());
        app.update(|cx| {
            window
                .update(cx, |ws, _, _| {
                    assert_eq!(ws.shown_id(), "s1");
                    assert!(!ws.is_switching());
                    assert!(ws.remote_control.notices.is_empty());
                })
                .unwrap()
        });
    });
}

#[::core::prelude::v1::test]
fn ambiguous_ssh_picker_row_is_refused() {
    const UPPER: &str = "ssh://BUILD/lab/local.sock";
    workspace_peer_at("ambiguous_ssh_picker_row_is_refused", BUILD, |window, app, _, _, _| {
        let path = Settings::settings_path().unwrap();
        let root = json!({"remote_control": true, "remote_hosts": [
            {"id": "upper", "name": "Upper", "address": UPPER},
            {"id": "lower", "name": "Lower", "address": BUILD}
        ]});
        std::fs::write(&path, root.to_string()).unwrap();
        crate::settings::remote_control::migrate(&path, LOCAL).unwrap();
        let settings = Settings::load_from_path(&path);
        let lower = settings.remote_control_source(LOCAL, BUILD).unwrap();
        assert_ne!(settings.remote_control_source(LOCAL, UPPER).as_ref(), Some(&lower));
        let settings = Settings::set_remote_control_grant(&path, &lower, true).unwrap();
        app.update(|cx| {
            window
                .update(cx, |ws, _, _| {
                    ws.settings = settings.clone();
                    ws.remote_control = State::new(&settings, LOCAL, BUILD);
                    let settings = ws.perform_permissions(ws.accepted_epoch()).unwrap();
                    let picker = ws.listed_hosts();
                    assert_eq!(crate::host_picker::find(&picker, BUILD).unwrap().remote_id.as_deref(), Some("upper"));
                    let payload = json!({"action":"client.host.disconnect", "args":{"host": BUILD}});
                    assert!(
                        ws.remote_plan(&payload, &settings, true, None).is_err(),
                        "grant must not select the other row"
                    );
                })
                .unwrap();
        });
    });
}

#[::core::prelude::v1::test]
fn host_replaced_during_dial_does_not_take_over_at_handoff() {
    workspace_peer("host_replaced_during_dial_does_not_take_over_at_handoff", |window, app, rt, _, settings| {
        let (ctl, events, _candidate) = rt.block_on(test_control_peer());
        let original = app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    let seq = ws.start_pre_flight_switch(
                        BUILD.into(),
                        "Build host".into(),
                        session::HostTarget::Default,
                        SwitchIntent::Chosen,
                    );
                    let path = Settings::settings_path().unwrap();
                    let old = settings.remote_control_source(LOCAL, BUILD).unwrap();
                    let mut root: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    root["remote_hosts"][0] = json!({"id":"replacement", "name":"Replacement", "address":BUILD});
                    std::fs::write(&path, root.to_string()).unwrap();
                    let replaced = Settings::load_from_path(&path).remote_control_source(LOCAL, BUILD).unwrap();
                    assert_ne!(old, replaced);
                    Settings::set_remote_control_grant(&path, &replaced, true).unwrap();
                    // Deliver the ready message without polling the dial task: the candidate is a loopback fixture.
                    ws.on_msg(
                        Msg::HostSwitchReady {
                            folder_notice: None,
                            attach_outcome: None,
                            seq,
                            host_name: "Build host".into(),
                            list_at: Instant::now(),
                            attached: session::AttachedHost {
                                server: BUILD.into(),
                                instance_id: None,
                                session_id: "s1".into(),
                                connection: ctl.connection(),
                                ctl,
                                events,
                                view: two_panes(),
                                sessions: vec![],
                                seq: 0,
                            },
                        },
                        cx,
                    );
                    cx.entity_id()
                })
                .unwrap()
        });
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    assert_eq!(cx.entity_id(), original, "the stale candidate must not replace the window");
                    assert_eq!(ws.endpoint(), LOCAL);
                    assert!(ws.current_control(ws.accepted_epoch()));
                })
                .unwrap()
        });
    });
}

fn quick_peer_focus(ws: &mut Workspace) {
    crate::workspace::tests::bootstrap_test_display(ws, "s1", ws.accepted_epoch());
    ws.role = crate::workspace::WorkspaceRole::Quick;
    ws.surface.selected_tab = Some("w1".into());
    let mut view = two_panes();
    view["windows"][0]["layers"][0]["layout"] = json!({"split":{
        "direction":"horizontal", "ratio":0.5, "before":{"block_id":"b1"}, "after":{"block_id":"b2"}
    }});
    let mut peer = focused_pane_view("com.superlogical.terminal.shell")["windows"][0].take();
    peer["window_id"] = json!("peer");
    peer["focused_block_id"] = json!("hidden");
    peer["layers"][0]["blocks"][0]["block_id"] = json!("hidden");
    peer["layers"][0]["layout"] = json!({"block_id":"hidden"});
    view["windows"].as_array_mut().unwrap().push(peer);
    view["active_window_id"] = json!("peer");
    crate::workspace::tests::show_test_snapshot(ws, view);
    assert_eq!(ws.main_focused_block(), Some("b1"));
    assert!(ws.surface_target(crate::workspace::presenters::Presenter::Main, "b1").is_some());
    assert_eq!(ws.server_focused_block().as_deref(), Some("hidden"));
}

#[::core::prelude::v1::test]
fn quick_remote_paste_refuses_the_peers_hidden_focus() {
    workspace_peer("quick_remote_paste_refuses_the_peers_hidden_focus", |window, app, rt, peer, _| {
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    quick_peer_focus(ws);
                    ws.perform_requested(
                        ws.accepted_epoch(),
                        &json!({"call_id":"paste", "action":"pane.paste", "session_id":"s1", "block_id":"hidden"}),
                        cx,
                    );
                })
                .unwrap()
        });
        reply_only(rt, peer, "paste", "refused");
        expect_no_request(rt, peer);
    });
}

#[::core::prelude::v1::test]
fn quick_remote_send_key_uses_the_visible_focus_and_rechecks_at_dispatch() {
    workspace_peer(
        "quick_remote_send_key_uses_the_visible_focus_and_rechecks_at_dispatch",
        |window, app, rt, peer, _| {
            app.update(|cx| {
                window
                    .update(cx, |ws, _, cx| {
                        quick_peer_focus(ws);
                        let ctl = ws.installed_control().unwrap().clone();
                        ws.input = Some(rex_core::input::TerminalInput::new(ctl, rt.handle().clone(), |error| {
                            panic!("{error}")
                        }));
                        crate::workspace::tests::seed_test_terminal_follower(ws, "b1");
                        run(ws, "visible", "pane.send_key", json!({"key":"a"}), Value::Null, cx);
                    })
                    .unwrap()
            });
            let mut seen = Vec::new();
            for _ in 0..2 {
                let rpc = receive(rt, peer);
                match rpc["method"].as_str().unwrap() {
                    "client.key" => assert_eq!(rpc["payload"]["block_id"], "b1"),
                    "client.reply" => assert_eq!(rpc["payload"], json!({"call_id":"visible", "result":null})),
                    _ => panic!("unexpected request: {rpc}"),
                }
                seen.push(rpc["method"].clone());
                rt.block_on(crate::workspace::creation_tests::answer(peer, &rpc, json!({"payload":{}})));
            }
            assert!(seen.contains(&json!("client.key")) && seen.contains(&json!("client.reply")));
            app.update(|cx| {
                window
                    .update(cx, |ws, _, cx| {
                        ws.perform_requested(
                            ws.accepted_epoch(),
                            &json!({"call_id":"late", "action":"pane.send_key", "session_id":"s1", "args":{"key":"b"}}),
                            cx,
                        );
                        let mut changed = ws.snapshot().raw().clone();
                        changed["windows"][0]["focused_block_id"] = json!("b2");
                        crate::workspace::tests::show_test_snapshot(ws, changed);
                    })
                    .unwrap()
            });
            reply_only(rt, peer, "late", "refused");
            expect_no_request(rt, peer);
        },
    );
}

#[::core::prelude::v1::test]
fn quick_requested_tab_command_reports_refusal() {
    workspace_peer("quick_requested_tab_command_reports_refusal", |window, app, rt, peer, _| {
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    ws.role = crate::workspace::WorkspaceRole::Quick;
                    let plan = Plan::Command { command: Command::NewTab, block: None };
                    assert!(ws.perform(plan, window, cx).is_err());
                    run(ws, "tab", "client.tab.goto", json!({"index":1}), Value::Null, cx);
                })
                .unwrap();
        });
        reply_only(rt, peer, "tab", "refused");
        expect_no_request(rt, peer);
    });
}

#[::core::prelude::v1::test]
fn remote_positions_do_not_follow_a_pending_session_switch() {
    workspace_peer("remote_positions_do_not_follow_a_pending_session_switch", |window, app, rt, peer, _| {
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    ws.switches.attempt = Some(1);
                    ws.switches.navigation = ws.navigation;
                    run(ws, "first", "client.tab.goto", json!({"index":1}), Value::Null, cx);
                    run(ws, "last", "client.tab.goto", json!({"index":-1}), Value::Null, cx);
                })
                .unwrap()
        });
        reply_only(rt, peer, "first", "refused");
        reply_only(rt, peer, "last", "refused");
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    assert!(ws.switches.tab.is_none());
                    ws.command_in(Command::GoToTabNumber(1), window, cx);
                    assert_eq!(ws.switches.tab, Some(TabTarget::Number(1)));
                })
                .unwrap()
        });
    });
}

#[::core::prelude::v1::test]
fn repeated_remote_tab_picker_request_preserves_search_and_selection() {
    use crate::workspace::tests::show_test_snapshot;
    use rex_core::session::SessionEntry;

    workspace_peer("repeated_remote_tab_picker_request_preserves_search_and_selection", |window, app, rt, peer, _| {
        const ACTION: &str = "client.tab.move_to_session";
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    let mut view = two_panes();
                    view["windows"].as_array_mut().unwrap().push(json!({"window_id":"spare"}));
                    show_test_snapshot(ws, view);
                    ws.sessions.load(
                        [("s2", "Lab Birch"), ("s3", "Lab Cedar")]
                            .map(|(id, label)| SessionEntry { id: id.into(), label: label.into() })
                            .into(),
                        0,
                        ws.sessions.epoch(),
                    );
                    run(ws, "first", ACTION, Value::Null, Value::Null, cx);
                })
                .unwrap();
        });
        let mut first = [receive(rt, peer), receive(rt, peer)];
        first.sort_by(|a, b| a["method"].as_str().cmp(&b["method"].as_str()));
        assert_eq!(first[0]["method"], "client.reply");
        assert_eq!(first[0]["payload"], json!({"call_id":"first", "result":null}));
        assert_eq!(first[1]["method"], "session.list");

        let (input, choice) = app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    let p = ws.palette.as_mut().expect("the first request should open the picker");
                    assert!(matches!(p.mode, Mode::MoveTabToSession(_)));
                    p.input.update(cx, |input, cx| input.set_value("Lab", window, cx));
                    p.refilter(cx);
                    p.selected = 1;
                    let choice = p.chosen().expect("search should match two destinations");
                    let input = p.input.entity_id();
                    run(ws, "second", ACTION, Value::Null, Value::Null, cx);
                    (input, choice)
                })
                .unwrap()
        });
        let second = receive(rt, peer);
        assert_eq!(second["method"], "client.reply");
        assert_eq!(second["payload"], json!({"call_id":"second", "result":null}));
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    let p = ws.palette.as_ref().expect("the repeated request should leave the picker open");
                    assert_eq!(p.query(cx), "Lab");
                    assert_eq!(p.chosen(), Some(choice));
                    assert_eq!(p.input.entity_id(), input);
                })
                .unwrap();
        });
        expect_no_request(rt, peer);
    });
}

#[::core::prelude::v1::test]
fn remote_tab_picker_refuses_while_a_script_question_is_submitting() {
    use crate::workspace::tests::{script_question_keys::request_question, show_test_snapshot};
    use rex_core::{prompt::Answer, session::SessionEntry};

    workspace_peer("remote_tab_picker_refuses_while_a_script_question_is_submitting", |window, app, rt, peer, _| {
        let question_input = app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    let mut view = two_panes();
                    view["windows"].as_array_mut().unwrap().push(json!({"window_id":"spare"}));
                    show_test_snapshot(ws, view);
                    ws.sessions.load(
                        vec![SessionEntry { id: "s2".into(), label: "Lab Birch".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    assert!(ws.tab_session_picker_target(None).is_ok());
                    request_question(ws, json!({"kind":"input"}), window, cx);
                    assert!(ws.has_script_question_card());
                    let input = ws.palette.as_ref().unwrap().input.clone();
                    input.update(cx, |input, cx| input.set_value("Lab answer", window, cx));
                    ws.answer_prompt(&Answer::Text("Lab answer".into()), cx);
                    assert!(ws.script_question_submitting());
                    input
                })
                .unwrap()
        });
        let answer = receive(rt, peer);
        assert_eq!(answer["method"], "client.reply");
        assert_eq!(answer["payload"], json!({"call_id":"ask", "result":{"text":"Lab answer"}}));

        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    run(ws, "picker", "client.tab.move_to_session", Value::Null, Value::Null, cx);
                })
                .unwrap();
        });
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    assert!(ws.has_script_question_card() && ws.script_question_submitting());
                    let p = ws.palette.as_ref().unwrap();
                    assert_eq!(p.input.entity_id(), question_input.entity_id());
                    assert_eq!(p.query(cx), "Lab answer");
                    assert!(p.input.read(cx).focus_handle(cx).is_focused(window));
                    assert!(
                        ws.remote_control.notices.is_empty(),
                        "the refused picker showed an accepted-action notice"
                    );
                })
                .unwrap();
        });
        let reply = reply_only(rt, peer, "picker", "refused");
        assert_eq!(reply["payload"]["error"]["message"], "Wait for the script question’s answer to finish sending.");
        expect_no_request(rt, peer);
    });
}

#[::core::prelude::v1::test]
fn a_remote_tab_move_is_refused_unless_it_is_queued() {
    workspace_peer("a_remote_tab_move_is_refused_unless_it_is_queued", |window, app, rt, peer, _| {
        let action = "client.tab.move_to_next_session";
        let (queue, mut jobs) = crate::workspace::ordered_queue::channel();
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    let mut view = two_panes();
                    view["active_window_id"] = view["windows"][0]["window_id"].clone();
                    view["windows"].as_array_mut().unwrap().push(json!({"window_id": "w-spare"}));
                    crate::workspace::tests::show_test_snapshot(ws, view);
                    ws.ordered_tx = Some(queue);
                    let entries = ["s0", "s1", "s2"]
                        .map(|id| rex_core::session::SessionEntry { id: id.into(), label: format!("Lab {id}") });
                    ws.sessions.load(entries.into(), 0, ws.sessions.epoch());
                    ws.switches.attempt = Some(1);
                    ws.switches.navigation = ws.navigation;
                    run(ws, "switching", action, Value::Null, Value::Null, cx);
                    assert_eq!(
                        ws.tab_session_picker_target(None).unwrap_err().message(),
                        "Waiting for the session to update"
                    );
                    run(ws, "switching-picker", "client.tab.move_to_session", Value::Null, Value::Null, cx);
                })
                .unwrap()
        });
        for id in ["switching", "switching-picker"] {
            let reply = reply_only(rt, peer, id, "refused");
            assert_eq!(reply["payload"]["error"]["message"], TAB_MOVE_NOT_READY);
        }
        assert!(jobs.try_recv().is_err());

        let (closed, closed_jobs) = crate::workspace::ordered_queue::channel();
        drop(closed_jobs);
        let mut open = None;
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    assert!(!ws.tab_transfer_pending());
                    ws.switches.attempt = None;
                    open = ws.ordered_tx.replace(closed);
                    run(ws, "closed", action, Value::Null, Value::Null, cx);
                })
                .unwrap()
        });
        let reply = reply_only(rt, peer, "closed", "refused");
        assert_eq!(reply["payload"]["error"]["message"], crate::workspace::transfer_tab::NOT_CONNECTED);

        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    assert!(!ws.tab_transfer_pending());
                    ws.ordered_tx = open.take();
                    run(ws, "ready", action, Value::Null, Value::Null, cx);
                })
                .unwrap()
        });
        let reply = receive(rt, peer);
        assert_eq!(reply["payload"], json!({"call_id": "ready", "result": null}));
        assert!(jobs.try_recv().is_ok());
        app.update(|cx| window.update(cx, |ws, _, _| assert!(ws.tab_transfer_pending())).unwrap());
    });
}

#[::core::prelude::v1::test]
fn queued_undo_close_refuses_a_relative_focus_request() {
    workspace_peer("queued_undo_close_refuses_a_relative_focus_request", |window, app, rt, peer, _| {
        let (tx, mut ordered) = ordered_queue::channel();
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    ws.ordered_tx = Some(tx);
                    ws.undo_close(cx);
                    run(ws, "behind-undo", "pane.focus_next", Value::Null, Value::Null, cx);
                })
                .unwrap()
        });
        reply_only(rt, peer, "behind-undo", "refused");
        let Ordered::UndoClose { connection, navigation, sent, settled, .. } = ordered.try_recv().unwrap() else {
            panic!("Undo Close wasn't queued");
        };
        assert!(ordered.try_recv().is_err());
        let _ = sent.send(());
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| run(ws, "submitted-undo", "pane.focus_next", Value::Null, Value::Null, cx))
                .unwrap()
        });
        reply_only(rt, peer, "submitted-undo", "refused");
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    ws.on_msg(
                        Msg::UndoFinished {
                            control_id: ws.incarnation(),
                            connection,
                            navigation,
                            settled,
                            outcome: UndoOutcome::Empty,
                            keys_discarded: false,
                        },
                        cx,
                    );
                    let payload = json!({"action": "pane.focus_next", "session_id": "s1", "block_id": "b1"});
                    assert!(ws.remote_plan(&payload, &ws.settings, true, None).is_ok());
                })
                .unwrap()
        });
    });
}

#[::core::prelude::v1::test]
fn restored_link_does_not_authorize_against_the_old_view() {
    workspace_peer("restored_link_does_not_authorize_against_the_old_view", |window, app, rt, _, settings| {
        let (ctl, original, _peer) = reconnect_peer(rt);
        let connection = ctl.connection();
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    ws.attachments = Some(Attachments::new(ctl.clone(), original, ws.shown_id().to_owned()));
                    crate::workspace::tests::bootstrap_test_control(ws, ctl, original);
                    ws.on_back(connection, true, cx);
                    assert!(matches!(ws.status(), Link::Restored(_)));
                    assert!(ws.current_control(connection));
                    assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                    let payload = json!({"action":"pane.focus_next", "session_id":"s1", "block_id":"b1"});
                    let check = |ws: &Workspace| {
                        ws.perform_permissions(connection).and_then(|_| ws.remote_plan(&payload, &settings, true, None))
                    };
                    assert!(check(ws).is_err(), "don't authorize from the pre-reconnect view");
                    ws.on_msg(
                        Msg::RecoveredView {
                            control_id: ws.incarnation(),
                            attach_outcome: None,
                            connection,
                            session: "s1".into(),
                            lease: ShownLease::Confirmed,
                            restoring: false,
                            view: Err("view unavailable".into()),
                        },
                        cx,
                    );
                    assert!(check(ws).is_err(), "a failed recovery doesn't make the old view current");
                    let mut view = two_panes();
                    view["windows"][0]["focused_block_id"] = json!("b2");
                    ws.on_msg(
                        Msg::RecoveredView {
                            control_id: ws.incarnation(),
                            attach_outcome: None,
                            connection,
                            session: "s1".into(),
                            lease: ShownLease::Confirmed,
                            restoring: false,
                            view: Ok(view),
                        },
                        cx,
                    );
                    assert!(check(ws).is_err());
                    let payload = json!({"action":"pane.focus_next", "session_id":"s1", "block_id":"b2"});
                    let current = ws.perform_permissions(connection).unwrap();
                    assert!(ws.remote_plan(&payload, &current, true, None).is_ok());
                })
                .unwrap()
        });
    });
}

#[::core::prelude::v1::test]
fn announced_view_blocks_relative_focus_until_it_arrives() {
    workspace_peer("announced_view_blocks_relative_focus_until_it_arrives", |window, app, rt, peer, settings| {
        let mut view = two_panes();
        view["revision"] = json!(7);
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    crate::workspace::tests::show_test_snapshot(ws, view.clone());
                    run(ws, "queued-focus", "pane.focus_next", Value::Null, Value::Null, cx);
                    ws.on_server_event(
                        1,
                        &json!({"type":"session_event", "payload":{"session_id":"s1", "event":{
                            "type":"session_view_changed", "payload":{"revision":8}
                        }}}),
                        (ws.accepted_epoch(), std::time::Instant::now(), window),
                        cx,
                    );
                    assert_eq!(ws.view_floor(), 7);
                    assert!(ws.announced_after("s1", ws.view_floor()));
                })
                .unwrap()
        });
        let requests = [receive(rt, peer), receive(rt, peer)];
        assert!(
            requests.iter().any(|req| req["method"] == "client.reply"
                && req["payload"]["call_id"] == "queued-focus"
                && req["payload"]["error"]["code"] == "refused"),
            "a queued focus request must be refused after a newer revision is announced: {requests:?}"
        );
        assert!(requests.iter().any(|req| req["method"] == "session.view"), "{requests:?}");
        app.update(|cx| {
            window
                .update(cx, |ws, _, _| {
                    let focus = |block| json!({"action":"pane.focus_next", "session_id":"s1", "block_id":block});
                    let zoom = json!({"action":"pane.zoom", "session_id":"s1", "block_id":"b1"});
                    assert!(ws.remote_plan(&focus("b1"), &settings, true, None).is_err());
                    assert!(ws.remote_plan(&zoom, &settings, true, None).is_ok());
                    view["revision"] = json!(8);
                    view["windows"][0]["focused_block_id"] = json!("b2");
                    ws.on_view(view);
                    assert!(ws.remote_plan(&focus("b1"), &settings, true, None).is_err());
                    assert!(ws.remote_plan(&focus("b2"), &settings, true, None).is_ok());
                })
                .unwrap()
        });
    });
}

#[::core::prelude::v1::test]
fn remote_switch_opens_a_picker_without_probing_other_hosts() {
    workspace_peer("remote_switch_opens_a_picker_without_probing_other_hosts", |window, app, rt, peer, _| {
        let (path, _, remote) = grant_fixture();
        let settings = Settings::set_remote_control_grant(&path, &remote, false).unwrap();
        app.update(|cx| {
            window
                .update(cx, |ws, _, cx| {
                    ws.settings = settings;
                    assert!(!ws.switcher_is_open());
                    assert!(!ws.host_sessions.is_probing(BUILD));
                    run(ws, "picker", "session.switch", Value::Null, Value::Null, cx);
                })
                .unwrap()
        });
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    assert!(ws.switcher_is_open());
                    assert!(!ws.host_sessions.is_probing(BUILD), "remote open must not probe SSH");
                    ws.reconcile_switcher_hosts(cx);
                    assert!(!ws.host_sessions.is_probing(BUILD), "reconciling the remote picker must not probe SSH");
                    ws.close_switcher(window, cx);
                    ws.command_in(Command::OpenSessions, window, cx);
                    assert!(ws.switcher_is_open());
                    assert!(ws.host_sessions.is_probing(BUILD), "native open must still probe SSH");
                    ws.close_switcher(window, cx);
                })
                .unwrap()
        });
        let requests: Vec<_> = (0..3).map(|_| receive(rt, peer)).collect();
        assert!(
            requests
                .iter()
                .any(|req| req["method"] == "client.reply"
                    && req["payload"] == json!({"call_id":"picker", "result":null}))
        );
    });
}

#[::core::prelude::v1::test]
fn remote_refresh_leaves_other_picker_hosts_alone() {
    workspace_peer("remote_refresh_leaves_other_picker_hosts_alone", |window, app, rt, peer, settings| {
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    ws.settings.remote_hosts.clear();
                    ws.open_switcher(window, cx);
                    ws.settings = settings;
                    assert!(!ws.host_sessions.is_probing(BUILD));
                    run(ws, "refresh", "session.refresh", Value::Null, Value::Null, cx);
                })
                .unwrap()
        });
        app.update(|cx| {
            window
                .update(cx, |ws, window, cx| {
                    assert!(!ws.host_sessions.is_probing(BUILD), "remote refresh must not probe SSH");
                    assert_eq!(ws.remote_control.notices.len(), 1);
                    ws.command_in(Command::RefreshSessions, window, cx);
                    assert!(ws.host_sessions.is_probing(BUILD), "native picker refresh must still probe SSH");
                    ws.close_switcher(window, cx);
                })
                .unwrap()
        });
        let requests = (0..5).map(|_| receive(rt, peer)).collect::<Vec<_>>();
        assert!(requests.iter().any(
            |req| req["method"] == "client.reply" && req["payload"] == json!({"call_id":"refresh", "result":null})
        ));
    });
}

#[::core::prelude::v1::test]
fn reply_does_not_follow_the_same_control_after_reconnect() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (ctl, original, mut peer) = reconnect_peer(&rt);
    let stale = Call { ctl: ctl.clone(), connection: original, rt: rt.handle().clone(), id: "original".into() };
    stale.reply(Err(&refused(MOVED)));
    let current = Call { connection: ctl.connection(), id: "current".into(), ..stale };
    current.reply(Err(&refused(MOVED)));
    reply_only(&rt, &mut peer, "current", "refused");
    assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(50), peer.next()).await }).is_err());
}
