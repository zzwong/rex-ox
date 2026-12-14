use super::*;
use crate::{
    updates::{cache::tests::candidate, fixture_tarball},
    workspace::{
        Command,
        tests::{install_test_terminal_peer, test_workspace_root_at},
    },
};

pub(crate) fn arm(version: &str, cx: &mut App) {
    let mut saved = candidate();
    saved.version = version.into();
    let idle = cx.default_global::<Idle>();
    idle.generation += 1;
    idle.job = Some(Job {
        version: version.into(),
        copy: Arc::new(fixture_tarball(true, false)),
        stage: Stage::Ready(saved),
        reason: Blocked::Transfers.reason(),
        _watch: Task::ready(()),
    });
}

#[::core::prelude::v1::test]
fn idle_needs_ten_continuous_seconds_after_each_interruption() {
    let mut clock = Clock::default();
    let start = Instant::now();
    for step in 0..20 {
        assert!(!clock.sample(start + POLL * step, true));
    }
    assert!(!clock.sample(start + WAIT - Duration::from_nanos(1), true));
    assert!(clock.sample(start + WAIT, true));
    assert!(!clock.sample(start + WAIT, false));
    assert!(!clock.sample(start + WAIT, true));
    for step in 1..20 {
        assert!(!clock.sample(start + WAIT + POLL * step, true));
    }
    assert!(!clock.sample(start + WAIT * 3, true), "missed timer turns");
    assert!(!clock.sample(start, true), "clock moved backwards");
}

#[::core::prelude::v1::test]
fn idle_sleep_invalidates_the_wait_even_when_monotonic_time_stood_still() {
    let mut clock = Clock::default();
    let now = Instant::now();
    clock.check_sleep(Duration::ZERO);
    for i in 0..20 {
        assert!(!clock.sample(now + POLL * i, true));
    }
    clock.check_sleep(Duration::from_secs(60));
    assert!(!clock.sample(now + WAIT, true));
    assert_eq!(clock.since, Some(now + WAIT));
}

#[::core::prelude::v1::test]
fn idle_rejects_unmapped_unsuspended_unknown_and_contradictory_windows() {
    for backend in ["Wayland", "X11"] {
        assert!(hidden(backend, true, false, false));
        assert!(!hidden(backend, true, false, true));
        assert!(!hidden(backend, true, true, false));
    }
    assert!(!hidden("X11", false, false, false));
    assert!(!hidden("Wayland", false, true, false));
    assert!(!hidden("", true, false, false));
}

#[::core::prelude::v1::test]
fn idle_resets_on_a_rapid_reveal_and_checks_every_workspace_and_transfer() {
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| {
        restart::Restart::default().install(true, cx);
        install(cx);
    });
    let first = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let _one = first.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    let second = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let _two = second.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    for handle in [first, second] {
        VisualTestContext::from_window(handle.into(), &app).deactivate_window();
        app.simulate_window_visibility_change(handle.into(), WindowVisibility::Visible);
    }
    app.simulate_window_visibility_change(first.into(), WindowVisibility::Hidden);
    assert!(app.update(|cx| blocker("X11", cx)).is_some());
    app.simulate_window_visibility_change(second.into(), WindowVisibility::Hidden);
    assert_eq!(app.update(|cx| blocker("X11", cx)), None);
    app.update(|cx| cx.global_mut::<Idle>().clock.since = Some(Instant::now()));
    app.simulate_window_visibility_change(first.into(), WindowVisibility::Visible);
    app.simulate_window_visibility_change(first.into(), WindowVisibility::Hidden);
    assert!(app.update(|cx| cx.global::<Idle>().clock.since.is_none()));
    second.update(&mut app, |ws, _, cx| ws.test_hold_transfer_close(cx)).unwrap();
    assert_eq!(app.update(|cx| blocker("X11", cx)), Some(Blocked::Transfers.reason()));
}

#[::core::prelude::v1::test]
fn idle_blocks_dialogs_settings_and_hidden_presenters() {
    let mut app = TestAppContext::single();
    app.update(gpui_kit::init);
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(|cx| {
        restart::Restart::default().install(true, cx);
        install(cx);
    });
    let handle = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let _peer = handle.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    handle.update(&mut app, |ws, w, cx| ws.command_in(Command::OpenPalette, w, cx)).unwrap();
    assert_eq!(app.update(|cx| blocker("Wayland", cx)), Some(Blocked::Dialog.reason()));
    handle.update(&mut app, |ws, w, cx| ws.command_in(Command::OpenPalette, w, cx)).unwrap();
    let settings = app.update(|cx| {
        crate::settings_window::open_window(
            crate::settings_window::Section::General,
            Default::default(),
            None,
            "/lab/server.sock".into(),
            crate::diagnostics::from_parts(|_| None, None, None, "", false, true),
            cx,
        )
        .unwrap()
    });
    app.simulate_window_visibility_change(settings.into(), WindowVisibility::Hidden);
    assert_eq!(app.update(|cx| blocker("Wayland", cx)), Some(Blocked::OtherWindows.reason()));
    settings.update(&mut app, |_, w, _| w.remove_window()).unwrap();
    let presenter = handle.update(&mut app, |ws, _, cx| ws.open_test_presenter("w1", cx)).unwrap();
    app.simulate_window_visibility_change(presenter, WindowVisibility::Hidden);
    assert_eq!(app.update(|cx| blocker("Wayland", cx)), Some(Blocked::Detached.reason()));
}

#[::core::prelude::v1::test]
fn idle_peer_veto_can_wait_again_but_lost_results_and_old_generations_cannot() {
    let mut app = TestAppContext::single();
    let dir = tempfile::tempdir().unwrap();
    let mut base = fixture_tarball(true, false);
    let RunningCopy::SelectedTarball(tarball) = &mut base else { unreachable!() };
    tarball.data = dir.path().into();
    let peer = Presence::enter(dir.path(), None).unwrap();
    let ticket = Ticket { generation: 1, epoch: 0 };
    let writer = app.update(|cx| {
        cx.set_global(Presence::enter(dir.path(), None).unwrap());
        arm("9.0.2", cx);
        writer::writer(cx)
    });
    let (mut commit, result) = writer.update(&mut app, |_, cx| restart::Commit::new(Some(ticket), cx));
    let veto = commit.reserve(tarball).unwrap_err();
    drop(peer);
    let result = futures::executor::block_on(result).unwrap();
    app.update(|cx| {
        let job = cx.global_mut::<Idle>().job.as_mut().unwrap();
        job.copy = Arc::new(base.clone());
        job.stage = Stage::Applying(candidate());
        assert!(finish(ticket, &veto, &base, Some(result), cx).unwrap());
        assert!(matches!(self::job(cx).unwrap().stage, Stage::Ready(_)));
        assert!(!finish(ticket, &Ended::Unknown, &base, None, cx).unwrap());
        assert_eq!(version(cx), None);
        arm("9.0.3", cx);
        assert!(!finish(ticket, &Ended::Unknown, &base, None, cx).unwrap());
        assert_eq!(version(cx), Some("9.0.3"));
    });
}
