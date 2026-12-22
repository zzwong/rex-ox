use super::*;
use crate::{
    desktop_a11y,
    motion::{MotionUnknown, Style, SystemMotion},
    workspace::{
        attach_failure::{StartupFailure, Unconfirmed},
        tests::with_test_workspace,
    },
};

fn launch(destination: &Opening, template: WindowHandle<Workspace>, cx: &mut App) -> WindowHandle<Workspace> {
    let rt = template.read(cx).unwrap().rt.clone();
    cx.open_window_sync(WindowOptions::default(), |window, cx| {
        cx.new(|cx| {
            let host = "activity-test".to_owned();
            Workspace::build_base(rt, host.clone(), host, Default::default(), Some(destination), false, window, cx)
        })
    })
    .unwrap()
}

fn plays(destination: Opening, template: WindowHandle<Workspace>, cx: &mut App) -> bool {
    launch(&destination, template, cx).read(cx).unwrap().opening.is_some()
}

#[::core::prelude::v1::test]
fn the_first_launch_plays_the_opening_before_the_desktop_answers() {
    let name = "the_first_launch_plays_the_opening_before_the_desktop_answers";
    with_test_workspace(module_path!(), name, |template, cx| {
        desktop_a11y::expect_answer(cx);
        assert!(cx.global::<SystemMotion>().0 == Style::Off && cx.has_global::<MotionUnknown>());
        assert!(!plays(Opening::Pick(Some("lab".into())), template, cx), "an asked-for session has no walkthrough");
        assert!(plays(Opening::Pick(None), template, cx));
        assert!(!plays(Opening::Pick(None), template, cx), "a second window must not play it");
    });
}

#[::core::prelude::v1::test]
fn a_window_put_back_does_not_play_the_opening() {
    with_test_workspace(module_path!(), "a_window_put_back_does_not_play_the_opening", |template, cx| {
        assert!(!plays(Opening::Restore("lab".into()), template, cx));
        assert!(!plays(Opening::Pick(None), template, cx), "it isn't a first launch any more");
    });
}

#[::core::prelude::v1::test]
fn a_launch_that_fails_does_not_keep_the_opening_waiting() {
    with_test_workspace(module_path!(), "a_launch_that_fails_does_not_keep_the_opening_waiting", |template, cx| {
        launch(&Opening::Pick(None), template, cx)
            .update(cx, |ws, window, cx| {
                assert!(!ws.opening_may_finish(false, true, window, cx));
                ws.on_initial_failure(StartupFailure::unconfirmed(Unconfirmed::Create));
                assert!(ws.opening_may_finish(false, true, window, cx));
            })
            .unwrap();
    });
}
