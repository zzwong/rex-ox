use gpui_kit::{
    Bounds, Keystroke, Modifiers, MouseButton, Pixels, ScrollDelta, ScrollEvent, ScrollHandle, Styled,
    VisualTestContext, WindowHandle, point, px, size,
};
use serde_json::json;

use super::{
    Command, DETAIL_TEXT, Grouping, Keymap, Line, ROW_H, ROW_PAD_X, Record, Scale, State, TEXT, TITLE_H,
    activity_shortcut, clamp_selection, program_label, visible_activity,
};
use crate::{
    actions::ClientActions,
    activity::Activity,
    scrollbar_style,
    server_keymap::ServerKeymap,
    settings::{Settings, SidebarTextSize, ToolbarLayout},
    theme::{Theme, color},
    workspace::{
        Workspace,
        tests::{focused_pane_view, show_test_session, show_test_snapshot, with_test_native_input_workspace},
    },
};

#[::core::prelude::v1::test]
fn activity_empty_text_has_contrast_in_every_built_in_theme() {
    let hex = |ink: gpui_kit::Hsla| {
        let ink = ink.to_rgb();
        let channel = |c: f32| (c * 255.0).round() as u32;
        (channel(ink.r) << 16) | (channel(ink.g) << 8) | channel(ink.b)
    };
    let mut weak = Vec::new();
    for theme in crate::themes::built_in() {
        for tint in [false, true] {
            let theme = theme.for_interface(tint, theme.dark);
            let mut card = crate::popover::card(&theme, 1.0);
            let ground = card.style().background.as_ref().unwrap().color().unwrap().as_solid().unwrap();
            let ink = super::empty_row(super::EMPTY, &theme).text_style().color.unwrap();
            let ratio = crate::themes::contrast_ratio(hex(ink), hex(ground));
            if ratio < 4.5 {
                weak.push(format!("{}: {ratio:.2}", theme.name));
            }
        }
    }
    assert!(weak.is_empty(), "{} themes below 4.5:1: {}", weak.len(), weak.join(", "));
}

fn load_programs(ws: &mut Workspace, count: usize) {
    let records =
        (0..count).map(|i| json!({"id": format!("lab-build-{i:02}"), "state": "working"})).collect::<Vec<_>>();
    ws.activity.load("lab-alpha", "b1", &json!({"records": records}));
}

#[::core::prelude::v1::test]
fn sidebar_activity_keeps_its_program_when_reports_reorder() {
    let name = "sidebar_activity_keeps_its_program_when_reports_reorder";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(760.0), px(564.0)));
        let press = |cx: &mut VisualTestContext, key: &'static str| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
            });
        };
        for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.toolbar_layout = layout;
                    show_test_session(ws, "lab-alpha");
                    show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                    load_programs(ws, 16);
                    ws.sidebar_state.set_filter_query("Lab".into());
                    ws.open_sidebar_activity(window, cx);
                })
                .unwrap();
            press(cx, "up");
            let target = workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.activity_focus.is_focused(window));
                    let list = &ws.sidebar_activity.scroll;
                    assert!(list.bounds().size.height > px(100.0));
                    assert!(ws.sidebar_scroll.bounds().bottom() <= list.bounds().top());
                    assert!(list.offset().y < px(0.0));
                    let last = ws.flat_lines(cx).pop().unwrap();
                    assert!(ws.sidebar_activity.selected(&last));
                    let mut records: Vec<_> =
                        (0..16).map(|i| json!({"id":format!("lab-build-{i:02}"),"state":"working"})).collect();
                    records.iter_mut().find(|r| r["id"] == last.id).unwrap()["state"] = json!("blocked");
                    ws.activity.load("lab-alpha", "b1", &json!({"records":records}));
                    cx.notify();
                    last
                })
                .unwrap();
            workspace
                .update(cx, |ws, _, cx| {
                    let first = ws.flat_lines(cx).remove(0);
                    assert_eq!(first.id, target.id);
                    assert!(ws.sidebar_activity.selected(&first));
                    assert!(ws.sidebar_activity.scroll.offset().y >= px(-30.0));
                    assert_eq!(ws.sidebar_state.filter_query(), "Lab");
                })
                .unwrap();
            press(cx, "ctrl-shift-p");
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.palette.is_some());
                    assert!(ws.activity_sidebar);
                    ws.dismiss_palette(window, cx);
                    ws.view_activity(window, cx);
                })
                .unwrap();
            press(cx, "ctrl-enter");
            assert!(workspace.update(cx, |ws, _, _| ws.activity_fills_sidebar()).unwrap());
            press(cx, "ctrl-enter");
            press(cx, "escape");
            workspace
                .update(cx, |ws, window, _| {
                    assert!(!ws.activity_open());
                    assert!(ws.surface.focus.is_focused(window));
                    assert_eq!(ws.sidebar_state.filter_query(), "Lab");
                })
                .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn sidebar_activity_rows_keep_their_full_width_when_the_list_overflows_and_scrolls() {
    let name = "sidebar_activity_rows_keep_their_full_width_when_the_list_overflows_and_scrolls";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(564.0)));
        for (layout, left, right) in [(ToolbarLayout::Left, 12.0, 0.0), (ToolbarLayout::Right, 0.0, 12.0)] {
            let mut fitting = None;
            for count in [1, 16] {
                let theme = workspace
                    .update(cx, |ws, window, cx| {
                        ws.motion = crate::motion::Style::Off;
                        ws.settings.toolbar_layout = layout;
                        show_test_session(ws, "lab-alpha");
                        show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                        load_programs(ws, count);
                        ws.open_sidebar_activity(window, cx);
                        // A focused list scrolls to keep its selection in view.
                        ws.surface.focus.focus(window, cx);
                        ws.interface_theme()
                    })
                    .unwrap();
                let near = |a: Pixels, b: Pixels, what: &str| {
                    assert!((a - b).abs() < px(0.5), "{layout:?}, {count} programs, {what}: {a:?} vs {b:?}")
                };
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let thumb = popover_thumb(cx, &theme);
                assert!(thumb.is_none(), "{layout:?}, {count} programs: the bar hides at rest");
                // The first draw replaces the handle when the list changes hosts.
                let scroll = workspace.update(cx, |ws, _, _| ws.sidebar_activity.scroll.clone()).unwrap();
                let overflows = count == 16;
                assert_eq!(scroll.max_offset().y > px(0.0), overflows, "{layout:?}, {count} programs");
                // The group's heading is the first item.
                let first_row = || scroll.bounds_for_item(1).expect("the first program's row");
                let (viewport, at_rest) = (scroll.bounds(), first_row());
                near(at_rest.left(), viewport.left() + px(left), "row start");
                near(at_rest.right(), viewport.right() - px(right), "row end");
                let fit: Bounds<Pixels> = *fitting.get_or_insert(at_rest);
                near(at_rest.left(), fit.left(), "start against a fitting list");
                near(at_rest.right(), fit.right(), "end against a fitting list");
                if overflows {
                    cx.simulate_event(ScrollEvent {
                        position: viewport.center(),
                        delta: ScrollDelta::Pixels(point(px(0.0), px(-20.0))),
                        ..Default::default()
                    });
                    let thumb = popover_thumb(cx, &theme).expect("scrolling shows the bar");
                    assert!(scroll.offset().y < px(0.0));
                    near(first_row().left(), at_rest.left(), "start while scrolling");
                    near(first_row().right(), at_rest.right(), "end while scrolling");
                    assert!(thumb.left() >= at_rest.right() - px(ROW_PAD_X), "{layout:?}: {thumb:?} over the text");
                    scroll.set_offset(point(px(0.0), px(0.0)));
                }
            }
        }
    });
}

fn open_popover(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> (ScrollHandle, Theme) {
    cx.simulate_window_resize(workspace.into(), size(px(800.0), px(400.0)));
    workspace
        .update(cx, |ws, window, cx| {
            ws.settings.toolbar_layout = ToolbarLayout::Above;
            show_test_session(ws, "lab-alpha");
            show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
            load_programs(ws, 32);
            ws.open_activity(window, cx);
            (ws.activity_panel.as_ref().unwrap().scroll.clone(), ws.interface_theme())
        })
        .unwrap()
}

/// Moves the pointer onto the list's right edge, which reveals its bar.
fn reveal(scroll: &ScrollHandle, cx: &mut VisualTestContext) {
    let bounds = scroll.bounds();
    cx.simulate_mouse_move(point(bounds.right() - px(2.0), bounds.center().y), None, Default::default());
}

fn popover_thumb(cx: &mut VisualTestContext, theme: &Theme) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .find(|q| {
                q.bounds.size.width == scrollbar_style::WIDTH.scale(scale)
                    && q.background.as_solid() == Some(scrollbar_style::thumb_color(theme))
            })
            .map(|q| q.bounds.map(|p| px(p.0 / scale)))
    })
}

#[::core::prelude::v1::test]
fn activity_popover_exposes_the_highlight_while_the_filter_keeps_focus() {
    let name = "activity_popover_exposes_the_highlight_while_the_filter_keeps_focus";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_accessibility_activation();
        let check = |cx: &mut VisualTestContext, selected: &[bool]| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                let nodes = tree["nodes"].as_object().unwrap();
                assert_eq!(nodes[tree["gpui_focus"].as_str().unwrap()]["aria"]["label"], "Filter Activity");
                let mut aria = nodes.values().map(|node| &node["aria"]);
                assert!(aria.clone().all(|node| !node.to_string().contains("private-message")));
                assert_eq!(
                    aria.any(|node| node["role"] == "Status" && node["label"] == "No matching activity"),
                    selected.is_empty()
                );
                let list = nodes
                    .values()
                    .find(|node| node["aria"]["role"] == "ListBox" && node["aria"]["label"] == "Activity")
                    .unwrap();
                let options = list["children"].as_array().map_or(&[][..], Vec::as_slice);
                assert_eq!(options.len(), selected.len());
                for (id, selected) in options.iter().zip(selected) {
                    let row = &nodes[id.as_str().unwrap()]["aria"];
                    assert_eq!(row["role"], "ListBoxOption");
                    assert_eq!(row["label"], "Build · Working");
                    assert_eq!(row["selected"], *selected);
                }
            });
        };
        for layout in [ToolbarLayout::Above, ToolbarLayout::Below] {
            let filter = workspace
                .update(cx, |ws, window, cx| {
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.toolbar_layout = layout;
                    show_test_session(ws, "lab-alpha");
                    let mut view = focused_pane_view("com.superlogical.terminal.shell");
                    view["windows"][0]["label"] = json!("Build");
                    show_test_snapshot(ws, view);
                    ws.activity.load(
                        "lab-alpha",
                        "b1",
                        &json!({"records": [
                            {"id":"compile", "state":"working", "msg":"private-message"},
                            {"id":"lint", "state":"working"},
                        ]}),
                    );
                    ws.open_activity(window, cx);
                    ws.activity_panel.as_ref().unwrap().filter.clone()
                })
                .unwrap();
            check(cx, &[true, false]);
            cx.simulate_keystrokes("down");
            check(cx, &[false, true]);
            cx.simulate_keystrokes("up");
            check(cx, &[true, false]);
            cx.update(|window, cx| filter.update(cx, |i, cx| i.set_value("lint", window, cx)));
            check(cx, &[true]);
            cx.update(|window, cx| filter.update(cx, |i, cx| i.set_value("missing", window, cx)));
            cx.simulate_keystrokes("down enter");
            check(cx, &[]);
            cx.simulate_keystrokes("escape");
            assert!(workspace.update(cx, |ws, window, _| ws.surface.focus.is_focused(window)).unwrap());
        }
    });
}

#[::core::prelude::v1::test]
fn activity_without_a_loaded_tab_does_not_offer_click() {
    let name = "activity_without_a_loaded_tab_does_not_offer_click";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_accessibility_activation();
        workspace
            .update(cx, |ws, window, cx| {
                ws.motion = crate::motion::Style::Off;
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                show_test_session(ws, "lab-alpha");
                ws.activity.load("lab-beta", "remote", &json!({"records":[{"app":"Build","state":"working"}]}));
                ws.open_activity(window, cx);
            })
            .unwrap();
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
            let row = tree["nodes"]
                .as_object()
                .unwrap()
                .values()
                .map(|node| &node["aria"])
                .find(|node| node["role"] == "ListBoxOption" && node["label"] == "Build · Working")
                .unwrap();
            assert_eq!(row["selected"], true);
            assert!(row["on_action"].is_null());
        });
    });
}

#[::core::prelude::v1::test]
fn activity_keys_reveal_the_selection_without_undoing_manual_scroll() {
    let name = "activity_keys_reveal_the_selection_without_undoing_manual_scroll";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let (scroll, _) = open_popover(workspace, cx);
        let press = |cx: &mut VisualTestContext, key: &'static str| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
            });
        };
        let selected = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, _, _| ws.activity_panel.as_ref().unwrap().selected).unwrap()
        };
        let last_visible = || {
            let last = scroll.bounds_for_item(33).unwrap();
            assert!(last.bottom() + scroll.offset().y <= scroll.bounds().bottom());
            assert!(last.top() + scroll.offset().y >= scroll.bounds().top());
        };
        press(cx, "up");
        assert_eq!(selected(cx), 31);
        last_visible();
        cx.simulate_window_resize(workspace.into(), size(px(800.0), px(320.0)));
        last_visible();
        press(cx, "down");
        assert_eq!(selected(cx), 0);
        assert_eq!(scroll.offset().y, px(0.0));
        scroll.set_offset(point(px(0.0), px(-180.0)));
        cx.simulate_window_resize(workspace.into(), size(px(800.0), px(300.0)));
        assert_eq!(scroll.offset().y, px(-180.0));
        press(cx, "down");
        assert_eq!(selected(cx), 1);
        assert!(scroll.offset().y > px(-100.0));
    });
}

#[::core::prelude::v1::test]
fn activity_popover_shows_a_scrollbar_only_for_overflow() {
    let name = "activity_popover_shows_a_scrollbar_only_for_overflow";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let (scroll, theme) = open_popover(workspace, cx);
        assert!(popover_thumb(cx, &theme).is_none(), "the bar hides at rest");
        reveal(&scroll, cx);
        assert!(popover_thumb(cx, &theme).is_some());
        assert!(scroll.max_offset().y > px(0.0));
        workspace
            .update(cx, |ws, _, cx| {
                load_programs(ws, 1);
                cx.notify();
            })
            .unwrap();
        assert!(popover_thumb(cx, &theme).is_none());
        assert_eq!(scroll.max_offset().y, px(0.0));
        assert!(workspace.update(cx, |ws, _, _| ws.activity_open()).unwrap());
    });
}

#[::core::prelude::v1::test]
fn activity_popover_highlight_edge_clicks_and_adjacent_track_drags() {
    let name = "activity_popover_highlight_edge_clicks_and_adjacent_track_drags";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let (scroll, theme) = open_popover(workspace, cx);
        let highlight = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.bounds.size.width > px(250.0).scale(scale) && q.background.as_solid() == Some(color(theme.accent))
                })
                .expect("selected Activity row paints a highlight")
                .bounds
                .map(|p| px(p.0 / scale))
        });
        let edge = point(highlight.right() - px(1.0), highlight.center().y);
        // A pointer on the track would reveal the bar, which then takes the press.
        cx.simulate_mouse_move(edge, None, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_down(edge, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(edge, MouseButton::Left, Default::default());
        assert!(
            !workspace.update(cx, |ws, _, _| ws.activity_open()).unwrap(),
            "clicking one pixel inside the painted edge activates the row"
        );
        assert_eq!(scroll.offset().y, px(0.0), "the click must not jump the list");

        let scroll = workspace
            .update(cx, |ws, window, cx| {
                ws.open_activity(window, cx);
                ws.activity_panel.as_ref().unwrap().scroll.clone()
            })
            .unwrap();
        reveal(&scroll, cx);
        let thumb = popover_thumb(cx, &theme).expect("overflowing Activity needs a thumb");
        assert!(highlight.right() <= scroll.bounds().right() - crate::scrollbars::TRACK_WIDTH);
        let from = thumb.center();
        let to = from + point(px(0.0), px(64.0));
        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
        assert_eq!(scroll.offset().y, px(0.0), "grabbing the thumb must not jump the list");
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        assert!(scroll.offset().y < px(0.0));
        assert!(workspace.update(cx, |ws, _, _| ws.activity_open()).unwrap());
    });
}

#[test]
fn enter_bound_to_a_list_row_action_moves_the_filter_highlight_without_accepting() {
    let name = "enter_bound_to_a_list_row_action_moves_the_filter_highlight_without_accepting";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.update(|_, cx| crate::workspace::bind_keys(cx));
        open_popover(workspace, cx);
        let start = workspace
            .update(cx, |ws, window, cx| {
                let map = ServerKeymap::parse(&json!({"bindings": [
                    {"keys": ["enter"], "action": "client.list.next"},
                ]}));
                ws.keys = Keymap::from_server(&map, &ws.actions);
                let panel = ws.activity_panel.as_ref().unwrap();
                assert!(
                    gpui_kit::Focusable::focus_handle(panel.filter.read(cx), cx).is_focused(window),
                    "the filter has focus"
                );
                panel.selected
            })
            .unwrap();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
        });
        workspace
            .update(cx, |ws, _, _| {
                let panel = ws.activity_panel.as_ref().filter(|p| !p.reveal.closing);
                let panel = panel.expect("Enter moved the highlight instead of opening the row");
                assert_eq!(panel.selected, start + 1);
            })
            .unwrap();
    });
}

#[test]
fn tab_shortcuts_move_the_activity_highlight_without_leaving_the_filter() {
    let name = "tab_shortcuts_move_the_activity_highlight_without_leaving_the_filter";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.update(|_, cx| crate::workspace::bind_keys(cx));
        open_popover(workspace, cx);
        let press = |cx: &mut VisualTestContext, key: &'static str, expected| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
            });
            workspace
                .update(cx, |ws, window, cx| {
                    let panel = ws.activity_panel.as_ref().filter(|p| !p.reveal.closing).unwrap();
                    assert!(gpui_kit::Focusable::focus_handle(panel.filter.read(cx), cx).is_focused(window));
                    assert_eq!(panel.selected, expected, "{key}");
                })
                .unwrap();
        };
        press(cx, "ctrl-pagedown", 1);
        press(cx, "ctrl-pageup", 0);
        workspace
            .update(cx, |ws, _, _| {
                let map = ServerKeymap::parse(&json!({"bindings": [
                    {"keys": ["enter"], "action": "client.tab.next"},
                    {"keys": ["f6"], "action": "client.tab.previous"},
                    {"keys": ["ctrl+pagedown", "x"], "action": "pane.zoom"}
                ]}));
                ws.keys = Keymap::from_server(&map, &ws.actions);
            })
            .unwrap();
        press(cx, "enter", 1);
        press(cx, "ctrl-pagedown", 1);
        press(cx, "f6", 0);
    });
}

#[test]
fn activity_uses_the_winning_shortcut_and_respects_each_surface() {
    let map = ServerKeymap::parse(&json!({"bindings": [
        {"keys": ["ctrl+[KeyY]"], "action": "client.palette.toggle"},
        {"keys": ["ctrl+z"], "action": "session.switch"},
        {"keys": ["ctrl+n"], "action": "client.tab.new"},
        {"keys": ["ctrl+[KeyD]"], "action": "client.notice.dismiss"},
        {"keys": ["ctrl+[KeyO]"], "action": "client.sidebar.activity.toggle"}
    ]}));
    let keys = Keymap::from_server(&map, &ClientActions::new());
    let stroke = |key: &str| Keystroke {
        modifiers: Modifiers { control: true, ..Modifiers::default() },
        key: key.into(),
        key_char: None,
    };
    let german_z = Some(crate::keys::test_physical("key_y", false, Some('z')));
    for filter_focused in [true, false] {
        assert_eq!(activity_shortcut(&stroke("z"), german_z, &keys, filter_focused), Some(Command::OpenPalette));
        assert_eq!(activity_shortcut(&stroke("z"), None, &keys, filter_focused), Some(Command::OpenSessions));
        assert_eq!(activity_shortcut(&stroke("y"), None, &keys, filter_focused), None);
        assert_eq!(activity_shortcut(&stroke("n"), None, &keys, filter_focused), None);
    }
    for (name, cmd) in [("key_d", Command::DismissNotice), ("key_o", Command::ShowActivity)] {
        let physical = Some(crate::keys::test_physical(name, false, Some('x')));
        assert_eq!(activity_shortcut(&stroke("x"), physical, &keys, true), Some(cmd));
        assert_eq!(activity_shortcut(&stroke("x"), physical, &keys, false), None);
    }
}

#[test]
fn status_masters_filter_before_search_and_grouping_without_creating_idle_rows() {
    let mut activity = Activity::default();
    activity.load(
        "s",
        "b",
        &json!({"records": [
            {"id": "work", "state": "working"}, {"id": "wait", "state": "blocked"},
            {"id": "err", "state": "error"}, {"id": "done", "state": "done"},
            {"id": "idle", "state": "idle"}
        ]}),
    );
    let mut settings = Settings { include_idle_processes: false, ..Settings::default() };
    settings.blocked_rule.enabled = false;
    settings.done_rule.enabled = false;
    settings.working_rule.tabs = false;
    let visible = |settings: &Settings| {
        visible_activity(&activity, settings, |e| {
            assert!(!matches!(e.id, "wait" | "done"), "hidden records never reach the query");
            e.id != "err"
        })
        .into_iter()
        .map(|(state, entries)| (state, entries[0].id))
        .collect::<Vec<_>>()
    };
    assert_eq!(visible(&settings), [(State::Working, "work")]);
    settings.include_idle_processes = true;
    assert_eq!(visible(&settings), [(State::Working, "work"), (State::Idle, "idle")]);
    assert_eq!(activity.terminals["b"].records.len(), 5);
}

#[test]
fn activity_summarizes_the_same_app_and_owner_per_pane_without_losing_the_winning_time() {
    let mut activity = Activity::default();
    let owner = json!({"pid": 1, "name": "sample-runner"});
    let older = "2026-11-30T10:00:00Z";
    let newer = "2026-11-30T10:02:00Z";
    activity.load(
        "sample-session",
        "pane-one",
        &json!({"records": [
            {"state":"blocked", "kind":"permission", "app":"sample-agent", "owner":owner, "updated_at":older},
            {"id":"worker", "state":"working", "effective_app":"sample-agent", "owner":owner, "updated_at":newer},
            {"id":"build", "state":"working", "app":"sample-build", "owner":owner, "updated_at":newer},
            {"id":"old-build", "state":"working", "app":"sample-build", "owner":owner, "updated_at":older}
        ]}),
    );
    activity.load(
        "sample-session",
        "pane-two",
        &json!({"records": [{"state":"working", "app":"sample-agent", "owner":owner, "updated_at":newer}]}),
    );
    let settings = Settings { show_each_process_in_tabs: true, ..Settings::default() };
    let visible = visible_activity(&activity, &settings, |_| true);
    assert_eq!(visible[0].0, State::Blocked);
    let blocked = &visible[0].1[0];
    assert_eq!(blocked.id, "");
    assert_eq!(blocked.record.since, crate::activity::parse_rfc3339(older));
    assert_eq!(blocked.record.kind.as_deref(), Some("permission"));
    assert_eq!(visible[1].0, State::Working);
    assert_eq!(
        visible[1].1.iter().map(|e| (e.block, e.id)).collect::<Vec<_>>(),
        [("pane-one", "build"), ("pane-two", "")]
    );
    assert_eq!(program_label(&visible[1].1[0], false), "sample-build");
    assert_eq!(activity.terminals["pane-one"].records.len(), 4);

    let only_work = visible_activity(&activity, &settings, |e| e.record.state == State::Working);
    assert!(only_work[0].1.iter().any(|e| e.id == "worker"), "summarize only after filtering");
}

#[test]
fn process_preference_keeps_distinct_owners_and_does_not_guess_an_app() {
    let mut activity = Activity::default();
    activity.load(
        "sample-session",
        "pane",
        &json!({"records": [
            {"state":"blocked", "app":"sample-agent", "owner":{"pid":1,"name":"sample-runner"}},
            {"id":"other-pid", "state":"done", "app":"sample-agent", "owner":{"pid":2,"name":"sample-runner"}},
            {"id":"other-name", "state":"done", "app":"sample-agent", "owner":{"pid":1,"name":"sample-script"}},
            {"id":"unknown-owner", "state":"working", "app":"sample-agent"},
            {"id":"unknown-app", "state":"working", "owner":{"pid":1,"name":"sample-runner"}},
            {"id":"unknown-app-too", "state":"working", "owner":{"pid":1,"name":"sample-runner"}}
        ]}),
    );
    let mut settings = Settings { show_each_process_in_tabs: true, ..Settings::default() };
    let visible = visible_activity(&activity, &settings, |_| true);
    assert_eq!(visible.iter().map(|(_, entries)| entries.len()).sum::<usize>(), 6);
    assert_eq!(program_label(&visible[0].1[0], true), "sample-agent (main status)");
    let labels = visible.iter().flat_map(|(_, entries)| entries).map(|e| program_label(e, true)).collect::<Vec<_>>();
    assert!(labels.iter().any(|s| s == "sample-agent (other-pid)"));
    assert!(labels.iter().any(|s| s == "sample-runner (unknown-app)"));
    settings.show_each_process_in_tabs = false;
    let visible = visible_activity(&activity, &settings, |_| true);
    assert_eq!(visible.iter().map(|(_, entries)| entries.len()).sum::<usize>(), 3);
    assert_eq!(
        visible[1].1.iter().map(|e| e.id).collect::<std::collections::HashSet<_>>(),
        ["unknown-app", "unknown-app-too"].into_iter().collect()
    );
}

#[test]
fn the_popover_selection_stays_in_bounds_when_rows_disappear() {
    assert_eq!(clamp_selection(1, 3), 1);
    assert_eq!(clamp_selection(2, 2), 1);
    assert_eq!(clamp_selection(2, 0), 0);
}

#[test]
fn the_popover_draws_at_the_size_its_lengths_were_written_at() {
    let ui = Scale::UI;
    assert_eq!(ui.0, 1.0);
    assert_eq!(Scale::of(TEXT).0, 1.0);
    assert_eq!(ui.title_h().as_f32(), TITLE_H);
    assert_eq!(ui.len(ROW_H).as_f32(), ROW_H);
    assert_eq!(ui.text(DETAIL_TEXT).as_f32(), DETAIL_TEXT);
}

#[test]
fn the_sidebar_list_grows_with_its_text_size() {
    let line = plain_line();
    let height = |size: SidebarTextSize, system| {
        let scale = Scale::of(size.logical_px(system));
        (scale.title_h().as_f32(), scale.row(&line, Grouping::Priority).as_f32())
    };
    let sizes = [SidebarTextSize::Small, SidebarTextSize::System, SidebarTextSize::Fourteen, SidebarTextSize::Large];
    for [a, b] in sizes.windows(2).map(|pair| [height(pair[0], TEXT), height(pair[1], TEXT)]) {
        assert!(a.0 < b.0 && a.1 < b.1, "{a:?} {b:?}");
    }
    assert_eq!(height(SidebarTextSize::System, TEXT), (TITLE_H, ROW_H));
    assert_eq!(height(SidebarTextSize::System, TEXT * 1.25), (TITLE_H * 1.25, ROW_H * 1.25));
    assert_eq!(height(SidebarTextSize::Fourteen, TEXT), height(SidebarTextSize::Fourteen, TEXT * 1.25));
}

fn plain_line() -> Line {
    Line {
        session: "session".into(),
        block: "block".into(),
        id: "record".into(),
        record: Record {
            state: State::Working,
            kind: None,
            progress: None,
            app: None,
            reported_app: None,
            title: None,
            msg: None,
            owner: None,
            since: None,
            at: None,
            transition: None,
            inferred: false,
            inferred_from: None,
        },
        detail: "session".into(),
        tab: None,
    }
}

#[::core::prelude::v1::test]
fn a_waiting_program_reads_in_the_popover() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::{test_workspace_child, test_workspace_root},
    };
    if !test_workspace_child(module_path!(), "a_waiting_program_reads_in_the_popover", |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    for theme in [false, true].map(faint_tones) {
        let mut probe = ToneProbe::new();
        let window = probe.open([900.0, 600.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
        window
            .update(&mut probe.app, |ws, window, cx| {
                ws.settings.tint_with_theme = true;
                ws.theme = theme.clone();
                // The first row is highlighted, so its text is not toned.
                let records = ["compile", "lint"].map(|id| json!({"id": id, "state": "blocked", "kind": "question"}));
                show_test_session(ws, "lab-alpha");
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                ws.activity.load("lab-alpha", "b1", &json!({"records": records}));
                ws.open_activity(window, cx);
            })
            .unwrap();
        probe.check(window, theme.chrome);
        assert_eq!(probe.check(window, theme.chrome), "Waitingforananswer".len());
    }
}
