use super::script_question_keys::dispatch_key;
use super::{
    TestPeer, destroy_test_shown, install_test_switch, test_control_peer, with_test_clipboard_workspace,
    with_test_workspace,
};
use crate::{settings::Settings, workspace::*};
use futures::{SinkExt, StreamExt};
use gpui_kit::EntityInputHandler;
use tokio::runtime::{Builder, Runtime};
use tokio_tungstenite::tungstenite::Message;

#[path = "walkthrough_switch.rs"]
mod walkthrough_switch;

fn view(session: &str, active: &str, tabs: &[&str], revision: u64) -> Value {
    let windows: Vec<_> = tabs
        .iter()
        .map(|tab| {
            json!({"window_id": tab, "focused_block_id": tab, "layers": [{
                "layer_id": "tile", "kind": "tiled", "layout": {"block_id": tab},
                "blocks": [{"block_id": tab, "owner": "client", "flavor": "fixture.nonterminal"}]
            }]})
        })
        .collect();
    json!({"session_id": session, "active_window_id": active, "windows": windows, "revision": revision})
}

fn source(tab: &str, revision: u64) -> Value {
    view("source", tab, &["left", "right"], revision)
}

fn destination() -> Value {
    view("destination", "target", &["target"], 1)
}

fn draw(handle: WindowHandle<Workspace>, app: &mut App) {
    app.update_window(handle.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn tab_menu_keeps_keys_through_shown_session_destruction() {
    with_test_workspace(module_path!(), "tab_menu_keeps_keys_through_shown_session_destruction", |handle, app| {
        let blink = handle
            .update(app, |ws, window, cx| {
                assert!(install_test_switch(ws, "source", Value::Null, cx));
                ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                ws.focus_sidebar_filter(window, cx);
                assert!(ws.sidebar_filter_focused(window, cx));
                ws.open_session_menu("source", point(px(50.), px(55.)), window, cx);
                assert!(!ws.accepts_text_input(window, cx));
                ws.surface.cursor_blink_gen
            })
            .unwrap();
        dispatch_key(handle, app, Keystroke::parse("down").unwrap());
        handle
            .update(app, |ws, window, cx| {
                ws.assert_tab_menu_state(Some(crate::tab_menu::Item::NewTab), true, true);
                destroy_test_shown(ws, window, cx);
                ws.assert_tab_menu_state(None, false, false);
                let mut shell = super::focused_pane_view("com.superlogical.terminal.shell");
                shell["session_id"] = json!("destination");
                assert!(ws.install_switched_view("destination".into(), shell, cx).unwrap().1);
                assert!(ws.tab_menu_has_keys() && !ws.accepts_text_input(window, cx));
            })
            .unwrap();
        draw(handle, app);
        handle.read(app).unwrap().assert_tab_menu_state(None, false, false);
        for key in ["down", "x", "enter"] {
            dispatch_key(handle, app, Keystroke::parse(key).unwrap());
        }
        handle
            .update(app, |ws, window, cx| {
                assert_eq!(ws.surface.cursor_blink_gen, blink, "no key reached the pane");
                assert!(ws.palette.is_none() && !ws.is_switching());
                assert!(ws.surface.focus.is_focused(window) && !ws.sidebar_filter_focused(window, cx));
                assert!(!ws.tab_menu_has_keys() && ws.accepts_text_input(window, cx));
            })
            .unwrap();
        dispatch_key(handle, app, Keystroke::parse("enter").unwrap());
        assert_ne!(handle.read(app).unwrap().surface.cursor_blink_gen, blink, "the next press reaches the pane");
    });
}

#[::core::prelude::v1::test]
fn tab_menu_probe_retires_even_a_live_other_tab() {
    with_test_workspace(module_path!(), "tab_menu_probe_retires_even_a_live_other_tab", |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let mut rx = fixture(ws, &rt, &ctl);
                let entries = std::mem::take(&mut ws.sessions.entries);
                assert!(ws.sessions.load(entries, 1, ws.sessions.epoch()));
                let pos = point(px(50.), px(55.));
                ws.open_session_menu("source", pos, window, cx);
                let open = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    ws.open_session_tab_menu("destination", "target", crate::tab_menu::Place::Sidebar, pos, window, cx);
                };
                ws.install_switched_view("destination".into(), destination(), cx).unwrap();
                assert!(ws.tab_menu.is_none(), "an ordinary switch clears a live menu");
                ws.install_switched_view("source".into(), source("right", 2), cx).unwrap();
                open(ws, window, cx);
                let shown = ws.sessions.entries.remove(0);
                ws.check_shown();
                ws.assert_tab_menu_state(None, true, false);
                let probed = rt.block_on(async {
                    let id = request(&mut peer, "session.view", json!({"session_id":"source"})).await;
                    respond(
                        &mut peer,
                        id,
                        json!({"error":{"code":"session_not_found","message":"fixture session gone"}}),
                    )
                    .await;
                    tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap()
                });
                assert!(matches!(&probed, Msg::Probed { session, gone: true, .. } if session == "source"));
                ws.on_msg(probed, cx);
                ws.assert_tab_menu_state(None, false, false);
                ws.sessions.entries.insert(0, shown);
                ws.check_shown();
                ws.assert_tab_menu_state(None, false, false);
                open(ws, window, cx);
                ws.assert_tab_menu_state(None, false, false);
                ws.install_switched_view("destination".into(), destination(), cx).unwrap();
            })
            .unwrap();
        draw(handle, app);
        handle.read(app).unwrap().assert_tab_menu_state(None, false, false);
        dispatch_key(handle, app, Keystroke::parse("escape").unwrap());
        handle
            .update(app, |ws, _, cx| {
                ws.install_switched_view("source".into(), source("left", 1), cx).unwrap();
                assert!(ws.tab_menu.is_none(), "install must not resurrect a closing menu");
            })
            .unwrap();
        ctl.close();
    });
}

fn motion(ws: &Workspace) -> (f32, f32) {
    (ws.surface.tab_shift.value(), ws.surface.tab_fade.value())
}

fn motion_targets(ws: &Workspace) -> (f32, f32) {
    (ws.surface.tab_shift.target(), ws.surface.tab_fade.target())
}

fn assert_stationary(ws: &Workspace, tab: &str) {
    assert_eq!(ws.surface.stage_window.as_deref(), Some(tab));
    assert_eq!(motion(ws), (0.0, 1.0), "no slide or veil for {tab}");
    assert!(ws.surface.tab_shift.settled() && ws.surface.tab_fade.settled());
    let bounds = ws.surface.placement.bounds_of(tab).expect("destination must be laid out");
    assert_eq!(ws.surface.painted, [(tab.to_owned(), bounds)]);
}

fn source_frame(handle: WindowHandle<Workspace>, app: &mut App, tab: &str, revision: u64) {
    handle
        .update(app, |ws, _, cx| {
            ws.on_view(source(tab, revision));
            cx.notify();
        })
        .unwrap();
    draw(handle, app);
}

fn assert_transition(ws: &Workspace, tab: &str, direction: f32) {
    assert_eq!(ws.surface.stage_window.as_deref(), Some(tab));
    assert!(direction * ws.surface.tab_shift.value() > 0.0, "wrong slide direction for {tab}");
    assert!(ws.surface.tab_fade.value() < 1.0, "incoming tab should fade in");
    assert!(!ws.surface.tab_shift.settled() && !ws.surface.tab_fade.settled());
}

fn initial_source_frame(handle: WindowHandle<Workspace>, app: &mut App, style: Style) {
    handle.update(app, |ws, _, _| ws.motion = style).unwrap();
    source_frame(handle, app, "left", 1);
    assert_stationary(handle.read(app).unwrap(), "left");
}

fn assert_next_source_frame(
    handle: WindowHandle<Workspace>,
    app: &mut App,
    old_motion: (f32, f32),
    old_targets: (f32, f32),
) {
    let ws = handle.read(app).unwrap();
    assert_eq!(ws.surface.stage_window.as_deref(), Some("right"));
    assert_eq!(motion(ws), old_motion, "tab motion must not snap before drawing");
    assert_eq!(motion_targets(ws), old_targets, "tab motion must not be retargeted");

    draw(handle, app);
    let ws = handle.read(app).unwrap();
    assert_eq!(ws.shown_id(), "source");
    assert_eq!(ws.focused_block().as_deref(), Some("right"));
    assert_eq!(motion_targets(ws), old_targets, "drawing must not retarget tab motion");
    if old_motion == old_targets {
        assert_stationary(ws, "right");
    } else {
        assert_transition(ws, "right", 1.0);
        let (shift, fade) = motion(ws);
        assert!(shift < old_motion.0 && fade > old_motion.1, "the slide and fade must advance, not restart");
        let mut bounds = ws.surface.placement.bounds_of("right").expect("source tab must be laid out");
        bounds.origin.x += px(shift);
        assert_eq!(ws.surface.painted, [("right".to_owned(), bounds)]);
    }
}

fn fixture(ws: &mut Workspace, rt: &Runtime, ctl: &Control) -> mpsc::UnboundedReceiver<Msg> {
    ws.rt = rt.handle().clone();
    crate::workspace::tests::mark_test_attached(ws);
    crate::workspace::tests::bootstrap_test_display(ws, "source", ctl.connection());
    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "source".into()));
    crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
    ws.sessions.entries = ["source", "unanswered", "refused", "destination"]
        .map(|id| session::SessionEntry { id: id.into(), label: id.into() })
        .into();
    let (tx, rx) = mpsc::unbounded_channel();
    ws.msg_tx = tx;
    rx
}

async fn request(peer: &mut TestPeer, method: &str, payload: Value) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
    let frame: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
    assert_eq!(frame["method"], method);
    assert_eq!(frame["payload"], payload);
    frame["id"].clone()
}

async fn respond(peer: &mut TestPeer, id: Value, body: Value) {
    let mut frame = json!({"type": "response", "id": id, "seq": 0});
    frame.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
    peer.send(Message::text(frame.to_string())).await.unwrap();
}

fn deliver(handle: WindowHandle<Workspace>, app: &mut App, msg: Msg) {
    handle
        .update(app, |ws, _, cx| {
            ws.on_msg(msg, cx);
            cx.notify();
        })
        .unwrap();
}

fn assert_destination_frames(handle: WindowHandle<Workspace>, app: &mut App) {
    for _ in 0..2 {
        draw(handle, app);
        let ws = handle.read(app).unwrap();
        assert_eq!(ws.shown_id(), "destination");
        assert_eq!(ws.focused_block().as_deref(), Some("target"));
        assert_stationary(ws, "target");
    }
}

fn assert_source_attachment(ws: &Workspace, rt: &Runtime, connection: u64) {
    assert_eq!(ws.shown_id(), "source");
    assert_eq!(ws.snapshot().active_window_id(), Some("left"));
    assert_eq!(ws.last_direct_epoch(), connection);
    let attachments = ws.attachments.as_ref().unwrap();
    let lease = rt.block_on(attachments.begin(connection)).unwrap();
    assert_eq!(lease.recovered_attachment(), ("source", ShownLease::Confirmed));
}

fn late_reply(
    control_id: u64,
    connection: u64,
    seq: u64,
    exact: Option<ExactSwitch>,
) -> (Msg, oneshot::Receiver<SwitchHandoff>) {
    let (shown, received) = oneshot::channel();
    let msg = Msg::Switched {
        control_id,
        connection,
        seq,
        session_id: "destination".into(),
        view: destination(),
        exact,
        shown,
        attach_outcome: None,
    };
    (msg, received)
}

fn rejects_reply(name: &str, cancel: bool, exact: Option<ExactSwitch>) {
    with_test_workspace(module_path!(), name, move |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, _, cx| {
                let _rx = fixture(ws, &rt, &ctl);
                let before = source("left", 1);
                ws.on_view(before.clone());
                let progress = ws.view_progress();
                let seq = ws.switches.begin_session(ws.navigation).unwrap();
                let (msg, mut receipt) = late_reply(ws.incarnation(), ctl.connection(), seq, exact);
                if cancel {
                    ws.switches.cancel_session();
                }
                ws.on_msg(msg, cx);
                assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
                assert!(!ws.is_switching());
                assert_source_attachment(ws, &rt, ctl.connection());
                assert_eq!(ws.snapshot().raw(), &before);
                assert_eq!(ws.view_floor(), 1);
                assert!(progress.same_channel(&ws.view_progress()));
            })
            .unwrap();
        assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(100), peer.next()).await }).is_err());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn cancelled_session_switch_ignores_late_completion() {
    rejects_reply("cancelled_session_switch_ignores_late_completion", true, None);
}

#[::core::prelude::v1::test]
fn only_the_switch_that_finishes_the_walkthrough_closes_its_session() {
    let name = "only_the_switch_that_finishes_the_walkthrough_closes_its_session";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let mut closed = Vec::new();
                for case in ["landed", "tab picked", "failed", "cancelled", "superseded"] {
                    let _rx = fixture(ws, &rt, &ctl);
                    let mut walkthrough = view("source", "left", &["left"], 1);
                    walkthrough["windows"][0]["layers"][0]["blocks"][0]["flavor"] = json!(crate::onboarding::FLAVOR);
                    ws.on_view(walkthrough);
                    ws.onboarding_return = Some("destination".into());
                    ws.finish_onboarding(window, cx);
                    assert_eq!(ws.onboarding_done.as_ref().map(|done| done.session.as_str()), Some("source"), "{case}");
                    let (control_id, connection) = (ws.incarnation(), ctl.connection());
                    let reply = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                        let (msg, mut handoff) =
                            late_reply(control_id, connection, ws.switches.attempt.expect(case), None);
                        ws.on_msg(msg, cx);
                        handoff.try_recv().ok()
                    };
                    match case {
                        "tab picked" => ws.go_to_tab(TabTarget::Last, SwitchIntent::Chosen),
                        "failed" => {
                            let (seq, error) = (ws.switches.attempt.unwrap(), Some("refused".into()));
                            let (target, attach_outcome) = (None, None);
                            let failed =
                                Msg::SwitchFailed { control_id, connection, seq, target, error, attach_outcome };
                            ws.on_msg(failed, cx);
                        }
                        "cancelled" => assert!(ws.escape_session_switch(cx)),
                        _ => {}
                    }
                    if matches!(case, "failed" | "cancelled") {
                        assert!(ws.onboarding_done.is_none(), "{case}");
                    }
                    if !matches!(case, "landed" | "tab picked") {
                        // A tab move follows its tab this way.
                        ws.switch_to_tab("destination".into(), Some("target".into()));
                    }
                    if case == "superseded" {
                        assert!(reply(ws, cx).is_none());
                    }
                    let Some(SwitchHandoff::Shown(done)) = reply(ws, cx) else { panic!("{case}: did not land") };
                    closed.extend(done.map(|done| (case, done.session)));
                }
                assert_eq!(closed, [("landed", "source".into()), ("tab picked", "source".into())]);
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn vanished_exact_tab_does_not_install_the_active_substitute() {
    rejects_reply(
        "vanished_exact_tab_does_not_install_the_active_substitute",
        false,
        Some(ExactSwitch::Tab { id: "vanished".into(), focused: true }),
    );
}

#[::core::prelude::v1::test]
fn replacing_the_root_retires_the_old_inbox_before_the_next_host_change() {
    with_test_clipboard_workspace(
        module_path!(),
        "replacing_the_root_retires_the_old_inbox_before_the_next_host_change",
        |handle, app| {
            let host = "https://next.invalid";
            app.run_until_parked();
            let old = app.update(|cx| {
                handle
                    .update(cx, |ws, window, cx| {
                        let tx = ws.msg_tx.clone();
                        window.replace_root(cx, |window, cx| super::test_workspace_root_at(&ws.rt, host, window, cx));
                        tx
                    })
                    .unwrap()
            });
            app.run_until_parked();
            assert!(old.is_closed());
            assert_eq!(old.strong_count(), 1);

            assert!(crate::host_link::disconnect(host));
            app.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, _| {
                        assert_eq!(ws.endpoint(), host);
                        assert!(matches!(ws.status(), Link::Disconnected { .. }));
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn host_switch_ignores_late_completion_with_colliding_ids() {
    with_test_clipboard_workspace(
        module_path!(),
        "host_switch_ignores_late_completion_with_colliding_ids",
        |handle, app| {
            let rt = Builder::new_current_thread().enable_all().build().unwrap();
            let ((a, _, _a_peer), (b, events, _b_peer)) =
                rt.block_on(async { tokio::join!(test_control_peer(), test_control_peer()) });
            let connection = b.connection();
            assert_eq!(a.connection(), connection);
            let host = "http://fixture-b.invalid";
            let settings = Settings::settings_path().unwrap();
            std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
            std::fs::write(settings, "{}").unwrap();
            let (old_tx, seq, old_control_id) = app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        let rx = fixture(ws, &rt, &a);
                        ws._message_pump = Workspace::pump_msgs(handle.into(), rx, cx);
                        ws.on_view(source("left", 1));
                        ws.local_server = host.into();
                        ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
                        let seq = ws.switches.begin_session(ws.navigation).unwrap();
                        ws.connection_receipt.start_attempt(AttemptKey::Session { seq, control_id: ws.incarnation() });
                        let tx = ws.msg_tx.clone();
                        ws.switches.host = Some(PendingHostSwitch {
                            seq,
                            address: host.into(),
                            remote_control_host: None,
                            target: session::HostTarget::Default,
                            intent: SwitchIntent::Chosen,
                            handle: rt.spawn(std::future::pending()),
                            sidebar_close: None,
                            notification_raise: None,
                        });
                        ws.on_msg(
                            Msg::HostSwitchReady {
                                folder_notice: None,
                                attach_outcome: Some(session::AttachOutcome::Replied),
                                seq,
                                host_name: "Host B".into(),
                                list_at: Instant::now(),
                                attached: session::AttachedHost {
                                    server: host.into(),
                                    instance_id: None,
                                    connection,
                                    ctl: b.clone(),
                                    events,
                                    session_id: "source".into(),
                                    view: source("left", 1),
                                    sessions: ws.sessions.entries.clone(),
                                    seq: 0,
                                },
                            },
                            cx,
                        );
                        (tx, seq, ws.incarnation())
                    })
                    .unwrap()
            });
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        assert_eq!(ws.endpoint(), host);
                        assert!(ws.copy_receipt().is_none());
                        assert_eq!(ws.incarnation(), old_control_id);
                        ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
                        assert_eq!(ws.switches.begin_session(ws.navigation), Some(seq));
                        ws.connection_receipt.start_attempt(AttemptKey::Session { seq, control_id: ws.incarnation() });
                    })
                    .unwrap()
            });
            let (mut reply, mut receipt) = late_reply(old_control_id, connection, seq, None);
            if let Msg::Switched { attach_outcome, .. } = &mut reply {
                *attach_outcome = Some(session::AttachOutcome::Replied);
            }
            // The old pump is scoped to the old root, not the window or its numeric IDs.
            let _ = old_tx.send(reply);
            app.run_until_parked();
            assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, _| {
                        assert_eq!(ws.switches.attempt, Some(seq));
                        assert_source_attachment(ws, &rt, connection);
                        let text = ws.copy_receipt().unwrap();
                        let rows: Vec<_> = text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect();
                        assert_eq!(rows, ["connected C1", "A1 session switch start"]);
                    })
                    .unwrap()
            });
            b.close();
        },
    );
}

#[::core::prelude::v1::test]
fn cycling_hosts_pauses_input_until_escape_or_failure_and_rejects_late_replies() {
    let name = "cycling_hosts_pauses_input_until_escape_or_failure_and_rejects_late_replies";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let ((a, _, _a_peer), (b, events, _b_peer)) =
            rt.block_on(async { tokio::join!(test_control_peer(), test_control_peer()) });
        let host = "http://fixture-b.invalid";
        let cycle = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
            let target = crate::sidebar_hosts::SidebarHost {
                canonical: host.into(),
                address: host.into(),
                name: "Lab Beta".into(),
                icon: crate::icons::IconName::Server,
                is_current: false,
                is_local: false,
            };
            ws.cycle_to_host(&target, "source".into(), window, cx);
            ws.switches.host.as_ref().unwrap().seq
        };
        let seq = handle
            .update(app, |ws, window, cx| {
                let _rx = fixture(ws, &rt, &a);
                ws.on_view(source("left", 1));
                ws.settings.cycle_visible_sessions = true;
                ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                ws.sidebar_open = true;
                ws.sidebar_window_visible = true;
                ws.take_keymap(&json!({"bindings": [
                    {"keys": ["ctrl+b", "x"], "action": "client.tab.new"}
                ]}));
                ws.key_state
                    .pending
                    .push(crate::keybind::KeyPress::exact(crate::keybind::Chord::parse("ctrl+b").unwrap()));
                ws.show_key_hints(cx);
                assert!(ws.key_hints.is_some());
                let seq = cycle(ws, window, cx);
                assert!(ws.key_state.pending.is_empty());
                assert!(ws.key_hints.is_none());
                for forward in [true, false] {
                    ws.command_in(Command::CycleSession(forward), window, cx);
                    assert_eq!(ws.switches.host.as_ref().unwrap().seq, seq);
                }
                assert!(ws.session_input_paused());
                assert!(ws.pointer_write_target("left").is_none());
                assert!(ws.press_terminal_mouse("left", vec![1], true).is_none());
                seq
            })
            .unwrap();
        dispatch_key(handle, app, Keystroke::parse("x").unwrap());
        assert!(handle.read(app).unwrap().session_input_paused());
        dispatch_key(handle, app, Keystroke::parse("escape").unwrap());
        handle
            .update(app, |ws, window, cx| {
                assert!(!ws.session_input_paused());
                assert!(ws.switches.host.is_none());
                let next = cycle(ws, window, cx);
                ws.on_msg(
                    Msg::HostSwitchReady {
                        seq,
                        host_name: "Lab Beta".into(),
                        list_at: Instant::now(),
                        folder_notice: None,
                        attach_outcome: Some(session::AttachOutcome::Replied),
                        attached: session::AttachedHost {
                            server: host.into(),
                            instance_id: None,
                            connection: b.connection(),
                            ctl: b.clone(),
                            events,
                            session_id: "source".into(),
                            view: source("right", 2),
                            sessions: ws.sessions.entries.clone(),
                            seq: 0,
                        },
                    },
                    cx,
                );
                assert_eq!(ws.switches.host.as_ref().unwrap().seq, next);
                ws.on_msg(
                    Msg::HostSwitchFailed {
                        seq: next,
                        canonical: host.into(),
                        host_name: "Lab Beta".into(),
                        error: session::HostSwitchError::Connect(control::ProbeError::Unavailable),
                        attach_outcome: None,
                    },
                    cx,
                );
                assert!(!ws.session_input_paused());
                assert!(ws.pointer_write_target("left").is_some());
                assert_eq!(ws.shown_id(), "source");
                assert_eq!(ws.main_tab_id(), Some("left"));
                assert_ne!(ws.endpoint(), host);
            })
            .unwrap();
        a.close();
    });
}

#[::core::prelude::v1::test]
fn a_delayed_same_host_attachment_keeps_the_next_sequence() {
    let name = "a_delayed_same_host_attachment_keeps_the_next_sequence";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let mut rx = handle
            .update(app, |ws, window, cx| {
                let rx = fixture(ws, &rt, &ctl);
                ws.on_view(source("left", 1));
                ws.sessions.entries.retain(|s| s.id == "source" || s.id == "destination");
                ws.surface.focus.focus(window, cx);
                ws.take_keymap(&json!({"bindings": [
                    {"keys": ["ctrl+b", "n"], "action": "session.next"},
                    {"keys": ["ctrl+b", "p"], "action": "client.palette.toggle"}
                ]}));
                rx
            })
            .unwrap();
        for key in ["ctrl-b", "n"] {
            dispatch_key(handle, app, Keystroke::parse(key).unwrap());
        }
        let id = rt.block_on(request(&mut peer, "session.attach", json!({"session_id":"destination"})));
        dispatch_key(handle, app, Keystroke::parse("ctrl-b").unwrap());
        assert_eq!(handle.read(app).unwrap().key_state.pending.len(), 1);
        let reply = rt.block_on(async {
            respond(&mut peer, id, json!({"payload":{"view":destination()}})).await;
            tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap()
        });
        deliver(handle, app, reply);
        assert_eq!(handle.read(app).unwrap().shown_id(), "destination");
        dispatch_key(handle, app, Keystroke::parse("p").unwrap());
        assert!(handle.read(app).unwrap().palette.is_some());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_held_next_session_continues_after_the_first_same_host_attachment() {
    let name = "a_held_next_session_continues_after_the_first_same_host_attachment";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let _rx = fixture(ws, &rt, &ctl);
                ws.on_view(source("left", 1));
                assert!(!ws.settings.cycle_visible_sessions);
                ws.sessions.entries = ["source", "destination", "third"]
                    .map(|id| session::SessionEntry { id: id.into(), label: id.into() })
                    .into();
                ws.take_keymap(&json!({"bindings": [
                    {"keys": ["ctrl+j"], "action": "session.next"}
                ]}));
                let mut press = KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-j").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                ws.on_key_down(&press, window, cx);
                assert_eq!(ws.selected_session_destination(), Some("destination"));
                let (reply, mut handoff) =
                    late_reply(ws.incarnation(), ctl.connection(), ws.switches.attempt.unwrap(), None);
                ws.on_msg(reply, cx);
                assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(_))));
                assert_eq!(ws.shown_id(), "destination");
                press.is_held = true;
                ws.on_key_down(&press, window, cx);
                assert_eq!(ws.selected_session_destination(), Some("third"));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn server_session_commands_stay_local_even_when_the_filter_hides_every_row() {
    let name = "server_session_commands_stay_local_even_when_the_filter_hides_every_row";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let _rx = fixture(ws, &rt, &ctl);
                ws.on_view(source("left", 1));
                ws.settings.cycle_visible_sessions = true;
                ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                ws.sidebar_open = true;
                ws.sidebar_window_visible = true;
                ws.sidebar_state.set_filter_query("no-match".into());
                ws.command_in(Command::CycleSession(true), window, cx);
                assert!(!ws.is_switching());
                ws.command_in_with_intent(Command::CycleSession(true), SwitchIntent::Automatic, window, cx);
                assert_eq!(ws.selected_session_destination(), Some("unanswered"));
                assert!(ws.switches.host.is_none());
                assert!(ws.escape_session_switch(cx));
                ws.settings.cycle_visible_sessions = false;
                ws.command_in(Command::CycleSession(false), window, cx);
                assert_eq!(ws.selected_session_destination(), Some("destination"));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn picker_switch_resets_tab_motion_only_after_attach() {
    with_test_workspace(module_path!(), "picker_switch_resets_tab_motion_only_after_attach", |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let ctl = ctl.with_short_reply_deadline();
        let mut rx = handle.update(app, |ws, _, _| fixture(ws, &rt, &ctl)).unwrap();
        initial_source_frame(handle, app, Style::Natural);

        for (i, target) in ["unanswered", "refused", "destination"].into_iter().enumerate() {
            // Start each attach during a fresh transition, independent of earlier frame timing.
            let revision = 2 + i as u64 * 2;
            source_frame(handle, app, "right", revision);
            let ws = handle.read(app).unwrap();
            assert_transition(ws, "right", 1.0);
            let old_motion = motion(ws);
            let old_targets = motion_targets(ws);
            handle
                .update(app, |ws, window, cx| {
                    // Activate a row from the fixture inventory without refreshing it from the peer.
                    ws.palette = Some(crate::palette::Palette::new(
                        crate::palette::Mode::Sessions,
                        Vec::new(),
                        0,
                        "Sessions".into(),
                        crate::chrome::frame_viewport(window),
                        window,
                        cx,
                    ));
                    let key = crate::switcher::SelectionKey::Session {
                        host_canonical: rex_core::server::canonical_address(ws.endpoint()),
                        id: target.into(),
                    };
                    ws.palette_session_activate(&key, window, cx);
                    assert!(ws.is_switching(), "picker must start the switch");
                    assert_eq!(motion(ws), old_motion, "starting the switch must not reset motion");
                    assert_eq!(motion_targets(ws), old_targets, "starting the switch must not retarget motion");
                })
                .unwrap();
            let msg = rt.block_on(async {
                let id = request(&mut peer, "session.attach", json!({"session_id": target})).await;
                match target {
                    "unanswered" => {}
                    "refused" => {
                        respond(&mut peer, id, json!({"error": {"code": "busy", "message": "attach refused"}})).await
                    }
                    _ => respond(&mut peer, id, json!({"payload": {"view": destination()}})).await,
                }
                tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap()
            });
            if target == "destination" {
                assert!(matches!(msg, Msg::Switched { .. }));
            } else {
                let Msg::SwitchFailed { error: Some(ref error), .. } = msg else { panic!("expected switch failure") };
                assert!(
                    error.contains(if target == "unanswered" { "didn't answer" } else { "attach refused" }),
                    "{error}"
                );
            }
            deliver(handle, app, msg);
            let result = handle
                .update(app, |ws, _, cx| {
                    let result = ws.switch_result_notice(true, cx);
                    ws.switch_result_notice(false, cx);
                    result
                })
                .unwrap();
            if target == "destination" {
                assert_eq!(result, Some((3, "Session switched")));
            } else {
                let ws = handle.read(app).unwrap();
                assert_eq!(result, Some((i as u64 + 1, "Session switch failed")));
                assert!(ws.toast.as_ref().unwrap().accessible_message.is_none());
                assert!(!ws.is_switching());
                assert!(!ws.was_destroyed());
                assert_next_source_frame(handle, app, old_motion, old_targets);
                source_frame(handle, app, "left", revision + 1);
            }
        }
        assert_destination_frames(handle, app);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn history_switch_resets_in_flight_tab_motion() {
    with_test_workspace(module_path!(), "history_switch_resets_in_flight_tab_motion", |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let mut rx = handle.update(app, |ws, _, _| fixture(ws, &rt, &ctl)).unwrap();
        initial_source_frame(handle, app, Style::Snappy);
        source_frame(handle, app, "right", 2);
        assert_transition(handle.read(app).unwrap(), "right", 1.0);
        let (tx, mut worker) = ordered_queue::channel();
        let (attachments, replies) = handle
            .update(app, |ws, window, cx| {
                ws.ordered_tx = Some(tx);
                ws.command_in(Command::NavigateBack, window, cx);
                (ws.attachments.clone().unwrap(), ws.msg_tx.clone())
            })
            .unwrap();
        let Ordered::Navigate(back) = worker.try_recv().expect("Back must queue a history step") else {
            panic!("expected history step");
        };
        rt.spawn(async move { back.run(&attachments, &replies).await });
        let msg = rt.block_on(async {
            let id = request(&mut peer, "server.focus_history.reverse", json!({})).await;
            respond(
                &mut peer,
                id,
                json!({"payload": {"reversed": true, "cursor": 1,
                "session_id": "destination", "window_id": "target", "block_id": "target"}}),
            )
            .await;
            let id = request(&mut peer, "session.attach", json!({"session_id": "destination"})).await;
            respond(&mut peer, id, json!({"payload": {"view": destination()}})).await;
            tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(msg, Msg::NavigateFinished(_, navigation::Update::View { .. })));
        deliver(handle, app, msg);
        assert_destination_frames(handle, app);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn same_session_tabs_keep_their_slide_and_fade() {
    with_test_workspace(module_path!(), "same_session_tabs_keep_their_slide_and_fade", |handle, app| {
        handle.update(app, |ws, _, cx| assert!(install_test_switch(ws, "source", Value::Null, cx))).unwrap();
        source_frame(handle, app, "left", 1);
        for (i, style) in [Style::Natural, Style::Snappy, Style::Off].into_iter().enumerate() {
            let revision = 2 + i as u64 * 3;
            handle.update(app, |ws, _, _| ws.motion = style).unwrap();
            source_frame(handle, app, "right", revision);
            let ws = handle.read(app).unwrap();
            if style == Style::Off {
                assert_stationary(ws, "right");
            } else {
                assert_transition(ws, "right", 1.0);
            }
            let old_motion = motion(ws);
            let old_targets = motion_targets(ws);
            handle
                .update(app, |ws, _, cx| {
                    ws.install_switched_view("source".into(), source("right", revision + 1), cx).unwrap();
                    cx.notify();
                })
                .unwrap();
            assert_next_source_frame(handle, app, old_motion, old_targets);
            source_frame(handle, app, "left", revision + 2);
            let ws = handle.read(app).unwrap();
            if style == Style::Off {
                assert_stationary(ws, "left");
            } else {
                assert_transition(ws, "left", -1.0);
            }
        }
    });
}

#[::core::prelude::v1::test]
fn slow_session_choice_rejects_a_stale_cancel_and_escape_retires_the_queue() {
    let name = "slow_session_choice_rejects_a_stale_cancel_and_escape_retires_the_queue";
    with_test_clipboard_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        let (seq, _rx) = app.update(|app| {
            handle
                .update(app, |ws, _, cx| {
                    let rx = fixture(ws, &rt, &ctl);
                    ws.on_view(source("left", 1));
                    ws.switch_to("destination".into());
                    assert!(ws.session_switch_progress(cx).is_none());
                    assert!(ws.pointer_write_target("left").is_none());
                    assert!(ws.press_terminal_mouse("left", vec![1], true).is_none());
                    (ws.switches.attempt.unwrap(), rx)
                })
                .unwrap()
        });
        app.run_until_parked();
        app.advance_clock(Duration::from_millis(200));
        app.update(|app| handle.update(app, |ws, _, cx| assert!(ws.session_switch_progress(cx).is_none())).unwrap());
        app.advance_clock(Duration::from_millis(100));
        app.update(|app| {
            handle
                .update(app, |ws, _, cx| {
                    let (old, name) = ws.session_switch_progress(cx).unwrap();
                    assert_eq!(name, "destination");
                    ws.switch_to("another".into());
                    assert!(!ws.cancel_session_choice(old, cx));
                    assert_eq!(ws.switch_result_notice(true, cx), None);
                    assert!(ws.session_input_paused());
                    assert!(ws.session_switch_progress(cx).is_none());
                    ws.switches.defer_tab(switching::TabTarget::Last);
                })
                .unwrap();
        });
        app.advance_clock(Duration::from_millis(160));
        app.update(|app| {
            dispatch_key(handle, app, Keystroke::parse("escape").unwrap());
            handle
                .update(app, |ws, _, cx| {
                    assert!(!ws.is_switching() && !ws.session_input_paused());
                    assert!(ws.switches.next.is_none() && ws.switches.tab.is_none());
                    assert!(ws.pointer_write_target("left").is_some());
                    let (reply, mut handoff) = late_reply(ws.incarnation(), ctl.connection(), seq, None);
                    ws.on_msg(reply, cx);
                    assert!(matches!(handoff.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
                    assert_eq!(ws.shown_id(), "source");
                    assert_eq!(ws.switch_result_notice(true, cx), Some((seq, "Session switch cancelled")));
                })
                .unwrap();
        });
        app.run_until_parked();
        app.advance_clock(Duration::from_secs(4));
        app.update(|app| handle.update(app, |ws, _, cx| assert_eq!(ws.switch_result_notice(true, cx), None)).unwrap());
        app.update(|app| handle.update(app, |ws, _, cx| assert!(ws.session_switch_progress(cx).is_none())).unwrap());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_closed_source_cannot_cancel_a_switch_and_a_confirmed_destination_stays_selected() {
    let name = "a_closed_source_cannot_cancel_a_switch_and_a_confirmed_destination_stays_selected";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let _rx = fixture(ws, &rt, &ctl);
                ws.on_view(source("left", 1));
                ws.switch_to("destination".into());
                let seq = ws.switches.attempt.unwrap();
                destroy_test_shown(ws, window, cx);
                assert!(!ws.escape_session_switch(cx));
                assert!(ws.is_switching());
                let (reply, mut handoff) = late_reply(ws.incarnation(), ctl.connection(), seq, None);
                ws.on_msg(reply, cx);
                assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(_))));
                assert_eq!(ws.shown_id(), "destination");
                assert!(!ws.escape_session_switch(cx));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn queued_tab_can_be_cancelled_only_until_the_worker_takes_it() {
    let name = "queued_tab_can_be_cancelled_only_until_the_worker_takes_it";
    with_test_clipboard_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        let (tx, mut queue) = ordered_queue::channel();
        let (_held, _rx) = app.update(|app| {
            handle
                .update(app, |ws, _, cx| {
                    let rx = fixture(ws, &rt, &ctl);
                    ws.on_view(source("left", 1));
                    ws.ordered_tx = Some(tx);
                    let held = ws.focus_order.track(ctl.connection());
                    ws.switch_to_tab("source".into(), Some("right".into()));
                    assert!(ws.session_switch_progress(cx).is_none());
                    assert!(ws.session_input_paused());
                    assert!(ws.pointer_write_target("left").is_none());
                    assert!(ws.press_terminal_mouse("left", vec![1], true).is_none());
                    (held, rx)
                })
                .unwrap()
        });
        app.run_until_parked();
        app.advance_clock(Duration::from_millis(300));
        app.update(|app| {
            handle
                .update(app, |ws, window, cx| {
                    let (old, label) = ws.session_switch_progress(cx).unwrap();
                    assert_eq!(label, "Tab 2");
                    assert!(ws.can_cancel_choice(old));
                    ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
                    assert!(ws.escape_session_switch(cx));
                    ws.replace_text_in_range(None, "é", window, cx);
                    assert!(!ws.session_input_paused());
                    assert!(ws.focus_order.pending(ctl.connection()));
                    ws.switch_to_tab("source".into(), Some("right".into()));
                    assert!(!ws.cancel_session_choice(old, cx));
                    assert!(matches!(queue.try_recv(), Ok(Ordered::CancelledTab(_))));
                    let Ok(Ordered::Focus { completed: Some(done), .. }) = queue.try_recv() else { panic!() };
                    assert!(!ws.escape_session_switch(cx));
                    assert!(ws.session_input_paused());
                    done.finish_revision(Ok(Some(3)));
                    ws.on_view(source("left", 2));
                    assert!(ws.session_input_paused());
                    ws.on_view(source("right", 3));
                    assert!(!ws.session_input_paused());
                    assert!(ws.session_switch_progress(cx).is_none());
                    assert!(queue.try_recv().is_err());
                })
                .unwrap();
        });
        ctl.close();
    });
}

fn terminal_tabs(tab: &str, revision: u64) -> Value {
    let mut view = source(tab, revision);
    for window in view["windows"].as_array_mut().unwrap() {
        let block = &mut window["layers"][0]["blocks"][0];
        block["flavor"] = json!("com.superlogical.terminal.shell");
        block["ui"] = json!(["terminal"]);
    }
    view
}

fn announce(handle: WindowHandle<Workspace>, app: &mut App, revision: u64) {
    handle
        .update(app, |ws, window, cx| {
            ws.on_event(
                control::Event::Server {
                    connection: ws.accepted_epoch(),
                    seq: revision,
                    received_at: Instant::now(),
                    event: json!({"type":"session_event", "payload":{"session_id":"source", "event":{
                        "type":"session_view_changed", "payload":{"revision": revision}
                    }}}),
                },
                window,
                cx,
            );
        })
        .unwrap();
}

fn next_frame(handle: WindowHandle<Workspace>, app: &mut App) {
    app.update_window(handle.into(), |_, window, cx| assert!(window.simulate_next_frame(cx) > 0)).unwrap();
}

fn enter_text(handle: WindowHandle<Workspace>, app: &mut App, c: char) {
    handle
        .update(app, |ws, _, cx| {
            ws.send_key(rex_core::keys::RexKey::typed(c), cx);
            ws.queue_pane_paste(None, image_paste::PasteContent::Text(c.to_string()), cx);
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn announced_view_fences_input_until_paint_and_recovers_without_another_event() {
    let name = "announced_view_fences_input_until_paint_and_recovers_without_another_event";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let ctl = ctl.with_short_reply_deadline();
        let mut msgs = handle
            .update(app, |ws, _, _| {
                let rx = fixture(ws, &rt, &ctl);
                ws.input = Some(TerminalInput::new(ctl.clone(), ws.rt.clone(), |err| panic!("{err}")));
                for block in ["left", "right"] {
                    super::seed_test_terminal_follower(ws, block);
                }
                ws.theme_delivery.suspend();
                ws.on_view(terminal_tabs("left", 1));
                rx
            })
            .unwrap();
        draw(handle, app);
        announce(handle, app, 2);
        let read = rt.block_on(request(&mut peer, "session.view", json!({"session_id":"source"})));
        enter_text(handle, app, 'x');
        rt.block_on(async {
            let key = request(
                &mut peer,
                "client.key",
                json!({
                    "session_id":"source", "block_id":"left", "key":rex_core::keys::RexKey::typed('x').to_json()
                }),
            )
            .await;
            respond(&mut peer, key, json!({"payload":{"handled":false}})).await;
        });
        draw(handle, app);
        assert_eq!(handle.read(app).unwrap().surface.stage_window.as_deref(), Some("left"));
        let retry = rt.block_on(request(&mut peer, "session.view", json!({"session_id":"source"})));
        enter_text(handle, app, 'y');
        let refreshed = rt.block_on(async {
            respond(&mut peer, read, json!({"payload":terminal_tabs("left", 99)})).await;
            respond(&mut peer, retry, json!({"payload":terminal_tabs("right", 2)})).await;
            tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(refreshed, Msg::Refreshed { .. }));
        deliver(handle, app, refreshed);
        assert_eq!(handle.read(app).unwrap().focused_block().as_deref(), Some("right"));
        enter_text(handle, app, 'z');
        draw(handle, app);
        assert_eq!(handle.read(app).unwrap().surface.stage_window.as_deref(), Some("right"));
        enter_text(handle, app, 'a');
        next_frame(handle, app);
        enter_text(handle, app, 'b');
        next_frame(handle, app);
        enter_text(handle, app, 'q');
        rt.block_on(async {
            let key = request(
                &mut peer,
                "client.key",
                json!({"session_id":"source", "key":rex_core::keys::RexKey::typed('q').to_json()}),
            )
            .await;
            respond(&mut peer, key, json!({"payload":{"handled":true}})).await;
            let paste = request(
                &mut peer,
                "block.method",
                json!({"session_id":"source", "block_id":"right",
                "method":"write","args":{"data":"q"}}),
            )
            .await;
            respond(&mut peer, paste, json!({"payload":{}})).await;
            assert!(tokio::time::timeout(Duration::from_millis(75), peer.next()).await.is_err());
        });
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn announced_view_rejects_superseded_reads_and_replies_from_a_retired_socket() {
    let name = "announced_view_rejects_superseded_reads_and_replies_from_a_retired_socket";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let mut msgs = handle.update(app, |ws, _, _| fixture(ws, &rt, &ctl)).unwrap();
        source_frame(handle, app, "left", 1);
        announce(handle, app, 2);
        let read = rt.block_on(request(&mut peer, "session.view", json!({"session_id":"source"})));
        for rev in 3..10 {
            announce(handle, app, rev);
        }
        let mut reply = |peer: &mut TestPeer, read, rev| {
            rt.block_on(async {
                respond(peer, read, json!({"payload":source("right", rev)})).await;
                tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap()
            })
        };
        deliver(handle, app, reply(&mut peer, read, 2));
        assert_eq!(handle.read(app).unwrap().view_floor(), 1);
        let latest = rt.block_on(request(&mut peer, "session.view", json!({"session_id":"source"})));
        let late = reply(&mut peer, latest, 9);
        rt.block_on(async {
            assert!(tokio::time::timeout(Duration::from_millis(75), peer.next()).await.is_err());
        });
        ctl.close();
        rt.block_on(ctl.wait_closed());
        deliver(handle, app, late);
        assert_eq!(handle.read(app).unwrap().view_floor(), 1);
    });
}

#[::core::prelude::v1::test]
fn announced_view_blocks_quick_terminal_keys_and_paste_until_a_new_focus_is_painted() {
    let name = "announced_view_blocks_quick_terminal_keys_and_paste_until_a_new_focus_is_painted";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let split = |focus: &str, revision| {
            json!({"session_id":"source","revision":revision,"active_window_id":"original",
                "windows":[{"window_id":"original","focused_block_id":focus,"layers":[{"layer_id":"tile","kind":"tiled",
                    "layout":{"split":{"direction":"horizontal","ratio":0.5,
                        "before":{"block_id":"left"},"after":{"block_id":"right"}}},
                    "blocks":[{"block_id":"left","flavor":"com.superlogical.terminal.shell"},
                              {"block_id":"right","flavor":"com.superlogical.terminal.shell"}]
                }]}]
            })
        };
        let _msgs = handle
            .update(app, |ws, _, _| {
                let rx = fixture(ws, &rt, &ctl);
                ws.role = WorkspaceRole::Quick;
                ws.input = Some(TerminalInput::new(ctl.clone(), ws.rt.clone(), |err| panic!("{err}")));
                for block in ["left", "right"] {
                    super::seed_test_terminal_follower(ws, block);
                }
                ws.theme_delivery.suspend();
                ws.on_view(split("left", 1));
                rx
            })
            .unwrap();
        draw(handle, app);
        announce(handle, app, 2);
        handle
            .update(app, |ws, _, _| {
                ws.on_view(split("right", 2));
                assert_eq!(ws.chosen_pane(), Some("right"));
                assert!(ws.main_stage_requires_address());
            })
            .unwrap();
        enter_text(handle, app, 'x');
        draw(handle, app);
        enter_text(handle, app, 'a');
        next_frame(handle, app);
        enter_text(handle, app, 'b');
        next_frame(handle, app);
        enter_text(handle, app, 'y');
        rt.block_on(async {
            let key = request(
                &mut peer,
                "client.key",
                json!({
                    "session_id":"source","block_id":"right","key":rex_core::keys::RexKey::typed('y').to_json()
                }),
            )
            .await;
            respond(&mut peer, key, json!({"payload":{"handled":false}})).await;
            let paste = request(
                &mut peer,
                "block.method",
                json!({
                    "session_id":"source","block_id":"right","method":"write","args":{"data":"y"}
                }),
            )
            .await;
            respond(&mut peer, paste, json!({"payload":{}})).await;
            assert!(tokio::time::timeout(Duration::from_millis(75), peer.next()).await.is_err());
        });
        // A local, named choice in Quick Terminal can use the exact reply.
        let payload = json!({"session_id":"source","block_id":"left"});
        let mut reply = handle
            .update(app, |ws, _, _| {
                ws.submit_focus(session::FocusRequest::Block("left".into()));
                ws.local_pane_focus.as_ref().unwrap().revision.clone()
            })
            .unwrap();
        rt.block_on(async {
            let focus = request(&mut peer, "session.focus_block", payload).await;
            respond(&mut peer, focus, json!({"payload":{"revision":3}})).await;
            tokio::time::timeout(Duration::from_secs(2), reply.changed()).await.unwrap().unwrap();
        });
        handle.update(app, |ws, _, _| ws.on_view(split("left", 3))).unwrap();
        draw(handle, app);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn announced_view_restarts_a_retired_read_after_recovery_and_allows_manual_retry() {
    let name = "announced_view_restarts_a_retired_read_after_recovery_and_allows_manual_retry";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let mut msgs = handle.update(app, |ws, _, _| fixture(ws, &rt, &ctl)).unwrap();
        source_frame(handle, app, "left", 1);
        announce(handle, app, 2);
        handle
            .update(app, |ws, _, cx| {
                let mut control = control_state::ControlState::opening("/lab/display.sock".into());
                let _ = control.begin_bootstrap(1);
                assert!(ws.displayed.begin_back(control.replay_test_back(true)).is_none());
                ws.theme_delivery.suspend();
                ws.on_msg(
                    Msg::RecoveredView {
                        control_id: ws.incarnation(),
                        connection: ctl.connection(),
                        session: "source".into(),
                        lease: ShownLease::Confirmed,
                        restoring: false,
                        view: Err("read timed out".into()),
                        attach_outcome: None,
                    },
                    cx,
                );
            })
            .unwrap();
        let (retired, failed) = rt.block_on(async {
            for _ in 0..3 {
                let read = request(&mut peer, "session.view", json!({"session_id":"source"})).await;
                respond(&mut peer, read, json!({"payload":source("left", 1)})).await;
            }
            (msgs.recv().await.unwrap(), msgs.recv().await.unwrap())
        });
        deliver(handle, app, retired);
        deliver(handle, app, failed);
        handle
            .update(app, |ws, window, cx| {
                assert_eq!(ws.refresh_notice(cx), Some("Couldn’t refresh the session."));
                let button = cx.focus_handle();
                button.focus(window, cx);
                assert!(!ws.surface.focus.is_focused(window));
                ws.retry_refresh(window, cx);
                assert!(ws.surface.focus.is_focused(window));
                ws.retry_refresh(window, cx);
            })
            .unwrap();
        let reply = rt.block_on(async {
            let read = request(&mut peer, "session.view", json!({"session_id":"source"})).await;
            respond(&mut peer, read, json!({"payload":source("right", 2)})).await;
            tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap()
        });
        handle
            .update(app, |ws, window, cx| {
                ws.command_in(Command::OpenPalette, window, cx);
                ws.retry_refresh(window, cx);
                assert!(ws.palette.as_ref().unwrap().input.read(cx).focus_handle(cx).is_focused(window));
            })
            .unwrap();
        deliver(handle, app, reply);
        draw(handle, app);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        assert_eq!(handle.read(app).unwrap().view_floor(), 2);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn an_ordinary_view_that_beats_the_announcement_waits_for_paint() {
    let name = "an_ordinary_view_that_beats_the_announcement_waits_for_paint";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let _msgs = handle
            .update(app, |ws, _, _| {
                let rx = fixture(ws, &rt, &ctl);
                ws.input = Some(TerminalInput::new(ctl.clone(), ws.rt.clone(), |err| panic!("{err}")));
                for block in ["left", "right"] {
                    super::seed_test_terminal_follower(ws, block);
                }
                ws.theme_delivery.suspend();
                ws.on_view(terminal_tabs("left", 1));
                rx
            })
            .unwrap();
        draw(handle, app);
        handle.update(app, |ws, _, _| ws.on_view(terminal_tabs("right", 2))).unwrap();
        enter_text(handle, app, 'x');
        rt.block_on(async {
            assert!(tokio::time::timeout(Duration::from_millis(75), peer.next()).await.is_err());
        });
        assert!(handle.read(app).unwrap().displayed.awaiting_view_paint());
        draw(handle, app);
        // Several queued key events can each force a draw before a single presentation.
        enter_text(handle, app, 'a');
        draw(handle, app);
        next_frame(handle, app);
        enter_text(handle, app, 'b');
        rt.block_on(async {
            assert!(tokio::time::timeout(Duration::from_millis(75), peer.next()).await.is_err());
        });
        next_frame(handle, app);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_late_frame_cannot_open_input_after_another_focus_change() {
    let name = "a_late_frame_cannot_open_input_after_another_focus_change";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        let _msgs = handle.update(app, |ws, _, _| fixture(ws, &rt, &ctl)).unwrap();
        source_frame(handle, app, "left", 1);
        source_frame(handle, app, "right", 2);
        next_frame(handle, app);
        source_frame(handle, app, "left", 3);
        next_frame(handle, app);
        assert!(handle.read(app).unwrap().displayed.awaiting_view_paint());
        // A new revision with the same focus must not restart the wait.
        source_frame(handle, app, "left", 4);
        next_frame(handle, app);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn unchanged_focus_and_a_confirmed_local_choice_need_no_extra_frame() {
    let name = "unchanged_focus_and_a_confirmed_local_choice_need_no_extra_frame";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        let _msgs = handle.update(app, |ws, _, _| fixture(ws, &rt, &ctl)).unwrap();
        source_frame(handle, app, "left", 1);
        announce(handle, app, 2);
        source_frame(handle, app, "left", 2);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        handle
            .update(app, |ws, _, _| {
                ws.expect_pane_focus(Some("right".into()), None).finish_revision(Ok(Some(3)));
            })
            .unwrap();
        source_frame(handle, app, "right", 3);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        handle
            .update(app, |ws, _, _| {
                ws.expect_pane_focus(Some("right".into()), None).finish_revision(Ok(Some(4)));
            })
            .unwrap();
        source_frame(handle, app, "left", 5);
        assert!(handle.read(app).unwrap().displayed.awaiting_view_paint());
        // A local return can arrive before the peer's frame callback.
        handle
            .update(app, |ws, _, _| {
                ws.expect_pane_focus(Some("right".into()), None).finish_revision(Ok(Some(6)));
            })
            .unwrap();
        source_frame(handle, app, "right", 6);
        assert!(!handle.read(app).unwrap().displayed.awaiting_view_paint());
        // A reply to a different named target cannot authorize this focus.
        handle
            .update(app, |ws, _, _| {
                ws.expect_pane_focus(Some("right".into()), None).finish_revision(Ok(Some(7)));
            })
            .unwrap();
        source_frame(handle, app, "left", 7);
        assert!(handle.read(app).unwrap().displayed.awaiting_view_paint());
        ctl.close();
    });
}
