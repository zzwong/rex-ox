use super::*;
use crate::{
    integrations::parse_status_json,
    motion::Style,
    onboarding::{
        MigrationChoice,
        steps::tests::{draw, rest, step, with_walkthrough},
    },
    settings::{ColorScheme, ToolbarLayout},
};

fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
    cx.simulate_event(KeyUpEvent { keystroke });
    draw(cx);
}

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
        // The themes load on another thread.
        for _ in 0..200 {
            cx.run_until_parked();
            draw(cx);
            let has = |ws: &mut Workspace, _: &mut Window, _: &mut Context<Workspace>| {
                ws.current_stops().is_some_and(|stops| stops.order.iter().any(|(id, _)| *id == "onboarding-themes"))
            };
            if workspace.update(cx, has).unwrap() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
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
        let rings = |cx: &mut VisualTestContext| {
            let ink = workspace.update(cx, |ws, _, _| color(Theme::ink_on(ws.interface_theme().bg))).unwrap();
            cx.update(|window, _| {
                let quads = window.painted_quads();
                let ring = quads.iter().filter(|q| q.border_color == ink && q.border_widths.top.0 > 0.0);
                ring.map(|q| (q.bounds, q.content_mask.bounds)).collect::<Vec<_>>()
            })
        };
        assert!(rings(cx).is_empty());
        press(cx, "tab");
        press(cx, "tab");
        rest(cx);
        let rings = rings(cx);
        // A border is drawn a side at a time, each side in a mask of its own.
        let (ring, first) = rings.first().copied().expect("a ring");
        assert!(rings.iter().all(|(bounds, _)| *bounds == ring), "{rings:?}");
        let view = rings.iter().fold(first, |view, (_, mask)| view.union(mask));
        assert_eq!(view, ring, "the page hides part of the ring");
    });
}
