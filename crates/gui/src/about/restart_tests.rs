use super::tests::{CHECKS, about_with, beside_a_workspace, click, drawn};
use super::*;
use tokio::runtime::Runtime;

fn attached_workspace(app: &mut TestAppContext, rt: &Runtime) -> (Runtime, crate::workspace::tests::TestPeer) {
    let handle = app.add_window(|window, cx| {
        crate::workspace::tests::test_workspace_root_at(rt.handle(), "/lab/server.sock", window, cx)
    });
    handle.update(app, |ws, _, _| crate::workspace::tests::install_test_terminal_peer(ws)).unwrap()
}

#[::core::prelude::v1::test]
fn install_confirmation_paints_cancel_focus_before_keyboard_input() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, true));
    handle
        .update(&mut app, |about, window, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60)), cx);
            about.request_relaunch(window, cx);
        })
        .unwrap();
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    view.update(|window, cx| window.draw(cx).clear(cx));
    let cancel = view.debug_bounds("about-restart-cancel").unwrap();
    view.update(|window, _| {
        let scale = window.scale_factor();
        assert!(
            window.painted_quads().iter().any(|quad| {
                quad.bounds == cancel.scale(scale)
                    && quad.border_widths.top == px(1.).scale(scale)
                    && quad.border_color == color(Theme::kiln().text)
            }),
            "Cancel must have a visible ring on the first confirmation frame"
        );
    });
}

#[::core::prelude::v1::test]
fn install_and_relaunch_checks_once_and_enter_cancels_the_exact_offer() {
    updates::CHECK_FIXTURE.set(Some(|| {
        CHECKS.set(CHECKS.get() + 1);
        updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60))
    }));
    CHECKS.set(0);
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, true));
    handle
        .update(&mut app, |about, window, cx| {
            about.request_relaunch(window, cx);
            about.request_relaunch(window, cx);
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-confirm-install"));
    assert!(!drawn(&mut app, handle, "about-previous-version"));
    handle
        .update(&mut app, |about, window, cx| {
            about.request_relaunch(window, cx);
            assert!(about.restart_cancel_focus.is_focused(window));
            assert!(about.status(cx).title.contains("9.0.2"));
        })
        .unwrap();
    app.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        window.dispatch_keystroke(keystroke.clone(), cx);
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    })
    .unwrap();
    assert!(drawn(&mut app, handle, "about-previous-version"));
    assert!(drawn(&mut app, handle, "about-install-update"));
    assert_eq!(CHECKS.get(), 1);
    handle
        .update(&mut app, |about, _, cx| {
            about.start_install(about.offer_generation, true, cx);
            assert!(about.writer.read(cx).requests.is_empty());
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn install_and_relaunch_uses_saved_bytes_or_only_restarts_a_selection() {
    updates::CHECK_FIXTURE.set(Some(|| panic!("unexpected listing")));
    for selected in [true, false] {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(selected, false));
        handle
            .update(&mut app, |about, window, cx| {
                if selected {
                    let candidate = serde_json::from_value(serde_json::json!({
                        "schema":1,"version":"9.0.2","base":"release.a1B2c3D4","identity":"a".repeat(64),
                        "arch":std::env::consts::ARCH,"prepared":1,"receipt":"b".repeat(64)
                    }))
                    .unwrap();
                    about.set_outcome(updates::Outcome::Saved(candidate), cx);
                }
                about.request_relaunch(window, cx);
                about.request_relaunch(window, cx);
                assert_eq!((about.confirm_install, about.confirm_restart), (selected, !selected));
                assert!(about.writer.read(cx).requests.is_empty());
            })
            .unwrap();
        assert!(drawn(&mut app, handle, "about-restart-confirm"));
        assert!(!drawn(&mut app, handle, "about-previous-version"));
        if selected {
            app.update(|cx| listing_changed(Some("9.0.3"), cx));
            assert!(!drawn(&mut app, handle, "about-restart-confirm"));
            assert!(drawn(&mut app, handle, "about-check-updates"));
        }
    }
}

#[::core::prelude::v1::test]
fn restart_opener_cannot_confirm_and_enter_cancels() {
    let mut app = TestAppContext::single();
    let handle = app.add_window(|window, cx| {
        let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
        about.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true)));
        about
    });
    handle
        .update(&mut app, |about, window, cx| {
            about.restart_rex(window, cx);
            about.restart_rex(window, cx);
            assert!(about.confirm_restart, "repeating the opener must never accept");
        })
        .unwrap();
    app.update_window(handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let keystroke = Keystroke::parse("enter").unwrap();
        window.dispatch_keystroke(keystroke.clone(), cx);
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    })
    .unwrap();
    handle
        .update(&mut app, |about, _, _| {
            assert!(!about.confirm_restart, "Enter must activate the focused Cancel control");
            assert!(about.mutation_message.is_empty());
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn idle_wait_survives_about_and_cancel_returns_focus_without_starting_a_job() {
    let mut app = TestAppContext::single();
    let _rt = beside_a_workspace(&mut app);
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    handle
        .update(&mut app, |about, _, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60)), cx);
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-idle"));
    app.update(|cx| updates::idle::tests::arm("9.0.2", cx));
    handle
        .update(&mut app, |about, window, cx| {
            let first = updates::idle::status(cx).unwrap();
            about.request_idle(window, cx);
            assert_eq!(updates::idle::status(cx).unwrap(), first);
            assert!(about.status(cx).detail.contains(Blocked::Transfers.reason()));
            window.remove_window();
        })
        .unwrap();
    let next = about_with(&mut app, updates::fixture_tarball(true, false));
    assert!(drawn(&mut app, next, "about-cancel-idle"));
    assert!(!drawn(&mut app, next, "about-idle"));
    next.update(&mut app, |about, window, cx| {
        about.update_focus.focus(window, cx);
        about.cancel_idle(0, window, cx);
        assert_eq!(updates::idle::version(cx), Some("9.0.2"));
    })
    .unwrap();
    click(&mut app, next, "about-cancel-idle");
    next.update(&mut app, |about, window, cx| {
        assert!(about.focus.is_focused(window));
        assert_eq!(updates::idle::version(cx), None);
        assert!(about.writer.read(cx).requests.is_empty());
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn later_disarms_an_idle_restart_after_the_switch() {
    let mut app = TestAppContext::single();
    let _rt = beside_a_workspace(&mut app);
    let about = about_with(&mut app, updates::fixture_tarball(false, true));
    app.update(|cx| updates::idle::tests::arm("9.0.2", cx));
    click(&mut app, about, "about-restart-later");
    app.update(|cx| assert_eq!(updates::idle::version(cx), None));
}

#[::core::prelude::v1::test]
fn explicit_undo_warning_allows_only_the_history_already_confirmed() {
    use crate::{attachments::Attachments, updates::restart};
    use serde_json::json;

    for install in [false, true] {
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (rt, _peer) = attached_workspace(&mut app, &rt);
        app.update(|cx| restart::Restart::default().install(true, cx));
        let ws = app.update(|cx| crate::workspace::workspace_windows(cx)[0]);
        let (gate, epoch) = ws
            .update(&mut app, |ws, _, _| {
                let ctl = ws.installed_control().unwrap().clone();
                let epoch = ctl.connection();
                let gate = Attachments::new(ctl, epoch, "fixture".into());
                ws.attachments = Some(gate.clone());
                (gate, epoch)
            })
            .unwrap();
        let close = |seconds| {
            rt.block_on(async {
                gate.begin(epoch)
                    .await
                    .unwrap()
                    .finish_close("block.close", "fixture", Duration::from_secs(seconds), (Ok(json!({})), None))
                    .await
                    .unwrap();
            })
        };
        close(601);
        let about = about_with(&mut app, updates::fixture_tarball(install, false));
        if install {
            about
                .update(&mut app, |about, window, cx| {
                    about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(300)), cx);
                    about.request_relaunch(window, cx);
                })
                .unwrap();
        } else {
            click(&mut app, about, "about-restart");
        }
        assert!(drawn(&mut app, about, "about-undo-warning"));
        assert!(!drawn(&mut app, about, "about-restart-blocked"));
        let consent = UndoConsent::through_now();
        let check = || app.update(|cx| restart::blocked_with(consent, cx));
        assert_eq!(app.update(restart::blocked), Some(Blocked::UndoClose));
        assert_eq!(check(), None);
        let forward = app.update(|cx| ws.update(cx, |ws, _, _| ws.forward_gate.clone()).unwrap());
        assert_eq!(check(), Some(Blocked::Forwards));
        drop(forward);
        close(61);
        assert_eq!(check(), Some(Blocked::UndoClose), "a shorter hold cannot inherit consent");
    }
}

#[::core::prelude::v1::test]
fn undo_offer_expiry_requires_another_confirmation_for_the_new_version() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let old = handle
        .update(&mut app, |about, window, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(300)), cx);
            about.request_relaunch(window, cx);
            assert!(about.confirm_install);
            about.offer_generation
        })
        .unwrap();
    app.background_executor.advance_clock(Duration::from_secs(301));
    handle
        .update(&mut app, |about, window, cx| {
            assert!(!about.confirm_install);
            assert!(about.status(cx).line.contains("confirm the version"));
            about.set_outcome(updates::Outcome::fixture_offer("9.0.3", Duration::from_secs(300)), cx);
            assert!(!about.confirm_install);
            about.request_relaunch(window, cx);
            about.start_install(old, true, cx);
            assert!(about.writer.read(cx).requests.is_empty());
            assert!(about.confirm_install);
            assert!(about.status(cx).line.contains("9.0.3"));
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn restart_confirmation_covers_both_workspaces_and_rechecks_deferred_blockers() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _first = attached_workspace(&mut app, &rt);
    let _second = attached_workspace(&mut app, &rt);
    app.update(|cx| updates::restart::Restart::default().install(true, cx));
    let handle = about_with(&mut app, updates::fixture_tarball(false, false));
    handle.update(&mut app, |about, window, cx| about.restart_rex(window, cx)).unwrap();
    assert!(drawn(&mut app, handle, "about-restart-workspaces"));
    assert!(!drawn(&mut app, handle, "about-restart-blocked"));
    let other = app.update(|cx| crate::workspace::workspace_windows(cx)[1]);
    let pending = other.update(&mut app, |ws, _, _| ws.forward_gate.clone()).unwrap();
    assert!(drawn(&mut app, handle, "about-restart-blocked"));
    drop(pending);
    assert!(!drawn(&mut app, handle, "about-restart-blocked"));
    other.update(&mut app, |ws, _, cx| ws.test_hold_transfer_close(cx)).unwrap();
    assert!(drawn(&mut app, handle, "about-restart-blocked"));
    assert_eq!(app.update(updates::restart::blocked), Some(Blocked::Transfers));
}

#[::core::prelude::v1::test]
fn restart_tracks_a_peer_while_about_stays_open_without_another_job() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _workspace = attached_workspace(&mut app, &rt);
    let dir = tempfile::tempdir().unwrap();
    app.update(|cx| {
        cx.set_global(Presence::enter(dir.path(), None).unwrap());
        updates::restart::Restart::default().install(true, cx);
    });
    let handle = about_with(&mut app, updates::fixture_tarball(false, false));
    assert!(!drawn(&mut app, handle, "about-restart-blocked"));
    let peer = Presence::enter(dir.path(), None).unwrap();
    app.background_executor.advance_clock(Duration::from_millis(550));
    assert!(drawn(&mut app, handle, "about-restart-blocked"));
    handle
        .update(&mut app, |about, window, cx| {
            assert_eq!(about.controls(cx).blocked, Some(Blocked::Peer));
            about.restart_rex(window, cx);
            assert!(!about.confirm_restart);
        })
        .unwrap();
    drop(peer);
    app.update(|cx| cx.global::<Presence>().wait_for_peer_exit());
    app.background_executor.advance_clock(Duration::from_millis(550));
    assert!(!drawn(&mut app, handle, "about-restart-blocked"));
    handle
        .update(&mut app, |about, _, cx| {
            let writer = about.writer.read(cx);
            assert!(writer.running().is_none() && writer.finished().is_none());
            assert!(about.restart_probe.is_none());
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn restart_confirmation_does_not_count_a_shown_quick_terminal() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _first = attached_workspace(&mut app, &rt);
    let _second = attached_workspace(&mut app, &rt);
    app.update(|cx| updates::restart::Restart::default().install(true, cx));
    let handle = about_with(&mut app, updates::fixture_tarball(false, false));
    handle.update(&mut app, |about, window, cx| about.restart_rex(window, cx)).unwrap();
    assert!(drawn(&mut app, handle, "about-restart-workspaces"));
    let quick = app.update(|cx| crate::workspace::workspace_windows(cx)[1]);
    quick.update(&mut app, |ws, _, _| crate::workspace::tests::pin_test_quick_tab(ws)).unwrap();
    assert!(drawn(&mut app, handle, "about-restart-blocked"));
    assert!(!drawn(&mut app, handle, "about-restart-workspaces"));
}

#[::core::prelude::v1::test]
fn second_click_on_restart_opener_leaves_confirmation_open() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _attached = attached_workspace(&mut app, &rt);
    app.update(|cx| updates::restart::Restart::default().install(true, cx));
    let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
        let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
        about.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true)));
        about
    });
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    view.update(|window, cx| window.draw(cx).clear(cx));
    let opener = view.debug_bounds("about-restart").unwrap();
    let position = point(opener.right() - px(10.), opener.center().y);
    for click_count in [1, 2] {
        view.update(|window, cx| {
            let button = MouseButton::Left;
            window.dispatch_event(MouseMoveEvent { position, ..Default::default() }.to_platform_input(), cx);
            window.dispatch_event(
                MouseDownEvent { position, button, click_count, ..Default::default() }.to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent { position, button, click_count, ..Default::default() }.to_platform_input(),
                cx,
            );
        });
        handle
            .update(&mut app, |about, _, _| {
                assert!(about.confirm_restart, "click {click_count} must leave the confirmation open");
            })
            .unwrap();
        view.update(|window, cx| window.draw(cx).clear(cx));
    }
    for button in ["about-restart-cancel", "about-restart-confirm"] {
        let bounds = view.debug_bounds(button).unwrap();
        assert!(!opener.intersects(&bounds), "{button} overlaps the restart opener");
    }
}

#[::core::prelude::v1::test]
fn a_blocked_restart_says_why_under_the_button() {
    let mut app = TestAppContext::single();
    // Without a restart context, this process can't start its successor.
    let handle = about_with(&mut app, updates::fixture_tarball(false, false));
    assert!(drawn(&mut app, handle, "about-restart"));
    assert!(drawn(&mut app, handle, "about-restart-blocked"));
    // About beside one workspace, in a process that can restart.
    app.update(|cx| updates::restart::Restart::default().install(true, cx));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _attached = attached_workspace(&mut app, &rt);
    assert!(drawn(&mut app, handle, "about-restart"));
    assert!(!drawn(&mut app, handle, "about-restart-blocked"));
}
