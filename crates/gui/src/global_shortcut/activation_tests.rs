#[test]
fn unsupported_activation_disables_the_shortcut_without_waiting_for_focus() {
    use super::{DesktopShortcut, Request, Status, mpsc, toggle};
    use gpui_kit::{AppContext as _, EmptyView};

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "unsupported_activation_disables_the_shortcut_without_waiting_for_focus",
        |workspace, app| {
            let auxiliary = app.update(|cx| {
                let auxiliary = cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
                auxiliary.update(cx, |_, window, _| window.activate_window()).unwrap();
                auxiliary
            });
            app.run_until_parked();
            app.update(|cx| {
                assert_eq!(cx.active_window(), Some(auxiliary.into()));
                let (requests, mut rx) = mpsc::unbounded_channel();
                cx.set_global(DesktopShortcut {
                    requests,
                    status: Status::On("fixture".into()),
                    recent: vec![workspace],
                    awaiting_focus: None,
                });
                toggle("synthetic".into(), cx);
                assert!(matches!(rx.try_recv(), Ok(Request::Disable(_))));
                assert!(cx.global::<DesktopShortcut>().awaiting_focus.is_none());
                assert_eq!(cx.active_window(), Some(auxiliary.into()));
            });
        },
    );
}
