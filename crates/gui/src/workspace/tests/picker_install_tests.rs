use super::*;

#[::core::prelude::v1::test]
fn switched_view_drops_only_a_closing_picker_from_another_session() {
    with_test_workspace(
        module_path!(),
        "switched_view_drops_only_a_closing_picker_from_another_session",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let source = ws.shown_id().to_owned();
                    ws.open_switcher(window, cx);
                    ws.close_switcher(window, cx);
                    assert!(ws.switcher.as_ref().unwrap().reveal.closing);
                    ws.install_switched_view(source, focused_pane_view("com.superlogical.terminal.shell"), cx).unwrap();
                    assert!(ws.switcher.as_ref().unwrap().reveal.closing);
                    ws.install_switched_view(
                        "destination".into(),
                        focused_pane_view("com.superlogical.terminal.shell"),
                        cx,
                    )
                    .unwrap();
                    assert!(ws.switcher.is_none());
                    ws.open_switcher(window, cx);
                    ws.install_switched_view("third".into(), focused_pane_view("com.superlogical.terminal.shell"), cx)
                        .unwrap();
                    assert!(ws.switcher_is_open());
                })
                .unwrap();
        },
    );
}
