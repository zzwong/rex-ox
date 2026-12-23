use std::time::Duration;

use serde_json::json;

use super::*;
use crate::{
    last_session::state_dir,
    onboarding::steps::tests::{FRAME, draw, drawn, rest, step, with_walkthrough},
    settings::Settings,
    workspace::Opening as Destination,
};

fn window_of(width: f32, height: f32) -> Bounds<Pixels> {
    Bounds { origin: point(px(12.0), px(7.0)), size: size(px(width), px(height)) }
}

#[::core::prelude::v1::test]
fn the_hole_ends_larger_than_any_window() {
    let outline = Art::load().unwrap().outline;
    for (width, height) in [(900.0, 620.0), (1000.0, 800.0), (3840.0, 2160.0), (420.0, 1500.0)] {
        let window = window_of(width, height);
        let scale = outline.covering(window);
        let edge = outline.at(window, scale);
        for corner in [window.origin, window.top_right(), window.bottom_left(), window.bottom_right()] {
            assert!(inside(&edge, &corner), "{corner:?} of {width}x{height} is outside at {scale}");
        }
        assert!(!edge.iter().any(|p| window.contains(p)), "an edge still crosses {width}x{height}");
        let sooner = outline.at(window, scale * 0.8);
        assert!(!sooner.iter().any(|p| window.contains(p)), "{width}x{height} is only just covered");
        let smaller = outline.at(window, scale * 0.5);
        assert!(smaller.iter().any(|p| window.contains(p)), "{scale} is more than {width}x{height} needs");
    }
    let approved = outline.covering(window_of(1000.0, 800.0));
    assert!((approved - 13.0).abs() < 0.01, "{approved}");
}

#[::core::prelude::v1::test]
fn the_edge_never_crosses_itself() {
    // Where it did, the hole would have a hole of its own.
    let edge = Art::load().unwrap().outline.at(window_of(1000.0, 800.0), 10.0);
    let next = |i: usize| edge[(i + 1) % edge.len()];
    let side = |a: Point<Pixels>, b: Point<Pixels>, p: Point<Pixels>| {
        ((b.x - a.x).as_f32() * (p.y - a.y).as_f32() - (b.y - a.y).as_f32() * (p.x - a.x).as_f32()).signum()
    };
    for (i, a) in edge.iter().copied().enumerate() {
        for (j, c) in edge.iter().copied().enumerate().skip(i + 2).take_while(|(j, _)| (j + 1) % edge.len() != i) {
            let (b, d) = (next(i), next(j));
            let crosses = side(a, b, c) != side(a, b, d) && side(c, d, a) != side(c, d, b);
            assert!(!crosses, "sides {i} and {j} cross at {a:?}");
        }
    }
}

#[::core::prelude::v1::test]
fn the_picture_and_the_outline_line_up() {
    let art = Art::load().unwrap();
    let window = window_of(1000.0, 800.0);
    let square = art.robot_in(window, 1.0);
    assert_eq!(square.size, size(px(330.0), px(330.0)));
    let off = square.center() - window.center();
    assert!((off.x.as_f32() - 9.0).abs() < 0.01 && (off.y.as_f32() - 20.0).abs() < 0.01, "{off:?}");
    let edge = art.outline.at(window, 1.0);
    let picture = art.robot(Light { eye: 1.0, spread: 1.0 });
    let pixels = picture.as_bytes(0).unwrap();
    for (i, alpha) in pixels.iter().skip(3).step_by(4).enumerate().step_by(97) {
        let at = point((i % 512) as f32 + 0.5, (i / 512) as f32 + 0.5).map(|v| px(v * 330.0 / 512.0));
        if *alpha > 200 {
            assert!(inside(&edge, &(square.origin + at)), "the robot shows outside his outline at {at:?}");
        }
    }
}

#[::core::prelude::v1::test]
fn nothing_is_painted_beyond_rounded_corners() {
    let window = window_of(1000.0, 800.0);
    let gaps = corner_gaps(window, Corners::all(px(12.0)));
    let corners = [window.origin, window.top_right(), window.bottom_right(), window.bottom_left()];
    assert_eq!(gaps.len(), 4);
    for (gap, corner) in gaps.iter().zip(corners) {
        let inward = (window.center() - corner).map(|v| px(v.as_f32().signum()));
        assert!(inside(gap, &(corner + inward)), "the gap at {corner:?} is not cut out");
        assert!(!inside(gap, &(corner + inward * 6.0)), "the cut at {corner:?} goes into the window");
    }
    assert!(corner_gaps(window, Corners::default()).is_empty());

    let cuts = |width: f32, height: f32| {
        let edge = box_around(&[
            window.center() - point(px(width), px(height)),
            window.center() + point(px(width), px(height)),
        ]);
        without_corners(edge.to_vec(), window, Corners::all(px(12.0))).len() - 1
    };
    assert_eq!(cuts(600.0, 500.0), 4);
    // A cut the box doesn't reach would be filled instead.
    assert_eq!((cuts(600.0, 100.0), cuts(100.0, 500.0), cuts(100.0, 100.0)), (0, 0, 0));
    let outline = Art::load().unwrap().outline;
    let hole = |scale| without_corners(outline.at(window, scale), window, Corners::all(px(12.0))).len() - 1;
    assert_eq!((hole(1.0), hole(outline.covering(window))), (0, 4));
}

/// Steps the clock at 60 Hz and gives each moment until the opening ends.
fn run(clock: &mut Clock, start: Instant, ready: impl Fn(Duration) -> bool) -> Vec<f32> {
    (0..600)
        .map_while(|frame| {
            let passed = Duration::from_micros(16_667 * frame);
            clock.step(ready(passed), start + passed)
        })
        .collect()
}

#[::core::prelude::v1::test]
fn a_ready_page_is_opened_onto_without_a_wait() {
    let moments = run(&mut Clock::default(), Instant::now(), |_| true);
    assert_eq!(moments[0], 0.0);
    assert!((71..=73).contains(&moments.len()), "1.2 s at 60 Hz took {} frames", moments.len());
}

#[::core::prelude::v1::test]
fn a_late_page_holds_the_lit_robot() {
    let moments = run(&mut Clock::default(), Instant::now(), |passed| passed > Duration::from_secs(1));
    let held = moments.iter().filter(|t| **t == beats::DIP.from).count();
    assert!((20..=23).contains(&held), "held for {held} frames");
    let look = Look::at(beats::DIP.from);
    assert_eq!(
        (look.light, look.robot_scale, look.amber, look.hole),
        (Light { eye: 1.0, spread: 1.0 }, 1.0, 0.0, None)
    );

    let moments = run(&mut Clock::default(), Instant::now(), |_| false);
    let held = moments.iter().filter(|t| **t == beats::DIP.from).count();
    assert!((118..=121).contains(&held), "2 s at 60 Hz is not {held} frames");
    assert!(moments.last().unwrap() > &1.15, "the opening must end even so");
}

#[::core::prelude::v1::test]
fn a_slow_frame_does_not_skip_ahead() {
    let (mut clock, start) = (Clock::default(), Instant::now());
    clock.step(true, start);
    assert!(clock.step(true, start + Duration::from_secs(3)).unwrap() < 0.06);
}

#[::core::prelude::v1::test]
fn the_robot_is_behind_the_amber_before_the_hole_opens() {
    let filled = Look::at(beats::FILL.to);
    assert_eq!((filled.amber, filled.glow, filled.hole), (1.0, 0.0, None));
    assert_eq!(Look::at(beats::GROW.from).hole, Some(0.0));
    assert_eq!(Look::at(beats::GROW.to), Look { hole: Some(1.0), amber: 0.0, ..filled });
}

#[::core::prelude::v1::test]
fn it_plays_once_and_never_when_that_cannot_be_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state/rex-gui");
    assert!(claim(&state).unwrap());
    assert!(!claim(&state).unwrap());
    let blocked = dir.path().join("file");
    fs::write(&blocked, "").unwrap();
    assert!(claim(&blocked).is_err());
}

#[::core::prelude::v1::test]
fn a_window_put_back_is_not_a_first_launch() {
    assert!(Workspace::opens_fresh(&Destination::Pick(None)));
    assert!(!Workspace::opens_fresh(&Destination::Restore("s1".into())));
}

#[::core::prelude::v1::test]
fn only_a_newcomer_is_due_the_opening() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    assert!(is_due(&state));
    fs::create_dir(&state).unwrap();
    // The first launch itself leaves these before its window opens.
    for own in ["attention.json", "attention.lock", "workspace-window.lock"] {
        fs::write(state.join(own), "").unwrap();
    }
    assert!(is_due(&state));
    for earlier in EARLIER_RUN {
        fs::create_dir(state.join(earlier)).unwrap();
        assert!(!is_due(&state), "{earlier} is from an earlier run");
        put_off(&state).unwrap();
        assert!(is_due(&state), "the launch that left {earlier} never got to play it");
        fs::remove_file(state.join(DUE)).unwrap();
        fs::remove_dir(state.join(earlier)).unwrap();
    }
    put_off(&state).unwrap();
    assert!(claim(&state).unwrap());
    assert!(!state.join(DUE).exists() && !is_due(&state));
}

fn first_launch(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> bool {
    let started = workspace
        .update(cx, |ws, window, cx| {
            // Every launch is a run of its own.
            if cx.has_global::<Offered>() {
                cx.remove_global::<Offered>();
            }
            ws.opening = Opening::first_launch(true, true, ws.settings.animation_style, window, cx);
            cx.notify();
            ws.opening.is_some()
        })
        .unwrap();
    draw(cx);
    started
}

fn playing(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.update(cx, |ws, _, _| ws.opening.is_some()).unwrap()
}

/// Draws the frames the window asks for, and gives how many it drew before the opening ended.
fn play(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> usize {
    let mut frames = 0;
    while playing(workspace, cx) {
        assert!(cx.update(|window, cx| window.simulate_next_frame(cx)) > 0, "the opening stopped at frame {frames}");
        cx.background_executor.advance_clock(FRAME);
        draw(cx);
        frames += 1;
        assert!(frames < 400, "the opening never ends");
    }
    frames
}

fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
    cx.simulate_event(KeyUpEvent { keystroke });
    draw(cx);
}

fn covered(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| {
        let whole = window.viewport_size().scale(window.scale_factor());
        window.painted_quads().iter().any(|q| q.background.as_solid() == Some(color(DARK)) && q.bounds.size == whole)
    })
}

#[::core::prelude::v1::test]
fn it_covers_the_window_then_leaves_the_page_at_rest() {
    let name = "it_covers_the_window_then_leaves_the_page_at_rest";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        let page = drawn(workspace, cx);
        assert!(!covered(cx));
        assert!(first_launch(workspace, cx));
        assert!(covered(cx), "the first frame must be dark from edge to edge");
        assert!(state_dir().unwrap().join(PLAYED).exists());
        assert!(!Settings::file_exists(), "the walkthrough isn't finished because the opening played");
        let frames = play(workspace, cx);
        assert!((73..=78).contains(&frames), "1.2 s in 16 ms steps took {frames} frames");
        assert!(!covered(cx));
        assert!(rest(cx) <= 1, "an idle window must not draw");
        assert_eq!(drawn(workspace, cx), page);
        assert!(!first_launch(workspace, cx), "it plays once");
    });
}

fn left(name: &str) -> bool {
    state_dir().unwrap().join(name).exists()
}

/// Puts the state directory back as it was before the first launch.
fn forget() {
    for name in [PLAYED, DUE] {
        let _ = fs::remove_file(state_dir().unwrap().join(name));
    }
}

/// Sets what the desktop has said about motion, if anything.
fn desktop_says(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext, says: Option<Style>) {
    cx.update(|_, cx| {
        cx.set_global(motion::SystemMotion(says.unwrap_or(Style::Off)));
        match says {
            None => cx.set_global(MotionUnknown),
            Some(_) if cx.has_global::<MotionUnknown>() => drop(cx.remove_global::<MotionUnknown>()),
            Some(_) => {}
        }
    });
    workspace.update(cx, |ws, _, _| ws.motion = says.unwrap_or(Style::Off)).unwrap();
}

/// A launch whose desktop never answers.
fn put_it_off(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) {
    desktop_says(workspace, cx, None);
    workspace.update(cx, |ws, _, _| ws.onboarding_steps.insert("b1".into(), String::new())).unwrap();
    assert!(first_launch(workspace, cx));
    play(workspace, cx);
    assert!(left(DUE) && !left(PLAYED));
}

fn robot(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.update(cx, |ws, _, _| ws.opening.as_ref().is_some_and(|opening| opening.robot.is_some())).unwrap()
}

#[::core::prelude::v1::test]
fn a_page_shown_without_it_for_a_reason_uses_it_up() {
    let name = "a_page_shown_without_it_for_a_reason_uses_it_up";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        type Shown = fn(WindowHandle<Workspace>, &mut VisualTestContext);
        let reasons: [(&str, Shown); 5] = [
            ("the desktop allows no motion", |workspace, cx| {
                desktop_says(workspace, cx, Some(Style::Off));
                assert!(!first_launch(workspace, cx));
            }),
            ("it says so a moment later", |workspace, cx| {
                assert!(first_launch(workspace, cx));
                desktop_says(workspace, cx, Some(Style::Off));
                draw(cx);
                assert!(!playing(workspace, cx));
            }),
            ("a question comes first", |workspace, cx| {
                assert!(first_launch(workspace, cx));
                workspace.update(cx, |ws, _, _| ws.toast("Lab error", true)).unwrap();
                draw(cx);
                assert!(!playing(workspace, cx));
                workspace.update(cx, |ws, _, _| ws.toast = None).unwrap();
            }),
            ("the user presses a key in the dark", |workspace, cx| {
                assert!(first_launch(workspace, cx));
                press(cx, "a");
                assert!(!playing(workspace, cx));
            }),
            ("a session was asked for", |workspace, cx| {
                cx.update(|_, cx| {
                    cx.remove_global::<Offered>();
                });
                let asked_for = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    Opening::first_launch(false, true, ws.settings.animation_style, window, cx).is_none()
                };
                assert!(workspace.update(cx, asked_for).unwrap());
            }),
        ];
        for (reason, shown) in reasons {
            forget();
            put_it_off(workspace, cx);
            shown(workspace, cx);
            assert!(!left(DUE), "{reason}");
            desktop_says(workspace, cx, Some(Style::Snappy));
            assert!(!first_launch(workspace, cx), "{reason}");
        }
    });
}

#[::core::prelude::v1::test]
fn it_never_plays_over_a_later_page() {
    with_walkthrough(module_path!(), "it_never_plays_over_a_later_page", Style::Snappy, |workspace, cx| {
        let hears = |cx: &mut VisualTestContext, step: &str| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.onboarding_step_changed(&json!({"block_id": "b1", "payload": {"step": step}}), cx)
                })
                .unwrap();
            draw(cx);
        };
        put_it_off(workspace, cx);
        hears(cx, "");
        assert!(left(DUE), "the first page is still the one to open onto");
        hears(cx, "appearance");
        desktop_says(workspace, cx, Some(Style::Snappy));
        assert!(!left(DUE) && !first_launch(workspace, cx), "the user went on without it");

        // Another client can move the walkthrough on while this one isn't running.
        for (step, plays) in [("appearance", false), ("", true)] {
            forget();
            put_it_off(workspace, cx);
            desktop_says(workspace, cx, Some(Style::Snappy));
            workspace.update(cx, |ws, _, _| ws.onboarding_steps.clear()).unwrap();
            assert!(first_launch(workspace, cx));
            for _ in 0..12 {
                cx.background_executor.advance_clock(FRAME);
                draw(cx);
            }
            assert!(covered(cx) && !robot(workspace, cx), "it isn't known which page this is");
            hears(cx, step);
            assert_eq!((robot(workspace, cx), covered(cx)), (plays, plays), "{step:?}");
        }
        hears(cx, "finish");
        assert!(!playing(workspace, cx), "it had begun when the server said where the walkthrough is");

        forget();
        put_it_off(workspace, cx);
        desktop_says(workspace, cx, Some(Style::Snappy));
        workspace.update(cx, |ws, _, _| ws.onboarding_steps.clear()).unwrap();
        assert!(first_launch(workspace, cx));
        let frames = play(workspace, cx);
        assert!((18..=20).contains(&frames), "it waited {frames} frames to hear which page this is");
        assert!(left(PLAYED) && !left(DUE), "the desktop did answer");
        hears(cx, "");
    });
}

#[::core::prelude::v1::test]
fn with_motion_off_the_page_is_there_from_the_first_frame() {
    let name = "with_motion_off_the_page_is_there_from_the_first_frame";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        for unknown in [false, true] {
            if unknown {
                cx.update(|_, cx| cx.set_global(MotionUnknown));
            }
            workspace.update(cx, |ws, _, _| ws.settings.animation_style = AnimationStyle::Off).unwrap();
            forget();
            assert!(!first_launch(workspace, cx), "the app's own setting needs no answer from the desktop");
            assert!(!covered(cx));
        }
        cx.update(|_, cx| cx.remove_global::<MotionUnknown>());
        cx.update(|_, cx| cx.set_global(motion::SystemMotion(Style::Off)));
        workspace.update(cx, |ws, _, _| ws.settings.animation_style = AnimationStyle::Snappy).unwrap();
        forget();
        assert!(!first_launch(workspace, cx), "the desktop has said no");
        forget();
        cx.update(|_, cx| cx.set_global(motion::SystemMotion(Style::Natural)));
        assert!(first_launch(workspace, cx));
        workspace.update(cx, |ws, _, _| ws.motion = Style::Off).unwrap();
        draw(cx);
        assert!(!playing(workspace, cx), "turning motion off ends it");
    });
}

#[::core::prelude::v1::test]
fn motion_off_in_the_environment_needs_no_answer_from_the_desktop() {
    let name = "motion_off_in_the_environment_needs_no_answer_from_the_desktop";
    let off = |child: &mut std::process::Command, _: &Path| {
        child.env("REX_GUI_MOTION", "off");
    };
    if !crate::workspace::tests::test_workspace_child(module_path!(), name, off) {
        return;
    }
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        cx.update(|_, cx| cx.set_global(MotionUnknown));
        assert!(!first_launch(workspace, cx) && !covered(cx));
    });
}

#[::core::prelude::v1::test]
fn it_waits_in_plain_dark_for_the_desktop_and_not_for_long() {
    let name = "it_waits_in_plain_dark_for_the_desktop_and_not_for_long";
    with_walkthrough(module_path!(), name, Style::Off, |workspace, cx| {
        let launch = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.set_global(MotionUnknown));
            workspace.update(cx, |ws, _, _| ws.motion = Style::Off).unwrap();
            assert!(first_launch(workspace, cx), "an unknown answer is not a no");
        };
        let robot = |cx: &mut VisualTestContext| robot(workspace, cx);
        launch(cx);
        assert!(covered(cx) && !robot(cx), "the robot may not be allowed to show");
        cx.update(|_, cx| cx.remove_global::<MotionUnknown>());
        draw(cx);
        assert!(!playing(workspace, cx) && !left(DUE), "the desktop said no");
        forget();

        launch(cx);
        let frames = play(workspace, cx);
        assert!((18..=20).contains(&frames), "300 ms in 16 ms steps took {frames} frames");
        assert!(!left(PLAYED), "a slow desktop used it up");

        fs::write(state_dir().unwrap().join("last-session.json"), "{}").unwrap();
        launch(cx);
        for _ in 0..10 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.background_executor.advance_clock(FRAME);
            draw(cx);
        }
        assert!(covered(cx) && !robot(cx) && !left(PLAYED));
        cx.update(|_, cx| cx.remove_global::<MotionUnknown>());
        workspace.update(cx, |ws, _, _| ws.motion = Style::Snappy).unwrap();
        draw(cx);
        assert!(robot(cx) && left(PLAYED) && !left(DUE));
        let frames = play(workspace, cx);
        assert!((73..=78).contains(&frames), "the whole opening took {frames} frames");
    });
}

#[::core::prelude::v1::test]
fn feedback_over_the_page_does_not_hold_it() {
    let name = "feedback_over_the_page_does_not_hold_it";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        assert!(first_launch(workspace, cx));
        workspace
            .update(cx, |ws, _, _| {
                ws.chip = Some(crate::workspace::Chip {
                    at: Default::default(),
                    // Its fade is on the real clock, so a start still to come keeps it for the whole test.
                    start: Instant::now() + Duration::from_secs(60),
                    icon: crate::icons::IconName::Check,
                    text: "Copied".into(),
                });
            })
            .unwrap();
        let frames = play(workspace, cx);
        assert!((73..=78).contains(&frames), "the opening took {frames} frames");
    });
}

#[::core::prelude::v1::test]
fn a_question_ends_it_in_the_same_frame() {
    with_walkthrough(module_path!(), "a_question_ends_it_in_the_same_frame", Style::Snappy, |workspace, cx| {
        assert!(first_launch(workspace, cx));
        draw(cx);
        assert!(playing(workspace, cx) && covered(cx));
        workspace.update(cx, |ws, window, cx| ws.show_test_ssh_ask(window, cx)).unwrap();
        draw(cx);
        assert!(!playing(workspace, cx) && !covered(cx));
    });
}

#[::core::prelude::v1::test]
fn it_waits_for_the_page_and_no_longer_than_two_seconds() {
    let name = "it_waits_for_the_page_and_no_longer_than_two_seconds";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        workspace.update(cx, |ws, _, _| ws.first_run = true).unwrap();
        assert!(first_launch(workspace, cx));
        let frames = play(workspace, cx);
        assert!((196..=206).contains(&frames), "3.2 s in 16 ms steps took {frames} frames");
    });
}

#[::core::prelude::v1::test]
fn it_opens_onto_a_page_that_is_drawn_and_still() {
    let name = "it_opens_onto_a_page_that_is_drawn_and_still";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        let mut may = |page, still| {
            workspace.update(cx, |ws, window, cx| ws.opening_may_finish(page, still, window, cx)).unwrap()
        };
        assert!(may(true, true));
        assert!(!may(true, false), "the page is still moving");
        assert!(!may(false, true), "the session has a page that isn't drawn yet");
    });
}

#[::core::prelude::v1::test]
fn a_key_in_another_window_leaves_it_playing() {
    let name = "a_key_in_another_window_leaves_it_playing";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        assert!(first_launch(workspace, cx));
        cx.add_empty_window().simulate_keystrokes("a");
        assert!(playing(workspace, cx));
    });
}

#[::core::prelude::v1::test]
fn a_click_ends_it_and_does_nothing_else() {
    with_walkthrough(module_path!(), "a_click_ends_it_and_does_nothing_else", Style::Snappy, |workspace, cx| {
        let main = drawn(workspace, cx)[2].center();
        assert!(first_launch(workspace, cx));
        cx.simulate_click(main, Default::default());
        assert!(!playing(workspace, cx));
        assert_eq!(step(workspace, cx), "", "the click reached Continue");
        draw(cx);
        cx.simulate_click(main, Default::default());
        assert_eq!(step(workspace, cx), "appearance");
    });
}

#[::core::prelude::v1::test]
fn a_key_ends_it_and_reaches_the_page_unless_it_is_enter() {
    let name = "a_key_ends_it_and_reaches_the_page_unless_it_is_enter";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        assert!(first_launch(workspace, cx));
        press(cx, "tab");
        assert!(!playing(workspace, cx));
        let on_footer =
            |ws: &mut Workspace, window: &mut Window, _: &mut Context<Workspace>| ws.onboarding_has_focus(window);
        assert!(workspace.update(cx, on_footer).unwrap(), "Tab must also reach the page");

        fs::remove_file(state_dir().unwrap().join(PLAYED)).unwrap();
        assert!(first_launch(workspace, cx));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        // Hears of each key after the opening, and whether that let it through.
        let watch = |cx: &mut VisualTestContext| {
            let seen = seen.clone();
            cx.update(|_, cx| {
                cx.intercept_keystrokes(move |_, window, _| seen.borrow_mut().push(!window.default_prevented()))
            })
        };
        let watching = watch(cx);
        press(cx, "shift-enter");
        assert!(!playing(workspace, cx));
        assert_eq!(seen.take(), [true], "only Enter on its own stops here");
        drop(watching);

        fs::remove_file(state_dir().unwrap().join(PLAYED)).unwrap();
        assert!(first_launch(workspace, cx));
        let _watch = watch(cx);
        press(cx, "enter");
        assert_eq!(seen.take(), [false]);
        assert!(!playing(workspace, cx));
        assert_eq!(step(workspace, cx), "", "Enter pressed Continue behind the opening");
        press(cx, "enter");
        assert_eq!(step(workspace, cx), "appearance");
    });
}

#[::core::prelude::v1::test]
fn a_screen_reader_meets_the_page_and_not_the_opening() {
    let name = "a_screen_reader_meets_the_page_and_not_the_opening";
    with_walkthrough(module_path!(), name, Style::Snappy, |workspace, cx| {
        assert!(first_launch(workspace, cx));
        cx.simulate_accessibility_activation();
        draw(cx);
        // Only a frame drawn for a screen reader has anything it can press, so nothing it presses is lost.
        assert!(!playing(workspace, cx) && !covered(cx));
        let nodes = |cx: &mut VisualTestContext| {
            let tree = cx.update(|window, _| window.debug_a11y_tree_json().unwrap());
            let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
            let nodes = tree["nodes"].as_object().unwrap().values();
            nodes.map(|node| node["aria"].to_string()).collect::<Vec<_>>()
        };
        let page = nodes(cx);
        assert!(page.iter().any(|node| node.contains("Continue")));
        fs::remove_file(state_dir().unwrap().join(PLAYED)).unwrap();
        assert!(!first_launch(workspace, cx), "it is already in use");
    });
}
