use super::super::*;
use super::cases::{lift_workspace, pixel_scroll, view_and_bytes};
use crate::motion::Style;
use TouchPhase::{Cancelled, Ended, Moved, Started};

fn frame(cx: &mut VisualTestContext, ms: u64) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn flick(cx: &mut VisualTestContext, position: Point<Pixels>) {
    pixel_scroll(cx, position, Started, 45., true);
    pixel_scroll(cx, position, Moved, 45., true);
    pixel_scroll(cx, position, Ended, 0., true);
}

fn running(workspace: WindowHandle<Workspace>, cx: &VisualTestContext) -> bool {
    cx.read(|app| workspace.read(app).unwrap().surface.momentum.running())
}

#[track_caller]
fn settled(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) {
    let before = view_and_bytes(workspace, cx);
    frame(cx, 80);
    assert_eq!(view_and_bytes(workspace, cx), before);
    assert!(!running(workspace, cx));
}

#[test]
fn a_flick_moves_only_the_local_view_and_decelerates_until_rest() {
    with_test_native_input_workspace(
        module_path!(),
        "a_flick_moves_only_the_local_view_and_decelerates_until_rest",
        |workspace, cx| {
            let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
            let offset = |cx: &mut VisualTestContext| {
                let ((row, fraction), bytes) = view_and_bytes(workspace, cx);
                assert!(bytes.is_empty());
                row as f64 + f64::from(f32::from_bits(fraction))
            };
            flick(cx, position);
            let lift = offset(cx);
            frame(cx, 32);
            let moving = offset(cx);
            frame(cx, 218);
            let coasting = offset(cx);
            assert!(running(workspace, cx));
            frame(cx, 1200);
            let stopped = offset(cx);
            assert!(lift > moving && moving > coasting && coasting > stopped);
            assert!(lift - stopped > 15.);
            assert!(!running(workspace, cx));
            settled(workspace, cx);

            pixel_scroll(cx, position, Started, 20_000., true);
            pixel_scroll(cx, position, Ended, 0., true);
            assert_eq!(offset(cx), 0.);
            settled(workspace, cx);
        },
    );
}

#[test]
fn slow_rested_reversed_and_cancelled_gestures_do_not_launch() {
    with_test_native_input_workspace(
        module_path!(),
        "slow_rested_reversed_and_cancelled_gestures_do_not_launch",
        |workspace, cx| {
            let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
            pixel_scroll(cx, position, Started, 1., true);
            pixel_scroll(cx, position, Ended, 0., true);
            settled(workspace, cx);
            pixel_scroll(cx, position, Started, 60., true);
            frame(cx, 45);
            pixel_scroll(cx, position, Ended, 0., true);
            settled(workspace, cx);
            pixel_scroll(cx, position, Started, 60., true);
            pixel_scroll(cx, position, Moved, -1., true);
            pixel_scroll(cx, position, Ended, 0., true);
            settled(workspace, cx);
            pixel_scroll(cx, position, Started, 60., true);
            pixel_scroll(cx, position, Cancelled, 0., true);
            settled(workspace, cx);
        },
    );
}

#[test]
fn scroll_key_click_and_focus_loss_stop_a_coast() {
    with_test_native_input_workspace(
        module_path!(),
        "scroll_key_click_and_focus_loss_stop_a_coast",
        |workspace, cx| {
            let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
            let launch = |cx: &mut VisualTestContext| {
                flick(cx, position);
                assert!(running(workspace, cx));
            };
            for finger in [true, false] {
                launch(cx);
                pixel_scroll(cx, position, Moved, -5., finger);
                settled(workspace, cx);
            }
            launch(cx);
            cx.simulate_keystrokes("escape");
            settled(workspace, cx);
            launch(cx);
            cx.simulate_click(position, Default::default());
            settled(workspace, cx);
            launch(cx);
            cx.deactivate_window();
            cx.run_until_parked();
            settled(workspace, cx);
        },
    );
}

#[test]
fn tab_and_pane_changes_stop_a_coast_before_the_next_frame() {
    with_test_native_input_workspace(
        module_path!(),
        "tab_and_pane_changes_stop_a_coast_before_the_next_frame",
        |workspace, cx| {
            let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
            flick(cx, position);
            assert!(running(workspace, cx));
            workspace.update(cx, |ws, _, _| ws.surface.stage_window = None).unwrap();
            frame(cx, 0); // Tab changes align the old pane to a whole row.
            settled(workspace, cx);
            flick(cx, position);
            assert!(running(workspace, cx));
            workspace.update(cx, |ws, _, _| ws.surface.scroll_focus = Some("other".into())).unwrap();
            settled(workspace, cx);
        },
    );
}

#[test]
fn motion_and_precise_scrolling_are_required() {
    with_test_native_input_workspace(module_path!(), "motion_and_precise_scrolling_are_required", |workspace, cx| {
        let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
        flick(cx, position);
        assert!(running(workspace, cx));
        workspace.update(cx, |ws, _, _| ws.motion = Style::Off).unwrap();
        settled(workspace, cx);
        flick(cx, position);
        settled(workspace, cx);
        workspace
            .update(cx, |ws, _, _| {
                ws.motion = Style::Natural;
                ws.settings.smooth_scrolling = false;
            })
            .unwrap();
        flick(cx, position);
        settled(workspace, cx);
    });
}
