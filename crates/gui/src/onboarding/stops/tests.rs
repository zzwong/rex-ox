use serde_json::json;

use super::*;
use crate::{
    integrations::parse_status_json,
    motion::Style,
    onboarding::{
        MigrationChoice,
        steps::tests::{draw, drawn, key_down, key_up, load_themes, press, rest, step, with_walkthrough},
    },
    settings::{ColorScheme, ToolbarLayout},
    workspace::tests::{bootstrap_test_control, show_test_session, show_test_snapshot, test_control_peer},
};

/// Shows `step` with the keys on the pane, and the agents looked up already.
fn show(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext, step: &str) {
    workspace
        .update(cx, |ws, window, cx| {
            ws.onboarding_agents = Some(parse_status_json(
                r#"{"harnesses":[{"id":"pi","detected":true,"items":[]},{"id":"codex","detected":true,"items":[]}]}"#,
            ));
            ws.onboarding_agy = Some(false);
            ws.onboarding_steps.insert("b1".into(), step.into());
            ws.surface.focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    draw(cx);
    draw(cx);
}

fn on(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> Option<&'static str> {
    workspace.update(cx, |ws, window, _| ws.focused_stop(window)).unwrap()
}

/// What Tab goes through from the pane until it comes round.
fn round(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> Vec<&'static str> {
    let mut stops = Vec::new();
    loop {
        press(cx, "tab");
        let stop = on(workspace, cx).expect("Tab left the page");
        if stops.first() == Some(&stop) {
            return stops;
        }
        stops.push(stop);
    }
}

#[::core::prelude::v1::test]
fn tab_goes_through_the_first_page_once_a_character_is_composed() {
    let name = "tab_goes_through_the_first_page_once_a_character_is_composed";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        for (typed, key) in [("", "tab"), ("´", "shift-tab")] {
            workspace
                .update(cx, |ws, window, cx| {
                    EntityInputHandler::replace_and_mark_text_in_range(ws, None, typed, None, window, cx);
                })
                .unwrap();
            if typed.is_empty() {
                press(cx, "multi_key");
            }
            press(cx, key);
            assert_eq!(on(workspace, cx), None, "{key} belongs to the character");
        }
        workspace.update(cx, EntityInputHandler::unmark_text).unwrap();
        let [advance, skip] = ["onboarding-welcome-continue", "onboarding-welcome-skip"];
        for (key, stop) in [("tab", advance), ("tab", skip), ("shift-tab", advance), ("escape", advance)] {
            press(cx, key);
            assert_eq!(on(workspace, cx), Some(stop), "after {key}");
        }
        assert_eq!(step(workspace, cx), "");
        press(cx, "enter");
        assert_eq!(step(workspace, cx), "appearance");
        assert_eq!(on(workspace, cx), None);
    });
}

#[::core::prelude::v1::test]
fn a_key_released_on_another_session_or_step_does_nothing() {
    let name = "a_key_released_on_another_session_or_step_does_nothing";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        // Each change comes without a frame, so the old one still has the focus and hears the release.
        type Change = fn(&mut Workspace);
        let changes: [(Change, &str); 2] = [
            (|ws| show_test_session(ws, "lab-other"), "appearance"),
            (|ws| drop(ws.onboarding_steps.insert("b1".into(), String::new())), ""),
        ];
        for (change, left_on) in changes {
            workspace.update(cx, |ws, _, _| show_test_session(ws, "lab-steps")).unwrap();
            show(workspace, cx, "appearance");
            press(cx, "shift-tab");
            assert_eq!(on(workspace, cx), Some("onboarding-continue"));
            key_down(cx, "enter");
            workspace.update(cx, |ws, _, _| change(ws)).unwrap();
            key_up(cx, "enter");
            assert_eq!(step(workspace, cx), left_on);
        }
        draw(cx);
        press(cx, "tab");
        assert_eq!(on(workspace, cx), Some("onboarding-welcome-continue"));
    });
}

#[::core::prelude::v1::test]
fn every_step_works_by_keyboard() {
    with_walkthrough(module_path!(), "every_step_works_by_keyboard", Style::Off, |workspace, cx| {
        let footer = ["onboarding-previous", "onboarding-continue"];
        show(workspace, cx, "agents");
        assert_eq!(round(workspace, cx), ["onboarding-agents-install", footer[0], footer[1]]);
        press(cx, "shift-tab");
        press(cx, "enter");
        assert_eq!(step(workspace, cx), "migrate");
        assert!(workspace.update(cx, |ws, window, _| ws.surface.focus.is_focused(window)).unwrap());

        // Nothing is chosen, so there is nothing to continue with.
        let stops = ["onboarding-migrate-choices", "onboarding-migrate-copy"];
        assert_eq!(round(workspace, cx), [stops[0], stops[1], footer[0]]);
        press(cx, "space");
        // Agents can't start on another computer's server, so this is the one open choice.
        let choice = workspace.update(cx, |ws, _, _| ws.onboarding_migration["b1"].choice).unwrap();
        assert!(choice == Some(MigrationChoice::Skip));
        assert_eq!(on(workspace, cx), Some(stops[0]));
        show(workspace, cx, "migrate");
        assert_eq!(round(workspace, cx), [stops[0], stops[1], "onboarding-migrate-terminal", footer[0], footer[1]]);
        press(cx, "shift-tab");
        press(cx, "space");
        assert_eq!(step(workspace, cx), "finish");

        assert_eq!(round(workspace, cx), ["onboarding-finish-back", "onboarding-finish-start"]);
        press(cx, "enter");
        assert_eq!(step(workspace, cx), "migrate");
        show(workspace, cx, "finish");
        press(cx, "shift-tab");
        press(cx, "enter");
        assert!(workspace.update(cx, |ws, _, _| ws.settings.onboarded).unwrap());
    });
}

#[::core::prelude::v1::test]
fn the_pane_gets_the_keys_when_the_control_that_had_them_goes() {
    let name = "the_pane_gets_the_keys_when_the_control_that_had_them_goes";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        let on_pane = |cx: &mut VisualTestContext| {
            draw(cx);
            workspace.update(cx, |ws, window, _| ws.surface.focus.is_focused(window)).unwrap()
        };
        show(workspace, cx, "agents");
        press(cx, "tab");
        assert_eq!(on(workspace, cx), Some("onboarding-agents-install"));
        assert!(!on_pane(cx));
        workspace.update(cx, |ws, _, _| ws.onboarding_agents_installing = true).unwrap();
        assert!(on_pane(cx), "Install can't be pressed while it runs");

        press(cx, "tab");
        assert!(!on_pane(cx));
        workspace.update(cx, |ws, _, _| ws.onboarding_steps.insert("b1".into(), "finish".into())).unwrap();
        assert!(on_pane(cx), "another window moved the walkthrough on");
    });
}

#[::core::prelude::v1::test]
fn arrow_keys_pick_how_the_app_looks() {
    with_walkthrough(module_path!(), "arrow_keys_pick_how_the_app_looks", Style::Off, |workspace, cx| {
        show(workspace, cx, "appearance");
        load_themes(workspace, cx);
        let picked = |cx: &mut VisualTestContext| {
            workspace
                .update(cx, |ws, _, _| (ws.settings.color_scheme, ws.settings.toolbar_layout, ws.saved_theme_name()))
                .unwrap()
        };
        workspace.update(cx, |ws, _, _| ws.settings.color_scheme = ColorScheme::Light).unwrap();
        draw(cx);
        let start = picked(cx);
        press(cx, "tab");
        assert_eq!(on(workspace, cx), Some("onboarding-schemes"));
        press(cx, "right");
        assert_eq!(picked(cx).0, ColorScheme::Dark);
        press(cx, "right");
        assert_eq!(picked(cx).0, ColorScheme::ALL[0], "the choices go round");
        press(cx, "left");
        press(cx, "left");
        assert_eq!(picked(cx).0, ColorScheme::Light);
        press(cx, "ctrl-right");
        assert_eq!(picked(cx), start, "only the plain keys pick");
        press(cx, "tab");
        press(cx, "down");
        let layout = picked(cx).1;
        assert_ne!(layout, start.1);
        press(cx, "up");
        assert_eq!(picked(cx).1, start.1);
        press(cx, "tab");
        assert_eq!(on(workspace, cx), Some("onboarding-themes"));
        press(cx, "right");
        let theme = picked(cx).2;
        assert_ne!(theme, start.2);
        press(cx, "left");
        assert_eq!(picked(cx).2, start.2);
        assert_eq!(on(workspace, cx), Some("onboarding-themes"), "the keys stay with the choice");
        press(cx, "tab");
        assert_eq!(on(workspace, cx), Some("onboarding-previous"));
    });
}

#[::core::prelude::v1::test]
fn the_ring_shows_for_the_keyboard_and_scrolls_into_view() {
    let name = "the_ring_shows_for_the_keyboard_and_scrolls_into_view";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(820.0), px(440.0)));
        show(workspace, cx, "appearance");
        workspace.update(cx, |ws, _, _| ws.settings.toolbar_layout = ToolbarLayout::Above).unwrap();
        draw(cx);
        assert!(rings(workspace, cx).is_empty());
        press(cx, "tab");
        press(cx, "tab");
        rest(cx);
        assert_whole_ring(workspace, cx);
    });
}

#[::core::prelude::v1::test]
fn an_arrow_key_brings_a_choice_on_the_next_row_into_view() {
    let name = "an_arrow_key_brings_a_choice_on_the_next_row_into_view";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(500.0), px(440.0)));
        workspace.update(cx, |ws, _, _| ws.settings.toolbar_layout = ToolbarLayout::Above).unwrap();
        show(workspace, cx, "appearance");
        press(cx, "tab");
        press(cx, "tab");
        rest(cx);
        assert_whole_ring(workspace, cx);
        press(cx, "left");
        assert_eq!(workspace.update(cx, |ws, _, _| ws.settings.toolbar_layout).unwrap(), ToolbarLayout::Below);
        rest(cx);
        assert_whole_ring(workspace, cx);
    });
}

type Rings = Vec<(Bounds<ScaledPixels>, Bounds<ScaledPixels>)>;

/// The rings drawn, and what shows of each.
fn rings(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> Rings {
    let ink = workspace.update(cx, |ws, _, _| color(Theme::ink_on(ws.interface_theme().bg))).unwrap();
    cx.update(|window, _| {
        let quads = window.painted_quads();
        let ring = quads.iter().filter(|q| q.border_color == ink && q.border_widths.top.0 > 0.0);
        ring.map(|q| (q.bounds, q.content_mask.bounds)).collect()
    })
}

fn assert_whole_ring(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) {
    let rings = rings(workspace, cx);
    // A border is drawn a side at a time, each side in a mask of its own.
    let (ring, first) = rings.first().copied().expect("a ring");
    assert!(rings.iter().all(|(bounds, _)| *bounds == ring), "{rings:?}");
    let view = rings.iter().fold(first, |view, (_, mask)| view.union(mask));
    assert_eq!(view, ring, "part of the ring is hidden");
}

#[::core::prelude::v1::test]
fn the_ring_brings_the_picked_theme_back_into_view() {
    let name = "the_ring_brings_the_picked_theme_back_into_view";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        load_themes(workspace, cx);
        let row = |cx: &mut VisualTestContext| {
            workspace
                .update(cx, |ws, _, _| {
                    let dark = ws.settings.effective_dark(ws.system_dark);
                    ws.onboarding_themes.row_scroll(dark).unwrap()
                })
                .unwrap()
        };
        let tab_to_theme = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, window, cx| ws.surface.focus.focus(window, cx)).unwrap();
            for _ in 0..3 {
                press(cx, "tab");
            }
            assert_eq!(on(workspace, cx), Some("onboarding-themes"));
            rest(cx);
            assert_whole_ring(workspace, cx);
        };
        let row = row(cx);
        let placed = row.offset().x;
        for away in [px(0.0), -row.max_offset().x] {
            row.set_offset(point(away, px(0.0)));
            draw(cx);
            tab_to_theme(cx);
        }
        let nudged = row.offset().x + if placed < px(-10.0) { px(10.0) } else { px(-10.0) };
        row.set_offset(point(nudged, px(0.0)));
        draw(cx);
        tab_to_theme(cx);
        assert_eq!(row.offset().x, nudged, "a tile in view stays where the user left it");
    });
}

#[::core::prelude::v1::test]
fn a_press_anywhere_in_the_walkthrough_takes_the_keys_from_the_pane_beside_it() {
    let name = "a_press_anywhere_in_the_walkthrough_takes_the_keys_from_the_pane_beside_it";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        let split = |cx: &mut VisualTestContext| {
            workspace
                .update(cx, |ws, _, cx| {
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["focused_block_id"] = json!("b2");
                    let layer = &mut snapshot["windows"][0]["layers"][0];
                    let shell = json!({"block_id": "b2", "flavor": session::SHELL_FLAVOR, "ui": ["terminal"]});
                    layer["blocks"].as_array_mut().unwrap().truncate(1);
                    layer["blocks"].as_array_mut().unwrap().push(shell);
                    layer["layout"] = json!({"split": {
                        "direction": "horizontal", "ratio": 0.6,
                        "before": {"block_id": "b1"}, "after": {"block_id": "b2"},
                    }});
                    show_test_snapshot(ws, snapshot);
                    ws.focus_pane("b2", cx);
                    assert_eq!(ws.chosen_pane(), Some("b2"));
                    cx.notify();
                })
                .unwrap();
        };
        workspace
            .update(cx, |ws, _, _| {
                ws.rt = rt.handle().clone();
                let connection = ctl.connection();
                bootstrap_test_control(ws, ctl, connection);
            })
            .unwrap();
        show(workspace, cx, "agents");
        for (what, part) in [("the picture", 0), ("the heading", 1), ("Continue", 2)] {
            split(cx);
            draw(cx);
            draw(cx);
            let at = drawn(workspace, cx)[part].center();
            cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
            assert_eq!(
                workspace.update(cx, |ws, _, _| ws.chosen_pane().map(str::to_owned)).unwrap(),
                Some("b1".into()),
                "{what}"
            );
            cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
        }
        draw(cx);
        assert_eq!(step(workspace, cx), "migrate");
        press(cx, "shift-tab");
        press(cx, "enter");
        assert_eq!(step(workspace, cx), "agents", "the walkthrough gets the keys that follow the click");
    });
}
