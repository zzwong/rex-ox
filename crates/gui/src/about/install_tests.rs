use super::tests::{RESTART_LINE, about_with, beside_a_workspace, click, copy_in, drawn, hold_install, press, shown};
use super::*;
use crate::updates::{
    runner::{Ended, Phase},
    writer::tests::settle,
};

#[::core::prelude::v1::test]
fn an_install_shows_each_phase_and_then_the_restart() {
    let mut app = TestAppContext::single();
    let _rt = beside_a_workspace(&mut app);
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    assert!(drawn(&mut app, handle, "about-check-updates"));
    let (writer, held) = hold_install(&mut app, handle);
    assert!(!drawn(&mut app, handle, "about-check-updates"), "no check while an install runs");
    assert_eq!(
        shown(&mut app, handle),
        ("Downloading version 1.3.1…".into(), vec!["about-install-continues"]),
        "the installer is running, so nothing is offered"
    );
    held.progress.unbounded_send(Phase::Prepared).unwrap();
    assert_eq!(shown(&mut app, handle).0, "Checking the saved download for version 1.3.1…");
    held.progress.unbounded_send(Phase::Installing).unwrap();
    assert_eq!(shown(&mut app, handle).0, "Installing version 1.3.1…");
    let done = Ended::Done { version: Some("1.3.1".into()), unchanged: false };
    held.finish.send((done, updates::fixture_tarball(false, true))).unwrap();
    settle(&mut app, &writer);
    assert_eq!(shown(&mut app, handle), (RESTART_LINE.into(), vec!["about-restart", "about-previous-version"]));
}

#[::core::prelude::v1::test]
fn about_says_what_closing_it_does_to_the_install() {
    // About alone: closing it closes the last window.
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let (_writer, held) = hold_install(&mut app, handle);
    assert!(app.update(|cx| crate::workspace::last_window_quits(cx)));
    assert_eq!(shown(&mut app, handle).1, ["about-install-quits"]);
    // A window opens beside it, and the same install now outlives About.
    let _rt = beside_a_workspace(&mut app);
    assert_eq!(shown(&mut app, handle).1, ["about-install-continues"]);
    drop(held);
}

#[::core::prelude::v1::test]
fn a_refused_update_says_why_and_offers_the_command() {
    let mut app = TestAppContext::single();
    let _rt = beside_a_workspace(&mut app);
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let (writer, held) = hold_install(&mut app, handle);
    let refused = Ended::Refused(Some("This layout is not recognized.".into()));
    held.finish.send((refused, updates::fixture_tarball(true, false))).unwrap();
    settle(&mut app, &writer);
    let (line, buttons) = shown(&mut app, handle);
    assert!(line.starts_with("The update didn't finish. This layout is not recognized."), "{line}");
    assert_eq!(buttons, ["about-copy-update-command"]);
    assert!(drawn(&mut app, handle, "about-update-command"));
    handle.update(&mut app, |about, _, _| assert!(!about.refresh_required)).unwrap();
}

#[::core::prelude::v1::test]
fn closing_about_leaves_the_install_running_and_the_next_about_shows_it() {
    let mut app = TestAppContext::single();
    // With no other window, closing About would quit the app.
    let _rt = beside_a_workspace(&mut app);
    let first = about_with(&mut app, updates::fixture_tarball(true, false));
    let copy = copy_in(&mut app, first);
    let (writer, held) = hold_install(&mut app, first);
    for (key, phase, line) in [
        ("escape", Phase::Received(1_572_864), "Downloading version 1.3.1… 1.5 MiB received."),
        ("ctrl-w", Phase::Prepared, "Checking the saved download for version 1.3.1…"),
        ("escape", Phase::Installing, "Installing version 1.3.1…"),
    ] {
        let open = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
        app.update_window(open.into(), |_, window, cx| press(window, cx, key)).unwrap();
        app.run_until_parked();
        assert!(!app.update(|cx| is_open(cx)), "{key} closes About during an install");
        writer.read_with(&app, |writer, _| {
            assert!(writer.running().is_some(), "{key} must not end the install");
        });
        held.progress.unbounded_send(phase).unwrap();
        app.run_until_parked();

        // The new window takes the copy from the job, as the job found it.
        let next = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            AboutWindow::new(report, Theme::kiln(), window, cx)
        });
        assert!(Arc::ptr_eq(&copy_in(&mut app, next), &copy));
        assert_eq!(shown(&mut app, next), (line.into(), vec!["about-install-continues"]));
    }

    let last = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
    let done = Ended::Done { version: Some("1.3.1".into()), unchanged: false };
    held.finish.send((done, updates::fixture_tarball(false, false))).unwrap();
    settle(&mut app, &writer);
    assert_eq!(shown(&mut app, last), (RESTART_LINE.into(), vec!["about-restart"]));
}

#[::core::prelude::v1::test]
fn a_result_that_arrives_with_about_closed_waits_for_the_next_about() {
    let mut app = TestAppContext::single();
    let writer = app.update(updates::writer::writer);
    let copy = Arc::new(updates::fixture_tarball(true, false));
    let open = |app: &mut TestAppContext| about_with(app, updates::fixture_tarball(true, false));
    let close = |app: &mut TestAppContext, handle: WindowHandle<AboutWindow>| {
        app.update_window(handle.into(), |_, window, _| window.remove_window()).unwrap();
        app.run_until_parked();
    };

    let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.3.1", copy.clone(), cx));
    let refused = Ended::Refused(Some("Not enough disk space.".into()));
    held.finish.send((refused, updates::fixture_tarball(true, false))).unwrap();
    settle(&mut app, &writer);
    let about = open(&mut app);
    assert!(shown(&mut app, about).0.starts_with("The update didn't finish. Not enough disk space."));
    // The window that showed it closes, and the line goes with it.
    close(&mut app, about);
    let about = open(&mut app);
    assert_eq!(shown(&mut app, about).0, "");
    close(&mut app, about);

    // An unknown outcome asks the user to reopen About. A window opened
    // afterwards is that reopened About, and reads the install itself.
    let held = writer.update(&mut app, |writer, cx| writer.hold_install("1.3.1", copy, cx));
    held.finish.send((Ended::Unknown, updates::fixture_tarball(true, false))).unwrap();
    settle(&mut app, &writer);
    let about = open(&mut app);
    assert_eq!(shown(&mut app, about).0, "");
    about.update(&mut app, |about, _, _| assert!(!about.refresh_required)).unwrap();
}

#[::core::prelude::v1::test]
fn an_unknown_outcome_holds_this_window_until_it_is_reopened() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, true));
    let (writer, held) = hold_install(&mut app, handle);
    // The writer went away without a result.
    drop(held);
    settle(&mut app, &writer);
    let (line, buttons) = shown(&mut app, handle);
    assert!(line.starts_with("Couldn't confirm whether the update finished."), "{line}");
    assert!(buttons.is_empty());
    assert!(!drawn(&mut app, handle, "about-check-updates"));
    handle
        .update(&mut app, |about, window, cx| {
            assert!(about.refresh_required);
            about.check_updates(window, cx);
            assert!(about.check.is_none(), "no check until About is reopened");
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn use_previous_version_runs_the_rollback_and_offers_the_restart() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, true));
    assert_eq!(shown(&mut app, handle), (String::new(), vec!["about-previous-version"]));
    let writer = app.update(updates::writer::writer);
    // The fixture names no real install, so the button must not start the installer.
    updates::writer::REFUSE_WRITER.set(true);
    click(&mut app, handle, "about-previous-version");
    updates::writer::REFUSE_WRITER.set(false);
    assert_eq!(writer.read_with(&app, |writer, _| writer.requests.clone()), [updates::runner::Request::Rollback]);
    assert_eq!(shown(&mut app, handle).0, "Couldn't start the installer. Nothing was switched.");

    let copy = copy_in(&mut app, handle);
    let finish = writer.update(&mut app, |writer, cx| writer.hold_rollback(copy, cx));
    assert_eq!(
        shown(&mut app, handle),
        ("Changing the installed version…".into(), vec!["about-previous-version"]),
        "the button stays, disabled"
    );
    let done = Ended::Done { version: Some("1.2.0".into()), unchanged: false };
    finish.send((done, updates::fixture_tarball(false, false))).unwrap();
    settle(&mut app, &writer);
    assert_eq!(
        shown(&mut app, handle),
        (
            "Version 1.2.0 is installed. Restart Rex Ox to use it. Your sessions keep running.".into(),
            vec!["about-restart"]
        )
    );
}

#[::core::prelude::v1::test]
fn an_install_that_cannot_start_says_so_and_runs_nothing() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let writer = app.update(updates::writer::writer);
    updates::writer::REFUSE_WRITER.set(true);
    handle
        .update(&mut app, |about, _, cx| {
            about.set_outcome(updates::Outcome::fixture_offer("1.3.1", Duration::from_secs(60)), cx);
            about.install_update(about.offer_generation, cx);
            assert_eq!(about.mutation_message, "Couldn't start the installer. Nothing was switched.");
            assert!(!about.refresh_required);
        })
        .unwrap();
    updates::writer::REFUSE_WRITER.set(false);
    assert!(writer.read_with(&app, |writer, _| writer.running().is_none() && writer.finished().is_none()));
}

#[::core::prelude::v1::test]
fn a_copy_about_cannot_update_gets_advice_instead_of_buttons() {
    use updates::{Manager, RunningCopy::SystemPackage};
    let package = SystemPackage(None);
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, package);
    handle
        .update(&mut app, |about, _, cx| {
            assert_eq!(about.guidance(cx), "Update Rex Ox with your system updater or package manager.");
        })
        .unwrap();
    assert!(!drawn(&mut app, handle, "about-check-updates"));
    assert!(!drawn(&mut app, handle, "about-update-command"));
    // A package the installer manages updates through the installer's command.
    let installer = SystemPackage(Some(Manager::Dnf));
    assert_eq!(
        installer.update_command(),
        Some("curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --update --package")
    );
    let handle = about_with(&mut app, installer);
    assert!(drawn(&mut app, handle, "about-update-command"));
    assert!(!drawn(&mut app, handle, "about-check-updates"));
    // About's own buttons replace advice for a tarball install.
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    handle.update(&mut app, |about, _, cx| assert_eq!(about.guidance(cx), "")).unwrap();
    assert!(!drawn(&mut app, handle, "about-update-command"));
}
