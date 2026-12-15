use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    runtime::Runtime,
};

use super::*;
use crate::{settings::Settings, workspace};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Feed {
    requests: Arc<AtomicUsize>,
    tag: Arc<Mutex<&'static str>>,
    fixture: poll::Fixture,
}

impl Feed {
    fn start(rt: &Runtime) -> Self {
        let listener = rt.block_on(TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let tag = Arc::new(Mutex::new("v99.0.1"));
        rt.spawn({
            let requests = requests.clone();
            let tag = tag.clone();
            async move {
                while let Ok((mut client, _)) = listener.accept().await {
                    requests.fetch_add(1, Ordering::SeqCst);
                    let mut request = Vec::new();
                    while let Ok(byte) = client.read_u8().await {
                        request.push(byte);
                        if request.ends_with(b"\r\n\r\n") || request.len() >= 4096 {
                            break;
                        }
                    }
                    let tag = *tag.lock().unwrap();
                    let body = serde_json::json!({
                        "tag_name": tag, "html_url": format!("https://github.com/zzwong/rex-ox/releases/tag/{tag}"),
                        "draft": false, "prerelease": false,
                    })
                    .to_string();
                    let _ = client
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                }
            }
        });
        Self { requests, tag, fixture: poll::Fixture { address, method: NoticeMethod::InstallerCommand } }
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

fn with_app(name: &str, test: impl FnOnce(&mut TestApp, WindowHandle<workspace::Workspace>, &Runtime)) {
    if !workspace::tests::test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let mut app = TestApp::with_text_system_and_assets(platform.text_system(), Arc::new(crate::icons::AppIcons));
    let window = app.update(|cx| {
        let window = workspace::tests::open_test_workspace(rt.handle(), cx);
        window.update(cx, |_, window, _| window.activate_window()).unwrap();
        window
    });
    app.run_until_parked();
    test(&mut app, window, &rt);
}

fn launch(app: &mut TestApp, rt: &Runtime, feed: &Feed, enabled: bool) {
    app.update(|cx| {
        install(enabled, rt.handle(), cx);
        controller(cx).unwrap().update(cx, |notice, _| notice.fixture = Some(feed.fixture));
    });
    app.run_until_parked();
}

fn advance(app: &mut TestApp, time: Duration) {
    let deadline = Instant::now() + Duration::from_secs(5);
    app.advance_clock(time);
    loop {
        app.run_until_parked();
        if app.update(|cx| controller(cx).unwrap().read(cx).check.is_none()) {
            return;
        }
        assert!(Instant::now() < deadline, "the listing check never settled");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn write_preference(on: bool) {
    Settings::update_committed(|settings| settings.check_for_updates_automatically = on).unwrap();
}

#[::core::prelude::v1::test]
fn no_request_if_disabled_in_memory_or_in_the_saved_file() {
    with_app("no_request_if_disabled_in_memory_or_in_the_saved_file", |app, window, rt| {
        let feed = Feed::start(rt);
        launch(app, rt, &feed, false);
        advance(app, DAY * 2);
        assert_eq!(feed.requests(), 0, "an off controller must not check");
        app.update(|cx| set_enabled(true, cx));
        app.run_until_parked();
        write_preference(false);
        assert!(app.update(|cx| controller(cx).unwrap().read(cx).enabled));
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 0, "the disk opt-out applies to an already enabled controller");
        assert!(app.update(|cx| card(window.into(), cx).is_none()));
        assert!(!last_session::state_dir().unwrap().join(crate::updates::latest::FILE).exists());

        write_preference(true);
        advance(app, DAY);
        assert_eq!(feed.requests(), 1, "the same driver must exercise the feed when allowed");
    });
}

#[::core::prelude::v1::test]
fn scheduling_persists_last_check_and_later_is_per_release() {
    with_app("scheduling_persists_last_check_and_later_is_per_release", |app, window, rt| {
        let feed = Feed::start(rt);
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK - Duration::from_secs(1));
        assert_eq!(feed.requests(), 0);
        advance(app, Duration::from_secs(1));
        assert_eq!(feed.requests(), 1);
        let offered = |app: &mut TestApp| app.update(|cx| card(window.into(), cx).map(|card| card.version));
        assert_eq!(offered(app).as_deref(), Some("99.0.1"));
        let other = app.update(|cx| workspace::tests::open_test_workspace(rt.handle(), cx));
        assert!(app.update(|cx| card(other.into(), cx).is_none()));
        // A stale button must not act on the current version.
        app.update(|cx| dispatch(window.into(), Action::Later, "99.0.9", cx));
        assert_eq!(offered(app).as_deref(), Some("99.0.1"));
        app.update(|cx| dispatch(window.into(), Action::Later, "99.0.1", cx));
        assert_eq!(offered(app), None);
        assert!(dismissed("99.0.1"));

        let dir = last_session::state_dir().unwrap();
        assert!(dir.join(crate::updates::latest::FILE).is_file());
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 1, "a fresh controller shares the saved check time");
        let age_check = || crate::updates::latest::age(&dir, DAY + Duration::from_secs(1));
        age_check();
        advance(app, DAY);
        assert_eq!(feed.requests(), 2);
        assert_eq!(offered(app), None, "the same version remains dismissed after relaunch");
        *feed.tag.lock().unwrap() = "v99.0.2";
        age_check();
        advance(app, DAY);
        assert_eq!(feed.requests(), 3);
        assert_eq!(offered(app).as_deref(), Some("99.0.2"));
        app.update(|cx| {
            let focus = card(window.into(), cx).unwrap().focus;
            cx.update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                focus.focus(window, cx);
            })
            .unwrap();
        });
        *feed.tag.lock().unwrap() = concat!("v", env!("CARGO_PKG_VERSION"));
        age_check();
        advance(app, DAY);
        assert_eq!(feed.requests(), 4);
        assert_eq!(offered(app), None, "a current release retracts an older notice");
        app.update(|cx| window.update(cx, |ws, window, _| assert!(ws.surface.focus.is_focused(window))).unwrap());
    });
}

#[::core::prelude::v1::test]
fn ready_notice_hands_off_once_and_retires_when_a_new_listing_arrives() {
    with_app("ready_notice_hands_off_once_and_retires_when_a_new_listing_arrives", |app, window, rt| {
        launch(app, rt, &Feed::start(rt), false);
        app.update(|cx| {
            let mut candidate = crate::updates::cache::tests::candidate();
            candidate.version = "99.0.1".into();
            controller(cx).unwrap().update(cx, |notice, cx| {
                notice.ready = Some(candidate.clone());
                notice.replace(Some(offer(NoticeMethod::InApp)), cx);
            });
            let shown = card(window.into(), cx).unwrap();
            assert_eq!(shown.message, "Rex Ox 99.0.1 is ready to install.");
            assert_eq!(shown.detail, "Your sessions keep running.");
            assert!(dispatch(window.into(), Action::Install, "99.0.1", cx));
            retire("99.0.1", cx);
            assert!(card(window.into(), cx).is_none());
            assert_eq!(ready(cx), Some(candidate));
            observed(Some("99.0.2"), cx);
            assert!(ready(cx).is_none());
        });
    });
}

#[::core::prelude::v1::test]
fn later_keeps_the_notice_hidden_but_allows_new_idle_consent() {
    use crate::updates::idle;
    with_app("later_keeps_the_notice_hidden_but_allows_new_idle_consent", |app, window, rt| {
        let feed = Feed::start(rt);
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        let version = "99.0.1";
        app.update(|cx| {
            idle::tests::arm(version, cx);
            assert!(dispatch(window.into(), Action::Later, version, cx));
            assert!(idle::version(cx).is_none());
            assert!(dismissed(version));
            assert!(!idle::fresh(version, false));
            assert!(idle::fresh(version, dismissed(version)));
            assert!(card(window.into(), cx).is_none());
        });
    });
}

#[::core::prelude::v1::test]
fn pending_close_pauses_the_automatic_install_notice() {
    with_app("pending_close_pauses_the_automatic_install_notice", |app, window, rt| {
        launch(app, rt, &Feed::start(rt), false);
        app.update(|cx| {
            set_policy(true, Some(true), true, cx);
            idle::tests::arm_automatic("99.0.1", cx);
            controller(cx).unwrap().update(cx, |notice, cx| {
                notice.ready = idle::ready(cx);
                notice.replace(Some(offer(NoticeMethod::InApp)), cx);
            });
            idle::tests::pending_close(cx);
            let shown = card(window.into(), cx).unwrap();
            assert_eq!(shown.detail, "Automatic installation is paused. See About Rex Ox for details.");
        });
    });
}

#[::core::prelude::v1::test]
fn automatic_install_notice_follows_the_wait_and_cancel_skips_only_that_version() {
    with_app("automatic_install_notice_follows_the_wait_and_cancel_skips_only_that_version", |app, window, rt| {
        launch(app, rt, &Feed::start(rt), false);
        app.update(|cx| {
            let version = "99.0.1";
            set_policy(true, Some(true), true, cx);
            idle::tests::arm_automatic(version, cx);
            let other = workspace::tests::open_test_workspace(rt.handle(), cx);
            controller(cx).unwrap().update(cx, |notice, cx| {
                notice.ready = idle::ready(cx);
                notice.owner = Some(window.into());
                notice.replace(Some(offer(NoticeMethod::InApp)), cx);
            });
            assert!(card(other.into(), cx).is_none());
            assert!(card(window.into(), cx).unwrap().detail.contains("Later skips this version"));
            assert!(idle::status(cx).unwrap().1.contains(version));
            set_policy(true, Some(true), false, cx);
            assert_eq!(idle::version(cx), None);
            assert_eq!(card(window.into(), cx).unwrap().detail, "Your sessions keep running.");
            assert!(ready(cx).is_some());
            idle::tests::arm(version, cx);
            set_policy(true, Some(false), false, cx);
            assert_eq!(idle::version(cx), Some(version), "one-shot consent is independent");
            set_policy(true, Some(true), true, cx);
            idle::tests::arm_automatic(version, cx);
            idle::skip(cx);
            assert!(dismissed(version));
            assert!(!dismissed("99.0.2"));
            controller(cx).unwrap().update(cx, |notice, cx| notice.replace(Some(offer(NoticeMethod::InApp)), cx));
            assert!(card(window.into(), cx).is_none());
            assert!(controller(cx).unwrap().read(cx).automatic);
        });
    });
}

#[::core::prelude::v1::test]
fn later_save_failure_warns_and_vetoes_automatic_install_after_relaunch() {
    use std::os::unix::fs::PermissionsExt;
    with_app("later_save_failure_warns_and_vetoes_automatic_install_after_relaunch", |app, window, rt| {
        let feed = Feed::start(rt);
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        let version = "99.0.1";
        let dir = last_session::state_dir().unwrap().join("dismissed-updates");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        app.update(|cx| {
            idle::tests::arm_automatic(version, cx);
            assert!(dispatch(window.into(), Action::Later, version, cx));
            assert!(idle::version(cx).is_none());
        });
        app.run_until_parked();
        app.update(|cx| {
            let toast = window.read(cx).unwrap().toast.as_ref().unwrap();
            assert!(toast.danger && toast.text.contains("Couldn't save Later") && toast.text.contains(version));
        });
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!dir.join(version).exists());
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert!(dismissed(version));
        assert!(!dismissed("99.0.2"));
        assert!(!idle::fresh(version, false));
        assert!(idle::fresh(version, true), "the listing is still current");
        assert!(app.update(|cx| card(window.into(), cx).is_none()));
    });
}

#[::core::prelude::v1::test]
fn later_save_failure_on_a_read_only_profile_still_blocks_the_install() {
    use crate::updates::{fixture_tarball, transaction::Journal};
    use std::os::unix::fs::PermissionsExt;
    with_app("later_save_failure_on_a_read_only_profile_still_blocks_the_install", |app, _, rt| {
        launch(app, rt, &Feed::start(rt), false);
        let data = tempfile::tempdir().unwrap();
        let mut target = fixture_tarball(true, false).tarball().unwrap().clone();
        target.data = data.path().into();
        let config = Settings::settings_path().unwrap();
        let state = last_session::state_dir().unwrap();
        let dirs = [config.parent().unwrap(), state.as_path()];
        for dir in dirs {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
        }
        app.update(|cx| {
            controller(cx).unwrap().update(cx, |notice, _| notice.target = Some(target));
            skip("99.0.1", cx);
        });
        for dir in dirs {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let journal = Journal::open(data.path()).unwrap();
        assert!(journal.suppressed("99.0.1").unwrap());
        assert!(!journal.suppressed("99.0.2").unwrap());
    });
}

#[::core::prelude::v1::test]
fn later_cancels_only_the_matching_idle_version() {
    with_app("later_cancels_only_the_matching_idle_version", |app, window, rt| {
        launch(app, rt, &Feed::start(rt), false);
        app.update(|cx| {
            crate::updates::idle::tests::arm("99.0.1", cx);
            controller(cx).unwrap().update(cx, |notice, cx| notice.replace(Some(offer(NoticeMethod::InApp)), cx));
            assert!(!dispatch(window.into(), Action::Later, "99.0.2", cx));
            assert_eq!(crate::updates::idle::version(cx), Some("99.0.1"));
            assert!(card(window.into(), cx).unwrap().detail.contains("Later"));
            assert!(dispatch(window.into(), Action::Later, "99.0.1", cx));
            assert_eq!(crate::updates::idle::version(cx), None);
        });
    });
}

#[::core::prelude::v1::test]
fn later_returns_focus_to_the_workspace() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "later_returns_focus_to_the_workspace",
        |handle, view| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            view.update(|window, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.offer = Some(offer(NoticeMethod::OriginalMethod));
                    notice.owner = Some(handle.into());
                });
                window.draw(cx).clear(cx);
            });
            let later = view.debug_bounds(Action::Later.id()).unwrap().center();
            view.simulate_mouse_move(later, MouseButton::Left, Default::default());
            view.simulate_mouse_down(later, MouseButton::Left, Default::default());
            view.simulate_mouse_up(later, MouseButton::Left, Default::default());
            view.update(|window, cx| {
                assert!(card(handle.into(), cx).is_none());
                let workspace = window.root::<workspace::Workspace>().flatten().unwrap();
                assert!(workspace.read(cx).surface.focus.is_focused(window));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn install_update_hands_the_release_to_about_without_dismissing_it() {
    with_app("install_update_hands_the_release_to_about_without_dismissing_it", |app, window, rt| {
        let mut feed = Feed::start(rt);
        feed.fixture.method = NoticeMethod::InApp;
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 1);
        let shown = |app: &mut TestApp| app.update(|cx| card(window.into(), cx));
        let offered = shown(app).unwrap();
        assert_eq!(offered.actions, [Action::WhatsNew, Action::Install, Action::Later]);
        assert_eq!(offered.detail, "You can install it from About Rex Ox. Your sessions keep running.");

        // The notice only read the listing. Accepting the action sends nothing;
        // the verified check belongs to About Rex Ox.
        assert!(app.update(|cx| dispatch(window.into(), Action::Install, "99.0.1", cx)));
        assert!(shown(app).is_some(), "the notice stays until About is showing");
        app.update(|cx| retire("99.0.9", cx));
        assert!(shown(app).is_some(), "a stale button must not retire the current release");
        app.update(|cx| retire("99.0.1", cx));
        assert!(shown(app).is_none());
        assert!(!dismissed("99.0.1"), "nothing was dismissed");
        advance(app, Duration::from_secs(60));
        assert_eq!(feed.requests(), 1, "Install update… adds no release request");

        crate::updates::latest::age(&last_session::state_dir().unwrap(), DAY + Duration::from_secs(1));
        advance(app, DAY);
        assert_eq!(feed.requests(), 2);
        assert_eq!(
            shown(app).map(|card| card.version).as_deref(),
            Some("99.0.1"),
            "the next daily check offers it again"
        );
    });
}

#[::core::prelude::v1::test]
fn install_update_opens_about_and_returns_focus_to_the_workspace() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "install_update_opens_about_and_returns_focus_to_the_workspace",
        |handle, view| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let about_windows = |cx: &App| {
                cx.windows()
                    .into_iter()
                    .filter(|window| window.downcast::<crate::about::AboutWindow>().is_some())
                    .count()
            };
            view.update(|window, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.offer = Some(offer(NoticeMethod::InApp));
                    notice.owner = Some(handle.into());
                });
                window.draw(cx).clear(cx);
                assert_eq!(about_windows(cx), 0);
            });
            // Left to right: What's new, Install update…, Later.
            let [whats_new, install_update, later] = [Action::WhatsNew, Action::Install, Action::Later]
                .map(|action| view.debug_bounds(action.id()).unwrap_or_else(|| panic!("{action:?} is not shown")));
            assert!(whats_new.right() <= install_update.left() && install_update.right() <= later.left());
            let at = install_update.center();
            view.simulate_mouse_move(at, MouseButton::Left, Default::default());
            view.simulate_mouse_down(at, MouseButton::Left, Default::default());
            view.simulate_mouse_up(at, MouseButton::Left, Default::default());
            view.update(|window, cx| {
                assert_eq!(about_windows(cx), 1, "Install update… opens About Rex Ox");
                assert!(card(handle.into(), cx).is_none(), "About has the next step, so the notice leaves");
                assert!(!dismissed("99.0.1"));
                let workspace = window.root::<workspace::Workspace>().flatten().unwrap();
                assert!(workspace.read(cx).surface.focus.is_focused(window));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn an_offer_waits_while_an_install_runs_and_leaves_once_it_is_installed() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "an_offer_waits_while_an_install_runs_and_leaves_once_it_is_installed",
        |handle, view| {
            use crate::updates::{fixture_tarball, runner::Ended, writer::tests::settle};

            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            view.update(|_, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.offer = Some(offer(NoticeMethod::InApp));
                    notice.owner = Some(handle.into());
                });
            });
            let offered =
                |view: &mut VisualTestContext| view.update(|_, cx| card(handle.into(), cx).map(|card| card.version));
            let toast = |view: &mut VisualTestContext| {
                view.run_until_parked();
                handle
                    .update(view, |ws, _, _| ws.toast.take().map(|toast| (toast.text.to_string(), toast.danger)))
                    .unwrap()
            };
            let writer = view.update(|_, cx| writer::writer(cx));
            let copy = Arc::new(fixture_tarball(true, false));
            let install = |view: &mut VisualTestContext, version: &str| {
                writer.update(view, |writer, cx| writer.hold_install(version, copy.clone(), cx))
            };
            let installed = |version: &str| {
                (Ended::Done { version: Some(version.into()), unchanged: false }, fixture_tarball(false, true))
            };
            let refused = || (Ended::Refused(None), fixture_tarball(true, false));

            let held = install(view, "99.0.1");
            assert_eq!(offered(view), None, "a second way in would only compete with the running install");
            assert!(!view.update(|_, cx| dispatch(handle.into(), Action::Install, "99.0.1", cx)));
            held.finish.send(refused()).unwrap();
            settle(view, &writer);
            assert_eq!(offered(view).as_deref(), Some("99.0.1"), "a failed install leaves the release on offer");
            assert_eq!(
                toast(view),
                Some(("The update didn't finish. Open About Rex Ox for details.".into(), true)),
                "About is closed, so a workspace says how the install ended"
            );

            let held = install(view, "99.0.1");
            let unchanged = Ended::Done { version: Some("99.0.1".into()), unchanged: true };
            held.finish.send((unchanged, fixture_tarball(true, false))).unwrap();
            settle(view, &writer);
            assert_eq!(toast(view), Some(("Version 99.0.1 is already installed.".into(), false)), "not an error");

            let held = install(view, "99.0.0");
            held.finish.send(installed("99.0.0")).unwrap();
            settle(view, &writer);
            assert_eq!(offered(view).as_deref(), Some("99.0.1"), "another version's install leaves this offer");
            assert_eq!(toast(view), Some(("Version 99.0.0 is installed. Open About Rex Ox to restart.".into(), false)));

            let held = install(view, "99.0.1");
            held.finish.send(installed("99.0.1")).unwrap();
            settle(view, &writer);
            assert_eq!(offered(view), None, "the offered version is installed");
            assert!(!dismissed("99.0.1"), "installing is not a dismissal");
            assert!(toast(view).is_some());

            assert!(handle.update(view, |ws, window, cx| ws.open_about_and_check("99.0.1", window, cx)).unwrap());
            let held = install(view, "99.0.2");
            held.finish.send(refused()).unwrap();
            settle(view, &writer);
            assert_eq!(toast(view), None, "an open About shows the result itself");
        },
    );
}

fn offer(method: NoticeMethod) -> Available {
    let url = "https://github.com/zzwong/rex-ox/releases/tag/v99.0.1".into();
    Available { release: Release { version: "99.0.1".into(), url }, method }
}

#[::core::prelude::v1::test]
fn the_package_notice_copies_a_package_only_update_command() {
    let supported = offer(NoticeMethod::InstallerCommand);
    assert_eq!(supported.actions(), [Action::WhatsNew, Action::Copy, Action::Later]);
    assert_eq!(
        supported.copy_command(),
        Some("curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --update --package")
    );
    assert_eq!(supported.detail(), "Close Rex Ox, then run the update command in a terminal.");
    let other = offer(NoticeMethod::OriginalMethod);
    assert_eq!(other.actions(), [Action::WhatsNew, Action::Later]);
    assert_eq!(other.copy_command(), None);
    assert_eq!(other.detail(), "Update Rex Ox the same way you installed it.");
}

#[::core::prelude::v1::test]
fn a_copy_about_can_update_is_offered_install_update() {
    let in_app = offer(NoticeMethod::InApp);
    assert_eq!(in_app.actions(), [Action::WhatsNew, Action::Install, Action::Later]);
    assert_eq!(in_app.copy_command(), None, "About installs it; there is no command to copy");
    assert_eq!(in_app.detail(), "You can install it from About Rex Ox. Your sessions keep running.");
    // The ellipsis says the button opens another window before anything is installed.
    assert_eq!((Action::Install.label(), Action::Install.id()), ("Install update…", "update-notice-install"));
    for method in [NoticeMethod::InstallerCommand, NoticeMethod::OriginalMethod] {
        assert!(!offer(method).actions().contains(&Action::Install));
    }
}
