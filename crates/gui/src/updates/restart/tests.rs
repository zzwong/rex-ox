use super::*;

#[::core::prelude::v1::test]
fn rollback_after_the_quit_check_opens_the_selected_entry_as_a_normal_launch() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let data = dir.path().join("data");
    let store = bin.join(".rex-ox-releases-v1");
    fs::create_dir(&data).unwrap();
    for view in ["view-before", "view-update"] {
        fs::create_dir_all(store.join(view)).unwrap();
    }
    let current = store.join("current");
    symlink("view-update", &current).unwrap();
    let entry = bin.join("rex-gui");
    symlink(".rex-ox-releases-v1/current/rex-gui", &entry).unwrap();
    fs::write(store.join("view-update/rex-gui"), "unused update image").unwrap();
    let previous = store.join("view-before/rex-gui");
    fs::write(&previous, "#!/bin/sh\n[ \"$#\" -eq 0 ] || exit 1\n: > \"${0%/*}/opened\"\n").unwrap();
    fs::set_permissions(previous, fs::Permissions::from_mode(0o700)).unwrap();
    let id = |path: &Path| FileId::of(&fs::metadata(path).unwrap());
    let selector = FileId::of(&fs::symlink_metadata(&current).unwrap());
    let image = id(&entry);
    let expected: Identity = serde_json::from_value(serde_json::json!({
        "bin": bin, "data": data, "roots": {"bin": id(&bin), "data": id(&data)},
        "running": id(Path::new("/proc/self/exe")),
        "selector": {"device": selector.device, "inode": selector.inode, "view": "update"},
    }))
    .unwrap();
    assert!(verified_entry(&expected, image).is_ok());
    // A failed verification alone must not enable the normal-launch path.
    assert!(launch(&expected, image, None, &mut None).is_err());
    let writer = File::open(&bin).unwrap();
    flock(&writer, FlockOperation::LockExclusive).unwrap();
    symlink("view-before", store.join("rollback")).unwrap();
    fs::rename(store.join("rollback"), &current).unwrap();

    assert!(
        matches!(launch(&expected, image, None, &mut None), Ok(Restarted::OpenedSelection)),
        "a rollback must reopen Rex without claiming that the update opened"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while !bin.join("opened").is_file() {
        assert!(Instant::now() < deadline, "the currently selected GUI must launch without restart arguments");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[::core::prelude::v1::test]
fn a_child_must_send_readiness_from_the_expected_image() {
    let python = "/usr/bin/python3";
    let image = FileId::of(&fs::metadata(python).unwrap());
    let response = "import os,time; os.write(1,b'rex-update-ui-ready-v1\\n'); time.sleep(1)";
    for (script, id, expected) in [
        (response, image, "ready"),
        (response, FileId { inode: 0, ..image }, "failed"),
        ("raise SystemExit(19)", image, "failed"),
        ("import time; time.sleep(1)", image, "unconfirmed"),
    ] {
        let mut child = Command::new(python).args(["-I", "-B", "-c", script]).stdout(Stdio::piped()).spawn().unwrap();
        let limit = if expected == "unconfirmed" { Duration::from_millis(80) } else { Duration::from_secs(2) };
        let actual = match await_ready(&mut child, id, limit) {
            Ok(Restarted::Ready) => "ready",
            Ok(Restarted::OpenedSelection) => unreachable!("readiness only checks the expected image"),
            Ok(Restarted::Unconfirmed) => "unconfirmed",
            Err(_) => "failed",
        };
        if expected == "unconfirmed" {
            assert!(child.try_wait().unwrap().is_none());
        }
        child.wait().unwrap();
        assert_eq!(actual, expected);
    }
}

#[::core::prelude::v1::test]
fn a_legacy_production_rollback_says_where_to_run_the_installer() {
    let mut value = install::tests::report();
    value["identity"]["enrollment"]["discovery"]["profile"] = serde_json::json!("production");
    value["reason"] = serde_json::json!("stale_running_generation");
    value["pending"] = serde_json::json!("unconfirmed");
    value["capabilities"]["update"] = serde_json::json!(false);
    value["actions"] = serde_json::json!(["--confirm", "--rollback"]);
    value["identity"]["selected_object"] = serde_json::json!("b".repeat(32));
    value["identity"]["selected_admission_sha256"] = serde_json::json!("b".repeat(64));
    value["selected_version"] = serde_json::json!("1.2.4");
    let decode = |value: &serde_json::Value| install::tests::decode(value.to_string().as_bytes()).unwrap();

    let (command, installer) = rollback_command(&decode(&value)).unwrap();
    assert_eq!(
        shlex::split(&command).unwrap(),
        ["/var/tmp/Lab Alpha's bin/.rex-ox-releases-v1/recovery-v1.sh", "--rollback"]
    );
    assert!(!installer);

    // Installs from the v1.2.0 installer keep its recovery script, which refuses updated stores.
    value["identity"]["enrollment"]["recovery"]["sha256"] =
        serde_json::json!("035193dda059b6c16328a215bda5b0c3a6147c4597577ffdf825a57da91f2183");
    let (command, installer) = rollback_command(&decode(&value)).unwrap();
    assert_eq!(shlex::split(&command).unwrap()[2..], ["sh", "install-release.sh", "--rollback"]);
    assert!(installer);
}

#[::core::prelude::v1::test]
fn a_failed_restart_says_only_what_is_true_of_it() {
    const UNCONFIRMED: &str = " The update is not confirmed.";
    let lines = [Failure::StillRunning, Failure::NotSeen, Failure::NotOpened].map(|failure| {
        let (pending, settled) = (failure.line(true), failure.line(false));
        // A restart into a version the user already kept, or went back to,
        // has no update left to confirm, and that version is not new to them.
        assert!(pending.ends_with(UNCONFIRMED), "{failure:?}");
        assert!(!settled.contains("confirmed") && !settled.contains("new"), "{failure:?}");
        (pending.strip_suffix(UNCONFIRMED).unwrap(), settled)
    });
    assert_eq!(
        lines,
        [
            (
                "Rex Ox took too long to quit, so the installed version didn't open.",
                "Rex Ox took too long to quit, so the installed version didn't open."
            ),
            ("Couldn't tell if the new Rex Ox window opened.", "Couldn't tell if the Rex Ox window opened."),
            ("Couldn't open the installed version of Rex Ox.", "Couldn't open the installed version of Rex Ox."),
        ]
    );
}

#[::core::prelude::v1::test]
fn each_way_a_restart_ends_has_its_own_failure() {
    assert_eq!(Failure::of(&Ok(Some(Restarted::Ready))), None);
    assert_eq!(Failure::of(&Ok(Some(Restarted::OpenedSelection))), None);
    assert_eq!(Failure::of(&Ok(None)), Some(Failure::StillRunning), "the old client never quit");
    assert_eq!(Failure::of(&Ok(Some(Restarted::Unconfirmed))), Some(Failure::NotSeen));
    assert_eq!(Failure::of(&Err(anyhow::anyhow!("synthetic launch failure"))), Some(Failure::NotOpened));
}

#[::core::prelude::v1::test]
fn the_restart_request_carries_whether_the_update_is_unconfirmed() {
    let mut settled = failed_restart_report();
    settled["pending"] = serde_json::json!("none");
    settled["actions"] = serde_json::json!([]);
    for (mut report, unconfirmed) in [(failed_restart_report(), true), (settled, false)] {
        report["identity"]["running"] = install::tests::report()["identity"]["running"].clone();
        let status = install::tests::decode(report.to_string().as_bytes()).unwrap();
        assert!(status.needs_restart());
        assert_eq!(status.unconfirmed(), unconfirmed);
        let request = Request::new(&status, status.identity().unwrap(), FileId { device: 1, inode: 2 });
        let sent: Request<Identity> = serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(sent.unconfirmed, unconfirmed);
        assert_eq!(sent.rollback.is_some(), unconfirmed, "only an unconfirmed update has a rollback to offer");
    }
    // A request without the field is refused, not read as a confirmed selection.
    assert!(
        serde_json::from_str::<Request<Identity>>(r#"{"expected": null, "image": null, "rollback": null}"#).is_err()
    );
}

#[::core::prelude::v1::test]
fn a_recovery_window_with_no_way_back_does_not_offer_one() {
    let mut app = TestAppContext::single();
    let handle = app.open_window(size(px(460.), px(270.)), |window, cx| {
        RecoveryWindow::new(Failure::NotOpened.line(false), None, None, window, cx)
    });
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(!shown(&mut view, "recovery-previous") && !shown(&mut view, "copy-recovery"));
    assert!(shown(&mut view, "recovery-no-return"), "the advice stops at trying to open Rex Ox again");
    let (handle, _) = recovery_window(&mut app, Ok(()));
    let mut view = VisualTestContext::from_window(handle.into(), &app);
    assert!(!shown(&mut view, "recovery-no-return"));
}

/// The status the GUI saw before a restart that did not open: the update is
/// selected but unconfirmed, and this image is the earlier release.
fn failed_restart_report() -> serde_json::Value {
    let mut value = install::tests::report();
    value["reason"] = serde_json::json!("stale_running_generation");
    value["pending"] = serde_json::json!("unconfirmed");
    value["capabilities"]["update"] = serde_json::json!(false);
    value["actions"] = serde_json::json!(["--confirm", "--rollback"]);
    value["identity"]["selected_object"] = serde_json::json!("b".repeat(32));
    value["identity"]["selected_admission_sha256"] = serde_json::json!("b".repeat(64));
    value["selected_version"] = serde_json::json!("1.2.4");
    let image = fs::metadata("/proc/self/exe").unwrap();
    value["identity"]["running"] = serde_json::json!(FileId::of(&image));
    value
}

fn identity(report: &serde_json::Value) -> Identity {
    serde_json::from_value(report["identity"].clone()).unwrap()
}

/// Stands in for the compiled-in helper until dropped. Each request mode
/// (`""` for a status read) prints its own raw reply, and every call is logged.
struct FakeHelper {
    log: std::path::PathBuf,
}

impl FakeHelper {
    fn new(replies: &[(&str, String)], scratch: &Path) -> Self {
        let log = scratch.join("helper-calls");
        let replies: std::collections::HashMap<_, _> = replies.iter().cloned().collect();
        let program = format!(
            "import json, sys\n\
             replies = json.loads({replies:?})\n\
             mode = next((a for a in sys.argv if a.endswith('-fd') and a != '--exe-fd'), '')\n\
             with open({log:?}, 'a') as calls:\n    calls.write(mode + '\\n')\n\
             sys.stdout.write(replies.get(mode, ''))\n",
            replies = serde_json::to_string(&replies).unwrap(),
            log = log.to_str().unwrap(),
        );
        let fixture = crate::updates::test_feed::Fixture {
            program: std::sync::Arc::from(program.into_bytes()),
            lock_root: scratch.to_owned(),
        };
        crate::updates::test_feed::FIXTURE.with(|slot| assert!(slot.replace(Some(fixture)).is_none()));
        Self { log }
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.log).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

impl Drop for FakeHelper {
    fn drop(&mut self) {
        crate::updates::test_feed::FIXTURE.with(|slot| slot.take());
    }
}

#[::core::prelude::v1::test]
fn use_previous_rolls_back_only_the_selection_the_helper_still_offers() {
    let failed = failed_restart_report();
    let mut settled = failed_restart_report();
    settled["pending"] = serde_json::json!("none");
    settled["actions"] = serde_json::json!([]);
    let mut moved = failed_restart_report();
    moved["identity"]["selector"]["inode"] = serde_json::json!(6);
    // Another install rolled back or switched again after the restart failed.
    for fresh in [settled, moved] {
        let scratch = tempfile::tempdir().unwrap();
        let helper = FakeHelper::new(&[("", fresh.to_string())], scratch.path());
        assert_eq!(use_previous(&identity(&failed), None), Err(PREVIOUS_CHANGED));
        assert_eq!(helper.calls(), [""], "a refused rollback asks the helper to write nothing");
    }
}

#[::core::prelude::v1::test]
fn use_previous_names_each_helper_refusal() {
    let report = failed_restart_report();
    let envelope = |kind: &str| serde_json::json!({"reply": {"kind": kind}, "publish_by_ns": null}).to_string();
    for (reply, line) in [
        (envelope("failed"), PREVIOUS_FAILED),
        (envelope("changed"), PREVIOUS_CHANGED),
        (envelope("unknown"), PREVIOUS_UNKNOWN),
        // No reply at all leaves the outcome unknown.
        (String::new(), PREVIOUS_UNKNOWN),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let helper = FakeHelper::new(&[("", report.to_string()), ("--select-fd", reply.clone())], scratch.path());
        assert_eq!(use_previous(&identity(&report), None), Err(line), "{reply:?}");
        assert_eq!(helper.calls(), ["", "--select-fd"], "{reply:?}");
    }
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
            "Couldn't open the installed version of Rex Ox. The update is not confirmed.",
            Some(("/var/tmp/Lab Alpha/install-release.sh --rollback".into(), true)),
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

#[::core::prelude::v1::test]
fn the_earlier_client_opens_only_from_its_own_verified_image() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let data = dir.path().join("data");
    let store = bin.join(".rex-ox-releases-v1");
    fs::create_dir(&data).unwrap();
    fs::create_dir_all(store.join("view-before")).unwrap();
    symlink("view-before", store.join("current")).unwrap();
    symlink(".rex-ox-releases-v1/current/rex-gui", bin.join("rex-gui")).unwrap();
    // Any ELF would open here; the check must refuse before it runs.
    fs::copy("/usr/bin/true", store.join("view-before/rex-gui")).unwrap();
    let id = |path: &Path| FileId::of(&fs::metadata(path).unwrap());
    let selector = FileId::of(&fs::symlink_metadata(store.join("current")).unwrap());
    let selected: Identity = serde_json::from_value(serde_json::json!({
        "bin": bin, "data": data, "roots": {"bin": id(&bin), "data": id(&data)},
        "running": id(Path::new("/proc/self/exe")),
        "selector": {"device": selector.device, "inode": selector.inode, "view": "before"},
    }))
    .unwrap();
    let other = id(&bin.join("rex-gui"));
    let ready = serde_json::json!({"kind": "ready", "image": other}).to_string();
    let _helper = FakeHelper::new(&[("--restart-fd", ready)], dir.path());
    assert!(verified_entry(&selected, other).is_ok(), "only the image check stands in the way");
    assert!(open_selected(&selected).is_err(), "a verified image that is not this client must not open");
    assert_eq!(open_previous(&selected, None), Err(PREVIOUS_INSTALLED));

    // A newer client that is still starting would take the launch over.
    let mut update = Command::new("/usr/bin/sleep").arg("10").spawn().unwrap();
    assert_eq!(open_previous(&selected, Some(&mut update)), Err(PREVIOUS_UPDATE_OPEN));
    update.kill().unwrap();
    update.wait().unwrap();
    assert_eq!(open_previous(&selected, Some(&mut update)), Err(PREVIOUS_INSTALLED));
}
