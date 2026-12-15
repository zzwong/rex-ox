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
        consent: Consent::Once { dismissed: notice::dismissed(version) },
        copy: Arc::new(fixture_tarball(true, false)),
        stage: Stage::Ready(saved),
        reason: WaitReason::Restart(Blocked::Transfers),
        _watch: Task::ready(()),
    });
}

pub(in crate::updates) fn pending_close(cx: &mut App) {
    assert!(sample(Some(Blocked::UnconfirmedClose), cx).is_none());
}

#[::core::prelude::v1::test]
fn pending_close_about_explains_the_wait_and_manual_route() {
    TestAppContext::single().update(|cx| {
        arm_automatic("9.0.2", cx);
        pending_close(cx);
        assert_eq!(status(cx).unwrap().1, "Version 9.0.2 is downloaded. The automatic update is waiting for the server to confirm a close. Choose Install Update and Relaunch in the Command Palette to continue.");
    });
}

#[::core::prelude::v1::test]
fn installed_close_wait_names_the_palette_command_and_restart_confirmation() {
    use crate::updates::transaction::Release;
    TestAppContext::single().update(|cx| {
        arm_automatic("9.0.2", cx);
        cx.global_mut::<Idle>().job.as_mut().unwrap().stage = Stage::Installed(Selection {
            current: Release { name: "release.22222222".into(), version: "9.0.2".into(), identity: "a".repeat(64) },
            previous: None,
        });
        for (block, explanation) in [
            (Blocked::LostClose, "A close reply was lost. To protect Undo Close, Rex Ox won't restart automatically."),
            (Blocked::UnconfirmedClose, "The automatic update is waiting for the server to confirm a close."),
        ] {
            assert!(sample(Some(block), cx).is_none());
            assert_eq!(status(cx).unwrap().1, format!("Version 9.0.2 is installed. {explanation} Choose Install Update and Relaunch in the Command Palette, then choose Restart now."));
        }
    });
}

#[::core::prelude::v1::test]
fn lost_close_status_does_not_promise_a_timed_install() {
    TestAppContext::single().update(|cx| {
        arm_automatic("9.0.2", cx);
        assert!(sample(Some(Blocked::LostClose), cx).is_none());
        let (_, line) = status(cx).unwrap();
        assert_eq!(line, "Version 9.0.2 is downloaded. A close reply was lost. To protect Undo Close, Rex Ox won't restart automatically. Choose Install Update and Relaunch in the Command Palette to continue.");
    });
}

pub(crate) fn arm_automatic(version: &str, cx: &mut App) {
    arm(version, cx);
    cx.global_mut::<Idle>().job.as_mut().unwrap().consent = Consent::Automatic;
}

#[::core::prelude::v1::test]
fn automatic_install_final_vote_checks_saved_policy_and_fresh_undismissed_listing() {
    use crate::{
        settings::Settings,
        updates::{latest, listing},
    };
    use std::fs;
    coordinator::tests::offline(|copy, _| {
        let ticket = Ticket { generation: 1, epoch: 0, consent: Consent::Automatic };
        let path = Settings::settings_path().unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let dir = crate::last_session::state_dir().unwrap();
        let version = "9.0.2";
        let publish = |tag: &str| {
            let reply = Ok(listing::Release {
                version: tag.into(),
                url: format!("https://github.com/zzwong/rex-ox/releases/tag/v{tag}"),
            });
            let now = latest::millis(std::time::SystemTime::now());
            let state = latest::State::default().record(&reply, now, Duration::ZERO);
            latest::save(&dir, &state).unwrap();
            state
        };
        publish(version);
        let vote = || ticket.permission(&copy, version);
        assert!(copy.fresh());
        for checks in [false, true] {
            for downloads in [false, true] {
                for install in [false, true] {
                    fs::write(
                        &path,
                        serde_json::json!({
                            "check_for_updates_automatically": checks,
                            "download_updates_automatically": if downloads && install { serde_json::json!("download-and-install") } else { serde_json::json!(downloads) },
                            "install_updates_automatically": install
                        })
                        .to_string(),
                    )
                    .unwrap();
                    assert_eq!(vote().is_ok(), checks && downloads && install);
                }
            }
        }
        fs::write(&path, "{").unwrap();
        assert!(vote().is_err());
        fs::write(&path, r#"{"install_updates_automatically":true}"#).unwrap();
        let held = vote().unwrap().unwrap();
        assert!(Settings::update_committed(|s| s.install_updates_automatically = false).is_err());
        drop(held);
        Settings::update_committed(|s| s.install_updates_automatically = false).unwrap();
        assert!(vote().is_err());
        let once = Ticket { consent: Consent::Once { dismissed: false }, ..ticket };
        assert!(once.permission(&copy, version).unwrap().is_none());
        Settings::update_committed(|s| s.install_updates_automatically = true).unwrap();
        latest::age(&dir, Duration::from_secs(5 * 3600));
        assert!(vote().is_err());
        publish("9.0.1");
        assert!(vote().is_err());
        let good = publish(version);
        let failed = good.record(
            &Err(listing::Error::Unavailable),
            latest::millis(std::time::SystemTime::now()),
            Duration::ZERO,
        );
        latest::save(&dir, &failed).unwrap();
        assert!(vote().is_err());
        publish(version);
        assert!(vote().is_ok());
        notice::dismiss(version).unwrap();
        assert!(vote().is_err());
    });
}

#[::core::prelude::v1::test]
fn reveal_during_settings_contention_revokes_the_permission_packet() {
    use crate::{
        settings::{Settings, lock_sibling},
        updates::{latest, listing},
    };
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use std::{fs, os::unix::net::UnixDatagram};
    coordinator::tests::offline(|copy, _| {
        let path = Settings::settings_path().unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"install_updates_automatically":true}"#).unwrap();
        let release = listing::Release {
            version: "9.0.2".into(),
            url: "https://github.com/zzwong/rex-ox/releases/tag/v9.0.2".into(),
        };
        let state =
            latest::State::default().record(&Ok(release), latest::millis(std::time::SystemTime::now()), Duration::ZERO);
        latest::save(&crate::last_session::state_dir().unwrap(), &state).unwrap();
        let mut app = TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        app.update(install);
        let window = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
        app.simulate_window_visibility_change(window.into(), WindowVisibility::Hidden);
        for reveal in [false, true] {
            let lock = lock_sibling(&path, "busy").unwrap();
            let events = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&events, path.with_extension("lock"), WatchFlags::OPEN).unwrap();
            let vote = app.update(watch_vote);
            let copy = copy.clone();
            let (sender, receiver) = UnixDatagram::pair().unwrap();
            let worker = std::thread::spawn(move || {
                let ticket = Ticket { generation: 1, epoch: 0, consent: Consent::Automatic };
                let _permission = ticket.permission(&copy, "9.0.2").unwrap();
                vote.send(|| {
                    sender.send(b"commit-v1").unwrap();
                })
            });
            // Wait for the writer's open, not a guess at how long the thread needs to start.
            let until = Instant::now() + Duration::from_secs(2);
            while rustix::io::read(&events, &mut [0u8; 128]).is_err() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(1));
            }
            if reveal {
                app.simulate_window_visibility_change(window.into(), WindowVisibility::Visible);
                app.simulate_window_visibility_change(window.into(), WindowVisibility::Hidden);
            }
            drop(lock);
            assert_eq!(worker.join().unwrap(), !reveal);
            receiver.set_nonblocking(true).unwrap();
            assert_eq!(receiver.recv(&mut [0; 16]).is_ok(), !reveal);
        }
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
fn idle_short_palette_visit_invalidates_the_entire_interval() {
    let mut app = TestAppContext::single();
    app.update(gpui_kit::init);
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.update(install);
    let handle = app.add_window(|w, cx| test_workspace_root_at(rt.handle(), "/lab/server.sock", w, cx));
    let _peer = handle.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    let start = Instant::now();
    app.update(|cx| {
        for i in 0..20 {
            cx.global_mut::<Idle>().clock.sample(start + POLL * i, true);
        }
    });
    handle
        .update(&mut app, |ws, w, cx| {
            ws.command_in(Command::OpenPalette, w, cx);
            ws.command_in(Command::OpenPalette, w, cx);
        })
        .unwrap();
    app.update(|cx| {
        let clock = &mut cx.global_mut::<Idle>().clock;
        assert!(!clock.sample(start + WAIT, true));
        for i in 1..20 {
            assert!(!clock.sample(start + WAIT + POLL * i, true));
        }
        assert!(clock.sample(start + WAIT * 2, true));
    });
}

#[::core::prelude::v1::test]
fn idle_slow_reservation_keeps_sampling_but_does_not_renew_a_stale_ticket() {
    for reveal in [false, true] {
        let app = TestAppContext::single();
        let result = std::rc::Rc::new(std::cell::Cell::new(None));
        let done = result.clone();
        app.update(|cx| {
            install(cx);
            let now = cx.background_executor().now();
            let clock = &mut cx.global_mut::<Idle>().clock;
            clock.since = Some(now - WAIT);
            assert!(clock.sample(now, true));
            let epoch = clock.epoch;
            let probe = cx.background_executor().timer(POLL * 7);
            cx.spawn(async move |cx| {
                let tick = |cx: &mut App| {
                    let now = cx.background_executor().now();
                    let clock = &mut cx.global_mut::<Idle>().clock;
                    clock.sample(now, true) && clock.epoch == epoch
                };
                monitor_probe(probe, cx, |cx| {
                    tick(cx);
                })
                .await;
                done.set(Some(cx.update(tick)));
            })
            .detach();
        });
        app.run_until_parked();
        for i in 0..8 {
            if i == 3 && reveal {
                app.update(interrupt);
            }
            app.background_executor.advance_clock(POLL);
            app.run_until_parked();
        }
        assert_eq!(result.get(), Some(!reveal));
    }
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
    let ticket = Ticket { generation: 1, epoch: 0, consent: Consent::Once { dismissed: false } };
    let writer = app.update(|cx| {
        cx.set_global(Presence::enter(dir.path(), None).unwrap());
        arm("9.0.2", cx);
        writer::writer(cx)
    });
    let (mut commit, result) =
        writer.update(&mut app, |_, cx| restart::Commit::new(writer::Relaunch::Idle(ticket), cx));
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
