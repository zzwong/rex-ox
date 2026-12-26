use std::sync::Arc;

use gpui_kit::{AppContext as _, EmptyView, TestApp};

use super::*;

fn ready(cx: &mut App) -> mpsc::UnboundedReceiver<Request> {
    let (requests, rx) = mpsc::unbounded_channel();
    cx.set_global(DesktopShortcut {
        requests,
        controls: Action::ALL.map(|_| Control::new(Status::On("fixture".into()))),
        recent: Vec::new(),
    });
    rx
}

fn press(action: Action, revision: u64, grant: &Arc<()>, cx: &mut App) {
    let activation = Activation { action, revision, grant: Arc::downgrade(grant) };
    handle_event(Event::Activate(activation, "synthetic".into()), cx);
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
