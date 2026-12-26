use super::{scoped_keys::with_fixture_in, *};

#[::core::prelude::v1::test]
fn quick_toolbar_keeps_its_keys_out_of_the_terminal() {
    check_quick_toolbar_keys(
        "quick_toolbar_keeps_its_keys_out_of_the_terminal",
        crate::settings::ToolbarBehavior::AlwaysShow,
    );
}

#[::core::prelude::v1::test]
fn folded_quick_toolbar_keeps_its_keys_out_of_the_terminal() {
    check_quick_toolbar_keys(
        "folded_quick_toolbar_keeps_its_keys_out_of_the_terminal",
        crate::settings::ToolbarBehavior::ShowOnHover,
    );
}

fn check_quick_toolbar_keys(name: &str, behavior: crate::settings::ToolbarBehavior) {
    with_fixture_in(module_path!(), name, false, move |mut f, app| {
        bind_keys(app);
        f.owner
            .update(app, |ws, _, cx| {
                pin_test_quick_tab(ws);
                ws.settings.quick_terminal_toolbar = behavior;
                cx.notify();
            })
            .unwrap();
        let pane_keys = |f: &mut scoped_keys::Fixture, app: &mut App| {
            for (name, code, logical, mods, text) in
                [("tab", 23, "tab", "", "\t"), ("shift-tab", 23, "tab", "shift", ""), ("enter", 36, "enter", "", "\r")]
            {
                f.key(app, name, code, "press", None);
                f.key(app, name, code, "release", None);
                let input = f.keys(&[("press", text), ("release", "")]);
                assert_eq!(input[0]["block_id"], "b1");
                assert_eq!(input[0]["key"]["key"], logical);
                assert_eq!(input[0]["key"]["mods"], mods);
            }
        };
        pane_keys(&mut f, app);

        f.owner
            .update(app, |ws, window, cx| {
                ws.command_in(Command::FocusToolbarTabs, window, cx);
                assert!(ws.toolbar.focus.contains_focused(window, cx));
            })
            .unwrap();
        for (key, code, text) in [("tab", 23, None), ("shift-tab", 23, None), ("left", 113, None), ("x", 53, Some("x"))]
        {
            f.key(app, key, code, "press", text);
            f.key(app, key, code, "release", None);
        }
        f.key(app, "enter", 36, "press", None);
        f.quiet();
        f.key(app, "escape", 9, "press", None);
        f.key(app, "escape", 9, "release", None);
        f.key(app, "enter", 36, "release", None);
        f.owner
            .update(app, |ws, window, _| {
                assert!(ws.surface.focus.is_focused(window));
                assert!(ws.palette.is_none());
            })
            .unwrap();
        pane_keys(&mut f, app);

        f.owner
            .update(app, |ws, window, cx| {
                ws.command_in(Command::FocusToolbarTabs, window, cx);
                assert!(ws.toolbar.focus.contains_focused(window, cx));
                ws.settings.quick_terminal_toolbar = crate::settings::ToolbarBehavior::Hidden;
                cx.notify();
            })
            .unwrap();
        app.update_window(f.owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        f.owner
            .update(app, |ws, window, cx| {
                assert!(!ws.allows_quick_command(&Command::FocusToolbarTabs));
                ws.command_in(Command::FocusToolbarTabs, window, cx);
                assert!(ws.surface.focus.is_focused(window));
            })
            .unwrap();
        pane_keys(&mut f, app);
        f.quiet();
    });
}
