use super::*;

fn hint_map() -> Value {
    json!({"bindings":[
        {"keys":["ctrl+b","i"],"action":crate::hints::SHOW_KEY_HINTS},
        {"keys":["ctrl+b","a"],"action":"pane.select_all"},
        {"keys":["ctrl+b","z"],"action":"pane.zoom"},
        {"keys":["ctrl+b","r"],"action":crate::commands::RESTORE_TAB_WINDOW_ACTION},
        {"keys":["ctrl+b","x"],"action":"client.tab.new"},
        {"keys":["ctrl+b","x"],"action":"pane.close"},
        {"keys":["ctrl+b","s"],"action":"lab_script"},
        {"keys":["ctrl+b","g","t"],"action":"client.scroll.top"},
    ]})
}

fn key(name: &'static str) -> KeyDownEvent {
    KeyDownEvent { keystroke: Keystroke::parse(name).unwrap(), ..binding_press() }
}

fn request_hints(presenter: WindowHandle<PresenterWindow>, cx: &mut App) {
    press(presenter, cx, &key("ctrl-b"));
    press(presenter, cx, &key("i"));
}

#[::core::prelude::v1::test]
fn tab_window_hints_keep_waiting_for_a_local_command() {
    hints_keep_waiting("tab_window_hints_keep_waiting_for_a_local_command", false);
}

#[::core::prelude::v1::test]
fn pane_window_hints_keep_waiting_for_a_local_command() {
    hints_keep_waiting("pane_window_hints_keep_waiting_for_a_local_command", true);
}

fn hints_keep_waiting(name: &str, layer: bool) {
    with_test_workspace_using(module_path!(), name, true, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, "pane.select_all", layer, layer);
        owner
            .update(cx, |ws, _, _| {
                ws.settings.show_key_hints = false;
                ws.take_keymap(&hint_map());
                ws.terminals.set_size_presenters(Default::default());
            })
            .unwrap();
        request_hints(presenter, cx);
        let hints = presenter.read(cx).unwrap().shortcuts.hints.clone().expect("explicit hints");
        assert_eq!(hints.typed, ["Ctrl+B"]);
        let keys: Vec<_> = hints.keys.iter().map(|(key, _)| key.as_str()).collect();
        assert!(keys.contains(&"A") && keys.contains(&"R") && keys.contains(&"G"));
        assert_eq!(keys.contains(&"Z"), !layer);
        assert!(!keys.contains(&"X") && !keys.contains(&"S"));
        assert!(owner.read(cx).unwrap().key_hints.is_none());
        assert!(owner.read(cx).unwrap().key_state.pending.is_empty());
        press(presenter, cx, &KeyDownEvent { is_held: true, ..key("i") });
        assert_eq!(presenter.read(cx).unwrap().shortcuts.hints.as_ref(), Some(&hints));
        press(presenter, cx, &key("a"));
        assert!(presenter.read(cx).unwrap().shortcuts.hints.is_none());
        let ws = owner.read(cx).unwrap();
        assert!(ws.terminals.get(TARGET).unwrap().pane.selection_text().unwrap().contains(TARGET));
        assert!(ws.terminals.get("peer-pane").unwrap().pane.selection_text().is_none());
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn suspended_window_drops_old_hints_but_can_still_offer_restore() {
    let name = "suspended_window_drops_old_hints_but_can_still_offer_restore";
    with_test_workspace_using(module_path!(), name, true, |owner, cx| {
        let (_rt, _peer, presenter) = setup_commands(owner, cx, "pane.select_all", false);
        owner.update(cx, |ws, _, _| ws.take_keymap(&hint_map())).unwrap();
        request_hints(presenter, cx);
        assert!(presenter.read(cx).unwrap().shortcuts.hints.is_some());
        owner.update(cx, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
        assert!(presenter.read(cx).unwrap().shortcuts.hints.is_none());
        request_hints(presenter, cx);
        let hints = presenter.read(cx).unwrap().shortcuts.hints.as_ref().unwrap();
        assert!(hints.keys.iter().any(|(key, _)| key == "R"));
        assert!(!hints.keys.iter().any(|(key, _)| key == "Z"));
        press(presenter, cx, &key("r"));
        assert!(presenter.read(cx).is_err());
        assert!(!owner.read(cx).unwrap().has_presenter_windows());
    });
}

#[::core::prelude::v1::test]
fn a_reload_or_blur_closes_presenter_hints_and_cancels_the_prefix() {
    let name = "a_reload_or_blur_closes_presenter_hints_and_cancels_the_prefix";
    with_test_clipboard_workspace(module_path!(), name, |owner, app| {
        let (_rt, _peer, presenter) = app.update(|cx| {
            let fixture = setup_commands(owner, cx, "pane.select_all", false);
            owner.update(cx, |ws, _, _| ws.take_keymap(&hint_map())).unwrap();
            fixture.2.update(cx, |_, window, _| window.activate_window()).unwrap();
            fixture
        });
        app.run_until_parked();
        for reload in [true, false] {
            app.update(|cx| request_hints(presenter, cx));
            app.run_until_parked();
            app.update(|cx| {
                assert!(presenter.read(cx).unwrap().shortcuts.hints.is_some());
                owner
                    .update(cx, |ws, window, cx| {
                        if reload {
                            ws.take_keymap(&hint_map());
                            cx.notify();
                        } else {
                            window.activate_window();
                        }
                    })
                    .unwrap();
            });
            app.run_until_parked();
            app.update(|cx| {
                assert!(presenter.read(cx).unwrap().shortcuts.hints.is_none());
                presenter.update(cx, |this, window, cx| assert!(!this.shortcut(&key("a"), window, cx))).unwrap();
            });
        }
    });
}
