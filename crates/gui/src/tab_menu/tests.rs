use super::*;

fn order(list: Items) -> Vec<Item> {
    list.into_iter().flatten().map(|(i, _)| i).collect()
}

#[::core::prelude::v1::test]
fn tab_menu_arrows_skip_separators_and_disabled_rows() {
    let list = items(0, 1, false, false, false, false, false);
    assert_eq!(step(&list, None, true), Some(Item::Rename));
    assert_eq!(step(&list, None, false), Some(Item::Close));
    assert_eq!(step(&list, Some(Item::Rename), true), Some(Item::Mute));
    assert_eq!(step(&list, Some(Item::Unread), true), Some(Item::Close));
    assert_eq!(step(&list, Some(Item::Close), true), Some(Item::Rename));
    assert_eq!(step(&list, Some(Item::Close), false), Some(Item::Unread));
    assert_eq!(step(&list, Some(Item::Rename), false), Some(Item::Close));
    assert_eq!(step(&list, Some(Item::MoveRight), true), Some(Item::Rename));
    assert_eq!(step(&[None, Some((Item::Close, false))], None, true), None);
}

fn fixture_tabs(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let view = serde_json::json!({
        "session_id": "session",
        "active_window_id": "active",
        "windows": [{"window_id": "active"}, {"window_id": "inactive"}],
    });
    assert!(crate::workspace::tests::install_test_switch(ws, "session", view, cx));
}

fn menu_fixture(name: &str, test: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) {
    crate::workspace::tests::with_test_workspace(module_path!(), name, |ws, cx| {
        ws.update(cx, |ws, window, cx| {
            fixture_tabs(ws, cx);
            ws.open_tab_menu("inactive", Place::Sidebar, point(px(50.), px(55.)), window, cx);
            test(ws, window, cx);
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn toolbar_menu_takes_keys_from_a_replaced_tab_or_session_menu() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "toolbar_menu_takes_keys_from_a_replaced_tab_or_session_menu",
        |handle, cx| {
            let at = point(px(60.), px(70.));
            for session in [false, true] {
                handle
                    .update(cx, |ws, window, cx| {
                        fixture_tabs(ws, cx);
                        if session {
                            ws.open_session_menu("session", at, window, cx);
                        } else {
                            ws.open_tab_menu("inactive", Place::Sidebar, at, window, cx);
                        }
                        ws.open_toolbar_menu(at, cx);
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    assert!(window.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx));
                })
                .unwrap();
                handle
                    .update(cx, |ws, _, _| {
                        let menu = ws.surface.menu.as_ref().unwrap();
                        assert_eq!(menu.selected.and_then(|row| menu.pick(row)), Some(Command::NewTab));
                        assert!(!ws.tab_menu_has_keys());
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    assert!(window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx));
                })
                .unwrap();
                handle.update(cx, |ws, _, _| assert!(ws.palette.is_none())).unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn escape_restores_the_filter_but_a_pane_click_does_not() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "escape_restores_the_filter_but_a_pane_click_does_not",
        |handle, cx| {
            let at = point(px(50.), px(55.));
            handle
                .update(cx, |ws, _, cx| {
                    fixture_tabs(ws, cx);
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                })
                .unwrap();
            for escape in [true, false] {
                handle
                    .update(cx, |ws, window, cx| {
                        ws.focus_sidebar_filter(window, cx);
                        assert!(ws.sidebar_filter_focused(window, cx));
                        ws.open_tab_menu("inactive", Place::Sidebar, at, window, cx);
                        assert!(ws.surface.focus.is_focused(window));
                    })
                    .unwrap();
                if escape {
                    cx.update_window(handle.into(), |_, window, cx| {
                        assert!(window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx));
                    })
                    .unwrap();
                } else {
                    handle
                        .update(cx, |ws, window, cx| {
                            let press = MouseDownEvent {
                                button: MouseButton::Left,
                                position: point(px(550.), px(310.)),
                                modifiers: Modifiers::default(),
                                click_count: 1,
                                first_mouse: false,
                            };
                            ws.press_elsewhere(&press, window, cx);
                        })
                        .unwrap();
                }
                handle
                    .update(cx, |ws, window, cx| {
                        assert!(!ws.tab_menu_has_keys());
                        assert_eq!(ws.sidebar_filter_focused(window, cx), escape);
                        assert_eq!(ws.surface.focus.is_focused(window), !escape);
                    })
                    .unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn tab_menu_return_without_a_selection_does_nothing() {
    menu_fixture("tab_menu_return_without_a_selection_does_nothing", |ws, window, cx| {
        ws.tab_menu_key(&Keystroke::parse("enter").unwrap(), false, window, cx);
        let m = ws.tab_menu.as_ref().unwrap();
        assert_eq!(m.selected, None);
        assert!(!m.reveal.closing && !m.confirming);
        assert!(ws.palette.is_none());
    });
}

#[::core::prelude::v1::test]
fn removed_tab_menu_takes_keys_through_redraw_until_dismissed() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "removed_tab_menu_takes_keys_through_redraw_until_dismissed",
        |handle, cx| {
            for (highlight, dismiss) in [(true, "enter"), (false, "enter"), (true, "escape")] {
                let blink = handle
                    .update(cx, |ws, window, cx| {
                        use crate::workspace::tests::{focused_pane_view, install_test_switch};
                        let remaining = focused_pane_view("com.superlogical.terminal.shell");
                        let mut view = remaining.clone();
                        view["windows"].as_array_mut().unwrap().push(serde_json::json!({"window_id": "inactive"}));
                        assert!(install_test_switch(ws, "session", view, cx));
                        ws.open_tab_menu("inactive", Place::Sidebar, point(px(50.), px(55.)), window, cx);
                        if highlight {
                            ws.tab_menu_key(&Keystroke::parse("down").unwrap(), false, window, cx);
                            assert_eq!(ws.tab_menu.as_ref().unwrap().selected, Some(Item::Rename));
                        }
                        ws.on_view(remaining);
                        ws.assert_tab_menu_state(highlight.then_some(Item::Rename), false, false);
                        ws.surface.cursor_blink_gen
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    for key in ["down", "x", dismiss] {
                        assert!(window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
                    }
                })
                .unwrap();
                handle
                    .update(cx, |ws, _, _| {
                        assert_eq!(ws.surface.cursor_blink_gen, blink, "no key reached the pane");
                        assert!(!ws.tab_menu_has_keys());
                        assert!(ws.palette.is_none());
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    assert!(window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx));
                })
                .unwrap();
                handle
                    .update(cx, |ws, _, _| {
                        assert_ne!(ws.surface.cursor_blink_gen, blink, "the next press reaches the pane");
                    })
                    .unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn close_others_row_keeps_its_name_and_asks_nothing() {
    menu_fixture("close_others_row_keeps_its_name_and_asks_nothing", |ws, window, cx| {
        assert_eq!(tab_row(Place::Sidebar, Item::CloseOthers, false).label, "Close Other Tabs");
        assert_eq!(tab_row(Place::Toolbar, Item::CloseOthers, false).label, "Close Other Tabs");
        let rows = ws.tab_menu_rows().unwrap();
        assert!(enabled(&rows.items, Item::CloseOthers));
        ws.run_tab_action("session".into(), "inactive".into(), Item::CloseOthers, window, cx);
        assert!(!ws.tab_menu_has_keys(), "the row runs on the first press");
    });
}

#[::core::prelude::v1::test]
fn close_session_confirmation_first_pointer_frame_keeps_the_danger_foreground() {
    use crate::{
        marks::test_scene::SceneProbe,
        workspace::tests::{test_workspace_child, test_workspace_root},
    };
    let name = "close_session_confirmation_first_pointer_frame_keeps_the_danger_foreground";
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let probe = SceneProbe::default();
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let mut app = probe.app_with_text_system(platform.text_system());
    let handle = app
        .open_window(size(px(900.), px(600.)), |window, cx| {
            gpui_kit::init(cx);
            cx.new(|cx| test_workspace_root(rt.handle(), window, cx))
        })
        .unwrap();
    let danger = handle
        .update(&mut app, |ws, window, cx| {
            fixture_tabs(ws, cx);
            ws.on_view(serde_json::json!({
                "session_id": "session", "active_window_id": null, "windows": []
            }));
            ws.open_session_menu("session", point(px(50.), px(55.)), window, cx);
            for key in ["up", "enter"] {
                ws.tab_menu_key(&Keystroke::parse(key).unwrap(), false, window, cx);
            }
            assert!(ws.tab_menu.as_ref().unwrap().confirming);
            ws.interface_theme().danger
        })
        .unwrap();
    app.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let row = window
            .painted_quads()
            .into_iter()
            .find(|q| {
                q.background.as_solid() == Some(color(danger))
                    && q.bounds.size.height == px(ROW_H).scale(window.scale_factor())
            })
            .unwrap()
            .bounds;
        let position = row.center().map(|p| px(p.0 / window.scale_factor()));
        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }), cx);
        window.draw(cx).clear(cx);
        let scene = probe.capture(window);
        let ink = Theme::on_color(danger);
        assert!(scene.quads.iter().any(|q| q.bounds == row && q.background.as_solid() == Some(color(danger))));
        let glyphs: Vec<_> = scene.glyphs.iter().filter(|g| row.contains(&g.bounds.center())).collect();
        assert!(glyphs.len() >= 18, "expected the icon, confirmation and shortcut");
        assert!(glyphs.iter().all(|g| g.color == ink), "the first hover frame must use the selected foreground");
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn held_return_does_not_confirm_closing_tabs_or_a_session() {
    menu_fixture("held_return_does_not_confirm_closing_tabs_or_a_session", |ws, window, cx| {
        let up = Keystroke::parse("up").unwrap();
        let enter = Keystroke::parse("enter").unwrap();
        ws.tab_menu_key(&up, false, window, cx);
        ws.tab_menu_key(&up, false, window, cx);
        assert_eq!(ws.tab_menu.as_ref().unwrap().selected, Some(Item::CloseOthers));
        ws.tab_menu_key(&enter, true, window, cx);
        assert!(ws.tab_menu_has_keys());
        ws.tab_menu_key(&enter, false, window, cx);
        assert!(!ws.tab_menu_has_keys(), "Close Other Tabs runs on the first press");
        ws.on_view(serde_json::json!({
            "session_id": "session", "active_window_id": null, "windows": []
        }));
        ws.open_session_menu("session", point(px(50.), px(55.)), window, cx);
        ws.tab_menu_key(&up, false, window, cx);
        assert_eq!(ws.tab_menu.as_ref().unwrap().selected, Some(Item::CloseSession));
        ws.tab_menu_key(&enter, false, window, cx);
        assert!(ws.tab_menu.as_ref().unwrap().confirming);
        for _ in 0..3 {
            ws.tab_menu_key(&enter, true, window, cx);
            assert!(ws.tab_menu_has_keys());
        }
        ws.tab_menu_key(&enter, false, window, cx);
        assert!(!ws.tab_menu_has_keys(), "a separate press confirms the action");
    });
}

/// A tab other than the one in front carries the Mac's rows in its
/// order: the name, then muting and marking, then moving, then closing.
const ANOTHER_TAB: [Item; 11] = [
    Item::Rename,
    Item::Mute,
    Item::Unread,
    Item::MoveLeft,
    Item::MoveRight,
    Item::MoveToNewWindow,
    Item::MoveToSession,
    Item::Float,
    Item::MoveIntoCurrent,
    Item::CloseOthers,
    Item::Close,
];

/// Every row of a session's menu, in the Mac's order.
const SESSION: [Item; 5] =
    [Item::NewTab, Item::RenameSession, Item::MoveSessionUp, Item::MoveSessionDown, Item::CloseSession];

/// The tab in front has nothing to move into itself, so it has no such
/// row, as on the Mac.
const CURRENT_TAB: [Item; 10] = [
    Item::Rename,
    Item::Mute,
    Item::Unread,
    Item::MoveLeft,
    Item::MoveRight,
    Item::MoveToNewWindow,
    Item::MoveToSession,
    Item::Float,
    Item::CloseOthers,
    Item::Close,
];

#[::core::prelude::v1::test]
fn a_tabs_menu_is_in_the_macs_order() {
    for (index, count, into_current, expected) in [
        (1, 3, true, ANOTHER_TAB.as_slice()),
        (0, 1, false, CURRENT_TAB.as_slice()),
        (0, 3, true, ANOTHER_TAB.as_slice()),
    ] {
        assert_eq!(
            order(items(index, count, false, into_current, count > 1, count > 1, count > 1)),
            expected,
            "{index} of {count}"
        );
    }
    let separators = items(1, 3, false, true, true, true, true).into_iter().filter(Option::is_none).count();
    assert_eq!(separators, 3, "one between each group");
}

#[::core::prelude::v1::test]
fn the_sidebar_says_up_and_down_and_the_toolbar_left_and_right() {
    let label = |place, item| tab_row(place, item, false).label;
    assert_eq!(label(Place::Sidebar, Item::MoveLeft), "Move Tab Up");
    assert_eq!(label(Place::Sidebar, Item::MoveRight), "Move Tab Down");
    assert_eq!(label(Place::Toolbar, Item::MoveLeft), "Move Tab Left");
    assert_eq!(label(Place::Toolbar, Item::MoveRight), "Move Tab Right");
    for item in ANOTHER_TAB.into_iter().filter(|i| !matches!(i, Item::MoveLeft | Item::MoveRight)) {
        assert_eq!(label(Place::Sidebar, item), label(Place::Toolbar, item), "{item:?} is named the same");
    }
}

#[::core::prelude::v1::test]
fn every_row_says_what_it_does_with_an_icon() {
    let icon = |place, item, muted| tab_row(place, item, muted).icon;
    assert_eq!(icon(Place::Sidebar, Item::Rename, false), IconName::Pencil);
    assert_eq!(icon(Place::Sidebar, Item::MoveIntoCurrent, false), IconName::SquareSplitHorizontal);
    assert_eq!(icon(Place::Sidebar, Item::Mute, false), IconName::VolumeOff);
    assert_eq!(icon(Place::Sidebar, Item::Mute, true), IconName::Bell, "its row unmutes, so it rings");
    assert_eq!(icon(Place::Toolbar, Item::Close, false), IconName::X);
    let session = |item| session_row(item, false).icon;
    assert_eq!(session(Item::NewTab), IconName::Plus);
    assert_eq!(session(Item::RenameSession), IconName::Pencil);
    assert_eq!(session(Item::MoveSessionUp), IconName::SquareArrowUp);
    assert_eq!(session(Item::MoveSessionDown), IconName::SquareArrowDown);
    assert_eq!(session(Item::CloseSession), IconName::X);
    let label = |item| session_row(item, false).label;
    assert_eq!(label(Item::NewTab), "New Tab in Session");
    assert_eq!(label(Item::MoveSessionUp), "Move Session Up");
    assert_eq!(label(Item::MoveSessionDown), "Move Session Down");
}

/// The asset source bundles only the icons `icons.rs` lists, so a name
/// outside that list draws nothing at all.
fn bundled(name: IconName) {
    use gpui_kit::AssetSource;
    assert!(crate::icons::AppIcons.load(&name.path()).unwrap().is_some(), "{name:?} is not bundled");
}

#[::core::prelude::v1::test]
fn every_menu_row_icon_is_bundled() {
    for item in ANOTHER_TAB.into_iter().chain(CURRENT_TAB).chain([Item::Read]) {
        for muted in [false, true] {
            bundled(tab_row(Place::Sidebar, item, muted).icon);
        }
    }
    for item in SESSION {
        bundled(session_row(item, false).icon);
    }
}

#[::core::prelude::v1::test]
fn only_the_shown_sessions_menu_carries_keys() {
    let keys = crate::keybind::Keymap::default();
    assert_eq!(tab_hint(true, Item::Unread, &keys).as_deref(), Some("Ctrl+Alt+Shift+U"));
    assert_eq!(tab_hint(true, Item::MoveIntoCurrent, &keys), None, "no key names a tab");
    for item in ANOTHER_TAB {
        assert_eq!(tab_hint(false, item, &keys), None, "{item:?} in another session");
    }
}

#[::core::prelude::v1::test]
fn moves_are_offered_only_where_the_tab_can_go() {
    let enabled =
        |i, n| -> Vec<(Item, bool)> { items(i, n, false, true, n > 1, n > 1, n > 1).into_iter().flatten().collect() };
    assert_eq!(
        enabled(0, 1),
        [
            (Item::Rename, true),
            (Item::Mute, true),
            (Item::Unread, true),
            (Item::MoveLeft, false),
            (Item::MoveRight, false),
            (Item::MoveToNewWindow, false),
            (Item::MoveToSession, false),
            (Item::Float, false),
            (Item::MoveIntoCurrent, true),
            (Item::CloseOthers, false),
            (Item::Close, true),
        ]
    );
    let middle = enabled(1, 3);
    assert!(middle.contains(&(Item::MoveLeft, true)) && middle.contains(&(Item::MoveRight, true)));
    assert!(middle.contains(&(Item::MoveToNewWindow, true)));
    assert!(enabled(2, 3).contains(&(Item::MoveRight, false)));
    assert!(items(0, 3, false, true, false, true, true).contains(&Some((Item::MoveToNewWindow, false))));
    assert!(items(0, 3, false, true, true, false, true).contains(&Some((Item::MoveToSession, false))));
    assert!(items(0, 3, false, true, true, true, false).contains(&Some((Item::Float, false))));
}

/// The third row reads Mark as Read on a tab with a done or unread mark,
/// and choosing it clears the mark; an idle tab keeps Mark as Unread.
#[::core::prelude::v1::test]
fn the_mark_row_reads_mark_as_read_on_a_marked_tab() {
    let item = |marked| {
        items(0, 1, marked, false, false, false, false)
            .into_iter()
            .flatten()
            .find(|(i, _)| matches!(i, Item::Unread | Item::Read))
    };
    assert_eq!(item(false), Some((Item::Unread, true)));
    assert_eq!(item(true), Some((Item::Read, true)), "toggles, so it stays available");
    assert_eq!(tab_row(Place::Toolbar, Item::Read, false).label, "Mark as Read");
    assert_eq!(tab_row(Place::Toolbar, Item::Unread, false).label, "Mark as Unread");
    let other =
        |marked| other_items(marked).into_iter().flatten().find(|(i, _)| matches!(i, Item::Unread | Item::Read));
    assert_eq!(other(false), Some((Item::Unread, true)));
    assert_eq!(other(true), Some((Item::Read, true)));
}

#[::core::prelude::v1::test]
fn the_key_names_both_read_and_unread_rows() {
    let keys = crate::keybind::Keymap::default();
    let unread = tab_hint(true, Item::Unread, &keys);
    assert_eq!(unread, tab_hint(true, Item::Read, &keys), "the same key toggles both ways");
    assert_eq!(unread.as_deref(), Some("Ctrl+Alt+Shift+U"));
}

#[::core::prelude::v1::test]
fn transferring_a_tab_uses_the_negotiated_revision_and_exact_target() {
    let view = serde_json::json!({
        "session_id": "shown",
        "active_window_id": "tab-a",
        "windows": [{"window_id": "tab-a"}, {"window_id": "tab-b"}],
    });
    let view = SessionView::of(&view);
    let transfer = |revision, tab| transfer_tab(revision, "shown", view, tab);
    assert_eq!(transfer(None, None), Err(TabMoveUnavailable::Disconnected));
    for revision in [9, 19, 21] {
        assert_eq!(transfer(Some(revision), None), Err(TabMoveUnavailable::RequiresRevision));
        assert_eq!(transfer(Some(revision), Some("tab-b")), Err(TabMoveUnavailable::RequiresRevision));
    }
    assert_eq!(transfer(Some(22), None), Err(TabMoveUnavailable::NoTab));
    assert_eq!(transfer(Some(22), Some("tab-a")), Ok("tab-a"));
    assert_eq!(transfer(Some(24), Some("tab-b")), Ok("tab-b"));
    assert_eq!(transfer(Some(24), Some("gone")), Err(TabMoveUnavailable::NoTab));
    assert_eq!(transfer_tab(Some(24), "other", view, Some("tab-b")), Err(TabMoveUnavailable::NoTab));
}

#[::core::prelude::v1::test]
fn a_sole_tab_or_a_stale_or_missing_active_tab_cannot_move() {
    let view = serde_json::json!({
        "session_id": "shown",
        "active_window_id": "only-tab",
        "windows": [{"window_id": "only-tab"}],
    });
    let transfer = |view, tab| transfer_tab(Some(22), "shown", SessionView::of(view), tab);
    assert_eq!(transfer(&view, Some("only-tab")), Err(TabMoveUnavailable::OnlyTab));
    assert_eq!(
        transfer_tab(Some(22), "shown", SessionView::of(&view), Some("only-tab")),
        Err(TabMoveUnavailable::OnlyTab)
    );
    let mut stale = view.clone();
    stale["windows"].as_array_mut().unwrap().push(serde_json::json!({"window_id": "second-tab"}));
    stale["active_window_id"] = serde_json::json!("gone");
    assert_eq!(transfer(&stale, Some("gone")), Err(TabMoveUnavailable::NoTab));
    assert_eq!(transfer_tab(Some(22), "shown", SessionView::of(&stale), Some("only-tab")), Ok("only-tab"));
    assert_eq!(
        transfer(&serde_json::json!({"session_id": "shown", "windows": []}), None),
        Err(TabMoveUnavailable::NoTab)
    );
}

#[::core::prelude::v1::test]
fn other_session_menu_targets_its_session_and_tab() {
    assert_eq!(
        other_items(false).into_iter().flatten().map(|(i, _)| i).collect::<Vec<_>>(),
        [Item::Go, Item::Mute, Item::Unread, Item::Close]
    );
    let view = serde_json::json!({"session_id": "other", "windows": [{"window_id": "tab-b"}]});
    for item in [Item::Go, Item::Mute, Item::Unread, Item::Read] {
        assert_eq!(
            OtherTarget::checked("other".into(), "tab-b".into(), item, &view),
            Some(OtherTarget { session: "other".into(), window: "tab-b".into(), item })
        );
        assert_eq!(OtherTarget::checked("shown".into(), "tab-b".into(), item, &view), None);
        assert_eq!(OtherTarget::checked("other".into(), "gone".into(), item, &view), None);
    }
}

/// The Mac's session menu: a new tab and a new name, the two moves, close.
#[::core::prelude::v1::test]
fn a_session_rows_menu_is_in_the_macs_order() {
    for at in [None, Some(0), Some(1), Some(2)] {
        assert_eq!(
            order(session_items(true, at, 3)),
            [Item::NewTab, Item::RenameSession, Item::MoveSessionUp, Item::MoveSessionDown, Item::CloseSession],
            "{at:?} of 3"
        );
    }
    let separators = session_items(true, Some(1), 3).into_iter().filter(Option::is_none).count();
    assert_eq!(separators, 2, "one after the names, one before closing");
}

#[::core::prelude::v1::test]
fn a_session_rows_menu_acts_on_that_session() {
    let step = |item| session_step("other", item, false, true, true);
    assert_eq!(step(Item::NewTab), Some(SessionStep::NewTab("other".into())));
    assert_eq!(step(Item::RenameSession), Some(SessionStep::Rename("other".into())));
    assert_eq!(step(Item::MoveSessionUp), Some(SessionStep::Move("other".into(), false)));
    assert_eq!(step(Item::MoveSessionDown), Some(SessionStep::Move("other".into(), true)));
    assert_eq!(step(Item::Close), None, "a tab's item on a session's menu");
    // A listed host's rows are read-only here, so nothing acts on them
    // but a new tab.
    for item in [Item::RenameSession, Item::MoveSessionUp, Item::MoveSessionDown, Item::CloseSession] {
        assert_eq!(session_step("other", item, false, true, false), None, "{item:?}");
    }
    assert_eq!(session_step("other", Item::NewTab, false, true, false), Some(SessionStep::NewTab("other".into())));
}

#[::core::prelude::v1::test]
fn moves_are_offered_only_where_the_session_can_go() {
    let moves = |movable, at: Option<usize>, count| -> Vec<(Item, bool)> {
        session_items(movable, at, count)
            .into_iter()
            .flatten()
            .filter(|(i, _)| matches!(i, Item::MoveSessionUp | Item::MoveSessionDown))
            .collect()
    };
    assert_eq!(moves(true, Some(0), 3), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, true)]);
    assert_eq!(moves(true, Some(1), 3), [(Item::MoveSessionUp, true), (Item::MoveSessionDown, true)]);
    assert_eq!(moves(true, Some(2), 3), [(Item::MoveSessionUp, true), (Item::MoveSessionDown, false)]);
    assert_eq!(moves(true, Some(0), 1), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, false)]);
    assert_eq!(moves(true, None, 3), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, false)]);
    assert_eq!(moves(false, Some(1), 3), [(Item::MoveSessionUp, false), (Item::MoveSessionDown, false)]);
}

#[::core::prelude::v1::test]
fn a_session_on_another_host_offers_only_a_new_tab() {
    let enabled: Vec<(Item, bool)> = session_items(false, Some(1), 3).into_iter().flatten().collect();
    assert_eq!(
        enabled,
        [
            (Item::NewTab, true),
            (Item::RenameSession, false),
            (Item::MoveSessionUp, false),
            (Item::MoveSessionDown, false),
            (Item::CloseSession, false),
        ]
    );
}

#[::core::prelude::v1::test]
fn closing_a_session_from_its_menu_asks_only_when_needed() {
    let step = |confirming, tabs| {
        let ask = crate::closing::needs_session_confirmation(tabs);
        session_step("other", Item::CloseSession, confirming, ask, true)
    };
    assert_eq!(step(false, Some(3)), Some(SessionStep::Close("other".into())));
    assert_eq!(step(false, Some(0)), Some(SessionStep::Ask));
    assert_eq!(step(true, Some(0)), Some(SessionStep::Close("other".into())));
    assert_eq!(step(false, None), Some(SessionStep::Ask), "an unknown session may already be empty");
    assert_eq!(session_row(Item::CloseSession, true).label, "Discard Held Panes & Close?");
}

#[::core::prelude::v1::test]
fn a_menu_is_as_wide_as_its_widest_row_and_keeps_its_shortcut() {
    // A stand-in shaper, 0.6 of the size per character, so widths can be checked by hand.
    let mut shape = |text: &str, size: f32| text.chars().count() as f32 * 0.6 * size;
    let viewport = size(px(1200.0), px(800.0));
    let mut unread = tab_row(Place::Toolbar, Item::Unread, false);
    unread.hint = Some("Ctrl+Alt+Shift+U".to_owned());
    let width = menu_width(&[unread.clone()], false, viewport, &mut shape);
    assert!(width > WIDTH, "the shortcut widens the card past the minimum");
    assert!(width >= row_width(&unread, &mut shape), "neither the label nor the shortcut is cut off");
    let short = [RowText { label: "Close Tab".to_owned(), icon: IconName::X, hint: None, reason: None }];
    assert_eq!(menu_width(&short, false, viewport, &mut shape), WIDTH);
}

#[::core::prelude::v1::test]
fn the_menu_stays_inside_the_window() {
    let vp = size(px(800.0), px(600.0));
    let menu = size(px(WIDTH), px(160.0));
    assert_eq!(menu_origin(point(px(100.0), px(40.0)), menu, vp), point(px(100.0), px(40.0)));
    let corner = menu_origin(point(px(790.0), px(590.0)), menu, vp);
    assert_eq!(corner, point(px(800.0 - WIDTH - EDGE), px(590.0 - 160.0)));
    // From a tab along the bottom, it opens upward and stays clear of the pointer.
    let up = menu_origin(point(px(100.0), px(580.0)), menu, vp);
    assert_eq!(up.y + menu.height, px(580.0));
}
