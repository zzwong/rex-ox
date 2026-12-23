use std::{sync::Arc, time::Duration};

use serde_json::json;

use super::*;
use crate::{
    onboarding::FLAVOR,
    workspace::{
        Workspace, bind_keys,
        tests::{
            focused_pane_view, mark_test_attached, show_test_session, show_test_snapshot, with_test_text_workspace,
        },
    },
};

pub(in crate::onboarding) const FRAME: Duration = Duration::from_millis(16);

fn opacities(frame: &StepFrame) -> Vec<(&str, f32)> {
    frame.leaving.iter().chain([&frame.page]).map(|page| (page.step.as_str(), page.opacity)).collect()
}

#[::core::prelude::v1::test]
fn the_old_page_goes_before_the_new_one_has_come() {
    let start = Instant::now();
    for (from, to) in [("", "appearance"), ("appearance", "")] {
        let mut motion = StepMotion::default();
        let first = motion.frame("b1", from, Style::Snappy, start);
        assert!(first.entered && !first.moving(), "the first page shown is just there");
        assert_eq!(opacities(&first), [(from, 1.0)]);

        let frame = motion.frame("b1", to, Style::Snappy, start);
        assert!(frame.entered && frame.moving() && frame.page.live);
        let [(old, leaving), (new, coming)] = opacities(&frame)[..] else { panic!("both pages must show") };
        assert_eq!((old, new), (from, to));
        assert!(leaving > 0.8 && leaving < 1.0 && coming > 0.0 && coming < 0.2, "{leaving} {coming}");
        assert!(!frame.leaving[0].live);

        let frame = motion.frame("b1", to, Style::Snappy, start + Duration::from_millis(150));
        assert!(frame.leaving.is_empty() && frame.moving() && !frame.entered);
        let frame = motion.frame("b1", to, Style::Snappy, start + Duration::from_millis(280));
        assert!(!frame.moving());
        assert_eq!(opacities(&frame), [(to, 1.0)]);
    }
}

#[::core::prelude::v1::test]
fn a_page_called_back_comes_from_what_still_shows_of_it() {
    let start = Instant::now();
    let mut motion = StepMotion::default();
    motion.frame("b1", "", Style::Snappy, start);
    motion.frame("b1", "appearance", Style::Snappy, start);
    let midway = start + Duration::from_millis(48);
    let before = motion.frame("b1", "appearance", Style::Snappy, midway);
    let after = motion.frame("b1", "", Style::Snappy, midway);
    let [(_, left), (_, came)] = opacities(&before)[..] else { panic!("both pages must show") };
    let [(old, leaving), (new, coming)] = opacities(&after)[..] else { panic!("both pages must show") };
    assert_eq!((old, new), ("appearance", ""));
    assert!(leaving <= came && leaving > came - 0.2, "{came} jumped to {leaving}");
    assert!(coming >= left && coming < left + 0.2, "{left} jumped to {coming}");
}

#[::core::prelude::v1::test]
fn motion_off_or_a_new_walkthrough_is_a_cut() {
    let now = Instant::now();
    let mut motion = StepMotion::default();
    motion.frame("b1", "", Style::Off, now);
    let frame = motion.frame("b1", "appearance", Style::Off, now);
    assert!(!frame.moving());
    assert_eq!(opacities(&frame), [("appearance", 1.0)]);
    let frame = motion.frame("b2", "agents", Style::Snappy, now);
    assert!(!frame.moving());
    assert_eq!(opacities(&frame), [("agents", 1.0)]);
    motion.cut();
    let frame = motion.frame("b2", "migrate", Style::Snappy, now);
    assert_eq!(opacities(&frame), [("migrate", 1.0)]);
}

pub(in crate::onboarding) fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The walkthrough on its first page, drawn and at rest.
pub(in crate::onboarding) fn with_walkthrough(
    module: &str,
    name: &str,
    style: Style,
    test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext),
) {
    with_walkthrough_text(module, name, style, |text| text, test);
}

pub(in crate::onboarding) fn with_walkthrough_text(
    module: &str,
    name: &str,
    style: Style,
    text: impl FnOnce(Arc<dyn PlatformTextSystem>) -> Arc<dyn PlatformTextSystem>,
    test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext),
) {
    with_test_text_workspace(module, name, text, |workspace, cx| {
        cx.update(|_, cx| bind_keys(cx));
        cx.simulate_window_resize(workspace.into(), size(px(1000.0), px(800.0)));
        workspace
            .update(cx, |ws, window, cx| {
                show_test_session(ws, "lab-steps");
                let mut snapshot = focused_pane_view(FLAVOR);
                let layer = &mut snapshot["windows"][0]["layers"][0];
                layer["kind"] = json!("tiled");
                layer["layout"] = json!({"block_id": "b1"});
                show_test_snapshot(ws, snapshot);
                mark_test_attached(ws);
                ws.motion = style;
                ws.onboarding_steps.insert("b1".into(), String::new());
                ws.surface.focus.focus(window, cx);
            })
            .unwrap();
        draw(cx);
        draw(cx);
        rest(cx);
        test(workspace, cx);
    });
}

fn go(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext, step: &str) {
    workspace
        .update(cx, |ws, _, cx| {
            ws.onboarding_steps.insert("b1".into(), step.into());
            cx.notify();
        })
        .unwrap();
    draw(cx);
}

pub(in crate::onboarding) fn step(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> String {
    workspace.update(cx, |ws, _, _| ws.onboarding_steps["b1"].clone()).unwrap()
}

pub(in crate::onboarding) fn drawn(
    workspace: WindowHandle<Workspace>,
    cx: &mut VisualTestContext,
) -> [Bounds<Pixels>; 3] {
    workspace.update(cx, |ws, _, _| ws.onboarding_motion.parts.borrow().drawn.map(Option::unwrap)).unwrap()
}

/// Draws the frames the window asks for until it asks for none.
pub(in crate::onboarding) fn rest(cx: &mut VisualTestContext) -> usize {
    let mut frames = 0;
    while cx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
        cx.background_executor.advance_clock(FRAME);
        draw(cx);
        frames += 1;
        assert!(frames < 60, "the window never comes to rest");
    }
    frames
}

fn distance(a: Bounds<Pixels>, b: Bounds<Pixels>) -> f32 {
    let d = a.center() - b.center();
    d.x.as_f32().hypot(d.y.as_f32())
}

#[::core::prelude::v1::test]
fn the_shared_parts_travel_both_ways_and_then_the_window_rests() {
    let name = "the_shared_parts_travel_both_ways_and_then_the_window_rests";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        let welcome = drawn(workspace, cx);
        go(workspace, cx, "appearance");
        let first = drawn(workspace, cx);
        let frames = rest(cx);
        assert!((16..=19).contains(&frames), "280 ms at 60 Hz took {frames} frames");
        let appearance = drawn(workspace, cx);
        assert_eq!(welcome[0].size, size(px(128.0), px(128.0)));
        assert_eq!(appearance[0].size, size(px(64.0), px(64.0)));
        assert!(appearance[2].center().y > welcome[2].center().y + px(100.0), "{welcome:?} {appearance:?}");
        for i in 0..3 {
            assert!(distance(first[i], welcome[i]) > 0.5, "part {i} did not set off");
            assert!(distance(first[i], welcome[i]) < 0.2 * distance(appearance[i], welcome[i]), "part {i} jumped");
        }
        go(workspace, cx, "");
        let back = drawn(workspace, cx);
        for i in 0..3 {
            assert!(distance(back[i], appearance[i]) < 0.2 * distance(appearance[i], welcome[i]), "part {i} jumped");
        }
        rest(cx);
        assert_eq!(drawn(workspace, cx), welcome);
    });
}

#[::core::prelude::v1::test]
fn a_change_midway_starts_from_where_things_are() {
    with_walkthrough(module_path!(), "a_change_midway_starts_from_where_things_are", Style::Snappy, |workspace, cx| {
        let welcome = drawn(workspace, cx);
        go(workspace, cx, "appearance");
        for _ in 0..4 {
            cx.background_executor.advance_clock(FRAME);
            go(workspace, cx, "appearance");
        }
        let midway = drawn(workspace, cx);
        assert!(distance(midway[2], welcome[2]) > 50.0);
        go(workspace, cx, "finish");
        let turned = drawn(workspace, cx);
        for i in 0..3 {
            assert!(distance(turned[i], midway[i]) < 30.0, "part {i} went from {:?} to {:?}", midway[i], turned[i]);
        }
        rest(cx);
    });
}

#[::core::prelude::v1::test]
fn clicks_and_keys_go_to_the_new_page_from_its_first_frame() {
    with_walkthrough(
        module_path!(),
        "clicks_and_keys_go_to_the_new_page_from_its_first_frame",
        Style::Snappy,
        |workspace, cx| {
            go(workspace, cx, "finish");
            let skip = {
                let at = drawn(workspace, cx)[2];
                point(at.center().x, at.bottom() + px(20.0))
            };
            go(workspace, cx, "appearance");
            // The first page's Skip still shows here, but it is only a picture.
            cx.simulate_click(skip, Default::default());
            assert_eq!(step(workspace, cx), "appearance");
            assert!(!workspace.update(cx, |ws, _, _| ws.settings.onboarded).unwrap());

            go(workspace, cx, "");
            let main = drawn(workspace, cx)[2].center();
            cx.simulate_click(main, Default::default());
            assert_eq!(step(workspace, cx), "appearance", "the main button takes a click where it is drawn");

            go(workspace, cx, "");
            workspace.update(cx, |ws, window, cx| ws.surface.focus.focus(window, cx)).unwrap();
            go(workspace, cx, "appearance");
            for key in ["shift-tab", "shift-tab", "enter"] {
                let keystroke = Keystroke::parse(key).unwrap();
                cx.simulate_event(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                });
                cx.simulate_event(KeyUpEvent { keystroke });
                draw(cx);
            }
            assert_eq!(step(workspace, cx), "", "Shift+Tab reaches Back in the first frame");
        },
    );
}

#[::core::prelude::v1::test]
fn a_press_on_a_moving_button_still_counts() {
    let name = "a_press_on_a_moving_button_still_counts";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        go(workspace, cx, "appearance");
        go(workspace, cx, "");
        let run = |cx: &mut VisualTestContext, frames: usize| {
            for _ in 0..frames {
                cx.background_executor.advance_clock(FRAME);
                go(workspace, cx, "");
            }
        };
        run(cx, 1);
        let pressed = drawn(workspace, cx)[2];
        cx.simulate_mouse_down(pressed.center(), MouseButton::Left, Default::default());
        run(cx, 30);
        assert_eq!(drawn(workspace, cx)[2], pressed, "the button moved from under the pointer");
        // Elsewhere, so that it isn't a click and the way goes on.
        cx.simulate_mouse_up(pressed.center() - point(px(0.0), px(200.0)), MouseButton::Left, Default::default());
        assert_eq!(step(workspace, cx), "");
        run(cx, 1);
        let on = drawn(workspace, cx)[2];
        run(cx, 1);
        let next = drawn(workspace, cx)[2];
        assert!(distance(on, pressed) > 0.0 && distance(next, on) > 0.0, "{pressed:?} jumped to {on:?}");
        let on = next;

        cx.simulate_mouse_down(on.center(), MouseButton::Left, Default::default());
        run(cx, 5);
        cx.simulate_mouse_up(on.center(), MouseButton::Left, Default::default());
        assert_eq!(step(workspace, cx), "appearance");

        go(workspace, cx, "appearance");
        rest(cx);
        let main = drawn(workspace, cx)[2];
        go(workspace, cx, "");
        rest(cx);
        go(workspace, cx, "appearance");
        let back = point(main.left() - px(10.0 + 17.0), main.center().y);
        cx.simulate_mouse_down(back, MouseButton::Left, Default::default());
        for _ in 0..5 {
            cx.background_executor.advance_clock(FRAME);
            go(workspace, cx, "appearance");
        }
        cx.simulate_mouse_up(back, MouseButton::Left, Default::default());
        assert_eq!(step(workspace, cx), "", "Back takes a press that starts while the page is moving");
    });
}

#[::core::prelude::v1::test]
fn a_step_change_with_motion_off_asks_for_no_frames() {
    with_walkthrough(
        module_path!(),
        "a_step_change_with_motion_off_asks_for_no_frames",
        Style::Off,
        |workspace, cx| {
            go(workspace, cx, "appearance");
            let at = drawn(workspace, cx);
            assert_eq!(rest(cx), 0);
            draw(cx);
            assert_eq!(drawn(workspace, cx), at);
        },
    );
}

#[::core::prelude::v1::test]
fn a_screen_reader_meets_only_the_new_page() {
    with_walkthrough(module_path!(), "a_screen_reader_meets_only_the_new_page", Style::Snappy, |workspace, cx| {
        cx.simulate_accessibility_activation();
        draw(cx);
        go(workspace, cx, "appearance");
        let labels = cx.update(|window, _| {
            let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
            let nodes = tree["nodes"].as_object().unwrap().values();
            nodes.filter_map(|node| node["aria"]["label"].as_str().map(str::to_owned)).collect::<Vec<_>>()
        });
        let count = |label: &str| labels.iter().filter(|l| *l == label).count();
        assert_eq!((count("Continue"), count("Back"), count("Skip for now")), (1, 1, 0), "{labels:?}");
    });
}

/// Shows the appearance step with its theme row, which loads on another thread,
/// and the agents looked up already for the step after it.
pub(in crate::onboarding) fn load_themes(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) {
    workspace
        .update(cx, |ws, _, _| {
            ws.onboarding_agents = Some(crate::integrations::parse_status_json(r#"{"harnesses":[]}"#));
            ws.onboarding_agy = Some(false);
        })
        .unwrap();
    go(workspace, cx, "appearance");
    for _ in 0..200 {
        cx.run_until_parked();
        draw(cx);
        if workspace.update(cx, |ws, _, _| ws.onboarding_themes.row_scroll(true).is_some()).unwrap() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    rest(cx);
}

#[::core::prelude::v1::test]
fn a_press_on_a_moving_button_reaches_nothing_under_it() {
    let name = "a_press_on_a_moving_button_reaches_nothing_under_it";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        load_themes(workspace, cx);
        let state = |cx: &mut VisualTestContext| {
            let settings = |ws: &mut Workspace, _: &mut Window, _: &mut Context<Workspace>| ws.settings.clone();
            (step(workspace, cx), workspace.update(cx, settings).unwrap())
        };
        let settings = state(cx).1;
        let frames = |cx: &mut VisualTestContext, count: usize| {
            for _ in 0..count {
                cx.background_executor.advance_clock(FRAME);
                draw(cx);
            }
        };
        for (from, to, next) in [("", "appearance", "agents"), ("appearance", "", "appearance")] {
            for wait in 3..12 {
                workspace.update(cx, |ws, _, _| ws.motion = Style::Off).unwrap();
                go(workspace, cx, from);
                workspace.update(cx, |ws, _, _| ws.motion = Style::Snappy).unwrap();
                go(workspace, cx, to);
                frames(cx, wait);
                let button = drawn(workspace, cx)[2].center();
                cx.simulate_mouse_move(button, None, Default::default());
                cx.simulate_mouse_down(button, MouseButton::Left, Default::default());
                frames(cx, 5);
                cx.simulate_mouse_up(button, MouseButton::Left, Default::default());
                let pressed = state(cx);
                assert_eq!(pressed, (next.to_owned(), settings.clone()), "frame {wait} on the way to {to:?}");
            }
        }
        go(workspace, cx, "");
    });
}

#[::core::prelude::v1::test]
fn a_release_the_window_never_hears_of_lets_the_button_go_on() {
    let name = "a_release_the_window_never_hears_of_lets_the_button_go_on";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        for how in ["losing the keyboard", "being hidden"] {
            cx.update(|window, _| window.activate_window());
            cx.simulate_visibility_change(WindowVisibility::Visible);
            cx.run_until_parked();
            go(workspace, cx, "");
            rest(cx);
            go(workspace, cx, "appearance");
            let frames = |cx: &mut VisualTestContext, count: usize| {
                for _ in 0..count {
                    cx.background_executor.advance_clock(FRAME);
                    draw(cx);
                }
            };
            frames(cx, 2);
            let pressed = drawn(workspace, cx)[2];
            cx.simulate_mouse_down(pressed.center(), MouseButton::Left, Default::default());
            frames(cx, 4);
            assert_eq!(drawn(workspace, cx)[2], pressed, "the press holds it");
            match how {
                "being hidden" => cx.simulate_visibility_change(WindowVisibility::Hidden),
                _ => cx.deactivate_window(),
            }
            frames(cx, 2);
            assert!(distance(drawn(workspace, cx)[2], pressed) > 0.0, "{how} left it where it was");
            cx.simulate_mouse_up(point(px(2.0), px(2.0)), MouseButton::Left, Default::default());
        }
    });
}
