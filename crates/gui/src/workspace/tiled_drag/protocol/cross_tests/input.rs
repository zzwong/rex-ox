use futures::StreamExt as _;
use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{AppContext as _, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, PlatformInput, TestApp, WindowHandle};
use rex_core::{input::TerminalInput, pane::Pane};

use super::*;
use crate::workspace::{
    terminal_keys,
    tests::{
        bootstrap_test_control_as, bootstrap_test_display, destroy_test_shown, install_test_mirror, mark_test_attached,
        seed_test_terminal_follower, show_test_snapshot,
    },
};

fn with_pending_drop(
    name: &str,
    run: impl FnOnce(WindowHandle<Workspace>, &mut TestApp, &tokio::runtime::Runtime, &mut TestPeer, &PaneDrop) + 'static,
) {
    with_test_clipboard_workspace(module_path!(), name, move |ws, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(bounded(test_control_peer()));
        let mut job = job(&ctl, "tab", tab_route());
        app.update(|cx| {
            ws.update(cx, |ws, window, cx| {
                let connection = ctl.connection();
                ws.rt = rt.handle().clone();
                bootstrap_test_display(ws, SESSION, connection);
                bootstrap_test_control_as(ws, ID, ctl.clone(), connection);
                mark_test_attached(ws);
                let mut raw = split("tab", false);
                let terminal = &mut raw["windows"][0]["layers"][0]["blocks"][1];
                terminal["flavor"] = json!(session::SHELL_FLAVOR);
                terminal["ui"] = json!(["terminal"]);
                show_test_snapshot(ws, raw);
                ws.input = Some(TerminalInput::new(ctl.clone(), ws.rt.clone(), |_| {}));
                ws.theme_delivery.suspend();
                let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                terminal.vt_write(b"\x1b[>11u");
                seed_test_terminal_follower(ws, "target");
                install_test_mirror(ws, "target", Pane::for_terminal(terminal).unwrap());
                ws.surface.focus.focus(window, cx);
                job.pending = Some(ws.pane_drop_pending.begin(ID, &job));
                assert_eq!(ws.chosen_pane(), Some("target"));
            })
            .unwrap();
        });
        run(ws, app, &rt, &mut peer, &job);
        ctl.close();
    });
}

fn pending(ws: &mut Workspace, job: &PaneDrop) {
    ws.pane_drop_pending.authorize(job.pending.unwrap());
}

fn key(ws: WindowHandle<Workspace>, app: &mut TestApp, name: &'static str, code: u32, action: &str) {
    app.update(|cx| {
        cx.update_window(ws.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let keystroke = Keystroke::parse(name).unwrap();
            if action == "release" {
                terminal_keys::TEST_UP.set(Some((code, Modifiers::default())));
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                terminal_keys::TEST_UP.set(None);
            } else {
                terminal_keys::TEST_DOWN.set(Some(code));
                window.dispatch_event(
                    PlatformInput::KeyDown(KeyDownEvent {
                        keystroke,
                        is_held: action == "repeat",
                        prefer_character_input: false,
                    }),
                    cx,
                );
                terminal_keys::TEST_DOWN.set(None);
            }
        })
        .unwrap();
    });
}

#[test]
fn a_rejected_press_stays_rejected_after_recovery_at_the_same_focus() {
    with_pending_drop("a_rejected_press_stays_rejected_after_recovery_at_the_same_focus", |ws, app, rt, peer, job| {
        app.update(|cx| ws.update(cx, |ws, _, _| pending(ws, job)).unwrap());
        key(ws, app, "f5", 71, "press");
        let notice =
            app.update(|cx| ws.read(cx).unwrap().toast.as_ref().map(|toast| (toast.text.clone(), toast.start)));
        key(ws, app, "f6", 72, "press");
        app.update(|cx| {
            ws.update(cx, |ws, _, _| {
                assert_eq!(ws.toast.as_ref().map(|toast| (toast.text.clone(), toast.start)), notice);
                let view = ws.snapshot().raw().clone();
                ws.finish_cross_tab_drop(ID, job, CrossView::Final(view), None);
                assert!(!ws.shown_pane_drop_pending());
                assert_eq!(ws.chosen_pane(), Some("target"));
            })
            .unwrap();
        });
        key(ws, app, "f6", 72, "repeat");
        key(ws, app, "f6", 72, "release");
        key(ws, app, "f7", 73, "press");
        let first = rt.block_on(next_request(peer));
        assert_eq!(first["method"], "client.key");
        assert_eq!(first["payload"]["key"]["action"], "press");
        assert_eq!(first["payload"]["key"]["key"], "f7");
        assert_eq!(notice.unwrap().0.as_ref(), "Input wasn’t sent while refreshing the session.");
    });
}

#[test]
fn a_key_held_before_the_drop_releases_to_its_press_pane() {
    with_pending_drop("a_key_held_before_the_drop_releases_to_its_press_pane", |ws, app, rt, peer, job| {
        // The queued preflight has not moved anything yet.
        app.update(|cx| ws.update(cx, |ws, _, _| ws.pane_drop_pending.cancel(job.pending.unwrap())).unwrap());
        key(ws, app, "f5", 71, "press");
        rt.block_on(async {
            let press = next_request(peer).await;
            assert_eq!(press["method"], "client.key");
            assert!(press["payload"].get("block_id").is_none());
            reply(peer, press["id"].clone(), json!({"handled":false})).await;
        });
        app.update(|cx| {
            ws.update(cx, |ws, _, _| {
                let mut job = job.clone();
                job.pending = Some(ws.pane_drop_pending.begin(ID, &job));
                pending(ws, &job);
            })
            .unwrap()
        });
        key(ws, app, "f5", 71, "release");
        let release = rt.block_on(next_request(peer));
        assert_eq!(release["method"], "client.key");
        assert_eq!(release["payload"]["key"]["action"], "release");
        assert_eq!(release["payload"]["block_id"], "target");
    });
}

#[test]
fn destroying_the_session_stops_drop_recovery() {
    with_pending_drop("destroying_the_session_stops_drop_recovery", |ws, app, rt, peer, job| {
        app.update(|cx| {
            ws.update(cx, |ws, _, _| {
                pending(ws, job);
                ws.finish_cross_tab_drop(ID, job, CrossView::NeedsRecovery, None);
            })
            .unwrap();
        });
        rt.block_on(async {
            let id = request(peer, VIEW, json!({"session_id": SESSION})).await;
            rejected(peer, id).await;
        });
        app.update(|cx| {
            ws.update(cx, |ws, window, cx| {
                destroy_test_shown(ws, window, cx);
                assert!(!ws.shown_pane_drop_pending());
            })
            .unwrap();
        });
        let next = rt.block_on(async { tokio::time::timeout(Duration::from_millis(1200), peer.next()).await });
        assert!(next.is_err(), "the destroyed session must no longer be read: {next:?}");
    });
}

#[test]
fn the_drop_guard_does_not_discard_keys_in_a_different_session() {
    with_pending_drop("the_drop_guard_does_not_discard_keys_in_a_different_session", |ws, app, rt, peer, job| {
        app.update(|cx| {
            ws.update(cx, |ws, _, _| {
                pending(ws, job);
                let mut view = ws.snapshot().raw().clone();
                bootstrap_test_display(ws, "second", job.connection);
                view["session_id"] = json!("second");
                view["revision"] = json!(4);
                show_test_snapshot(ws, view);
                mark_test_attached(ws);
                ws.observe_pane_drop_view();
                assert!(!ws.shown_pane_drop_pending());
            })
            .unwrap()
        });
        key(ws, app, "f5", 71, "press");
        let press = rt.block_on(next_request(peer));
        assert_eq!(press["method"], "client.key");
        assert_eq!(press["payload"]["session_id"], "second");
        app.update(|cx| {
            ws.update(cx, |ws, _, _| {
                bootstrap_test_display(ws, SESSION, job.connection);
                assert!(ws.shown_pane_drop_pending());
            })
            .unwrap()
        });
    });
}
