use super::tests::{CHECKS, RESTART_LINE, about_with, beside_a_workspace, click, counted, drawn, hold_install, shown};
use super::*;
use crate::updates::runner::Phase;

#[::core::prelude::v1::test]
fn idle_about_drops_the_offer_at_its_deadline() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let lifetime = Duration::from_secs(2);
    handle
        .update(&mut app, |about, _, cx| about.set_outcome(updates::Outcome::fixture_offer("1.3.1", lifetime), cx))
        .unwrap();
    assert!(drawn(&mut app, handle, "about-install-update"));
    app.background_executor.advance_clock(lifetime);
    app.run_until_parked();
    handle
        .update(&mut app, |about, _, _| {
            assert!(matches!(about.outcome.as_ref(), Some(updates::Outcome::Expired)));
        })
        .unwrap();
    assert!(!drawn(&mut app, handle, "about-install-update"));
}

#[::core::prelude::v1::test]
fn idle_acceptance_cannot_refresh_or_replace_the_painted_offer() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let generation = handle
        .update(&mut app, |about, _, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("9.0.2", Duration::from_secs(60)), cx);
            about.offer_generation
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-idle"));
    handle
        .update(&mut app, |about, window, cx| {
            // Expiry can precede the repaint that removes the button.
            about.outcome = Some(updates::Outcome::fixture_offer("9.0.2", Duration::ZERO));
            about.accept_idle(generation, "9.0.2", window, cx);
            assert!(about.check.is_none() && !about.idle_requested);
            assert!(matches!(about.outcome, Some(updates::Outcome::Expired)));
            about.set_outcome(updates::Outcome::fixture_offer("9.0.3", Duration::from_secs(60)), cx);
            about.accept_idle(generation, "9.0.2", window, cx);
            assert!(updates::idle::version(cx).is_none());
            assert!(updates::idle::failure(cx).is_none());
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn a_stale_install_button_cannot_accept_the_next_offer() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let offer = |version| updates::Outcome::fixture_offer(version, Duration::from_secs(60));
    let generation = handle
        .update(&mut app, |about, _, cx| {
            about.set_outcome(offer("1.3.1"), cx);
            about.offer_generation
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-install-update"));
    updates::writer::REFUSE_WRITER.set(true);
    handle
        .update(&mut app, |about, window, cx| {
            about.set_outcome(offer("1.3.2"), cx);
            about.install_update(generation, cx);
            assert!(about.writer.read(cx).requests.is_empty());
            assert_eq!(about.status(cx).title, "Version 1.3.2 is available");
            about.update_focus.focus(window, cx);
        })
        .unwrap();
    updates::writer::REFUSE_WRITER.set(false);
    let (_, held) = hold_install(&mut app, handle);
    held.progress.unbounded_send(Phase::Prepared).unwrap();
    assert!(!drawn(&mut app, handle, "about-install-update"));
    handle.update(&mut app, |about, window, _| assert!(about.focus.is_focused(window))).unwrap();
}

#[::core::prelude::v1::test]
fn recovery_blocks_mutation_until_a_locked_read_names_the_selection() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(false, true));
    handle
        .update(&mut app, |about, _, cx| about.inspected(Err(std::io::ErrorKind::WouldBlock.into()), false, cx))
        .unwrap();
    let warning = shown(&mut app, handle).0;
    assert!(warning.contains("couldn't confirm the installed version"));
    assert!(warning.contains("terminal installer"));
    assert!(!drawn(&mut app, handle, "about-previous-version"));
    assert!(!drawn(&mut app, handle, "about-restart"));
    app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
    let next = about_with(&mut app, updates::fixture_tarball(false, true));
    next.update(&mut app, |about, _, cx| {
        about.inspected(
            Ok(updates::coordinator::Snapshot { version: "1.3.1".into(), ready: None, recovered: None }),
            false,
            cx,
        )
    })
    .unwrap();
    assert_eq!(shown(&mut app, next).0, RESTART_LINE);
    assert!(drawn(&mut app, next, "about-previous-version"));
}

#[::core::prelude::v1::test]
fn a_retry_deadline_says_when_to_check_again_and_keeps_the_button() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let until = Instant::now() + Duration::from_secs(150);
    handle.update(&mut app, |about, _, cx| about.set_outcome(updates::Outcome::Limited { until }, cx)).unwrap();
    assert!(drawn(&mut app, handle, "about-check-updates"), "the user can check again later");
    handle
        .update(&mut app, |about, _, cx| {
            let status = about.status(cx);
            assert!(matches!(status.tone, Tone::Bad));
            assert_eq!(
                status.line,
                "GitHub asked Rex Ox to wait before checking for updates again. Try again in 3 minutes."
            );
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn idle_listing_refresh_replaces_the_failure_before_enabling_the_new_offer() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    handle
        .update(&mut app, |about, window, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("1.3.0", Duration::from_secs(60)), cx);
            // The test desktop can't perform a quiet relaunch.
            about.accept_idle(about.offer_generation, "1.3.0", window, cx);
            assert!(updates::idle::failure(cx).is_some());
        })
        .unwrap();
    assert!(!drawn(&mut app, handle, "about-idle"));
    app.update(|cx| {
        updates::notice::fixture_ready(rt.handle(), cx);
        listing_changed(Some("1.3.1"), cx);
    });
    assert!(drawn(&mut app, handle, "about-idle"));
    handle
        .update(&mut app, |about, _, cx| {
            assert_eq!(about.status(cx).title, "Version 1.3.1 is downloaded");
            assert!(updates::idle::failure(cx).is_none());
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn ready_notice_replaces_an_open_about_offer_without_a_request_or_expiry() {
    updates::CHECK_FIXTURE.set(Some(counted));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    handle
        .update(&mut app, |about, window, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("1.3.0", Duration::from_secs(3)), cx);
            updates::notice::fixture_ready(rt.handle(), cx);
            about.check_when_ready("1.3.1", window, cx);
            about._install_task = Task::ready(());
            let snapshot = updates::coordinator::Snapshot {
                version: "1.3.0".into(),
                ready: updates::notice::ready(cx),
                recovered: None,
            };
            about.inspected(Ok(snapshot), true, cx);
            about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_tarball(true, false))), window, cx);
            assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if c.version == "1.3.1"));
        })
        .unwrap();
    app.background_executor.advance_clock(Duration::from_secs(6));
    app.run_until_parked();
    assert!(drawn(&mut app, handle, "about-install-update"));
    assert_eq!(CHECKS.get(), 0);
    app.update(|cx| {
        updates::notice::observed(Some("1.3.2"), cx);
        listing_changed(Some("1.3.2"), cx);
    });
    assert!(!drawn(&mut app, handle, "about-install-update"));
}

#[::core::prelude::v1::test]
fn inspection_rejects_a_missing_or_replaced_notice_download() {
    updates::CHECK_FIXTURE.set(Some(counted));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    for replacement in [None, Some("1.3.1"), Some("1.3.2")] {
        let mut app = TestAppContext::single();
        let copy = updates::fixture_tarball(true, false);
        let handle = about_with(&mut app, copy.clone());
        let checks = CHECKS.get();
        handle
            .update(&mut app, |about, window, cx| {
                updates::notice::fixture_ready(rt.handle(), cx);
                let ready = replacement.map(|version| {
                    let mut candidate = updates::notice::ready(cx).unwrap();
                    candidate.version = version.into();
                    candidate.receipt = "c".repeat(64);
                    candidate
                });
                about.install = InstallGuidance::Reading;
                about.check_when_ready("1.3.1", window, cx);
                about.inspected(
                    Ok(updates::coordinator::Snapshot { version: "1.3.0".into(), ready, recovered: None }),
                    true,
                    cx,
                );
                about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
                assert_eq!(CHECKS.get(), checks + 1);
                assert!(updates::notice::ready(cx).is_none());
            })
            .unwrap();
        app.run_until_parked();
        assert!(!drawn(&mut app, handle, "about-install-update"));
        assert!(drawn(&mut app, handle, "about-check-updates"));
    }
}

#[::core::prelude::v1::test]
fn a_changed_notice_requires_review_before_offering_the_replacement() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    for (prepared, retry) in [(true, false), (false, false), (true, true)] {
        let available = || updates::Outcome::fixture_offer("1.3.2", Duration::from_secs(60));
        updates::CHECK_FIXTURE.set(Some(if retry { || updates::Outcome::Unavailable } else { available }));
        let mut app = TestAppContext::single();
        let copy = updates::fixture_tarball(true, false);
        let handle = about_with(&mut app, copy.clone());
        handle
            .update(&mut app, |about, window, cx| {
                let ready = prepared.then(|| {
                    updates::notice::fixture_ready(rt.handle(), cx);
                    let mut replacement = updates::notice::ready(cx).unwrap();
                    replacement.version = "1.3.2".into();
                    replacement
                });
                about.install = InstallGuidance::Reading;
                about.check_when_ready("1.3.1", window, cx);
                let snapshot = updates::coordinator::Snapshot { version: "1.3.0".into(), ready, recovered: None };
                about.inspected(Ok(snapshot), true, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
            })
            .unwrap();
        if retry {
            assert!(drawn(&mut app, handle, "about-check-updates"));
            assert!(!drawn(&mut app, handle, "about-install-update"));
            assert!(!drawn(&mut app, handle, "about-show-update"));
            updates::CHECK_FIXTURE.set(Some(available));
            click(&mut app, handle, "about-check-updates");
        }
        assert!(!drawn(&mut app, handle, "about-install-update"));
        handle
            .update(&mut app, |about, _, cx| {
                let status = about.status(cx);
                assert_eq!(status.title, "The update changed");
                assert!(status.detail.contains("1.3.1") && status.detail.contains("1.3.2"));
                assert!(status.line.contains(&status.detail));
                about.install_update(about.offer_generation, cx);
                assert!(about.writer.read(cx).running().is_none());
            })
            .unwrap();
        click(&mut app, handle, "about-show-update");
        assert!(drawn(&mut app, handle, "about-install-update"));
        handle
            .update(&mut app, |about, _, cx| {
                let status = about.status(cx);
                if prepared {
                    assert_eq!(status.title, "Version 1.3.2 is downloaded");
                    assert!(status.line.contains(&status.title));
                    assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if c.version == "1.3.2"));
                } else {
                    assert_eq!(status.title, "Version 1.3.2 is available");
                }
                assert!(about.writer.read(cx).running().is_none());
            })
            .unwrap();
    }
}

#[::core::prelude::v1::test]
fn recovery_names_the_new_download_above_both_install_actions() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let copy = updates::fixture_tarball(true, false);
    let handle = about_with(&mut app, copy.clone());
    handle
        .update(&mut app, |about, window, cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            let mut newer = updates::notice::ready(cx).unwrap();
            newer.version = "9.0.3".into();
            newer.background = true;
            let snapshot = updates::coordinator::Snapshot {
                version: "9.0.1".into(),
                recovered: Some("9.0.2".into()),
                ready: Some(newer),
            };
            about.inspected(Ok(snapshot), true, cx);
            about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-install-update"));
    assert!(drawn(&mut app, handle, "about-idle"));
    handle
        .update(&mut app, |about, _, cx| {
            let status = about.status(cx);
            assert_eq!(status.title, "Version 9.0.3 is downloaded");
            assert_eq!(status.detail, "Version 9.0.2 didn't open. Rex Ox restored version 9.0.1.");
            assert_eq!(status.line, format!("{}. {}", status.title, status.detail));
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn automatic_install_shows_recovery_beside_the_new_wait_and_cancel_skips_it() {
    if !crate::workspace::tests::test_workspace_child(
        module_path!(),
        "automatic_install_shows_recovery_beside_the_new_wait_and_cancel_skips_it",
        |_, _| {},
    ) {
        return;
    }
    let mut app = TestAppContext::single();
    let rt = beside_a_workspace(&mut app);
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    handle
        .update(&mut app, |about, _, cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            about.inspected(
                Ok(updates::coordinator::Snapshot {
                    version: "9.0.1".into(),
                    recovered: Some("9.0.2".into()),
                    ready: None,
                }),
                true,
                cx,
            );
            updates::idle::tests::arm_automatic("9.0.3", cx);
            let status = about.status(cx);
            assert!(status.title.contains("9.0.3"));
            assert!(status.detail.contains("Version 9.0.2 didn't open. Rex Ox restored version 9.0.1."));
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-cancel-idle"));
    click(&mut app, handle, "about-cancel-idle");
    app.update(|cx| assert!(updates::idle::version(cx).is_none()));
    assert!(crate::last_session::state_dir().unwrap().join("dismissed-updates/9.0.3").is_file());
}

#[::core::prelude::v1::test]
fn direct_about_uses_a_newer_download_from_another_process_on_first_inspection() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let copy = updates::fixture_tarball(true, false);
    let handle = about_with(&mut app, copy.clone());
    handle
        .update(&mut app, |about, window, cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            let mut newer = updates::notice::ready(cx).unwrap();
            newer.version = "1.3.2".into();
            newer.receipt = "d".repeat(64);
            about.install = InstallGuidance::Reading;
            let snapshot =
                updates::coordinator::Snapshot { version: "1.3.0".into(), ready: Some(newer.clone()), recovered: None };
            about.inspected(Ok(snapshot), true, cx);
            about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
            assert!(updates::notice::ready(cx).is_none());
            assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if *c == newer));
            assert_eq!(about.status(cx).title, "Version 1.3.2 is downloaded");
        })
        .unwrap();
    assert!(drawn(&mut app, handle, "about-install-update"));
}

#[::core::prelude::v1::test]
fn raising_about_from_a_notice_rechecks_an_evicted_download() {
    updates::CHECK_FIXTURE.set(Some(counted));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let copy = updates::fixture_tarball(true, false);
    let handle = about_with(&mut app, copy.clone());
    app.update(|cx| {
        updates::notice::fixture_ready(rt.handle(), cx);
        listing_changed(Some("1.3.1"), cx);
    });
    assert!(drawn(&mut app, handle, "about-install-update"));
    app.update(|cx| {
        let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        open_and_check(report, Theme::kiln(), "1.3.1", cx).unwrap();
        handle
            .update(cx, |about, window, cx| {
                assert!(matches!(about.install, InstallGuidance::Reading));
                assert!(!about.controls(cx).check);
                // Complete the pending inspection without touching a real store.
                about._install_task = Task::ready(());
                let snapshot = updates::coordinator::Snapshot { version: "1.3.0".into(), ready: None, recovered: None };
                about.inspected(Ok(snapshot), true, cx);
                about.set_install(InstallGuidance::Ready(Arc::new(copy)), window, cx);
                assert!(updates::notice::ready(cx).is_none());
                assert_eq!(CHECKS.get(), 1);
            })
            .unwrap();
    });
    assert!(!drawn(&mut app, handle, "about-install-update"));
    assert!(drawn(&mut app, handle, "about-check-updates"));
}

#[::core::prelude::v1::test]
fn checking_again_keeps_the_download_row_and_both_button_positions() {
    updates::CHECK_FIXTURE.set(Some(counted));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    app.update(|cx| {
        updates::notice::fixture_ready(rt.handle(), cx);
        listing_changed(Some("1.3.1"), cx);
    });
    let layout = |app: &mut TestAppContext| {
        let mut view = VisualTestContext::from_window(handle.into(), app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        let install = view.debug_bounds("about-install-update").unwrap();
        let check = view.debug_bounds("about-check-updates").unwrap();
        handle
            .update(&mut view, |about, _, cx| {
                let status = about.status(cx);
                (status.title, status.detail, about.scroll.bounds_for_item(0).unwrap().size.height, install, check)
            })
            .unwrap()
    };
    let before = layout(&mut app);
    handle
        .update(&mut app, |about, window, cx| {
            about.check_updates(window, cx);
            assert!(about.controls(cx).checking);
            // Hold the in-flight frame until both disabled actions have been exercised.
            about.check = Some(Task::ready(()));
        })
        .unwrap();
    assert_eq!(layout(&mut app), before);
    click(&mut app, handle, "about-install-update");
    click(&mut app, handle, "about-check-updates");
    assert_eq!(CHECKS.get(), 1);
    assert_eq!(layout(&mut app), before);
}

fn failed_recheck_with_saved_offer(reply: fn() -> updates::Outcome, advice: &str) {
    updates::CHECK_FIXTURE.set(Some(reply));
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    app.update(|cx| {
        updates::notice::fixture_ready(rt.handle(), cx);
        listing_changed(Some("1.3.1"), cx);
    });
    click(&mut app, handle, "about-check-updates");
    app.run_until_parked();
    handle.update(&mut app, |about, _, cx| {
        let status = about.status(cx);
        assert!(status.detail.contains(advice), "{}", status.detail);
        assert!(status.line.contains(advice));
        assert!(status.title.contains("1.3.1"));
        assert!(matches!(&about.outcome, Some(updates::Outcome::Saved(c)) if Some(c) == updates::notice::ready(cx).as_ref()));
    }).unwrap();
    assert!(drawn(&mut app, handle, "about-install-update"));
    assert!(drawn(&mut app, handle, "about-check-updates"));
}

#[::core::prelude::v1::test]
fn manual_rate_limit_stays_visible_beside_the_download() {
    failed_recheck_with_saved_offer(
        || updates::Outcome::Limited { until: Instant::now() + Duration::from_secs(150) },
        "Try again in 3 minutes.",
    );
}

#[::core::prelude::v1::test]
fn manual_listing_failure_stays_visible_beside_the_download() {
    failed_recheck_with_saved_offer(|| updates::Outcome::Unavailable, "Couldn't check for updates.");
}

#[::core::prelude::v1::test]
fn the_notice_starts_one_check_once_the_install_is_known() {
    updates::CHECK_FIXTURE.set(Some(counted));
    let mut app = TestAppContext::single();
    let reading = |app: &mut TestAppContext| {
        let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
            about._install_task = Task::ready(());
            about
        });
        app.run_until_parked();
        handle
    };
    let handle = reading(&mut app);
    handle
        .update(&mut app, |about, window, cx| {
            about.check_when_ready("1.3.1", window, cx);
            assert_eq!(CHECKS.get(), 0, "the install is not known yet");
            about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_tarball(true, false))), window, cx);
            assert_eq!(CHECKS.get(), 1, "the check starts with the install");
            assert_eq!(about.notice_check.as_ref().unwrap().version, "1.3.1");
            // Raising About from the notice again must not start another.
            about.check_when_ready("1.3.1", window, cx);
            assert_eq!(CHECKS.get(), 1);
        })
        .unwrap();
    app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
    app.run_until_parked();

    // A copy that can't install, a held offer and a running install each stay as they are.
    let handle = reading(&mut app);
    handle
        .update(&mut app, |about, window, cx| {
            about.check_when_ready("1.3.1", window, cx);
            about.set_install(InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true))), window, cx);
            assert!(about.check.is_none() && about.notice_check.is_none());

            let copy = Arc::new(updates::fixture_tarball(true, false));
            about.install = InstallGuidance::Ready(copy.clone());
            about.set_outcome(updates::Outcome::fixture_offer("1.3.1", Duration::from_secs(60)), cx);
            about.check_when_ready("1.3.1", window, cx);
            assert!(about.check.is_none(), "the offer on screen is still good");

            about.outcome = None;
            let held = about.writer.update(cx, |writer, cx| writer.hold_install("1.3.1", copy, cx));
            std::mem::forget(held);
            about.check_when_ready("1.3.1", window, cx);
            assert!(about.check.is_none(), "an install is running");
        })
        .unwrap();
    assert_eq!(CHECKS.get(), 1);
}
