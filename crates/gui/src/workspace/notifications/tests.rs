use gpui_kit::{AppContext as _, EmptyView, WindowHandle, WindowId};
use serde_json::json;

use super::*;
use crate::{
    notify::{NotificationActivation, NotificationTarget},
    workspace::{
        WorkspaceRole,
        tests::{
            install_test_terminal_peer, open_test_workspace_at, show_test_snapshot, with_test_clipboard_workspace_at,
            with_test_workspace_at,
        },
    },
};

const REPORTING_HOST: &str = "unix:///lab/reporting.sock";
const OTHER_HOST: &str = "unix:///lab/other.sock";
type Handle = WindowHandle<Workspace>;

fn with_candidates(name: &str, test: impl FnOnce(Handle, Handle, &mut App)) {
    with_test_clipboard_workspace_at(module_path!(), name, OTHER_HOST, |ordinary, app| {
        app.update(|cx| {
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
            let rt = ordinary
                .update(cx, |ws, _, _| {
                    // The source has moved, but still knows how to reach the reporting host.
                    ws.local_server = REPORTING_HOST.into();
                    ws.rt.clone()
                })
                .unwrap();
            let quick = open_test_workspace_at(&rt, REPORTING_HOST, cx);
            let (_peer_runtime, _peer) = quick
                .update(cx, |ws, _, _| {
                    let peer = install_test_terminal_peer(ws);
                    ws.role = WorkspaceRole::Quick;
                    ws.surface.selected_tab = Some("main".into());
                    show_test_snapshot(
                        ws,
                        json!({
                            "session_id":"fixture", "revision":1, "active_window_id":"peer",
                            "windows":[
                                {"window_id":"main", "focused_block_id":"shown", "layers":[{
                                    "kind":"tiled", "layout":{"block_id":"shown"},
                                    "blocks":[{"block_id":"shown", "flavor":"com.superlogical.terminal.shell"}]
                                }]},
                                {"window_id":"peer", "focused_block_id":"hidden", "layers":[{
                                    "kind":"tiled", "layout":{"block_id":"hidden"},
                                    "blocks":[{"block_id":"hidden", "flavor":"com.superlogical.terminal.shell"}]
                                }]}
                            ]
                        }),
                    );
                    assert!(ws.current_control(ws.last_direct_epoch()));
                    assert_eq!(ws.shown_id(), "fixture");
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    assert_eq!(ws.snapshot().active_window_id(), Some("peer"));
                    assert!(ws.surface_presents(crate::workspace::presenters::Presenter::Main, "shown"));
                    peer
                })
                .unwrap();
            test(ordinary, quick, cx);
        });
    });
}

fn target(source: Handle, session: &str, block: Option<&str>) -> NotificationTarget {
    NotificationTarget {
        source: source.window_id(),
        host: server::canonical_address(REPORTING_HOST),
        session: session.into(),
        block: block.map(str::to_owned),
    }
}

fn activate(target: NotificationTarget, cx: &mut App) {
    activate_notification(NotificationActivation { target, token: None }, cx);
}

fn assert_return_to_reporting_host(ordinary: Handle, target: &NotificationTarget, cx: &App) {
    let ws = ordinary.read(cx).unwrap();
    assert_eq!(ws.endpoint(), OTHER_HOST, "preflight must preserve the source's current workspace");
    let pending = ws.switches.host.as_ref().expect("the ordinary window must preflight the notification destination");
    assert_eq!(pending.address, REPORTING_HOST);
    let expected = match &target.block {
        Some(block) => session::HostTarget::ExactPane {
            id: target.session.clone(),
            label: target.session.clone(),
            block: block.clone(),
        },
        None => session::HostTarget::ExactSession { id: target.session.clone(), label: target.session.clone() },
    };
    assert_eq!(pending.target, expected);
    assert!(matches!(pending.notification_raise, Some(NotificationRaise::OnFinish)));
}

#[test]
fn old_notification_returns_to_ordinary_source_after_it_changes_hosts() {
    with_candidates("old_notification_returns_to_ordinary_source_after_it_changes_hosts", |ordinary, quick, cx| {
        ordinary.update(cx, |_, window, _| window.activate_window()).unwrap();
        let navigation = quick.read(cx).unwrap().navigation_generation();
        for block in [None, Some("reported-pane")] {
            let target = target(ordinary, "reported-session", block);
            activate(target.clone(), cx);
            assert_return_to_reporting_host(ordinary, &target, cx);
            assert_eq!(cx.active_window(), Some(ordinary.into()), "raise only after preflight finishes");
            assert_eq!(quick.read(cx).unwrap().navigation_generation(), navigation);
        }
    });
}

#[test]
fn notification_for_another_quick_tab_returns_to_ordinary_source() {
    with_candidates("notification_for_another_quick_tab_returns_to_ordinary_source", |ordinary, quick, cx| {
        for block in [None, Some("shown")] {
            ordinary.update(cx, |_, window, _| window.activate_window()).unwrap();
            activate(target(ordinary, "fixture", block), cx);
            assert_eq!(cx.active_window(), Some(quick.into()));
            assert_eq!(quick.read(cx).unwrap().main_tab_id(), Some("main"));
            assert!(ordinary.read(cx).unwrap().switches.host.is_none());
        }
        ordinary.update(cx, |_, window, _| window.activate_window()).unwrap();
        let target = target(ordinary, "fixture", Some("hidden"));
        activate(target.clone(), cx);
        assert_return_to_reporting_host(ordinary, &target, cx);
        assert_eq!(quick.read(cx).unwrap().main_tab_id(), Some("main"));
        assert_eq!(cx.active_window(), Some(ordinary.into()));
    });
}

#[test]
fn quick_notification_moves_terminal_input_to_the_requested_split() {
    use crate::workspace::{
        creation_tests::{answer, request},
        tests::{
            bootstrap_test_terminal_peer, seed_test_terminal_follower, start_ordered_worker, with_test_workspace_at,
        },
    };
    use tokio::time::timeout;

    with_test_workspace_at(
        module_path!(),
        "quick_notification_moves_terminal_input_to_the_requested_split",
        REPORTING_HOST,
        |quick, cx| {
            let mut view = json!({"session_id":"fixture", "revision":1, "active_window_id":"main", "windows":[
                {"window_id":"main", "focused_block_id":"left", "layers":[{"kind":"tiled",
                    "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                        "before":{"block_id":"left"}, "after":{"block_id":"right"}}},
                    "blocks":[{"block_id":"left"},{"block_id":"right"}]}]}
            ]});
            let (rt, mut peer, mut messages) = quick
                .update(cx, |ws, _, _| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    let messages = start_ordered_worker(ws, &rt);
                    ws.role = WorkspaceRole::Quick;
                    for block in ["left", "right"] {
                        seed_test_terminal_follower(ws, block);
                    }
                    ws.on_view(view.clone());
                    assert_eq!(ws.chosen_pane(), Some("left"));
                    (rt, peer, messages)
                })
                .unwrap();
            activate(target(quick, "fixture", Some("right")), cx);
            let mut revision = quick
                .update(cx, |ws, _, _| {
                    assert_eq!(ws.chosen_pane(), Some("right"));
                    ws.local_pane_focus.as_ref().unwrap().revision.clone()
                })
                .unwrap();
            rt.block_on(async {
                let wait = Duration::from_secs(3);
                let submit = timeout(wait, messages.recv()).await.unwrap().unwrap();
                quick.update(cx, |ws, _, cx| ws.on_msg(submit, cx)).unwrap();
                let focus = timeout(wait, request(&mut peer)).await.unwrap();
                assert_eq!(focus["method"], "session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "right");
                answer(&mut peer, &focus, json!({"payload":{"revision":2}})).await;
                timeout(wait, revision.changed()).await.unwrap().unwrap();
                view["revision"] = json!(2);
                view["windows"][0]["focused_block_id"] = json!("right");
                quick
                    .update(cx, |ws, _, cx| {
                        ws.on_view(view);
                        ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
                    })
                    .unwrap();
                let key = timeout(wait, request(&mut peer)).await.unwrap();
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["block_id"], "right");
                answer(&mut peer, &key, json!({"payload":{}})).await;
            });
        },
    );
}

#[test]
fn active_quick_cannot_win_fallback_for_another_session() {
    with_candidates("active_quick_cannot_win_fallback_for_another_session", |ordinary, quick, cx| {
        quick.update(cx, |_, window, _| window.activate_window()).unwrap();
        let target =
            NotificationTarget { source: WindowId::from(u64::MAX), ..target(ordinary, "reported-session", None) };
        activate(target.clone(), cx);
        assert_return_to_reporting_host(ordinary, &target, cx);
    });
}

#[test]
fn quick_source_cannot_win_fallback_for_another_host() {
    with_candidates("quick_source_cannot_win_fallback_for_another_host", |ordinary, quick, cx| {
        quick.update(cx, |_, window, _| window.activate_window()).unwrap();
        let target =
            NotificationTarget { host: server::canonical_address(OTHER_HOST), ..target(quick, "fixture", None) };
        activate(target, cx);
        assert_eq!(cx.active_window(), Some(ordinary.into()));
        assert!(ordinary.read(cx).unwrap().switches.host.is_none());
        assert_eq!(quick.read(cx).unwrap().endpoint(), REPORTING_HOST);
    });
}

#[test]
fn ineligible_quick_is_not_the_last_window_fallback() {
    with_candidates("ineligible_quick_is_not_the_last_window_fallback", |ordinary, quick, cx| {
        let target = target(ordinary, "reported-session", Some("reported-pane"));
        ordinary.update(cx, |_, window, _| window.remove_window()).unwrap();
        let auxiliary = cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
        auxiliary.update(cx, |_, window, _| window.activate_window()).unwrap();
        assert_eq!(workspace_windows(cx), vec![quick]);
        activate(target, cx);
        assert_eq!(cx.active_window(), Some(auxiliary.into()));
    });
}

fn finished_record(at: std::time::SystemTime) -> crate::activity::Record {
    crate::activity::Record {
        state: crate::activity::State::Done,
        kind: None,
        progress: None,
        app: Some("Program".into()),
        reported_app: None,
        title: None,
        msg: None,
        owner: None,
        since: Some(at),
        at: Some(at),
        transition: None,
        inferred: false,
        inferred_from: None,
    }
}

#[test]
fn a_shared_claim_delivers_a_finished_program_notice_and_sound_once() {
    let name = "a_shared_claim_delivers_a_finished_program_notice_and_sound_once";
    with_test_workspace_at(module_path!(), name, REPORTING_HOST, |workspace, cx| {
        let (_rt, _peer) = workspace
            .update(cx, |ws, _window, _cx| {
                let pair = install_test_terminal_peer(ws);
                show_test_snapshot(
                    ws,
                    json!({
                        "session_id":"fixture", "revision":1, "active_window_id":"main", "windows":[
                            {"window_id":"main", "focused_block_id":"pane", "layers":[{
                                "kind":"tiled", "layout":{"block_id":"pane"},
                                "blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell"}]
                            }]}
                        ]
                    }),
                );
                pair
            })
            .unwrap();
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap();
        let bus = "unix:path=/lab/bus";
        let record = finished_record(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        let mut notifications = crate::notify::Notifier::install_for_test(&runtime, bus, 1, cx);
        crate::notify::reset_test_sound_plays();
        workspace
            .update(cx, |ws, _window, cx| {
                ws.notify_activity("fixture", "pane", "run", &record, "main", cx);
            })
            .unwrap();
        assert!(notifications.try_recv().is_ok(), "the first process delivers");
        assert!(notifications.try_recv().is_err());
        assert_eq!(crate::notify::test_sound_plays(), 1);

        crate::notify::Notifier::use_test_process(&runtime, bus, 2, cx);
        workspace
            .update(cx, |ws, _window, cx| {
                ws.notify_activity("fixture", "pane", "run", &record, "main", cx);
            })
            .unwrap();
        assert!(notifications.try_recv().is_err(), "a peer process does not repeat the notification");
        assert_eq!(crate::notify::test_sound_plays(), 1, "a peer process does not repeat the sound");
    });
}

#[test]
fn a_shared_claim_delivers_a_terminal_alert_once() {
    let name = "a_shared_claim_delivers_a_terminal_alert_once";
    with_test_workspace_at(module_path!(), name, REPORTING_HOST, |workspace, cx| {
        let (_rt, _peer) = workspace
            .update(cx, |ws, _window, _cx| {
                let pair = install_test_terminal_peer(ws);
                show_test_snapshot(
                    ws,
                    json!({
                        "session_id":"fixture", "revision":1, "active_window_id":"main", "windows":[
                            {"window_id":"main", "focused_block_id":"pane", "layers":[{
                                "kind":"tiled", "layout":{"block_id":"pane"},
                                "blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell"}]
                            }]}
                        ]
                    }),
                );
                pair
            })
            .unwrap();
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap();
        let bus = "unix:path=/lab/bus";
        let mut notifications = crate::notify::Notifier::install_for_test(&runtime, bus, 1, cx);
        workspace
            .update(cx, |ws, _window, cx| {
                ws.notify_terminal("fixture", Some("pane".into()), "Lab Alpha", "Build finished", "main", cx);
            })
            .unwrap();
        assert!(notifications.try_recv().is_ok(), "the first process delivers");

        crate::notify::Notifier::use_test_process(&runtime, bus, 2, cx);
        workspace
            .update(cx, |ws, _window, cx| {
                ws.notify_terminal("fixture", Some("pane".into()), "Lab Alpha", "Build finished", "main", cx);
            })
            .unwrap();
        assert!(notifications.try_recv().is_err(), "a peer process does not repeat the terminal alert");
    });
}

#[test]
fn only_missing_or_unsupported_tokens_allow_generic_activation() {
    for (present, supported, submitted, attempted) in
        [(false, true, false, false), (true, false, false, false), (true, true, false, true), (true, true, true, true)]
    {
        let mut calls = 0;
        let token = present.then(|| "synthetic".to_owned());
        let suppress_generic = use_external_activation(token, supported, |token| {
            assert_eq!(token, "synthetic");
            calls += 1;
            submitted
        });
        assert_eq!(calls, usize::from(attempted));
        assert_eq!(suppress_generic, attempted);
    }
}
