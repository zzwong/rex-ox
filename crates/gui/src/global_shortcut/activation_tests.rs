use std::sync::Arc;

use gpui_kit::{AppContext as _, EmptyView, TestApp};
use serde_json::json;

use super::*;
use crate::{
    settings::{QuickTerminalHost, Settings},
    workspace::{Command, tests::with_test_clipboard_workspace},
};

fn ready(cx: &mut App) -> mpsc::UnboundedReceiver<Request> {
    let (requests, rx) = mpsc::unbounded_channel();
    cx.set_global(DesktopShortcut {
        requests,
        controls: Action::ALL.map(|_| Control::new(Status::On("fixture".into()))),
        recent: Vec::new(),
    });
    rx
}

fn activation(action: Action, revision: u64, grant: &Arc<()>) -> Activation {
    Activation { action, revision, grant: Arc::downgrade(grant) }
}

fn press(action: Action, revision: u64, grant: &Arc<()>, cx: &mut App) {
    handle_event(Event::Activate(activation(action, revision, grant), "synthetic".into()), cx);
}

fn quick(app: &mut TestApp) -> Option<WindowHandle<Workspace>> {
    app.update(|cx| workspace_windows(cx).into_iter().find(|h| h.read(cx).is_ok_and(Workspace::is_quick_terminal)))
}

#[test]
fn unsupported_activation_disables_only_visibility_without_waiting_for_focus() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "unsupported_activation_disables_only_visibility_without_waiting_for_focus",
        |workspace, app| {
            let auxiliary = app.update(|cx| {
                let auxiliary = cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
                auxiliary.update(cx, |_, window, _| window.activate_window()).unwrap();
                auxiliary
            });
            app.run_until_parked();
            app.update(|cx| {
                assert_eq!(cx.active_window(), Some(auxiliary.into()));
                let mut rx = ready(cx);
                cx.global_mut::<DesktopShortcut>().recent.push(workspace);
                press(Action::Visibility, 0, &Arc::new(()), cx);
                assert!(matches!(rx.try_recv(), Ok(Request(Action::Visibility, 1, Change::Disable(_)))));
                assert!(cx.global::<DesktopShortcut>().controls[Action::Visibility as usize].awaiting_focus.is_none());
                assert_eq!(row(Action::QuickTerminal, cx).button, "Turn Off");
                assert_eq!(cx.active_window(), Some(auxiliary.into()));
            });
        },
    );
}

#[test]
fn only_current_visibility_grants_open_the_waiting_workspace() {
    use crate::activation::{self, background};

    crate::workspace::tests::with_test_clipboard_workspace_configured(
        module_path!(),
        "only_current_visibility_grants_open_the_waiting_workspace",
        |child, home| {
            child
                .env_remove("REX_SERVER")
                .env_remove("REX_SOCKET")
                .env_remove("GPUI_HEADLESS")
                .env_remove("WAYLAND_DISPLAY")
                .env("DISPLAY", "not-a-display")
                .env("REX_RUNTIME_DIR", home);
        },
        |template, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let grant = Arc::new(());
            Settings::update_committed(|s| s.show_window_on_launch = false).unwrap();
            let _requests = app.update(|cx| {
                cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
                template.update(cx, |_, window, _| window.remove_window()).unwrap();
                activation::install(activation::Scope::for_launch(true).unwrap(), None, cx);
                let local = rex_core::server::local_socket();
                quick_terminal::install(rt.handle(), local.clone(), cx);
                background::wait(rt.handle(), local, cx).unwrap();
                ready(cx)
            });
            app.update(|cx| press(Action::Visibility, 1, &grant, cx));
            assert!(app.windows().is_empty());
            app.update(|cx| press(Action::QuickTerminal, 0, &grant, cx));
            app.run_until_parked();
            assert!(quick(app).is_some());
            app.update(|cx| {
                assert!(background::waiting(cx));
                press(Action::Visibility, 0, &grant, cx);
                assert!(!background::waiting(cx));
                let ordinary = workspace_windows(cx).into_iter().filter(|w| visibility_workspace(*w, cx)).count();
                assert_eq!(ordinary, 1);
            });
        },
    );
}

#[test]
fn desktop_quick_terminal_opens_without_a_workspace_source_and_hides_only_itself() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "desktop_quick_terminal_opens_without_a_workspace_source_and_hides_only_itself",
        |workspace, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let grant = Arc::new(());
            let _requests = app.update(|cx| {
                quick_terminal::install(rt.handle(), "unix:///fixture/local.sock".into(), cx);
                let auxiliary = cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
                auxiliary.update(cx, |_, window, _| window.activate_window()).unwrap();
                ready(cx)
            });
            app.run_until_parked();
            app.update(|cx| {
                assert!(cx.active_window().is_some_and(|w| w.downcast::<Workspace>().is_none()));
                press(Action::QuickTerminal, 0, &grant, cx);
            });
            app.run_until_parked();
            let quick_window = quick(app).expect("desktop shortcut opened Quick Terminal");
            app.update(|cx| quick_window.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.run_until_parked();
            app.update(|cx| press(Action::QuickTerminal, 0, &grant, cx));
            app.run_until_parked();
            assert!(quick(app).is_none());
            app.update(|cx| assert!(workspace.read(cx).is_ok()));
        },
    );
}

#[test]
fn stale_portal_status_and_deferred_activation_cannot_open_quick_terminal() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "stale_portal_status_and_deferred_activation_cannot_open_quick_terminal",
        |_, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let action = Action::QuickTerminal;
            let _requests = app.update(|cx| {
                quick_terminal::install(rt.handle(), "unix:///fixture/local.sock".into(), cx);
                let requests = ready(cx);
                let grant = Arc::new(());
                press(action, 0, &grant, cx);
                drop(grant);
                requests
            });
            app.run_until_parked();
            assert!(quick(app).is_none());
            app.update(|cx| {
                change(action, Change::Disable(action.purpose()), cx);
                handle_event(Event::Status(action, 0, Status::On("stale grant".into())), cx);
                press(action, 0, &Arc::new(()), cx);
                assert_eq!(row(action, cx).button, "Set Shortcut…");
            });
            app.run_until_parked();
            assert!(quick(app).is_none());
        },
    );
}

#[test]
fn in_app_toggle_replaces_revoked_remote_open_while_its_probe_is_pending() {
    with_test_clipboard_workspace(
        module_path!(),
        "in_app_toggle_replaces_revoked_remote_open_while_its_probe_is_pending",
        |main, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
            let hosts = Settings::parse_json(&json!({"remote_hosts": [
                {"id":"lab", "name":"Lab Alpha", "address":"unix:///fixture/remote.sock"}
            ]}));
            Settings::update_committed(|s| {
                s.remote_hosts = hosts.remote_hosts;
                s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[0]);
            })
            .unwrap();
            let grant = Arc::new(());
            let _requests = app.update(|cx| {
                quick_terminal::install(rt.handle(), "unix:///fixture/local.sock".into(), cx);
                ready(cx)
            });
            app.update(|cx| press(Action::QuickTerminal, 0, &grant, cx));
            let opening = |app: &mut TestApp| {
                app.update(|cx| main.update(cx, |_, window, cx| quick_terminal::opening_from(window, cx)).unwrap())
            };
            assert!(opening(app));
            drop(grant);
            assert!(!opening(app));
            app.update(|cx| {
                main.update(cx, |ws, window, cx| ws.command_in(Command::ToggleQuickTerminal, window, cx)).unwrap();
            });
            assert!(opening(app), "the first in-app toggle starts a fresh check");
            rt.block_on(async { tokio::time::sleep(Duration::from_secs(1)).await });
            app.run_until_parked();
            assert!(quick(app).is_some());
        },
    );
}

#[test]
fn focus_timeout_closes_only_a_new_quick_terminal() {
    with_test_clipboard_workspace(module_path!(), "focus_timeout_closes_only_a_new_quick_terminal", |main, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let grant = Arc::new(());
        app.update(|cx| quick_terminal::install(rt.handle(), "unix:///fixture/local.sock".into(), cx));
        for fresh in [true, false] {
            let mut requests = app.update(ready);
            assert!(app.update(|cx| quick_terminal::toggle(quick_terminal::Trigger::forwarded(main, None), cx)));
            let target = quick(app).unwrap();
            app.update(|cx| {
                assert_eq!(target.is_active(cx), Some(false));
                let initial_focus = fresh.then(|| quick_terminal::InitialFocus::for_test(cx));
                // The test platform cannot submit a token, so start the watchdog after a simulated submission.
                await_focus(activation(Action::QuickTerminal, 0, &grant), target.into(), initial_focus, cx);
            });
            app.advance_clock(Duration::from_secs(2));
            app.run_until_parked();
            assert!(matches!(
                requests.try_recv(),
                Ok(Request(Action::QuickTerminal, 1, Change::Disable("GNOME did not focus Quick Terminal.")))
            ));
            assert_eq!(quick(app), (!fresh).then_some(target));
            app.read(|cx| assert!(main.read(cx).is_ok()));
        }
    });
}

#[test]
fn initial_focus_watchdog_stays_cancelled_after_blur() {
    with_test_clipboard_workspace(module_path!(), "initial_focus_watchdog_stays_cancelled_after_blur", |main, app| {
        Settings::update_committed(|s| s.quick_terminal_close_on_blur = false).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let grant = Arc::new(());
        let mut requests = app.update(|cx| {
            quick_terminal::install(rt.handle(), "unix:///fixture/local.sock".into(), cx);
            quick_terminal::toggle(quick_terminal::Trigger::forwarded(main, None), cx);
            ready(cx)
        });
        let target = quick(app).unwrap();
        app.update(|cx| {
            let initial_focus = quick_terminal::InitialFocus::for_test(cx);
            await_focus(activation(Action::QuickTerminal, 0, &grant), target.into(), Some(initial_focus), cx);
            target.update(cx, |_, window, _| window.activate_window()).unwrap();
        });
        app.update(|cx| main.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.advance_clock(Duration::from_secs(2));
        app.run_until_parked();
        assert_eq!(quick(app), Some(target));
        assert!(requests.try_recv().is_err());
        app.read(|cx| assert_eq!(row(Action::QuickTerminal, cx).button, "Turn Off"));
    });
}
