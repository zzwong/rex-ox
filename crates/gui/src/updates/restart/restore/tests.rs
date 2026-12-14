use super::*;
use crate::workspace::tests::{bootstrap_test_display, install_test_terminal_peer, test_workspace_root_at};

const LOCAL: &str = "/lab/rex.sock";

fn sample() -> Target {
    let geometry = serde_json::from_str(r#"{"normal":[950,620],"maximized":false,"fullscreen":false}"#).unwrap();
    Target::new(&HostIdentity::Local(LOCAL.into()), "lab-alpha", geometry)
}

#[::core::prelude::v1::test]
fn restart_supervisor_delivers_both_destinations_before_acknowledgement() {
    let first = sample();
    let second = Target::new(
        &HostIdentity::Saved {
            endpoint: "https://example.invalid".into(),
            id: "beta".into(),
            home: None,
            generation: None,
        },
        "lab-beta",
        first.geometry,
    );
    let script = format!(
        r#"#!/usr/bin/env python3
import json, socket, sys
assert sys.argv[1:] == ['--internal-update-workspaces-v1']
with socket.socket(fileno=1) as channel:
    with channel.makefile('rb') as reader:
        header = json.loads(reader.readline())
        assert header['restore'] and header['selected'] == 'release.a1B2c3D4'
        snapshot = json.load(reader)
        assert snapshot['version'] == 1
        assert [(w['session'], w['host']) for w in snapshot['windows']] == [
            ('lab-alpha', {:?}), ('lab-beta', {:?})]
    channel.sendall(b'rex-update-ui-ready-v1\n')
"#,
        first.host, second.host
    );
    let dir = tempfile::tempdir().unwrap();
    let mut request = super::super::tests::install(dir.path(), &script);
    request.restore = true;
    let payload = Protocol::Workspaces.payload(&Snapshot { version: 1, windows: vec![first, second] }).unwrap();
    let (socket, supervisor) = UnixStream::pair().unwrap();
    let restart = Restart::default();
    let reservation = Presence::enter(&request.data, None).unwrap().reserve(&request.data).unwrap();
    restart.0.replace(Some(Gate { reservation, socket, request: request.message(&payload).unwrap() }));
    restart.finish();
    let handoff = handoff::receive(supervisor).unwrap().unwrap();
    let mut child = None;
    let outcome = launch(&handoff.request, &handoff.snapshot, None, &handoff.reservation.unwrap(), &mut child);
    let status = child.unwrap().wait().unwrap();
    assert!(status.success() && matches!(outcome, Ok(Restarted::Ready)));
}

#[::core::prelude::v1::test]
fn restart_snapshot_limits_and_version_are_checked_on_both_sides() {
    let mut snapshot = Snapshot { version: 1, windows: vec![sample(); WINDOW_LIMIT] };
    snapshot.windows[0].session = "lab-beta".into();
    let bytes = snapshot.encode().unwrap();
    assert_eq!(Snapshot::decode(&bytes).unwrap().windows, snapshot.windows);
    assert!(!String::from_utf8(bytes).unwrap().contains(LOCAL));
    let invalid = |snapshot: &Snapshot| {
        assert!(snapshot.encode().is_err());
        assert!(Snapshot::decode(&serde_json::to_vec(snapshot).unwrap()).is_err());
    };
    snapshot.windows.push(sample());
    invalid(&snapshot);
    snapshot.windows.clear();
    invalid(&snapshot);
    snapshot.windows.push(sample());
    snapshot.version = 2;
    invalid(&snapshot);
    snapshot.version = 1;
    snapshot.windows[0].session = "x".repeat(LIMIT);
    invalid(&snapshot);
}

#[::core::prelude::v1::test]
fn restart_does_not_follow_a_changed_host_slot() {
    use crate::settings::{HostIcon, RemoteHost};
    let mut settings = Settings::default();
    settings.remote_hosts.push(RemoteHost {
        id: "alpha".into(),
        name: "Lab Alpha".into(),
        address: "https://example.invalid".into(),
        icon: HostIcon::Server,
        paused: false,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: Some("first".into()),
    });
    let identity = settings.remote_control_host(LOCAL, settings.remote_hosts.first()).unwrap();
    let target = Target::new(&identity, "lab-alpha", sample().geometry);
    assert_eq!(target.resolve(&settings, LOCAL).unwrap(), "https://example.invalid");
    settings.remote_hosts[0].script_questions_identity = Some("second".into());
    assert_eq!(target.resolve(&settings, LOCAL), None);
    settings.remote_hosts[0].script_questions_identity = Some("first".into());
    settings.remote_hosts[0].address = "https://other.example.invalid".into();
    assert_eq!(target.resolve(&settings, LOCAL), None);
}

#[::core::prelude::v1::test]
fn restart_rejects_stale_direct_evidence_and_pending_forwards() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| Restart::default().install(true, cx));
    let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    let _peer = handle.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    assert_eq!(app.update(blocked), None);
    let pending = handle.update(&mut app, |ws, _, _| ws.forward_gate.clone()).unwrap();
    assert_eq!(app.update(blocked), Some(Blocked::Forwards));
    drop(pending);
    handle.update(&mut app, |ws, _, _| bootstrap_test_display(ws, "lab-alpha", ws.accepted_epoch() + 1)).unwrap();
    assert_eq!(app.update(blocked), Some(Blocked::Attachment));
}

#[::core::prelude::v1::test]
fn restart_refuses_unrepeatable_launches() {
    use crate::startup::repeatable;
    assert!(repeatable(&[], |_| None));
    for arg in ["--new-process", "--settings", "-e", "-S", "alpha"] {
        assert!(!repeatable(&[arg.into()], |_| None));
    }
    for key in ["WAYLAND_SOCKET", "REX_SOCKET", "REX_SERVER"] {
        assert!(!repeatable(&[], |name| (name == key).then(|| "lab".into())));
    }
}

#[::core::prelude::v1::test]
fn restart_negotiates_only_the_exact_gui_capability() {
    let mut snapshot = Snapshot { version: 1, windows: vec![sample()] };
    let old = Protocol::parse("rex-gui 9.0.1 workspace-restore-v10\n").unwrap();
    assert_eq!(old, Protocol::Legacy);
    assert!(old.payload(&snapshot).unwrap().is_empty());
    snapshot.windows.push(sample());
    assert_eq!(old.payload(&snapshot), Err(Blocked::Older));
    let new = Protocol::parse("rex-gui 9.0.2 (abcdef0) libghostty-vt 1.1.0 workspace-restore-v1\n").unwrap();
    assert_eq!(Snapshot::decode(&new.payload(&snapshot).unwrap()).unwrap().count(), 2);
    assert_eq!(Protocol::parse("rex-tui 9.0.2 workspace-restore-v1"), None);
    assert_eq!(Protocol::parse("rex-gui 9.0.2\nworkspace-restore-v1"), None);
}

#[::core::prelude::v1::test]
fn restart_remembers_a_map_before_minimization_and_releases_the_watcher_on_timeout() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let first = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    let second = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    for handle in [first, second] {
        app.simulate_window_visibility_change(handle.into(), WindowVisibility::Hidden);
    }
    let ready = Rc::new(std::cell::Cell::new(false));
    let signal = ready.clone();
    app.update(|cx| watch_windows(2, cx, |_, _| false, move || signal.set(true)));
    let tick = |app: &mut TestAppContext| {
        app.run_until_parked();
        app.background_executor.advance_clock(Duration::from_millis(50));
        app.run_until_parked();
    };
    tick(&mut app);
    assert!(!ready.get(), "initial X11 Hidden does not prove a map");
    for handle in [first, second] {
        app.simulate_window_visibility_change(handle.into(), WindowVisibility::Visible);
        app.simulate_window_visibility_change(handle.into(), WindowVisibility::Hidden);
        tick(&mut app);
        assert_eq!(ready.get(), handle == second);
    }
    let held = Rc::new(());
    let watcher = Rc::downgrade(&held);
    app.update(|cx| {
        watch_windows(
            2,
            cx,
            |_, _| false,
            move || {
                drop(held);
                panic!("no map");
            },
        )
    });
    tick(&mut app);
    assert!(watcher.upgrade().is_some());
    app.background_executor.advance_clock(READY_LIMIT);
    app.run_until_parked();
    assert!(watcher.upgrade().is_none(), "do not keep polling after the readiness deadline");
}

fn replacement(data: &Path, cx: &mut App) -> File {
    let predecessor = Presence::enter(data, None).unwrap();
    let file = predecessor.reserve(data).unwrap().handoff().unwrap();
    cx.set_global(Presence::enter(data, Some(&file)).unwrap());
    let probe = File::open(data.join(".rex-ox-update-v1/presence.lock")).unwrap();
    assert!(probe.try_lock_shared().is_err());
    probe
}

#[::core::prelude::v1::test]
fn closing_one_restored_window_reports_unconfirmed_before_normal_quit() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let first = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    let second = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    let dir = tempfile::tempdir().unwrap();
    let lock = app.update(|cx| replacement(dir.path(), cx));
    let (supervisor, child) = UnixStream::pair().unwrap();
    supervisor.shutdown(std::net::Shutdown::Write).unwrap();
    app.update(|cx| ready_on(2, child, cx));
    app.run_until_parked();
    first.update(&mut app, |_, window, _| window.remove_window()).unwrap();
    app.background_executor.advance_clock(Duration::from_millis(60));
    app.run_until_parked();
    assert_eq!(app.windows().len(), 1);
    lock.try_lock_shared().unwrap();
    let entrant = Presence::enter(dir.path(), None).unwrap();
    assert_eq!(entrant.blocker(), Some(Blocked::Peer));
    let mut fds = [PollFd::new(&supervisor, PollFlags::IN)];
    assert_eq!(poll(&mut fds, Some(&Timespec::default())).unwrap(), 1);
    assert!(fds[0].revents().contains(PollFlags::IN));
    // Even if exit is already waitable, the final packet wins over EOF.
    second.update(&mut app, |_, window, _| window.remove_window()).unwrap();
    app.run_until_parked();
    let mut quit = Command::new("/bin/true").spawn().unwrap();
    assert!(quit.wait().unwrap().success());
    assert!(matches!(observe(&mut quit, supervisor, Instant::now() + READY_LIMIT), Ok(Restarted::Unconfirmed)));
}

#[::core::prelude::v1::test]
fn a_replacement_outliving_the_readiness_deadline_admits_another_launch_without_acknowledging() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _window = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    let dir = tempfile::tempdir().unwrap();
    let probe = app.update(|cx| replacement(dir.path(), cx));
    app.update(|cx| when_ready(1, cx, || panic!("a missed deadline is not readiness")));
    app.run_until_parked();
    assert!(probe.try_lock_shared().is_err());
    app.background_executor.advance_clock(READY_LIMIT);
    app.run_until_parked();
    probe.try_lock_shared().unwrap();
    drop(probe);
    let entrant = Presence::enter(dir.path(), None).unwrap();
    assert_eq!(entrant.blocker(), Some(Blocked::Peer), "the replacement is still running");
}

#[::core::prelude::v1::test]
fn startup_retries_downgrade_after_readiness_even_if_entry_stays_busy() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let window = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    app.simulate_window_visibility_change(window.into(), WindowVisibility::Hidden);
    let dir = tempfile::tempdir().unwrap();
    let probe = app.update(|cx| replacement(dir.path(), cx));
    let mutex = File::open(dir.path().join(".rex-ox-update-v1/entry.lock")).unwrap();
    mutex.try_lock().unwrap();
    let ready = Rc::new(std::cell::Cell::new(false));
    let signal = ready.clone();
    app.update(|cx| when_ready(1, cx, move || signal.set(true)));
    app.run_until_parked();
    app.background_executor.advance_clock(Duration::from_millis(50));
    app.run_until_parked();
    assert!(ready.get());
    std::thread::sleep(Duration::from_millis(300));
    assert!(probe.try_lock_shared().is_err());
    drop(mutex);
    let deadline = Instant::now() + Duration::from_secs(3);
    while probe.try_lock_shared().is_err() {
        assert!(Instant::now() < deadline, "the watcher has ended but the reservation is still exclusive");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(probe.try_lock().is_err(), "readiness must keep the replacement registered");
}

#[::core::prelude::v1::test]
fn restart_waits_for_every_window_but_hidden_windows_need_no_paint_or_login() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let first = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    let second = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), LOCAL, window, cx));
    app.simulate_window_visibility_change(first.into(), WindowVisibility::Hidden);
    let ready = Rc::new(std::cell::Cell::new(false));
    let signal = ready.clone();
    app.update(|cx| when_ready(2, cx, move || signal.set(true)));
    app.run_until_parked();
    app.background_executor.advance_clock(Duration::from_millis(50));
    app.run_until_parked();
    assert!(!ready.get(), "the second window has not painted");
    app.simulate_window_visibility_change(second.into(), WindowVisibility::Hidden);
    app.background_executor.advance_clock(Duration::from_millis(50));
    app.run_until_parked();
    assert!(ready.get());
}
