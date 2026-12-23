use gpui_kit::{Modifiers, VisualTestContext, px, size};
use serde_json::json;

use super::buttons::button_frame;
use super::layout::chip_card_side;
use super::*;
use crate::{
    commands::{NAVIGATE_BACK, NAVIGATE_FORWARD},
    settings::{ToolbarBehavior, ToolbarLayout},
    workspace::Command,
};

#[::core::prelude::v1::test]
fn removing_a_tab_clears_its_toolbar_close_tooltip_without_pointer_motion() {
    use crate::workspace::tests::{install_test_switch, with_test_native_input_workspace};

    let view = |revision: u64, tabs: &[&str]| {
        let windows: Vec<_> =
            tabs.iter().enumerate().map(|(i, id)| json!({"window_id": id, "label": format!("Tab {i}")})).collect();
        json!({
            "session_id": "fixture",
            "revision": revision,
            "active_window_id": tabs[0],
            "windows": windows,
        })
    };
    with_test_native_input_workspace(
        module_path!(),
        "removing_a_tab_clears_its_toolbar_close_tooltip_without_pointer_motion",
        |workspace, cx| {
            cx.simulate_resize(size(px(1000.0), px(700.0)));
            workspace
                .update(cx, |ws, _, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                    ws.motion = Style::Off;
                    assert!(install_test_switch(ws, "fixture", view(1, &["fixture-tab-0", "fixture-tab-1"]), cx));
                    ws.sessions.load(
                        vec![rex_core::session::SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                })
                .unwrap();
            let draw_once = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
            };
            let draw = |cx: &mut VisualTestContext| {
                draw_once(cx);
                draw_once(cx);
            };
            draw(cx);
            let pill = cx.debug_bounds("pill:fixture-tab-1").expect("the second tab").center();
            cx.simulate_mouse_move(pill, None, Modifiers::default());
            draw(cx);
            let at = cx.debug_bounds("debug-close:fixture-tab-1").expect("its close button").center();
            cx.simulate_mouse_move(at, None, Modifiers::default());
            draw(cx);
            workspace
                .update(cx, |ws, _, _| {
                    ws.hover_tips.make_due_for_test();
                })
                .unwrap();
            draw_once(cx);
            let shown =
                workspace.update(cx, |ws, _, _| ws.hover_tips.shown().map(|shown| shown.hover.key.clone())).unwrap();
            assert_eq!(shown.as_deref(), Some("tab-close:fixture-tab-1"));

            workspace.update(cx, |ws, _, _| ws.on_view(view(2, &["fixture-tab-0"]))).unwrap();
            draw_once(cx);
            let hovered = workspace
                .update(cx, |ws, window, _| ws.hover_tips.latest_for_test(window).map(|hover| hover.key))
                .unwrap();
            assert_ne!(hovered.as_deref(), Some("tab-close:fixture-tab-1"));
            draw_once(cx);
            assert!(workspace.update(cx, |ws, _, _| ws.hover_tips.shown().is_none()).unwrap());
        },
    );
}

#[::core::prelude::v1::test]
fn toolbar_button_frames_export_their_names() {
    for (id, label) in [
        ("toolbar-activity", SHOW_ACTIVITY),
        ("toolbar-commands", COMMAND_PALETTE),
        ("toolbar-new-tab", NEW_TAB),
        ("toolbar-settings", SETTINGS),
        ("toolbar-back", NAVIGATE_BACK),
        ("toolbar-forward", NAVIGATE_FORWARD),
    ] {
        let button = button_frame(id, label);
        let mut node = accesskit::Node::new(button.a11y_role().unwrap());
        button.write_a11y_info(&mut node);
        assert_eq!(node.role(), Role::Button, "{id}");
        assert!(!label.is_empty(), "{id}");
        assert_eq!(node.label(), Some(label), "{id}");
    }
}

#[::core::prelude::v1::test]
fn a_tooltips_text_names_the_action_and_the_key_it_has() {
    let keys = crate::keybind::Keymap::default();
    assert_eq!(
        crate::chrome::tip_text("New Tab", &Command::NewTab, &keys),
        ("New Tab".to_owned(), Some("Ctrl+Shift+T".to_owned()))
    );
    let mut entries = crate::settings::default_shortcuts();
    entries.iter_mut().find(|e| e.id == "tab.new").unwrap().custom_keys = Some(vec!["Ctrl+Alt+7".to_owned()]);
    let rebound = crate::keybind::Keymap::new(&entries);
    assert_eq!(
        crate::chrome::tip_text("New Tab", &Command::NewTab, &rebound),
        ("New Tab".to_owned(), Some("Ctrl+Alt+7".to_owned()))
    );
    // A command the user has no key for shows its name alone.
    assert_eq!(crate::chrome::tip_text("Close Tab", &Command::CloseCurrentTab, &keys).1, None);
}

#[::core::prelude::v1::test]
fn a_tabs_card_opens_away_from_the_windows_edge() {
    use crate::tooltip::Side;
    use ToolbarLayout::{Above, Below, Left, Right};

    // A sidebar on the left sends its cards right, over the panes; one on
    // the right sends them left.
    assert_eq!(sidebar_card_side(Left), Side::Right);
    assert_eq!(sidebar_card_side(Right), Side::Left);
    // Chips hang under the toolbar, and over it in Tabs Below.
    assert_eq!(chip_card_side(Above), Side::Below);
    assert_eq!(chip_card_side(Below), Side::Above);
}

#[::core::prelude::v1::test]
fn popovers_open_under_the_controls_that_opened_them() {
    use ToolbarLayout::{Above, Below, Left, Right};
    // The Activity button keeps its place except in the Right layout's
    // title row, where the sidebar toggle comes after it.
    for layout in [Above, Below, Left] {
        assert_eq!(eye_right_inset(PAD_X + CONTROLS_W, layout), PAD_X + CONTROLS_W + 3.0 * (BUTTON_W + BUTTON_GAP));
    }
    assert_eq!(eye_right_inset(0.0, Right), eye_right_inset(0.0, Left) + TOGGLE_W + TOGGLE_GAP);
    // The session list starts at the chip: after the Left layout's toggle,
    // first in the Right layout's row, after Back and Forward in a toolbar.
    assert_eq!(chip_left(Left, true), PAD_X + TOGGLE_W);
    assert_eq!(chip_left(Right, true), PAD_X);
    for layout in [Above, Below] {
        assert_eq!(chip_left(layout, false), PAD_X - 4.0);
        assert_eq!(chip_left(layout, true), PAD_X - 4.0 + NAV_W + NAV_GAP);
    }
}

#[::core::prelude::v1::test]
fn a_hovered_tabs_close_button_reads_on_its_wash() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::{install_test_switch, test_workspace_child, test_workspace_root},
    };
    if !test_workspace_child(module_path!(), "a_hovered_tabs_close_button_reads_on_its_wash", |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    for dark in [false, true] {
        let theme = faint_tones(dark);
        let mut probe = ToneProbe::new();
        let window = probe.open([900.0, 300.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
        window
            .update(&mut probe.app, |ws, _, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.settings.tint_with_theme = true;
                ws.theme = theme.clone();
                let windows = ["a", "b"].map(|id| json!({"window_id": id, "label": format!("Tab {id}")}));
                let view = json!({
                    "session_id": "fixture", "revision": 1, "active_window_id": "a", "windows": windows,
                });
                assert!(install_test_switch(ws, "fixture", view, cx));
            })
            .unwrap();
        probe.check(window, theme.chrome);
        let rest = probe.check(window, theme.chrome);
        let strip = gpui_kit::Bounds::new(point(px(120.0), px(16.0)), size(px(660.0), px(8.0)));
        assert!(probe.sweep(window, strip, px(7.0), theme.chrome) > rest, "the × under the pointer");
    }
}
