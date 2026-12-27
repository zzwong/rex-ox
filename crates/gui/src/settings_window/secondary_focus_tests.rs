use super::*;

#[::core::prelude::v1::test]
fn enabled_primary_server_action_reenters_tab_order_after_being_disabled() {
    use super::model::{ServerLiveInfo, ServerLiveLoad};

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "enabled_primary_server_action_reenters_tab_order_after_being_disabled",
        |_, app| {
            let settings = app.update(|cx| {
                let local = Settings::settings_path().unwrap().with_file_name("local.sock");
                let local = format!("unix://{}", local.display());
                open_with(
                    Page::Section(Section::General),
                    false,
                    Settings::default(),
                    None,
                    local.clone(),
                    Default::default(),
                    crate::diagnostics::local(&local, false, true),
                    None,
                    cx,
                )
                .unwrap()
            });
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, _| {
                        window.activate_window();
                        sw.nav.push(Page::Section(Section::Server));
                    })
                    .unwrap()
            });
            for (state, busy, expected) in [
                ("needs_login", None, true),
                ("needs_login", Some("Updating Tailscale…"), false),
                ("needs_machine_approval", None, true),
            ] {
                app.update(|cx| {
                    settings
                        .update(cx, |sw, _, cx| {
                            sw.server_state.load = ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
                                status: rex_core::session::ServerStatus::parse(
                                    &serde_json::json!({"tailscale": {"state": state}}),
                                ),
                                version: None,
                                negotiated_revision: Some(24),
                                whoami: None,
                                installed: None,
                                pairing: None,
                            }));
                            sw.server_state.busy = busy;
                            cx.notify();
                        })
                        .unwrap();
                    cx.update_window(settings.into(), |_, window, cx| {
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                    settings
                        .update(cx, |sw, window, cx| {
                            let search = sw.search_input.read(cx).focus_handle(cx);
                            let turn_off = sw.control_focus("srv-ts-disable", cx);
                            search.focus(window, cx);
                            let mut found = false;
                            for _ in 0..12 {
                                window.focus_next(cx);
                                if search.is_focused(window) {
                                    break;
                                }
                                found |= turn_off.is_focused(window);
                            }
                            assert!(search.is_focused(window), "Server Tab cycle wraps");
                            assert_eq!(found, expected, "{state}, busy = {busy:?}");
                        })
                        .unwrap();
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn general_tab_cycle_reaches_changelog_updates_and_label_save() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "general_tab_cycle_reaches_changelog_updates_and_label_save",
        |_, app| {
            let settings = app.update(|cx| {
                let local =
                    Settings::settings_path().unwrap().with_file_name("local.sock").to_str().unwrap().to_owned();
                open_with(
                    Page::Section(Section::General),
                    false,
                    Settings::default(),
                    None,
                    local.clone(),
                    Default::default(),
                    crate::diagnostics::local(&local, false, true),
                    None,
                    cx,
                )
                .unwrap()
            });
            app.update(|cx| {
                settings.update(cx, |_, window, _| window.activate_window()).unwrap();
                cx.update_window(settings.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                settings
                    .update(cx, |sw, window, cx| {
                        let search = sw.search_input.read(cx).focus_handle(cx);
                        let label = sw.client_label_input.read(cx).focus_handle(cx);
                        search.focus(window, cx);
                        window.focus_next(cx);
                        let page = sw.page_list.focused(window);
                        assert!(matches!(page, Some(super::page_list::PageOption::Section(Section::General))));
                        for expected in [
                            sw.control_focus("general-changelog", cx),
                            sw.control_focus("general-updates", cx),
                            sw.control_focus("general-automatic-updates", cx),
                            label,
                            sw.control_focus("general-client-label-save", cx),
                            sw.control_focus("general-remote-control", cx),
                            sw.control_focus("general-reopen-last-session", cx),
                            sw.control_focus("general-show-window", cx),
                            search,
                        ] {
                            window.focus_next(cx);
                            assert_eq!(window.focused(cx), Some(expected), "General Tab order");
                        }
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn general_show_window_saves_without_changing_reopen_or_closing_the_workspace() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "general_show_window_saves_without_changing_reopen_or_closing_the_workspace",
        |workspace, app| {
            let initial = Settings { reopen_last_session: false, ..Settings::default() };
            seed_settings(&initial);
            let settings = app.update(|cx| open_at(Page::Section(Section::General), initial, cx));
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        window.activate_window();
                        sw.control_focus("general-show-window", cx).focus(window, cx);
                    })
                    .unwrap();
                draw(&settings, cx);
                press_enter(&settings, cx);
            });
            app.run_until_parked();
            let saved = Settings::read_committed().unwrap();
            assert!(!saved.show_window_on_launch);
            assert!(!saved.reopen_last_session);
            app.read(|cx| assert!(workspace.read(cx).is_ok()));
        },
    );
}

#[cfg(debug_assertions)]
#[::core::prelude::v1::test]
fn terminal_font_controls_wrap_and_keep_line_height_operable() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "terminal_font_controls_wrap_and_keep_line_height_operable",
        |_, app| {
            let initial = Settings { line_height_pct: 95, ..Settings::default() };
            let settings = app.update(|_, cx| open_at(Page::Section(Section::Terminal), initial, cx));
            let mut view = VisualTestContext::from_window(settings.into(), app);
            view.update(|w, _| w.activate_window());
            view.run_until_parked();
            for style in ["Regular", "ExtraLight Italic"] {
                settings
                    .update(&mut view, |sw, _, cx| {
                        sw.font_faces =
                            Some(vec![model::FontFaceInfo { style: style.into(), weight: 400, italic: false }]);
                        cx.notify();
                    })
                    .unwrap();
                for (width, height) in [(680., 480.), (720., 520.), (880., 640.)] {
                    view.simulate_resize(size(px(width), px(height)));
                    view.update(|w, cx| w.draw(cx).clear(cx));
                    let strip = view.debug_bounds("term-font-controls").unwrap();
                    let size = view.debug_bounds("term-font-size-unit").unwrap();
                    let weight = view.debug_bounds("term-weight-dec").unwrap();
                    let minus = view.debug_bounds("term-line-h-dec").unwrap();
                    let plus = view.debug_bounds("term-line-h-inc").unwrap();
                    let unit = view.debug_bounds("term-line-h-unit").unwrap();
                    for part in [size, weight, minus, plus, unit] {
                        assert_eq!(part.intersect(&strip), part, "{style} at {width}px: {strip:?}");
                    }
                    assert_eq!(weight.top(), minus.top());
                    assert_eq!(minus.top(), plus.top());
                    assert!(plus.left() >= minus.right() + px(36.) && unit.left() > plus.right());
                    assert_eq!(minus.top() > size.bottom(), width < 880., "{style} at {width}px");

                    view.simulate_mouse_move(plus.center(), None, Default::default());
                    view.simulate_click(plus.center(), Default::default());
                    view.run_until_parked();
                    settings
                        .update(&mut view, |sw, w, cx| {
                            assert_eq!(sw.data.line_height_pct, 100);
                            sw.control_focus("term-font-size", cx).focus(w, cx);
                            w.focus_next(cx);
                            assert!(sw.control_focus("term-line-h", cx).is_focused(w));
                        })
                        .unwrap();
                    view.simulate_keystrokes("left");
                    settings.update(&mut view, |sw, _, _| assert_eq!(sw.data.line_height_pct, 95)).unwrap();
                }
            }
        },
    );
}

#[::core::prelude::v1::test]
fn download_switch_search_focus_pointer_and_parent_permission() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "download_switch_search_focus_pointer_and_parent_permission",
        |_, app| {
            let settings = app.update(|_, cx| open_at(Page::Section(Section::General), Settings::default(), cx));
            app.run_until_parked();
            let mut view = VisualTestContext::from_window(settings.into(), app);
            view.update(|w, _| w.activate_window());
            view.run_until_parked();
            view.update(|w, cx| w.draw(cx).clear(cx));
            settings
                .update(&mut view, |sw, w, cx| {
                    sw.search_input.update(cx, |input, cx| input.focus(w, cx));
                    sw.use_test_search_cue_clock();
                    sw.search_query = "download new updates".into();
                    assert!(sw.search_hits().is_empty());
                    sw.download_default = Some(true);
                    let hit = sw.search_hits().remove(0);
                    assert_eq!(hit.mark, search::DOWNLOADS);
                    sw.choose_search_result(&hit, w, cx);
                })
                .unwrap();
            for _ in 0..4 {
                view.update(|w, cx| w.draw(cx).clear(cx));
            }
            let id = "general-download-updates";
            settings
                .update(&mut view, |sw, w, cx| {
                    assert!(sw.control_focus(id, cx).is_focused(w));
                    let (_, switch) = sw.download_switch(true, &sw.theme, cx);
                    let mut node = accesskit::Node::new(switch.a11y_role().unwrap());
                    switch.write_a11y_info(&mut node);
                    assert_eq!(node.label(), Some(search::DOWNLOADS));
                    assert_eq!(node.description(), Some(search::DOWNLOADS_HELP));
                    assert_eq!(node.toggled(), Some(accesskit::Toggled::True));
                })
                .unwrap();
            app.update(|_, cx| press_enter(&settings, cx));
            view.run_until_parked();
            assert_eq!(Settings::read_committed().unwrap().download_updates_automatically, Some(false));
            let click = |view: &mut VisualTestContext| {
                view.update(|w, cx| w.draw(cx).clear(cx));
                let at = view.debug_bounds(id).unwrap().center();
                view.simulate_mouse_move(at, None, Default::default());
                view.simulate_mouse_down(at, MouseButton::Left, Default::default());
                view.simulate_mouse_up(at, MouseButton::Left, Default::default());
                view.run_until_parked();
            };
            click(&mut view);
            assert_eq!(Settings::read_committed().unwrap().download_updates_automatically, Some(true));
            settings
                .update(&mut view, |sw, w, cx| sw.control_focus("general-automatic-updates", cx).focus(w, cx))
                .unwrap();
            app.update(|_, cx| press_enter(&settings, cx));
            view.run_until_parked();
            settings
                .update(&mut view, |sw, _, cx| {
                    let (_, switch) = sw.download_switch(true, &sw.theme, cx);
                    let mut node = accesskit::Node::new(switch.a11y_role().unwrap());
                    switch.write_a11y_info(&mut node);
                    assert!(node.is_disabled());
                    assert_eq!(node.description(), Some("Turn on Check for updates automatically first."));
                })
                .unwrap();
            click(&mut view);
            assert_eq!(Settings::read_committed().unwrap().download_updates_automatically, Some(false));
        },
    );
}

#[::core::prelude::v1::test]
fn automatic_install_search_keyboard_pointer_and_prerequisites() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "automatic_install_search_keyboard_pointer_and_prerequisites",
        |_, app| {
            let settings = app.update(|_, cx| open_at(Page::Section(Section::General), Settings::default(), cx));
            app.run_until_parked();
            let mut view = VisualTestContext::from_window(settings.into(), app);
            view.update(|w, _| w.activate_window());
            view.run_until_parked();
            view.update(|w, cx| w.draw(cx).clear(cx));
            let id = "general-install-updates";
            assert!(view.debug_bounds(id).is_none());
            settings
                .update(&mut view, |sw, w, cx| {
                    sw.search_input.update(cx, |input, cx| input.focus(w, cx));
                    sw.use_test_search_cue_clock();
                    sw.search_query = "install updates automatically".into();
                    assert!(sw.search_hits().is_empty());
                    assert!(search::page_counts(&sw.search_query, &sw.data.shortcuts, false).is_empty());
                    sw.download_default = Some(false);
                    let (_, switch) = sw.install_switch(&sw.theme, cx);
                    let mut node = accesskit::Node::new(switch.a11y_role().unwrap());
                    switch.write_a11y_info(&mut node);
                    assert!(node.is_disabled());
                    assert_eq!(node.description(), Some("Turn on Download new updates when available first."));
                    sw.download_default = Some(true);
                    let hit = sw.search_hits().remove(0);
                    assert_eq!(hit.mark, search::INSTALLS);
                    sw.choose_search_result(&hit, w, cx);
                })
                .unwrap();
            for _ in 0..4 {
                view.update(|w, cx| w.draw(cx).clear(cx));
            }
            settings
                .update(&mut view, |sw, w, cx| {
                    assert!(sw.control_focus(id, cx).is_focused(w));
                    let (_, switch) = sw.install_switch(&sw.theme, cx);
                    let mut node = accesskit::Node::new(switch.a11y_role().unwrap());
                    switch.write_a11y_info(&mut node);
                    assert_eq!(node.label(), Some(search::INSTALLS));
                    assert_eq!(node.toggled(), Some(accesskit::Toggled::False));
                    assert_eq!(node.description(), Some(search::INSTALLS_HELP));
                })
                .unwrap();
            app.update(|_, cx| press_enter(&settings, cx));
            view.run_until_parked();
            assert!(Settings::read_committed().unwrap().install_updates_automatically);
            for (target, expected) in [
                (id, false),
                (id, true),
                ("general-download-updates", false),
                (id, false),
                ("general-download-updates", false),
            ] {
                view.update(|w, cx| w.draw(cx).clear(cx));
                let at = view.debug_bounds(target).unwrap().center();
                view.simulate_mouse_move(at, None, Default::default());
                view.simulate_mouse_down(at, MouseButton::Left, Default::default());
                view.simulate_mouse_up(at, MouseButton::Left, Default::default());
                view.run_until_parked();
                assert_eq!(Settings::read_committed().unwrap().install_updates_automatically, expected, "{target}");
            }
        },
    );
}

#[::core::prelude::v1::test]
fn package_settings_skip_relaunch_shortcuts_without_erasing_them() {
    use crate::{
        keybind::{Chord, Keymap},
        server_keymap::ServerKeymap,
        workspace::Command,
    };
    use serde_json::json;

    let saved = json!({
        "client.update.install": "Alt+F9",
        "client.update.accept_when_idle": "Alt+F10",
        "client.about": "Alt+F11"
    });
    crate::workspace::tests::with_test_clipboard_workspace_configured(
        module_path!(),
        "package_settings_skip_relaunch_shortcuts_without_erasing_them",
        |child, home| {
            child.env("FLATPAK_ID", "invalid.example.LabAlpha");
            let dir = home.join("config/rex-gui");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), json!({"shortcuts": saved}).to_string()).unwrap();
        },
        |workspace, app| {
            app.update(|cx| {
                let settings = open_at(Page::Section(Section::Shortcuts), Settings::load(), cx);
                draw(&settings, cx);
                settings
                    .update(cx, |sw, _, cx| {
                        assert!(sw.rendered_control_focus("sc-client.about").is_some());
                        assert!(sw.rendered_control_focus("sc-client.update.install").is_none());
                        assert!(sw.rendered_control_focus("sc-client.update.accept_when_idle").is_none());
                        sw.search_query = "relaunch".into();
                        assert!(sw.search_hits().is_empty());
                        sw.reset_all_shortcuts(cx);
                    })
                    .unwrap();
                let bytes = std::fs::read(Settings::settings_path().unwrap()).unwrap();
                let disk: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert!(disk["shortcuts"].get("client.about").is_none());
                let map = ServerKeymap::parse(&json!({"bindings": [
                    {"keys": ["alt+f9"], "action": "client.update.install"},
                    {"keys": ["alt+f10"], "action": "client.update.accept_when_idle"}
                ]}));
                workspace
                    .update(cx, |ws, window, cx| {
                        let server = Keymap::from_server(&map, &ws.actions);
                        assert_eq!(ws.keys.chord_command(&Chord::parse("Alt+F11").unwrap()), Some(Command::About));
                        for cmd in [Command::InstallAndRelaunch, Command::RelaunchWhenIdle] {
                            let id = crate::commands::shortcut_for(&cmd).unwrap();
                            assert_eq!(disk["shortcuts"][id], saved[id]);
                            let chord = Chord::parse(saved[id].as_str().unwrap()).unwrap();
                            assert_eq!(ws.keys.chord_command(&chord), None);
                            assert_eq!(server.chord_command(&chord), None);
                            ws.command_in(cmd, window, cx);
                        }
                    })
                    .unwrap();
                assert!(!cx.windows().iter().any(|w| w.downcast::<crate::about::AboutWindow>().is_some()));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn package_settings_refuse_shared_tarball_shortcuts() {
    use serde_json::json;

    let saved = json!({
        "client.update.install": "Alt+F9",
        "client.update.accept_when_idle": ["Alt+F10"]
    });
    crate::workspace::tests::with_test_clipboard_workspace_configured(
        module_path!(),
        "package_settings_refuse_shared_tarball_shortcuts",
        |child, home| {
            child.env("FLATPAK_ID", "invalid.example.LabAlpha");
            let dir = home.join("config/rex-gui");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("settings.json"), json!({"shortcuts": saved}).to_string()).unwrap();
        },
        |_, app| {
            app.update(|cx| {
                let settings = open_at(Page::Section(Section::Shortcuts), Settings::load(), cx);
                settings
                    .update(cx, |sw, window, _| {
                        window.activate_window();
                        sw.recording_shortcut = Some("client.about".into());
                    })
                    .unwrap();
                draw(&settings, cx);
                for (key, warning) in [
                    ("alt-f9", "Alt+F9 is saved for Install Update and Relaunch on tarball installs."),
                    ("alt-f10", "Alt+F10 is saved for Relaunch when Idle on tarball installs."),
                ] {
                    press_key(&settings, key, cx);
                    let sw = settings.read(cx).unwrap();
                    assert_eq!(sw.recording_shortcut.as_deref(), Some("client.about"));
                    assert_eq!(sw.toast.as_ref().unwrap().0.as_ref(), warning);
                }
                press_key(&settings, "alt-f11", cx);
                assert!(settings.read(cx).unwrap().recording_shortcut.is_none());
                let bytes = std::fs::read(Settings::settings_path().unwrap()).unwrap();
                let disk: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                let mut expected = saved.clone();
                expected["client.about"] = json!("Alt+F11");
                assert_eq!(disk["shortcuts"], expected);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn updates_opens_and_reuses_about_from_the_keyboard() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "updates_opens_and_reuses_about_from_the_keyboard",
        |_, app| {
            app.update(|cx| {
                let settings = open_at(Page::Section(Section::General), Settings::default(), cx);
                let about = |cx: &App| {
                    cx.windows()
                        .into_iter()
                        .filter_map(|w| w.downcast::<crate::about::AboutWindow>())
                        .collect::<Vec<_>>()
                };
                let activate = |cx: &mut App| {
                    settings
                        .update(cx, |sw, window, cx| {
                            window.activate_window();
                            sw.control_focus("general-updates", cx).focus(window, cx);
                        })
                        .unwrap();
                    cx.update_window(settings.into(), |_, window, cx| {
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                    press_enter(&settings, cx);
                };
                assert!(about(cx).is_empty());
                activate(cx);
                let first = about(cx);
                assert_eq!(first.len(), 1);
                activate(cx);
                let second = about(cx);
                assert_eq!(second.len(), 1);
                assert_eq!(*first[0], *second[0]);
            });
        },
    );
}

/// Writes `settings` the way a user's saved settings are on disk, so the
/// window reads them back instead of only holding an unsaved copy.
fn seed_settings(settings: &Settings) {
    let path = Settings::settings_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    settings.save_to_path(&path).unwrap();
}

/// Opens Settings at `page` with `settings`, at the test's own socket.
pub(super) fn open_at(page: Page, settings: Settings, cx: &mut App) -> WindowHandle<SettingsWindow> {
    let socket = Settings::settings_path().unwrap().with_file_name("local.sock");
    let local = format!("unix://{}", socket.display());
    open_with(
        page,
        false,
        settings,
        None,
        local.clone(),
        Default::default(),
        crate::diagnostics::local(&local, false, true),
        None,
        cx,
    )
    .unwrap()
}

fn press_enter(settings: &WindowHandle<SettingsWindow>, cx: &mut App) {
    press_key(settings, "enter", cx);
}

fn press_key(settings: &WindowHandle<SettingsWindow>, key: &'static str, cx: &mut App) {
    use gpui_kit::{KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};
    let keystroke = Keystroke::parse(key).unwrap();
    // The key may redraw the window, so it must not hold the view's lease.
    cx.update_window(**settings, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    })
    .unwrap();
}

fn draw(settings: &WindowHandle<SettingsWindow>, cx: &mut App) {
    // Rebuild the Tab order and let the removal take effect before focus is checked.
    cx.update_window(**settings, |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
}

/// Tabs from a focused Search field until `focus_reset`'s control is focused,
/// and returns that control's handle.
fn tab_to(
    settings: &WindowHandle<SettingsWindow>,
    app: &mut gpui_kit::TestApp,
    focus_reset: impl FnOnce(&SettingsWindow, &App) -> FocusHandle,
    what: &str,
) -> FocusHandle {
    let mut found = None;
    app.update(|cx| {
        let handle = settings
            .update(cx, |sw, window, cx| {
                let search = sw.search_input.read(cx).focus_handle(cx);
                let target = focus_reset(sw, cx);
                search.focus(window, cx);
                for _ in 0..240 {
                    window.focus_next(cx);
                    if target.is_focused(window) {
                        return Some(target);
                    }
                }
                None
            })
            .unwrap();
        found = handle;
    });
    found.unwrap_or_else(|| panic!("{what} is not a Tab stop"))
}

#[::core::prelude::v1::test]
fn closing_last_tab_choices_can_be_set_from_the_keyboard() {
    use crate::settings::LastTabClosing::{CloseSession, KeepSession};

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "closing_last_tab_choices_can_be_set_from_the_keyboard",
        |_, app| {
            let settings = app.update(|cx| open_at(Page::Section(Section::Interface), Settings::default(), cx));
            app.update(|cx| settings.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| draw(&settings, cx));
            tab_to(&settings, app, |sw, cx| sw.control_focus("if-last-tab-closing", cx), "Closing last tab");
            for (key, expected) in [("right", KeepSession), ("left", CloseSession)] {
                app.update(|cx| press_key(&settings, key, cx));
                app.update(|cx| draw(&settings, cx));
                app.update(|cx| {
                    settings.update(cx, |view, _, _| assert_eq!(view.data.last_tab_closing, expected)).unwrap();
                });
                assert_eq!(Settings::load().last_tab_closing, expected);
            }
        },
    );
}

#[::core::prelude::v1::test]
fn closing_work_choices_can_be_set_from_the_keyboard() {
    use crate::settings::ClosePolicy::{Always, Automatic, Never};
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "closing_work_choices_can_be_set_from_the_keyboard",
        |_, app| {
            let settings = app.update(|cx| open_at(Page::Section(Section::Interface), Settings::default(), cx));
            app.update(|cx| settings.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| draw(&settings, cx));
            tab_to(&settings, app, |sw, cx| sw.control_focus("if-close-policy", cx), "Confirm before closing");
            for (key, expected) in
                [("right", Automatic), ("right", Always), ("left", Automatic), ("left", Never), ("right", Automatic)]
            {
                app.update(|cx| press_key(&settings, key, cx));
                app.update(|cx| draw(&settings, cx));
                app.update(|cx| {
                    settings.update(cx, |view, _, _| assert_eq!(view.data.close_policy, expected)).unwrap()
                });
                assert_eq!(Settings::load().close_policy, expected);
            }
            tab_to(&settings, app, |sw, cx| sw.control_focus("if-undo-limit", cx), "Time limit");
            app.update(|cx| press_key(&settings, "right", cx));
            let saved = Settings::load();
            assert!(saved.longer_undo);
            assert_eq!(saved.close_policy, Automatic);
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_text_reset_hands_focus_to_its_slider_when_it_disappears() {
    use crate::settings::{SidebarTextSize, ToolbarLayout};

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "sidebar_text_reset_hands_focus_to_its_slider_when_it_disappears",
        |_, app| {
            let settings = app.update(|cx| {
                seed_settings(&Settings {
                    toolbar_layout: ToolbarLayout::Left,
                    sidebar_text_size: SidebarTextSize::Fourteen,
                    ..Settings::default()
                });
                open_at(Page::Section(Section::Interface), Settings::load(), cx)
            });
            app.update(|cx| settings.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| draw(&settings, cx));
            tab_to(&settings, app, |sw, cx| sw.control_focus("if-sidebar-text-reset", cx), "the sidebar text reset");
            app.update(|cx| press_enter(&settings, cx));
            app.update(|cx| draw(&settings, cx));
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        assert_eq!(sw.data.sidebar_text_size, SidebarTextSize::System);
                        assert!(
                            !sw.control_focus("if-sidebar-text-reset", cx).is_focused(window),
                            "the spacer is not a stop"
                        );
                        assert!(
                            sw.control_focus("if-sidebar-text", cx).is_focused(window),
                            "focus moves to the slider the reset sat beside"
                        );
                        window.focus_next(cx);
                        assert!(
                            sw.control_focus("if-preserve-width", cx).is_focused(window),
                            "Tab carries on from the slider, not from the top of Settings"
                        );
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn remove_buttons_describe_each_fallback_font_and_trusted_link() {
    use crate::links::CustomUri;

    fn description_of(button: impl Element) -> Option<String> {
        let mut node = accesskit::Node::new(button.a11y_role().expect("Remove exports a role"));
        button.write_a11y_info(&mut node);
        assert_eq!(node.role(), accesskit::Role::Button);
        assert_eq!(node.label(), Some("Remove"));
        node.description().map(str::to_owned)
    }

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "remove_buttons_describe_each_fallback_font_and_trusted_link",
        |_, app| {
            let fonts = ["Synthetic Mono", "Synthetic Sans", "Synthetic Serif"];
            let links = ["synthetic://lab-alpha", "synthetic://lab-bravo", "synthetic://lab-charlie"];
            let entries = links.map(|link| CustomUri::parse(link).unwrap());
            app.update(|cx| {
                let data = Settings { font_fallbacks: fonts.map(str::to_owned).into(), ..Settings::default() };
                let settings = open_at(Page::AdvancedFont, data, cx);
                settings
                    .update(cx, |sw, _, cx| {
                        let theme = Theme::kiln();
                        let mut descriptions: Vec<_> = (0..fonts.len())
                            .map(|i| description_of(sw.fallback_remove_button(i, &theme, cx)))
                            .collect();
                        descriptions.extend(
                            (0..links.len())
                                .map(|i| description_of(sw.trusted_link_remove_button(&entries, i, &theme, cx))),
                        );
                        let expected: Vec<_> =
                            fonts.into_iter().chain(links).map(|value| Some(value.to_owned())).collect();
                        assert_eq!(descriptions, expected, "fallback font and trusted link Remove descriptions");
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn removing_fallback_fonts_keeps_focus_near_the_removed_row() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "removing_fallback_fonts_keeps_focus_near_the_removed_row",
        |_, app| {
            let fonts = ["Synthetic Mono", "Synthetic Sans", "Synthetic Serif"];
            let settings = app.update(|cx| {
                seed_settings(&Settings { font_fallbacks: fonts.map(str::to_owned).into(), ..Settings::default() });
                open_at(Page::AdvancedFont, Settings::load(), cx)
            });
            app.update(|cx| settings.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| draw(&settings, cx));
            tab_to(&settings, app, |sw, cx| sw.control_focus("adv-fb-del-1", cx), "the middle font's Remove");
            for (remaining, focused, why) in [
                (&[fonts[0], fonts[2]][..], "adv-fb-del-1", "middle row leaves focus on the next Remove"),
                (&[fonts[0]][..], "adv-fb-del-0", "last of several rows leaves focus on the Remove above"),
                (&[][..], "adv-fb-add-btn", "sole row leaves focus on Add"),
            ] {
                app.update(|cx| press_enter(&settings, cx));
                app.update(|cx| draw(&settings, cx));
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| {
                            assert_eq!(sw.data.font_fallbacks, remaining);
                            assert!(sw.control_focus(focused, cx).is_focused(window), "{why}");
                        })
                        .unwrap();
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn removing_trusted_links_keeps_focus_near_the_removed_row() {
    use super::pages_more::trusted_link_remove_id;
    use crate::links::CustomUri;
    use crate::trusted_links::TrustedLinks;

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "removing_trusted_links_keeps_focus_near_the_removed_row",
        |_, app| {
            let links = ["synthetic://lab-alpha", "synthetic://lab-bravo", "synthetic://lab-charlie"];
            for link in links {
                TrustedLinks::remember(&CustomUri::parse(link).unwrap()).unwrap();
            }
            let settings = app.update(|cx| open_at(Page::Section(Section::Terminal), Settings::default(), cx));
            app.update(|cx| settings.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| draw(&settings, cx));
            tab_to(
                &settings,
                app,
                |sw, cx| sw.control_focus(trusted_link_remove_id(links[1]), cx),
                "the middle link's Remove",
            );
            for (remaining, focused, why) in [
                (
                    &[links[0], links[2]][..],
                    trusted_link_remove_id(links[2]),
                    "middle row leaves focus on the next Remove",
                ),
                (
                    &[links[0]][..],
                    trusted_link_remove_id(links[0]),
                    "last of several rows leaves focus on the Remove above",
                ),
                (&[][..], "term-link-btn".into(), "sole row leaves focus on Link handling"),
            ] {
                app.update(|cx| press_enter(&settings, cx));
                app.update(|cx| draw(&settings, cx));
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| {
                            let links = sw.trusted_links.as_ref().unwrap();
                            assert!(links.iter().map(CustomUri::as_str).eq(remaining.iter().copied()), "{links:?}");
                            assert!(sw.control_focus(focused, cx).is_focused(window), "{why}");
                        })
                        .unwrap();
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn an_arrow_pick_keeps_the_toolbar_layout_in_view() {
    use super::interface_page::TOOLBAR_LAYOUT_TILES;

    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "an_arrow_pick_keeps_the_toolbar_layout_in_view",
        |_, app| {
            let page = Page::Section(Section::Interface);
            let settings = app.update(|cx| open_at(page, Settings::default(), cx));
            app.update(|cx| {
                let resize = |_: &mut SettingsWindow, window: &mut Window, _: &mut Context<SettingsWindow>| {
                    window.activate_window();
                    window.resize(gpui_kit::size(px(720.0), px(605.0)));
                };
                settings.update(cx, resize).unwrap();
            });
            app.update(|cx| draw(&settings, cx));
            tab_to(&settings, app, |sw, cx| sw.control_focus("if-tb-layout", cx), "Toolbar layout");
            let mut rows = std::collections::BTreeSet::new();
            for _ in 0..=TOOLBAR_LAYOUT_TILES.len() {
                app.update(|cx| press_key(&settings, "right", cx));
                app.update(|cx| draw(&settings, cx));
                app.update(|cx| draw(&settings, cx));
                let measure = app.update(|cx| {
                    let measure = |sw: &mut SettingsWindow, _: &mut Window, cx: &mut Context<SettingsWindow>| {
                        assert!(sw.detail_tab_reveal.is_none(), "it scrolls once");
                        let measure = detail_focus::TabReveal::new(sw.control_focus("if-tb-layout", cx));
                        sw.detail_tab_reveal = Some(measure.clone());
                        cx.notify();
                        (measure, sw.detail_scroll(ScrollId::Page(page)))
                    };
                    settings.update(cx, measure).unwrap()
                });
                app.update(|cx| draw(&settings, cx));
                let (ring, view) = (measure.0.measured_bounds().unwrap(), measure.1.bounds());
                assert_eq!(ring.intersect(&view), ring, "the ring is out of view");
                rows.insert(ring.left().as_f32() as i32);
            }
            assert!(rows.len() > 1, "the picks moved the ring");
        },
    );
}
