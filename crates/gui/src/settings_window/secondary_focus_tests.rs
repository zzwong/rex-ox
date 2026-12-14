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
fn open_at(page: Page, settings: Settings, cx: &mut App) -> WindowHandle<SettingsWindow> {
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
    use crate::settings::ClosePolicy::{Always, Existing, Extended};
    crate::workspace::tests::with_test_clipboard_workspace(
        module_path!(),
        "closing_work_choices_can_be_set_from_the_keyboard",
        |_, app| {
            let settings = app.update(|cx| open_at(Page::Section(Section::Interface), Settings::default(), cx));
            app.update(|cx| settings.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| draw(&settings, cx));
            tab_to(&settings, app, |sw, cx| sw.control_focus("if-close-policy", cx), "Closing work");
            for (key, expected) in [("right", Extended), ("right", Always), ("left", Extended), ("left", Existing)] {
                app.update(|cx| press_key(&settings, key, cx));
                app.update(|cx| draw(&settings, cx));
                app.update(|cx| {
                    settings.update(cx, |view, _, _| assert_eq!(view.data.close_policy, expected)).unwrap()
                });
                assert_eq!(Settings::load().close_policy, expected);
            }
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
