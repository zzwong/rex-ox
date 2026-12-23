use super::*;

#[test]
fn pane_body_menu_preserves_the_other_panes_selection() {
    use crate::workspace::tests::install_test_terminal_peer;
    use futures::StreamExt;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};
    use std::time::Duration;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pane_body_menu_preserves_the_other_panes_selection",
        |workspace, cx| {
            for (output, button, shift, menu, report) in [
                (&b"left"[..], MouseButton::Right, false, true, false),
                (&b"\x1b[?1000h\x1b[?1006h"[..], MouseButton::Right, false, true, false),
                (&b"\x1b[?1000h\x1b[?1006h"[..], MouseButton::Right, true, false, true),
                (&b"left"[..], MouseButton::Left, false, false, false),
            ] {
                let (rt, mut peer) = workspace
                    .update(cx, |ws, window, cx| {
                        let control = install_test_terminal_peer(ws);
                        ws.surface.drag = None;
                        ws.settings.right_click_menu = true;
                        ws.settings.focus_follows_mouse = false;
                        let mut view = preview_view();
                        let tab = &mut view["windows"][0];
                        tab["focused_block_id"] = serde_json::json!("b2");
                        let blocks = tab["layers"][0]["blocks"].as_array_mut().unwrap();
                        let mut second = blocks[0].clone();
                        second["block_id"] = serde_json::json!("b2");
                        blocks.push(second);
                        let metrics = preview_workspace_with_view(ws, output, view);
                        let mut right = mouse_pane(b"right selection");
                        assert!(right.select_all());
                        let selection = right.selection_text().unwrap();
                        install_test_mirror(ws, "b2", right);
                        ws.surface.painted = vec![
                            ("b1".into(), box_at(0.0, 0.0, 220.0, 140.0)),
                            ("b2".into(), box_at(220.0, 0.0, 220.0, 140.0)),
                        ];
                        ws.update_painted_grids(&metrics, box_at(0.0, 0.0, 440.0, 140.0), 1.0, Instant::now());
                        let grid = ws.surface.painted_grids["b1"];
                        let position = grid.origin + point(grid.cell_w * 2.5, grid.line_h * 1.5);
                        ws.mouse_down(
                            &MouseDownEvent {
                                button,
                                position,
                                modifiers: Modifiers { shift, ..Modifiers::default() },
                                click_count: 1,
                                first_mouse: false,
                            },
                            window,
                            cx,
                        );
                        assert_eq!(ws.surface.menu.take().and_then(|m| m.target).as_deref(), menu.then_some("b1"));
                        assert_eq!(
                            ws.terminals.get("b2").unwrap().pane.selection_text().as_deref(),
                            menu.then_some(selection.as_str()),
                            "{button:?} shift={shift} must only clear the other pane's selection when not opening a menu",
                        );
                        assert_eq!(matches!(ws.surface.drag, Some(super::Drag::Report { .. })), report);
                        assert_eq!(matches!(ws.surface.drag, Some(super::Drag::Select(_))), button == MouseButton::Left);
                        control
                    })
                    .unwrap();
                rt.block_on(async {
                    let mut next = async || loop {
                        let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                        let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                        if request["method"] != "block_creator.list" {
                            break request;
                        }
                    };
                    if !menu {
                        let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                        assert_eq!(request["method"], "session.focus_block");
                        assert_eq!(request["payload"], serde_json::json!({"session_id": "fixture", "block_id": "b1"}));
                    }
                    if report {
                        let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                        assert_eq!(request["method"], "block.method");
                        assert_eq!(request["payload"], serde_json::json!({
                            "session_id": "fixture", "block_id": "b1", "method": "write", "args": {"data": "\x1b[<2;3;2M"},
                        }));
                    }
                    let extra = tokio::time::timeout(Duration::from_millis(100), next()).await;
                    assert!(extra.is_err(), "unexpected request for {button:?} shift={shift}: {extra:?}");
                });
            }
        },
    );
}

#[test]
fn tab_presenter_non_left_header_clicks_preserve_selection_and_send_no_focus() {
    use crate::workspace::{SurfaceKey, tests::install_ordered_test_terminal_peer};
    use futures::StreamExt;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};
    use serde_json::json;
    use std::time::Duration;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "tab_presenter_non_left_header_clicks_preserve_selection_and_send_no_focus",
        |workspace, cx| {
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    let control = install_ordered_test_terminal_peer(ws);
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                    let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"main",
                    "windows":[
                        {"window_id":"main", "focused_block_id":"main-pane", "layers":[{
                            "layer_id":"main-tiled", "kind":"tiled", "layout":{"block_id":"main-pane"},
                            "blocks":[block("main-pane")]}]},
                        {"window_id":"w1", "focused_block_id":"b2", "layers":[{
                            "layer_id":"presented-tiled", "kind":"tiled", "blocks":[block("b1"),block("b2")],
                            "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                                "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}}}]}
                    ]});
                    let metrics = preview_workspace_with_view(ws, b"\x1b[?1000h\x1b[?1006h", view);
                    let mut other = mouse_pane(b"other selection");
                    assert!(other.select_all());
                    let selection = other.selection_text().unwrap();
                    install_test_mirror(ws, "b2", other);
                    ws.open_test_presenter("w1", cx);
                    let key = SurfaceKey::Presenter(ws.presented_tab("w1").unwrap());
                    ws.with_surface(key, |ws| {
                        let area = box_at(0.0, 0.0, 640.0, 480.0);
                        ws.surface.placement =
                            crate::split::place_window(&ws.snapshot().raw()["windows"][1], area, 4.0);
                        ws.surface.painted = ws.surface.placement.panes.clone();
                        ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
                        assert!(ws.pointer_pane_current("b1"));
                        assert_eq!(ws.stage_focused_block(), Some("b2"));
                        let bar = crate::header::bar(ws.painted_bounds("b1").unwrap());
                        let position = point(bar.center().x, bar.bottom() - px(1.0));
                        assert_eq!(ws.header_at(position).as_deref(), Some("b1"));
                        for button in [MouseButton::Right, MouseButton::Middle] {
                            ws.mouse_down(
                                &MouseDownEvent {
                                    button,
                                    position,
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                    first_mouse: false,
                                },
                                window,
                                cx,
                            );
                            assert!(ws.surface.menu.is_none(), "{button:?}: tab presenters have no terminal menu");
                            assert_eq!(
                                ws.terminals.get("b2").unwrap().pane.selection_text().as_deref(),
                                Some(selection.as_str()),
                                "{button:?}: inspecting another header must preserve selection",
                            );
                            assert!(ws.surface.drag.is_none(), "header presses must not reach a tracking program");
                            assert_eq!(ws.stage_focused_block(), Some("b2"));
                        }
                    })
                    .unwrap();
                    assert_eq!(ws.snapshot().active_window_id(), Some("main"));
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    control
                })
                .unwrap();
            rt.block_on(async {
                let next = async {
                    loop {
                        let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                        let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                        if request["method"] != "block_creator.list" {
                            break request;
                        }
                    }
                };
                let extra = tokio::time::timeout(Duration::from_millis(100), next).await;
                assert!(extra.is_err(), "unexpected focus or program input: {extra:?}");
            });
        },
    );
}

#[test]
fn eligible_header_menu_does_not_send_focus() {
    header_menu_focus_case("eligible_header_menu_does_not_send_focus", true, false, true);
}

#[test]
fn tiled_header_menu_selects_its_pane_before_dismissal() {
    header_menu_focus_case("tiled_header_menu_selects_its_pane_before_dismissal", false, false, false);
}

#[test]
fn split_float_header_menu_offers_pane_window_without_sending_focus() {
    header_menu_focus_case("split_float_header_menu_offers_pane_window_without_sending_focus", true, true, true);
}

fn header_menu_focus_case(case: &'static str, floating: bool, split: bool, eligible: bool) {
    use crate::{
        contextmenu::Entry,
        workspace::{Command, tests::install_test_terminal_peer},
    };
    use futures::StreamExt;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};
    use serde_json::json;
    use std::time::Duration;

    crate::workspace::tests::with_test_workspace(module_path!(), case, move |workspace, cx| {
        let (rt, mut peer) = workspace
            .update(cx, |ws, window, cx| {
                let control = install_test_terminal_peer(ws);
                ws.settings.focus_follows_mouse = false;
                ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                let split_layout = json!({"split":{"direction":"horizontal", "ratio":0.5,
                    "before":{"block_id":"b1"}, "after":{"block_id":"b3"}}});
                let mut layers = vec![json!({"layer_id":"base", "kind":"tiled",
                    "layout":{"block_id":"b2"}, "blocks":[block("b2")]})];
                if floating {
                    layers.push(json!({"layer_id":"float", "kind":"floating",
                        "bounds":[0.1,0.1,0.6,0.6],
                        "layout": if split { split_layout } else { json!({"block_id":"b1"}) },
                        "blocks": if split { vec![block("b1"), block("b3")] } else { vec![block("b1")] }}));
                } else {
                    layers[0]["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
                        "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}});
                    layers[0]["blocks"] = json!([block("b1"), block("b2")]);
                }
                let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1",
                    "windows":[{"window_id":"w1", "focused_block_id":"b2", "layers":layers}]});
                let metrics = preview_workspace_with_view(ws, b"\x1b[?1000h\x1b[?1006h", view);
                let mut other = mouse_pane(b"other selection");
                assert!(other.select_all());
                let selection = other.selection_text().unwrap();
                install_test_mirror(ws, "b2", other);
                let area = box_at(0.0, 0.0, 640.0, 480.0);
                ws.surface.placement = crate::split::place_window(&ws.snapshot().raw()["windows"][0], area, 4.0);
                ws.surface.painted = ws.surface.placement.panes.clone();
                ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
                let pane = ws
                    .surface
                    .placement
                    .float_of("b1")
                    .map_or_else(|| ws.painted_bounds("b1").unwrap(), |float| float.bounds);
                let bar = crate::header::bar(pane);
                let position = point(bar.center().x, bar.bottom() - px(1.0));
                ws.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Right,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                // Inspect the actual public menu, then dismiss it without choosing an action.
                let menu = ws.surface.menu.take().expect(case);
                assert_eq!(menu.target.as_deref(), Some("b1"), "{case}");
                let row = menu
                    .entries
                    .iter()
                    .find_map(|entry| match entry {
                        Entry::Item(item) if item.action == Some(Command::ShowPaneWindow) => Some(item),
                        _ => None,
                    })
                    .expect("public Show Pane row");
                assert_eq!(row.enabled, eligible, "{case}: {:?}", row.reason);
                assert_eq!(
                    ws.terminals.get("b2").unwrap().pane.selection_text().as_deref(),
                    Some(selection.as_str()),
                    "{case}: inspecting a header menu must preserve the other pane's selection",
                );
                assert!(ws.surface.drag.is_none(), "header presses must not reach a tracking program");
                control
            })
            .unwrap();
        rt.block_on(async {
            let mut next = async || loop {
                let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                if request["method"] != "block_creator.list" {
                    break request;
                }
            };
            if !eligible {
                let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                assert_eq!(request["method"], "session.focus_block", "{case}");
                assert_eq!(request["payload"], json!({"session_id":"fixture", "block_id":"b1"}), "{case}");
            }
            let extra = tokio::time::timeout(Duration::from_millis(100), next()).await;
            assert!(extra.is_err(), "{case}: unexpected focus or program input: {extra:?}");
        });
    });
}

#[::core::prelude::v1::test]
fn right_click_over_a_tracking_program_follows_the_setting() {
    use gpui_kit::MouseButton::{Left, Middle, Right};

    use super::Press::{Menu, PastePrimary, Report, Select};

    let plain = Report { unshifted: false };
    // (button, shift, tracking) -> (setting on, setting off)
    let cases = [
        (Right, false, true, Menu, plain),
        (Right, true, true, Report { unshifted: true }, Menu),
        (Right, false, false, Menu, Menu),
        (Right, true, false, Menu, Menu),
        (Left, false, true, plain, plain),
        (Left, true, true, Select, Select),
        (Left, false, false, Select, Select),
        (Middle, false, true, plain, plain),
        (Middle, true, true, PastePrimary, PastePrimary),
        (Middle, false, false, PastePrimary, PastePrimary),
    ];
    for (button, shift, tracking, on, off) in cases {
        let got = (press_action(button, shift, tracking, true), press_action(button, shift, tracking, false));
        assert_eq!(got, (on, off), "{button:?} shift={shift} tracking={tracking}");
    }
}

#[::core::prelude::v1::test]
fn a_shift_routed_report_drops_only_shift() {
    use ghostty_vt::key::Mods;
    assert_eq!(report_mods(Mods::SHIFT | Mods::CTRL, true), Mods::CTRL);
    assert_eq!(report_mods(Mods::SHIFT | Mods::CTRL, false), Mods::SHIFT | Mods::CTRL);
}

#[::core::prelude::v1::test]
fn terminal_menu_greys_what_the_pane_cannot_do() {
    use crate::{
        contextmenu::{Entry, MenuItem},
        header::Allow,
    };
    let live = |entries: &[Entry], label: &str| {
        entries.iter().find_map(|e| match e {
            Entry::Item(MenuItem { label: l, enabled, .. }) if l.as_ref() == label => Some(*enabled),
            _ => None,
        })
    };
    // Every row's icon has to be in the asset source `icons.rs` lists,
    // or the row draws no icon at all.
    for entry in
        super::terminal_entries(false, false, Allow { panes: 2, zoomed: false }, &crate::keybind::Keymap::default())
    {
        if let Entry::Item(MenuItem { icon: Some(name), .. }) = entry {
            use gpui_kit::AssetSource;
            assert!(crate::icons::AppIcons.load(&name.path()).unwrap().is_some(), "{name:?} is not bundled");
        }
    }
    let two = Allow { panes: 2, zoomed: false };
    let lone = Allow { panes: 1, zoomed: false };
    let m = super::terminal_entries(false, false, two, &crate::keybind::Keymap::default());
    assert_eq!(live(&m, "Copy"), Some(false));
    assert_eq!(live(&m, "Paste"), Some(true));
    assert_eq!(live(&m, "Split Left"), Some(true));
    assert_eq!(live(&m, "Zoom Pane"), Some(true));
    assert_eq!(
        live(&super::terminal_entries(true, false, two, &crate::keybind::Keymap::default()), "Copy"),
        Some(true)
    );
    let m = super::terminal_entries(false, false, lone, &crate::keybind::Keymap::default());
    assert_eq!((live(&m, "Float Pane"), live(&m, "Zoom Pane")), (Some(false), Some(false)));
    // Close stays: a menu names its pane, so closing the last one is deliberate.
    assert_eq!(live(&m, "Close Pane"), Some(true));
    let m = super::terminal_entries(false, true, lone, &crate::keybind::Keymap::default());
    assert_eq!((live(&m, "Dock Pane"), live(&m, "Zoom Pane")), (Some(true), Some(false)));
    assert_eq!(
        live(
            &super::terminal_entries(
                false,
                false,
                Allow { panes: 1, zoomed: true },
                &crate::keybind::Keymap::default()
            ),
            "Unzoom Pane"
        ),
        Some(true)
    );
}

/// Two tiled panes, b2 focused, with b1's program ended with `code`.

#[test]
fn pane_menu_key_uses_the_focused_pane_after_bindings() {
    use crate::{keybind::Keymap, settings::HeaderMode, workspace::Command};
    use gpui_kit::{AppContext, KeyDownEvent, Keystroke, PlatformInput};

    crate::workspace::tests::with_test_workspace_using(
        module_path!(),
        "pane_menu_key_uses_the_focused_pane_after_bindings",
        true,
        |workspace, cx| {
            let _peer = workspace
                .update(cx, |ws, window, cx| {
                    let peer = crate::workspace::tests::install_test_terminal_peer(ws);
                    exited_panes(ws, None, HeaderMode::Always);
                    ws.surface.focus.focus(window, cx);
                    peer
                })
                .unwrap();
            let key = |cx: &mut gpui_kit::App, text: &'static str, is_held| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke::parse(text).unwrap(),
                            is_held,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                })
                .unwrap();
            };
            let choice = |cx: &gpui_kit::App| {
                let ws = workspace.read(cx).unwrap();
                let menu = ws.surface.menu.as_ref().unwrap();
                assert_eq!(menu.target.as_deref(), Some("b2"));
                menu.pick(menu.selected.unwrap()).unwrap()
            };
            key(cx, "shift-f10", false);
            assert!(workspace.read(cx).unwrap().surface.menu.is_none());
            key(cx, "menu", false);
            assert_eq!(choice(cx), Command::Paste);
            key(cx, "down", false);
            key(cx, "menu", true);
            assert_eq!(choice(cx), Command::SelectAll);
            key(cx, "escape", false);
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.surface.focus.is_focused(window));
                    ws.surface.menu = None;
                    let mut shortcuts = crate::settings::default_shortcuts();
                    shortcuts.iter_mut().find(|entry| entry.id == "pane.copy_id").unwrap().custom_keys =
                        Some(vec!["Menu".into()]);
                    ws.keys = Keymap::new(&shortcuts);
                    cx.notify();
                })
                .unwrap();
            key(cx, "menu", false);
            assert!(workspace.read(cx).unwrap().surface.menu.is_none());
            assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("b2"));
        },
    );
}

#[test]
fn copy_block_id_uses_the_right_clicked_pane() {
    use crate::{contextmenu::Entry, settings::HeaderMode, workspace::Command};
    use gpui_kit::{AppContext, KeyDownEvent, Keystroke, MouseButton};

    crate::workspace::tests::with_test_workspace_using(
        module_path!(),
        "copy_block_id_uses_the_right_clicked_pane",
        true,
        |workspace, cx| {
            workspace.update(cx, |ws, _, _| exited_panes(ws, None, HeaderMode::Always)).unwrap();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    let at = ws.painted_bounds("b1").unwrap().center();
                    ws.mouse_down(&press(MouseButton::Right, at, false), window, cx);
                    assert_eq!(ws.focused_block().as_deref(), Some("b2"));
                    let menu = ws.surface.menu.as_mut().unwrap();
                    let rename = menu
                        .entries
                        .iter()
                        .position(|row| matches!(row, Entry::Item(item) if item.label.as_ref() == "Rename Pane…"))
                        .unwrap();
                    let Entry::Item(row) = &menu.entries[rename + 1] else { panic!("expected Copy Block ID") };
                    assert_eq!(row.label.as_ref(), "Copy Block ID");
                    assert!(row.icon.is_some());
                    assert_eq!(menu.pick(rename + 1), Some(Command::CopyPaneId));
                    menu.hover(rename + 1);
                    let enter = KeyDownEvent {
                        keystroke: Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    assert!(ws.context_menu_key(&enter, window, cx));
                    assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("b1"));
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Copied block ID");
                })
                .unwrap();
        },
    );
}
