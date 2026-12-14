use super::*;
use crate::workspace::tests::{bootstrap_test_display, install_test_terminal_peer, test_workspace_root_at};

const LOCAL: &str = "/lab/rex.sock";

fn sample() -> Target {
    let geometry = serde_json::from_str(r#"{"normal":[950,620],"maximized":false,"fullscreen":false}"#).unwrap();
    Target::new(&HostIdentity::Local(LOCAL.into()), "lab-alpha", geometry)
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
