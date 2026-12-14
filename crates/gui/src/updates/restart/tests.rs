use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

/// A one-line tarball install whose selected `rex-gui` is `script`.
pub(super) fn install(dir: &Path, script: &str) -> Request {
    let bin = dir.join("bin");
    let data = dir.join("data");
    let store = data.join(".rex-ox-installer-v1");
    let gui = store.join("release.a1B2c3D4/bin/rex-gui");
    fs::create_dir_all(gui.parent().unwrap()).unwrap();
    fs::create_dir_all(&bin).unwrap();
    // Only the copy process may hold the launcher open for writing. A concurrent fork can delay exec otherwise.
    let source = dir.join("launcher");
    fs::write(&source, script).unwrap();
    assert!(Command::new("/bin/cp").arg(source).arg(&gui).status().unwrap().success());
    fs::set_permissions(&gui, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(store.join("bin-root"), format!("{}\n", bin.display())).unwrap();
    symlink("release.a1B2c3D4", store.join("current")).unwrap();
    symlink(store.join("current/bin/rex-gui"), bin.join("rex-gui")).unwrap();
    Request {
        bin,
        data,
        selected: "release.a1B2c3D4".into(),
        restore: false,
        quiet: false,
        pair: None,
        recovered: None,
    }
}

fn launched(dir: &Path, script: &str) -> anyhow::Result<Restarted> {
    let request = install(dir, script);
    let mut update = None;
    let reservation = Presence::enter(&request.data, None).unwrap().reserve(&request.data).unwrap().handoff().unwrap();
    let result = launch(&request, &[], None, &reservation, &mut update);
    if let Some(mut child) = update {
        let _ = child.wait();
    }
    result
}

#[::core::prelude::v1::test]
fn a_restart_opens_the_selected_release_through_the_public_launcher() {
    let dir = tempfile::tempdir().unwrap();
    let ready =
        "#!/bin/sh\n[ \"$1\" = --internal-update-child ] || exit 9\nprintf 'rex-update-ui-ready-v1\\n'\nsleep 0.2\n";
    assert!(matches!(launched(&dir.path().join("ready"), ready), Ok(Restarted::Ready)));

    // A release that exits without its window reaches the recovery window,
    // even if a launch without the restart argument would keep running.
    let broken = "#!/bin/sh\n[ \"$#\" -eq 0 ] && exec sleep 3\nexit 1\n";
    assert!(launched(&dir.path().join("broken"), broken).is_err());
}

#[::core::prelude::v1::test]
fn reservation_survives_both_handoffs_and_stops_at_unrelated_exec() {
    use rustix::fs::{FlockOperation, flock};
    let dir = tempfile::tempdir().unwrap();
    let request = install(dir.path(), "");
    let bytes = request.message(&[]).unwrap();
    let predecessor = Presence::enter(&request.data, None).unwrap();
    let mut file = predecessor.reserve(&request.data).unwrap().handoff().unwrap();
    drop(predecessor);
    let lock = File::open(request.data.join(".rex-ox-update-v1/presence.lock")).unwrap();
    let shared = || flock(&lock, FlockOperation::NonBlockingLockShared);
    for _ in 0..2 {
        let (mut sender, receiver) = UnixStream::pair().unwrap();
        handoff::send(&mut sender, &bytes, &file).unwrap();
        drop(sender);
        drop(file);
        assert_eq!(shared(), Err(rustix::io::Errno::WOULDBLOCK));
        file = handoff::receive(receiver).unwrap().unwrap().reservation.unwrap();
        assert!(rustix::io::fcntl_getfd(&file).unwrap().contains(rustix::io::FdFlags::CLOEXEC));
    }
    let successor = Presence::enter(&request.data, Some(&file)).unwrap();
    drop(file);
    assert_eq!(shared(), Err(rustix::io::Errno::WOULDBLOCK));
    drop(successor.startup_reservation().unwrap());
    shared().unwrap();
    let exclusive = || flock(&lock, FlockOperation::NonBlockingLockExclusive);
    assert!(exclusive().is_err());
    let mut other = Command::new("/bin/sleep").arg("5").spawn().unwrap();
    drop(successor);
    // A concurrent fork may retain the lock until exec. The exec'd child must still be alive.
    let result = crate::updates::presence::wait(Duration::from_secs(2), || Ok(exclusive()?));
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
    result.unwrap();
}

#[::core::prelude::v1::test]
fn a_restart_refuses_roots_that_no_longer_name_the_install() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = install(dir.path(), "#!/bin/sh\n: > \"$(dirname \"$(readlink -f \"$0\")\")/opened\"\n");
    request.bin = dir.path().join("elsewhere");
    assert!(launch(&request, &[], None, &tempfile::tempfile().unwrap(), &mut None).is_err());
    assert!(!dir.path().join("data/.rex-ox-installer-v1/release.a1B2c3D4/bin/opened").exists());
}

#[::core::prelude::v1::test]
fn a_child_must_send_readiness() {
    // Replace the shell so killing the child also closes the inherited test pipes.
    for (script, expected) in [
        ("printf 'rex-update-ui-ready-v1\\n'; exec sleep 1", "ready"),
        ("printf 'something else\\n'; exec sleep 1", "failed"),
        ("exit 19", "failed"),
        ("exec sleep 1", "unconfirmed"),
    ] {
        let mut child = Command::new("/bin/sh").args(["-c", script]).stdout(Stdio::piped()).spawn().unwrap();
        let result = match await_ready(&mut child, Duration::from_millis(300)) {
            Ok(Restarted::Ready) => "ready",
            Ok(Restarted::Unconfirmed) => "unconfirmed",
            Err(_) => "failed",
        };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(result, expected, "{script}");
    }
}

#[::core::prelude::v1::test]
fn guarded_restart_waits_past_the_deadline_and_accepts_late_readiness() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "sleep 0.15; printf 'rex-update-ui-ready-v1\\n'"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = child.stdout.take().unwrap();
    let result = observe(&mut child, pipe, Instant::now() + Duration::from_secs(1));
    child.wait().unwrap();
    assert!(matches!(result, Ok(Restarted::Ready)));
}

#[::core::prelude::v1::test]
fn guarded_restart_stops_after_the_previous_launch_fails_and_suppresses_the_tag() {
    use crate::updates::{coordinator, transaction::Journal};
    coordinator::tests::offline(|base, _| {
        let install = || coordinator::install(&base, "9.0.2", None, None, |_| {});
        assert!(matches!(install(), Ended::Done { .. }));
        let installed = base.reread().unwrap();
        let pair = Journal::open(&installed.data).unwrap().inspect(&installed).unwrap();
        let lease = Presence::enter(&base.data, None).unwrap().reserve(&base.data).unwrap().handoff().unwrap();
        let mut request = Request {
            bin: base.bin.clone(),
            data: base.data.clone(),
            selected: pair.name.clone(),
            restore: true,
            quiet: false,
            pair: None,
            recovered: None,
        };
        // Both version probes pass, but neither fixture accepts a workspace launch.
        assert_eq!(
            fallback::run(&mut request, b"{}", None, &lease, &pair),
            Some("Rex Ox restored the previous version, but it didn't open.")
        );
        assert_eq!(base.reread().unwrap(), base);
        assert_eq!(coordinator::inspect(&base).unwrap().recovered.as_deref(), Some("9.0.2"));
        assert!(matches!(install(), Ended::Blocked(_)));
        assert_eq!(base.reread().unwrap(), base);
    });
}

#[::core::prelude::v1::test]
fn guarded_supervisor_distinguishes_a_waiting_launcher_from_a_legacy_peer() {
    use crate::updates::{coordinator, transaction::Journal};
    const WAIT: &str = "REX_TEST_WAITING_LAUNCHER";
    if let Some(data) = std::env::var_os(WAIT) {
        let _presence = Presence::enter(Path::new(&data), None).unwrap();
        return;
    }
    coordinator::tests::offline(|base, _| {
        assert!(matches!(coordinator::install(&base, "9.0.2", None, None, |_| {}), Ended::Done { .. }));
        let installed = base.reread().unwrap();
        let pair = Journal::open(&installed.data).unwrap().inspect(&installed).unwrap();
        let lease = Presence::enter(&base.data, None).unwrap().reserve(&base.data).unwrap().handoff().unwrap();
        let image = base.data.join(".rex-ox-installer-v1/release.wait1234/bin/rex-gui");
        fs::create_dir_all(image.parent().unwrap()).unwrap();
        let expose = |child: &Child| {
            let pid = child.id().to_string();
            symlink(format!("/proc/{pid}"), base.data.join(pid)).unwrap();
        };
        // A fork in the test harness must not inherit the image open for writing.
        let copy = |path: &Path| assert!(Command::new("/bin/cp").arg(path).arg(&image).status().unwrap().success());
        copy(Path::new("/bin/sleep"));
        let mut older = Command::new(&image).arg("10").spawn().unwrap();
        expose(&older);
        let blocked = Presence::reclaim(&base.data, &lease);
        older.kill().unwrap();
        older.wait().unwrap();
        assert_eq!(blocked, Err(Blocked::Peer));
        copy(&std::env::current_exe().unwrap());
        let mut launcher = Command::new(&image)
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(WAIT, &base.data)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        expose(&launcher);
        let mut request = Request {
            bin: base.bin.clone(),
            data: base.data.clone(),
            selected: pair.name.clone(),
            restore: true,
            quiet: false,
            pair: None,
            recovered: None,
        };
        // Both fixture GUIs deliberately exit before readiness. Reaching
        // the previous launch proves neither reclaim mistook the waiter for a peer.
        let result = fallback::run(&mut request, b"{}", None, &lease, &pair);
        let waiting = launcher.try_wait().unwrap().is_none();
        drop(lease);
        assert!(launcher.wait().unwrap().success());
        assert!(waiting);
        assert_eq!(result, Some("Rex Ox restored the previous version, but it didn't open."));
        assert_eq!(base.reread().unwrap(), base);
    });
}

#[::core::prelude::v1::test]
fn each_way_a_restart_ends_has_its_own_failure() {
    assert_eq!(Failure::of(&Ok(Some(Restarted::Ready))), None);
    assert_eq!(Failure::of(&Ok(None)), Some(Failure::StillRunning), "the old client never quit");
    assert_eq!(Failure::of(&Ok(Some(Restarted::Unconfirmed))), Some(Failure::NotSeen));
    assert_eq!(Failure::of(&Err(anyhow::anyhow!("synthetic launch failure"))), Some(Failure::NotOpened));
}

#[::core::prelude::v1::test]
fn use_previous_rolls_back_only_while_the_install_still_has_a_previous_release() {
    let dir = tempfile::tempdir().unwrap();
    let request = install(dir.path(), "#!/bin/sh\n: > \"$(dirname \"$(readlink -f \"$0\")\")/opened\"\n");
    let store = request.data.join(".rex-ox-installer-v1");
    let never = |_: &Tarball| -> Ended { panic!("nothing to roll back to") };
    assert_eq!(use_previous(&request, None, never), Err(PREVIOUS_CHANGED));

    fs::create_dir(store.join("release.01234567")).unwrap();
    symlink("release.01234567", store.join("release.a1B2c3D4/.previous")).unwrap();
    for (ended, line) in [
        (Ended::Refused(Some("The previous tarball has missing or changed files.".into())), PREVIOUS_FAILED),
        (Ended::Unstarted, PREVIOUS_FAILED),
        (Ended::Unknown, PREVIOUS_UNKNOWN),
    ] {
        let mut asked = None;
        let result = use_previous(&request, None, |tarball| {
            asked = Some((tarball.bin.clone(), tarball.data.clone()));
            ended
        });
        assert_eq!(result, Err(line));
        assert_eq!(asked, Some((request.bin.clone(), request.data.clone())), "the request's own roots");
    }
    let done = || Ended::Done { version: Some("1.2.0".into()), unchanged: false };
    assert_eq!(use_previous(&request, None, |_| done()), Ok(()));
    let opened = store.join("release.a1B2c3D4/bin/opened");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !opened.is_file() {
        assert!(Instant::now() < deadline, "the selected client opens without restart arguments");
        std::thread::sleep(Duration::from_millis(10));
    }

    // A newer client that is still starting would take the launch over.
    let mut update = Command::new("/usr/bin/sleep").arg("10").spawn().unwrap();
    assert_eq!(open_previous(&request.bin, Some(&mut update)), Err(PREVIOUS_UPDATE_OPEN));
    update.kill().unwrap();
    update.wait().unwrap();
}

#[::core::prelude::v1::test]
fn a_recovery_window_with_no_way_back_does_not_offer_one() {
    let mut app = TestAppContext::single();
    let handle = app.open_window(size(px(460.), px(270.)), |window, cx| {
        RecoveryWindow::new(Failure::NotOpened.line(), None, None, window, cx)
    });
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(!shown(&mut view, "recovery-previous") && !shown(&mut view, "copy-recovery"));
    assert!(shown(&mut view, "recovery-no-return"), "the advice stops at trying to open Rex Ox again");
    let (handle, _) = recovery_window(&mut app, Ok(()));
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(!shown(&mut view, "recovery-no-return"));
}

#[::core::prelude::v1::test]
fn unconfirmed_recovery_offers_only_close_and_escape() {
    for escape in [true, false] {
        let mut app = TestAppContext::single();
        let handle = app.open_window(size(px(500.), px(254.)), |window, cx| {
            RecoveryWindow::new(Failure::NotSeen.line(), None, None, window, cx)
        });
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        assert!(!shown(&mut view, "recovery-previous") && !shown(&mut view, "copy-recovery"));
        assert!(shown(&mut view, "recovery-dismiss"));
        if escape {
            view.simulate_keystrokes("escape");
        } else {
            click(&mut view, "recovery-dismiss");
        }
        app.run_until_parked();
        assert!(app.windows().is_empty());
    }
}

#[::core::prelude::v1::test]
fn the_close_button_closes_an_idle_recovery_window() {
    let mut app = TestAppContext::single();
    let (handle, runs) = recovery_window(&mut app, Ok(()));
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    click(&mut view, "recovery-close");
    app.run_until_parked();
    assert!(app.windows().is_empty());
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
}

fn click(view: &mut VisualTestContext, selector: &'static str) {
    view.update(|window, cx| window.draw(cx).clear(cx));
    let position = view.debug_bounds(selector).unwrap().center();
    view.update(|window, cx| {
        let button = MouseButton::Left;
        window.dispatch_event(MouseMoveEvent { position, ..Default::default() }.to_platform_input(), cx);
        window.dispatch_event(
            MouseDownEvent { position, button, click_count: 1, ..Default::default() }.to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent { position, button, click_count: 1, ..Default::default() }.to_platform_input(),
            cx,
        );
    });
}

fn recovery_window(
    app: &mut TestAppContext,
    result: Result<(), &'static str>,
) -> (WindowHandle<RecoveryWindow>, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let runs = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = runs.clone();
    let previous: Rollback = Box::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        result
    });
    let handle = app.open_window(size(px(460.), px(390.)), |window, cx| {
        RecoveryWindow::new(
            "Couldn't open the installed version of Rex Ox.",
            Some(
                "REX_OX_BIN=/var/tmp/lab-alpha/bin XDG_DATA_HOME=/var/tmp/lab-alpha/data sh install.sh --rollback"
                    .into(),
            ),
            Some(previous),
            window,
            cx,
        )
    });
    (handle, runs)
}

fn shown(view: &mut VisualTestContext, selector: &'static str) -> bool {
    view.update(|window, cx| window.draw(cx).clear(cx));
    view.debug_bounds(selector).is_some()
}

#[::core::prelude::v1::test]
fn use_previous_closes_the_window_once_the_earlier_client_opens() {
    let mut app = TestAppContext::single();
    let (handle, runs) = recovery_window(&mut app, Ok(()));
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    click(&mut view, "recovery-previous");
    app.run_until_parked();
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(app.windows().is_empty(), "the recovery window closes after the earlier client opens");
}

#[::core::prelude::v1::test]
fn a_refused_rollback_keeps_the_rollback_command() {
    let mut app = TestAppContext::single();
    let (handle, runs) = recovery_window(&mut app, Err(PREVIOUS_FAILED));
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(shown(&mut view, "copy-recovery"));
    click(&mut view, "recovery-previous");
    app.run_until_parked();
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    handle
        .update(&mut app, |view, _, _| assert!(matches!(view.previous, Previous::Finished(PREVIOUS_FAILED))))
        .unwrap();
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(!shown(&mut view, "recovery-previous"), "a refused rollback is not offered again");
    assert!(shown(&mut view, "copy-recovery"), "the rollback command stays as the fallback");
}

#[::core::prelude::v1::test]
fn guarded_recovery_consumes_the_action_and_hides_uncertain_commands() {
    for line in [PREVIOUS_UNKNOWN, PREVIOUS_CHANGED] {
        let mut app = TestAppContext::single();
        let (handle, runs) = recovery_window(&mut app, Err(line));
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        click(&mut view, "recovery-previous");
        assert!(!shown(&mut view, "copy-recovery"));
        app.run_until_parked();
        handle.update(&mut app, |view, window, cx| view.use_previous(window, cx)).unwrap();
        assert!(!shown(&mut view, "copy-recovery") && !shown(&mut view, "recovery-previous"));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

#[::core::prelude::v1::test]
fn a_finished_rollback_drops_the_rollback_command() {
    for line in [PREVIOUS_INSTALLED, PREVIOUS_UPDATE_OPEN] {
        let mut app = TestAppContext::single();
        let (handle, _) = recovery_window(&mut app, Err(line));
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        click(&mut view, "recovery-previous");
        app.run_until_parked();
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        assert!(!shown(&mut view, "copy-recovery"), "{line}");
        assert!(!shown(&mut view, "recovery-previous"), "{line}");
    }
}

#[::core::prelude::v1::test]
fn a_second_click_or_close_while_rolling_back_does_not_interrupt_it() {
    let mut app = TestAppContext::single();
    let (handle, runs) = recovery_window(&mut app, Err(PREVIOUS_INSTALLED));
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    click(&mut view, "recovery-previous");
    click(&mut view, "recovery-previous");
    assert!(!view.simulate_close(), "the window stays open until the rollback reports");
    click(&mut view, "recovery-close");
    view.update(|window, cx| window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx));
    assert_eq!(app.windows().len(), 1, "both close and Escape wait for the rollback");
    handle
        .update(&mut app, |view, window, cx| {
            assert!(matches!(view.previous, Previous::Running { .. }));
            // Keyboard or a stale listener can still reach the action.
            view.use_previous(window, cx);
            assert!(matches!(view.previous, Previous::Running { .. }));
        })
        .unwrap();
    app.run_until_parked();
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    handle
        .update(&mut app, |view, _, _| assert!(matches!(view.previous, Previous::Finished(PREVIOUS_INSTALLED))))
        .unwrap();
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(view.simulate_close(), "the window closes once the result is shown");
}
