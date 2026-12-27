use super::*;

#[::core::prelude::v1::test]
fn saving_a_shortcut_replaces_a_non_object_and_allows_the_next_save() {
    use crate::settings::Settings;

    with_test_workspace(
        module_path!(),
        "saving_a_shortcut_replaces_a_non_object_and_allows_the_next_save",
        |workspace, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, r#"{"shortcuts":"oops","future_setting":42}"#).unwrap();
            let read_raw = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();

            workspace
                .update(cx, |ws, window, cx| {
                    let mut shortcuts = ws.settings.shortcuts.clone();
                    let entry = shortcuts.iter_mut().find(|entry| entry.id == "pane.float").unwrap();
                    entry.custom_keys = Some(vec!["Alt+F".to_owned()]);
                    ws.apply_shortcuts(shortcuts, window, cx);
                    let mut expected = json!({
                        "shortcuts": {"pane.float": "Alt+F"}, "future_setting": 42,
                        "inactive_content_opacity": 70, "inactive_surface_opacity": 70,
                    });
                    assert_eq!(read_raw(), expected);
                    assert_eq!(ws.settings.shortcuts, ws.settings_base.shortcuts);
                    assert!(!ws.toast.as_ref().is_some_and(|toast| toast.danger));

                    ws.command_in(Command::TextSize(Some(1.0)), window, cx);
                    expected["font_size"] = json!(15.0);
                    assert_eq!(read_raw(), expected);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn launch_sidebar_and_shader_actions_apply_to_committed_settings() {
    use crate::settings::{CursorShader, Settings};

    with_test_workspace(
        module_path!(),
        "launch_sidebar_and_shader_actions_apply_to_committed_settings",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let mut edit = |name, value| {
                        ws.command_in(Command::Setting(name, value), window, cx);
                        let saved = Settings::read_committed().unwrap();
                        assert_eq!(ws.settings, saved);
                        saved
                    };
                    Settings::update_committed(|s| s.show_window_on_launch = false).unwrap();
                    assert!(
                        edit("client.setting.interface.launch.show_window", Some(json!(true))).show_window_on_launch
                    );
                    Settings::update_committed(|s| s.preserve_window_width = false).unwrap();
                    assert!(edit("client.setting.interface.window.window_width", None).preserve_window_width);
                    Settings::update_committed(|s| s.cursor_shader = CursorShader::Frozen).unwrap();
                    assert_eq!(
                        edit("client.setting.terminal.cursor.shader", Some(json!("warp"))).cursor_shader,
                        CursorShader::Warp
                    );
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn opacity_actions_apply_to_the_committed_values() {
    use crate::{actions::ClientActions, settings::Settings};

    with_test_workspace(module_path!(), "opacity_actions_apply_to_the_committed_values", |workspace, cx| {
        let path = Settings::settings_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"pane_fade":"content"}"#).unwrap();
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings = Settings::load();
                ws.settings_base = ws.settings.clone();
                Settings::update_committed(|s| {
                    s.inactive_content_opacity = 80;
                    s.inactive_surface_opacity = 55;
                })
                .unwrap();

                let actions = ClientActions::new();
                let step = actions
                    .command("client.setting.interface.inactive_panes.content_opacity", Some(&json!({"increase": 1})))
                    .unwrap();
                ws.command_in(step, window, cx);
                let saved = Settings::read_committed().unwrap();
                assert_eq!((saved.inactive_content_opacity, saved.inactive_surface_opacity), (85, 55));
                assert_eq!(ws.settings, saved);

                ws.settings.inactive_surface_opacity = 100;
                ws.settings_base.inactive_surface_opacity = 100;
                let off = actions
                    .command("client.setting.interface.active_panes.fade", Some(&json!({"value": "off"})))
                    .unwrap();
                ws.command_in(off, window, cx);
                let saved = Settings::read_committed().unwrap();
                assert_eq!((saved.inactive_content_opacity, saved.inactive_surface_opacity), (100, 100));
                assert_eq!(ws.settings, saved);
            })
            .unwrap();
    });
}

fn assert_font_size_reconciled(
    name: &str,
    save: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    key: &'static str,
    value: serde_json::Value,
) {
    use crate::settings::Settings;

    with_test_workspace(module_path!(), name, move |workspace, cx| {
        let path = Settings::settings_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"future_setting":42}"#).unwrap();
        let read_raw = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
        workspace
            .update(cx, |ws, window, cx| {
                assert_eq!(ws.font_size.target(), 14.0);
                Settings::update_committed(|s| s.font_size = Some(24.0)).unwrap();
                save(ws, window, cx);
                assert_eq!(read_raw()["font_size"], json!(24.0));
                assert_eq!(ws.settings.font_size, Some(24.0));
                assert_eq!(ws.font_size.target(), 24.0);
                assert_eq!(ws.settings_base.font_size, Some(24.0));

                ws.command_in(Command::TextSize(Some(1.0)), window, cx);
                assert_eq!(ws.font_size.target(), 25.0);
                let raw = read_raw();
                assert_eq!(raw["font_size"], json!(25.0));
                assert_eq!(raw["future_setting"], json!(42));
                assert_eq!(raw[key], value);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn sidebar_width_save_adopts_the_merged_font_size_in_the_saving_window() {
    assert_font_size_reconciled(
        "sidebar_width_save_adopts_the_merged_font_size_in_the_saving_window",
        |ws, window, cx| {
            ws.settings.sidebar_width = 260.0;
            ws.save_settings(window, cx);
        },
        "sidebar_width",
        json!(260.0),
    );
}

#[::core::prelude::v1::test]
fn shortcut_save_adopts_the_merged_font_size_in_the_saving_window() {
    assert_font_size_reconciled(
        "shortcut_save_adopts_the_merged_font_size_in_the_saving_window",
        |ws, window, cx| {
            let mut shortcuts = ws.settings.shortcuts.clone();
            let entry = shortcuts.iter_mut().find(|entry| entry.id == "pane.float").unwrap();
            entry.custom_keys = Some(vec!["Alt+F".to_owned()]);
            ws.apply_shortcuts(shortcuts, window, cx);
        },
        "shortcuts",
        json!({"pane.float": "Alt+F"}),
    );
}

#[::core::prelude::v1::test]
fn resuming_a_paused_host_while_merging_a_rename_reopens_once() {
    use crate::settings::Settings;

    with_test_workspace(
        module_path!(),
        "resuming_a_paused_host_while_merging_a_rename_reopens_once",
        |template, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let sockets = crate::test_socket::socket_dir(&["server.sock"]);
            let rt = template.read(cx).unwrap().rt.clone();
            let endpoint = sockets.path().join("server.sock");
            // The replacement dial must stay on the fixture's socket.
            open_test_workspace_at(&rt, endpoint.to_str().unwrap(), cx)
                .update(cx, |ws, window, cx| {
                    std::fs::write(
                        &path,
                        json!({"remote_hosts": [
                            {"id": "test", "name": "Paused Host", "address": ws.endpoint(), "paused": true}
                        ]})
                        .to_string(),
                    )
                    .unwrap();
                    ws.settings = Settings::load();
                    ws.settings_base = ws.settings.clone();
                    ws.control_state.pause("Paused Host".into(), None);
                    Settings::update_committed(|s| s.remote_hosts[0].name = "Renamed Host".into()).unwrap();

                    let navigation = ws.navigation;
                    ws.resume_paused_host(window, cx);
                    assert_eq!(ws.navigation, navigation + 1, "one reopen per Resume click");
                    assert!(matches!(ws.status(), Link::Connecting));
                    assert_eq!(ws.settings.host_name(ws.endpoint()).as_deref(), Some("Renamed Host"));
                    let saved = Settings::read_committed().unwrap();
                    assert_eq!(ws.settings_base, saved);
                    assert!(!saved.is_host_paused(ws.endpoint()));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_failed_toolbar_toggle_does_not_go_live_or_leak_into_the_next_save() {
    use crate::settings::{Settings, ToolbarLayout};

    with_test_workspace(
        module_path!(),
        "a_failed_toolbar_toggle_does_not_go_live_or_leak_into_the_next_save",
        |workspace, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let broken = br#"{"color_scheme":"#;
            std::fs::write(&path, broken).unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::ToggleToolbarLayout, window, cx);
                    let error = ws.toast.as_ref().unwrap();
                    assert!(error.danger && error.text.starts_with("Saving settings:"));
                    assert_eq!(std::fs::read(&path).unwrap(), broken);
                    let layouts = (ws.settings.toolbar_layout, ws.settings_base.toolbar_layout);
                    let layout_changed = ws.toolbar.layout_changed;

                    std::fs::write(&path, "{}").unwrap();
                    ws.command_in(Command::TextSize(Some(1.0)), window, cx);
                    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    assert_eq!(
                        (layouts, layout_changed, raw),
                        (
                            (ToolbarLayout::Above, ToolbarLayout::Above),
                            false,
                            json!({"font_size": 15.0, "inactive_content_opacity": 70, "inactive_surface_opacity": 70})
                        )
                    );
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn toolbar_toggle_matches_the_window_even_if_the_committed_layout_differs() {
    use crate::settings::{Settings, ToolbarLayout::*};

    with_test_workspace(
        module_path!(),
        "toolbar_toggle_matches_the_window_even_if_the_committed_layout_differs",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    for (live, committed, expected) in
                        [(Above, Above, Left), (Left, Left, Above), (Above, Right, Left), (Right, Below, Above)]
                    {
                        let loaded = Settings::update_committed(|s| s.toolbar_layout = live).unwrap();
                        ws.apply_settings_from_window(loaded, window, cx);
                        Settings::update_committed(|s| s.toolbar_layout = committed).unwrap();
                        ws.command_in(Command::ToggleToolbarLayout, window, cx);
                        assert_eq!(Settings::read_committed().unwrap().toolbar_layout, expected);
                        assert_eq!(ws.settings.toolbar_layout, expected);
                        assert_eq!(ws.settings_base.toolbar_layout, expected);
                        assert!(ws.toolbar.layout_changed);
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn copy_debug_info_omits_the_connection_error() {
    with_test_clipboard_workspace_at(
        module_path!(),
        "copy_debug_info_omits_the_connection_error",
        "ssh://fixture-user@private.example.invalid:2222/fixture/rex.sock",
        |workspace, app| {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.control_state.gone("Could not run fixture-command with token=fixture-secret".into());
                        ws.command_in(Command::CopyDebugInfo, window, cx);
                        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                        assert!(text.contains("\nEndpoint: Remote host (SSH)\nConnected: no\n"), "{text}");
                        for private in [
                            "fixture-user",
                            "private.example.invalid",
                            "/fixture/rex.sock",
                            "fixture-command",
                            "fixture-secret",
                        ] {
                            assert!(!text.contains(private), "{text}");
                        }
                    })
                    .unwrap();
            })
        },
    );
}

/// The keys and the menu act on the order the window shows, which can
/// include a drop the server has not echoed yet.
#[::core::prelude::v1::test]
fn keys_follow_the_order_the_window_shows() {
    use crate::chrome::tab_drag::{Move, TabReorder};
    let mut reorder = TabReorder::default();
    let mut ids: Vec<&str> = ["a", "b", "c"].to_vec();
    assert_eq!(tab_number(&ids, 2), Some("b"));
    // A drop of b to the end shows last; the second tab is then c.
    reorder.submit("s".into(), Move { tab: "b".into(), before: None });
    reorder.project("s", &mut ids, |id| *id);
    assert_eq!(ids, ["a", "c", "b"]);
    assert_eq!(tab_number(&ids, 2), Some("c"));
    assert_eq!(tab_number(&ids, 4), None);
    // Moving a forward in that order names c's neighbour, not the
    // server's next window.
    assert_eq!(
        move_tab_payload(&ids, 0, true, &json!("s")),
        Some(json!({"session_id": "s", "window_id": "a", "before_window_id": "b"}))
    );
}

#[::core::prelude::v1::test]
fn palette_commands_show_their_keys() {
    let items = crate::commands::commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default());
    for (title, keys) in [("Navigate Back", "Ctrl+Shift+'"), ("Select All in Pane", "Ctrl+Shift+A")] {
        assert_eq!(items.iter().find(|i| i.title == title).and_then(|i| i.keys.as_deref()), Some(keys));
    }
    for cmd in [
        Command::RenamePane,
        Command::ClearTerminal,
        Command::ResetTerminal,
        Command::NewFloat,
        Command::MinimizePane,
        Command::PromptJump(true),
        Command::PromptJump(false),
        Command::SplitLeft,
        Command::SplitUp,
        Command::RevealHeader,
        Command::RevealToolbar,
    ] {
        assert!(items.iter().any(|i| i.action == crate::palette::Action::Run(cmd.clone())), "{cmd:?}");
    }
}
