use super::*;
use crate::workspace::tests::with_test_clipboard_workspace_configured;

#[::core::prelude::v1::test]
fn scoped_rows_and_global_winners_share_the_settings_lookup() {
    use crate::{
        actions::ClientActions, keybind::Keymap, server_keymap::ServerKeymap,
        workspace::tests::with_test_native_input_workspace,
    };
    use serde_json::json;

    with_test_native_input_workspace(
        module_path!(),
        "scoped_rows_and_global_winners_share_the_settings_lookup",
        |_, main| {
            let settings = main.update(|_, cx| {
                let local = Settings::settings_path().unwrap().with_file_name("local.sock");
                let local = local.to_str().unwrap().to_owned();
                open_with(
                    Page::Section(Section::Shortcuts),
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
            let app = main.cx.clone();
            let mut window = gpui_kit::VisualTestContext::from_window(settings.into(), &app);
            window.update(|window, _| window.activate_window());
            window.simulate_resize(size(px(950.), px(800.)));
            window.simulate_accessibility_activation();
            let map = ServerKeymap::parse(&json!({
                "bindings":[
                    {"keys":["ctrl+pgdown"],"action":"com.superlogical.fs.rename","block_type":"com.superlogical.fs","source":"/synthetic/init.lua:1"},
                    {"keys":["G"],"action":"com.superlogical.fs.rename","block_type":"com.superlogical.fs","source":"init.lua:2"},
                    {"keys":["g"],"action":"example.other.find","block_type":"example.other","source":"init.lua:3"},
                    {"keys":["ctrl+pagedown"],"action":"client.tab.next","source":"default"},
                    {"keys":["shift+g"],"action":"client.tab.next","source":"default"},
                    {"keys":["ctrl+f9"],"action":"client.tab.next","source":"init.lua:9"}
                ],
                "actions":[{"name":"com.superlogical.fs.rename","kind":"block","title":"Rename"}]
            }));
            let actions = ClientActions::new();
            app.update(|cx| {
                settings
                    .update(cx, |sw, _, _| {
                        sw.data.shortcuts.retain(|entry| entry.id != "tab.next");
                        sw.effective_shortcuts = Some(Keymap::from_server(&map, &actions).inspection(&map, &actions));
                        sw.host_bindings = super::shortcut_inspection::rows(&map, &actions);
                    })
                    .unwrap()
            });
            for (query, expected, absent) in [
                (
                    "key:ctrl+pgdown",
                    &["Rename", "ctrl+pgdown · File Browser · init.lua:1", "Ctrl+PgDn", "Show Next Tab"][..],
                    "No global shortcut",
                ),
                ("key:G", &["G · File Browser · init.lua:2", "Show Next Tab"][..], "example.other.find"),
                ("key:g", &["example.other.find", "g · example.other · init.lua:3"][..], "Show Next Tab"),
                ("host configuration ", &["Host configuration"][..], "example.other.find"),
                ("com.superlogical.fs.rename", &["Rename", "G · File Browser · init.lua:2"][..], "example.other.find"),
            ] {
                app.update(|cx| {
                    settings
                        .update(cx, |sw, _, cx| {
                            sw.shortcut_filter = query.into();
                            cx.notify();
                        })
                        .unwrap()
                });
                window.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let tree = window.debug_a11y_tree_json().unwrap();
                    for text in expected {
                        assert!(tree.contains(text), "{query}: no {text:?} in {tree}");
                    }
                    assert!(!tree.contains(absent), "{query}: unexpected {absent:?} in {tree}");
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn shortcut_filter_stays_put_and_edits_reset_the_results_scroll() {
    with_test_clipboard_workspace_configured(
        module_path!(),
        "shortcut_filter_stays_put_and_edits_reset_the_results_scroll",
        |child, home| {
            child.env(crate::bounds::BOUNDS_ENV, home.join("bounds.jsonl"));
        },
        |_, app| {
            let page = Page::Section(Section::Shortcuts);
            let settings = app.update(|cx| {
                let path = Settings::settings_path().unwrap();
                let local = path.with_file_name("local.sock").to_str().unwrap().to_owned();
                open_with(
                    page,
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
            let draw = |cx: &mut App| {
                cx.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            let filter_bounds = || {
                let log = std::fs::read_to_string(std::env::var_os(crate::bounds::BOUNDS_ENV).unwrap()).unwrap();
                log.lines()
                    .rev()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                    .find(|control| control["id"] == "shortcut-filter")
                    .expect("filter reports bounds")
            };
            app.update(draw);
            let before = filter_bounds();
            assert!(before["y"].as_i64().is_some_and(|y| y > 0));
            let scroll =
                app.update(|cx| settings.update(cx, |sw, _, _| sw.detail_scroll(ScrollId::Page(page))).unwrap());
            app.update(|cx| {
                cx.update_window(settings.into(), |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: scroll.bounds().center(),
                            delta: ScrollDelta::Pixels(point(px(0.0), -scroll.max_offset().y)),
                            modifiers: Default::default(),
                            touch_phase: TouchPhase::Moved,
                            source: ScrollSource::Pointer,
                        }),
                        cx,
                    );
                })
                .unwrap();
                draw(cx);
            });
            assert!(scroll.offset().y < px(-100.0), "results did not scroll");
            assert_eq!(filter_bounds(), before, "scrolling moved the filter");

            // Whitespace is a real edit but does not shrink the results. GPUI
            // clamping the offset to a shorter list cannot pass this check.
            app.update(|cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        sw.shortcut_filter_input.update(cx, |input, cx| input.replace_all(" ", window, cx));
                    })
                    .unwrap();
            });
            app.update(draw);
            app.update(|cx| assert_eq!(settings.read(cx).unwrap().shortcut_filter, " "));
            assert_eq!(scroll.offset().y, px(0.0), "filter edits must show results from the start");
            assert_eq!(filter_bounds(), before);
        },
    );
}
