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
fn general_tab_cycle_reaches_release_notes_and_label_save() {
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "general_tab_cycle_reaches_release_notes_and_label_save",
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
                            sw.control_focus("general-whats-new", cx),
                            label,
                            sw.control_focus("general-client-label-save", cx),
                            sw.control_focus("general-remote-control", cx),
                            sw.control_focus("general-reopen-last-session", cx),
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
