use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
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
    published: Arc<Mutex<String>>,
    fixture: poll::Fixture,
}

impl Feed {
    fn start(rt: &Runtime) -> Self {
        let listener = rt.block_on(TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let tag = Arc::new(Mutex::new("v99.0.1"));
        let published = Arc::new(Mutex::new("2020-01-02T03:04:05Z".to_owned()));
        rt.spawn({
            let requests = requests.clone();
            let tag = tag.clone();
            let published = published.clone();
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
                    let published = published.lock().unwrap().clone();
                    let body = serde_json::json!({
                        "tag_name": tag, "html_url": format!("https://github.com/zzwong/rex-ox/releases/tag/{tag}"),
                        "draft": false, "prerelease": false, "published_at": published,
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
        Self { requests, tag, published, fixture: poll::Fixture { address, method: NoticeMethod::InstallerCommand } }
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
        assert!(!last_session::state_dir().unwrap().join("last-release-check").exists());

        write_preference(true);
        advance(app, DAY);
        assert_eq!(feed.requests(), 1, "the same driver must exercise the feed when allowed");
    });
}

/// Formats a time the way the release listing does, for example `2026-12-01T09:30:00Z`.
fn listing_time(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // The civil date from days since 1970, after Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

#[::core::prelude::v1::test]
fn listing_time_matches_the_listing_parser() {
    let time = UNIX_EPOCH + Duration::from_secs(1_796_117_400);
    assert_eq!(listing_time(time), "2026-12-01T09:30:00Z");
    for secs in [0, 951_782_400, 4_107_542_399] {
        let time = UNIX_EPOCH + Duration::from_secs(secs);
        assert_eq!(crate::activity::parse_rfc3339(&listing_time(time)), Some(time));
    }
}

#[::core::prelude::v1::test]
fn later_on_an_early_repository_notice_still_allows_the_overdue_one() {
    with_app("later_on_an_early_repository_notice_still_allows_the_overdue_one", |app, window, rt| {
        let mut feed = Feed::start(rt);
        feed.fixture.method = NoticeMethod::SystemUpdater { command: true };
        *feed.published.lock().unwrap() = listing_time(SystemTime::now() - DAY);
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 1);
        let shown = |app: &mut TestApp| app.update(|cx| card(window.into(), cx));
        let early = shown(app).unwrap();
        assert_eq!(early.version, "99.0.1");
        assert_eq!(early.actions, [Action::WhatsNew, Action::Later]);
        assert!(early.detail.starts_with("Update Rex Ox with your system updater"), "{}", early.detail);
        assert!(app.update(|cx| dispatch(window.into(), Action::Later, "99.0.1", cx)));
        assert!(shown(app).is_none());
        assert!(dismissed("99.0.1", true) && !dismissed("99.0.1", false));

        let stamp = last_session::state_dir().unwrap().join("last-release-check");
        let age_check = || {
            let old = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - DAY - Duration::from_secs(1);
            fs::write(&stamp, old.as_millis().to_string()).unwrap();
        };
        age_check();
        advance(app, DAY);
        assert_eq!(feed.requests(), 2);
        assert!(shown(app).is_none(), "the early notice stays dismissed");

        *feed.published.lock().unwrap() = listing_time(SystemTime::now() - 11 * DAY);
        age_check();
        advance(app, DAY);
        assert_eq!(feed.requests(), 3);
        let overdue = shown(app).expect("the overdue notice appears once after an early dismissal");
        assert_eq!(overdue.actions, [Action::WhatsNew, Action::Copy, Action::Later]);
        assert!(overdue.detail.starts_with("This release came out over a week ago."), "{}", overdue.detail);
        assert!(app.update(|cx| dispatch(window.into(), Action::Later, "99.0.1", cx)));
        assert!(dismissed("99.0.1", false));

        age_check();
        advance(app, DAY);
        assert_eq!(feed.requests(), 4);
        assert!(shown(app).is_none(), "Later on the overdue notice is final");
    });
}

#[::core::prelude::v1::test]
fn later_on_a_package_notice_is_final() {
    with_app("later_on_a_package_notice_is_final", |app, window, rt| {
        let feed = Feed::start(rt);
        *feed.published.lock().unwrap() = listing_time(SystemTime::now() - DAY);
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert!(app.update(|cx| dispatch(window.into(), Action::Later, "99.0.1", cx)));
        assert!(dismissed("99.0.1", false) && dismissed("99.0.1", true), "a final dismissal also hides the early one");
        assert!(!dismissal_path("99.0.1", true).unwrap().exists(), "a package notice writes only the final marker");
        let stamp = last_session::state_dir().unwrap().join("last-release-check");
        *feed.published.lock().unwrap() = listing_time(SystemTime::now() - 11 * DAY);
        let old = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - DAY - Duration::from_secs(1);
        fs::write(&stamp, old.as_millis().to_string()).unwrap();
        advance(app, DAY);
        assert_eq!(feed.requests(), 2);
        assert!(app.update(|cx| card(window.into(), cx)).is_none());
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
        assert!(dismissed("99.0.1", false));

        let stamp = last_session::state_dir().unwrap().join("last-release-check");
        assert!(stamp.is_file());
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 1, "a fresh controller shares the saved check time");
        let age_check = || {
            let old = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - DAY - Duration::from_secs(1);
            fs::write(&stamp, old.as_millis().to_string()).unwrap();
        };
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
fn later_returns_focus_to_the_workspace() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "later_returns_focus_to_the_workspace",
        |handle, view| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            view.update(|window, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.offer = Some(Available::new(
                        Release {
                            version: "99.0.1".into(),
                            url: "https://github.com/zzwong/rex-ox/releases/tag/v99.0.1".into(),
                            published: None,
                        },
                        NoticeMethod::OriginalMethod,
                        SystemTime::now(),
                    ));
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
        assert!(!dismissed("99.0.1", false) && !dismissed("99.0.1", true), "nothing was dismissed");
        advance(app, Duration::from_secs(60));
        assert_eq!(feed.requests(), 1, "Install update… adds no release request");

        let stamp = last_session::state_dir().unwrap().join("last-release-check");
        let old = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - DAY - Duration::from_secs(1);
        fs::write(&stamp, old.as_millis().to_string()).unwrap();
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
                    notice.offer = Some(Available::new(release_at(None), NoticeMethod::InApp, SystemTime::now()));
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
                assert!(!dismissed("99.0.1", false));
                let workspace = window.root::<workspace::Workspace>().flatten().unwrap();
                assert!(workspace.read(cx).surface.focus.is_focused(window));
            });
        },
    );
}

const INSTALL_DETAIL: &str = "You can install it from About Rex Ox. Your sessions keep running.";
const INSTALL_ACTIONS: &[Action] = &[Action::WhatsNew, Action::Install, Action::Later];

fn press(view: &mut VisualTestContext, action: Action) {
    view.update(|window, cx| window.draw(cx).clear(cx));
    let at = view.debug_bounds(action.id()).unwrap_or_else(|| panic!("{action:?} is not shown")).center();
    view.simulate_mouse_move(at, MouseButton::Left, Default::default());
    view.simulate_mouse_down(at, MouseButton::Left, Default::default());
    view.simulate_mouse_up(at, MouseButton::Left, Default::default());
}

#[::core::prelude::v1::test]
fn only_a_client_running_an_unkept_update_is_reminded() {
    use crate::updates::{
        fixture_interrupted_status, fixture_restart_status, fixture_status, fixture_unconfirmed_status,
    };
    for can_roll_back in [true, false] {
        assert_eq!(unconfirmed(&fixture_unconfirmed_status(can_roll_back)).as_deref(), Some("1.2.3"));
    }
    // An installed update this client is not running yet has nothing to try.
    for status in [fixture_status(), fixture_restart_status(), fixture_interrupted_status(&["--recover", "--rollback"])]
    {
        assert_eq!(unconfirmed(&status), None);
    }
}

#[::core::prelude::v1::test]
fn the_keep_reminder_shows_ahead_of_an_offer_until_the_update_is_settled() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "the_keep_reminder_shows_ahead_of_an_offer_until_the_update_is_settled",
        |handle, view| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let shown = |view: &mut VisualTestContext| {
                view.update(|_, cx| card(handle.into(), cx).map(|card| (card.message, card.detail, card.actions)))
            };
            let remind = |view: &mut VisualTestContext| {
                view.update(|_, cx| controller(cx).unwrap().update(cx, |notice, cx| notice.remind("1.2.3".into(), cx)))
            };
            let reminder = Some((
                "You're running Rex Ox 1.2.3.".to_owned(),
                "Try both clients, then open About Rex Ox to keep this version or go back.",
                &[Action::About, Action::Later][..],
            ));
            view.update(|_, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    // On without a timer: this test reads no listing.
                    notice.enabled = true;
                    notice.offer = Some(Available::new(release_at(None), NoticeMethod::InApp, SystemTime::now()));
                });
            });
            remind(view);
            assert_eq!(shown(view), reminder, "the copy can't update until this version is kept or left");
            assert_eq!((Action::About.label(), Action::About.id()), ("About Rex Ox…", "update-notice-about"));
            view.update(|window, cx| {
                window.draw(cx).clear(cx);
                for (action, version) in
                    [(Action::Install, "99.0.1"), (Action::WhatsNew, "99.0.1"), (Action::About, "99.0.1")]
                {
                    assert!(!dispatch(handle.into(), action, version, cx), "{action:?} belongs to the hidden offer");
                }
                assert!(dispatch(handle.into(), Action::About, "1.2.3", cx));
            });
            assert!(
                view.debug_bounds(Action::Install.id()).is_none() && view.debug_bounds(Action::About.id()).is_some()
            );
            assert_eq!(shown(view), reminder, "the reminder stays until About is showing");

            // Keeping the version or going back answers the reminder; the offer was only waiting.
            view.update(|_, cx| settled(Some("99.0.1"), cx));
            assert_eq!(shown(view), reminder, "an install result is not an answer to the reminder");
            remind(view);
            view.update(|_, cx| {
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.offer = Some(Available::new(release_at(None), NoticeMethod::InApp, SystemTime::now()));
                })
            });
            view.update(|_, cx| settled(None, cx));
            assert_eq!(shown(view).map(|card| card.0).as_deref(), Some("Rex Ox 99.0.1 is available."));

            // A version change that was refused answers nothing; one that went through does.
            remind(view);
            let writer = view.update(|_, cx| writer::writer(cx));
            let status = Arc::new(crate::updates::fixture_unconfirmed_status(true));
            for (result, left) in [
                (crate::updates::apply::Result::lost_selection(), reminder.clone()),
                (
                    crate::updates::apply::Result::fixture_selected(
                        crate::updates::apply::Select::Keep,
                        &status,
                        crate::updates::fixture_status(),
                    ),
                    Some(("Rex Ox 99.0.1 is available.".to_owned(), INSTALL_DETAIL, INSTALL_ACTIONS)),
                ),
            ] {
                let finish = writer.update(view, |writer, cx| writer.hold_selection(status.clone(), cx)).unwrap();
                finish.send(result).unwrap();
                crate::updates::writer::tests::settle(view, &writer);
                assert_eq!(shown(view), left);
            }

            // The reminder is about an installed update, so it outlives the automatic check.
            remind(view);
            view.update(|_, cx| set_enabled(false, cx));
            assert_eq!(shown(view), reminder);
            press(view, Action::Later);
            assert_eq!(shown(view), None, "Later hides it until the next restart, and the offer went with the setting");
            assert!(!dismissed("1.2.3", false) && !dismissed("1.2.3", true), "no release was dismissed");

            remind(view);
            press(view, Action::About);
            view.update(|window, cx| {
                assert!(crate::about::is_open(cx), "About Rex Ox… opens About, which has the buttons");
                assert!(card(handle.into(), cx).is_none());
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
            use crate::updates::{apply, fixture_restart_status, fixture_status, writer::tests::settle};

            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            view.update(|_, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.offer = Some(Available::new(release_at(None), NoticeMethod::InApp, SystemTime::now()));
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
            let status = Arc::new(fixture_status());
            let install = |view: &mut VisualTestContext, version: &str| {
                writer.update(view, |writer, cx| writer.hold_install(version, status.clone(), cx)).unwrap()
            };
            const FAILED: &str = r#"{"kind": "download_failed"}"#;

            let held = install(view, "99.0.1");
            assert_eq!(offered(view), None, "a second way in would only compete with the running install");
            assert!(!view.update(|_, cx| dispatch(handle.into(), Action::Install, "99.0.1", cx)));
            held.finish.send(apply::Result::fixture_refusal(FAILED)).unwrap();
            settle(view, &writer);
            assert_eq!(offered(view).as_deref(), Some("99.0.1"), "a failed install leaves the release on offer");
            assert_eq!(
                toast(view),
                Some(("The update to version 99.0.1 didn't finish. Open About Rex Ox for details.".into(), true)),
                "About is closed, so a workspace says how the install ended"
            );

            let held = install(view, "99.0.1");
            writer.update(view, |writer, cx| writer.cancel_install(cx));
            held.finish.send(apply::Result::fixture_refusal(r#"{"kind": "canceled"}"#)).unwrap();
            settle(view, &writer);
            assert_eq!(toast(view), None, "the user asked for this ending");
            assert_eq!(offered(view).as_deref(), Some("99.0.1"));

            let held = install(view, "99.0.0");
            held.finish.send(apply::Result::fixture_installed(fixture_restart_status())).unwrap();
            settle(view, &writer);
            assert_eq!(offered(view).as_deref(), Some("99.0.1"), "another version's install leaves this offer");
            assert_eq!(toast(view), Some(("Version 99.0.0 is installed. Open About Rex Ox to restart.".into(), false)));

            let held = install(view, "99.0.1");
            held.finish.send(apply::Result::fixture_installed(fixture_restart_status())).unwrap();
            settle(view, &writer);
            assert_eq!(offered(view), None, "the offered version is installed");
            assert!(!dismissed("99.0.1", false), "installing is not a dismissal");
            assert!(toast(view).is_some());

            assert!(handle.update(view, |ws, window, cx| ws.open_about_and_check(window, cx)).unwrap());
            let held = install(view, "99.0.2");
            held.finish.send(apply::Result::fixture_refusal(FAILED)).unwrap();
            settle(view, &writer);
            assert_eq!(toast(view), None, "an open About shows the result itself");
        },
    );
}

fn release_at(published: Option<SystemTime>) -> Release {
    Release { version: "99.0.1".into(), url: "https://github.com/zzwong/rex-ox/releases/tag/v99.0.1".into(), published }
}

#[::core::prelude::v1::test]
fn only_installer_supported_copies_have_the_fixed_command() {
    let now = SystemTime::now();
    let old = Some(now - 30 * DAY);
    let supported = Available::new(release_at(old), NoticeMethod::InstallerCommand, now);
    assert_eq!(supported.actions(), [Action::WhatsNew, Action::Copy, Action::Later]);
    assert_eq!(
        supported.copy_command(),
        Some("curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --update")
    );
    assert_eq!(supported.detail(), "Close Rex Ox, then run the update command in a terminal.");
    let other = Available::new(release_at(old), NoticeMethod::OriginalMethod, now);
    assert_eq!(other.actions(), [Action::WhatsNew, Action::Later]);
    assert_eq!(other.copy_command(), None);
    assert_eq!(other.detail(), "Update Rex Ox the same way you installed it.");
    let recent = Some(now - DAY);
    for method in [NoticeMethod::InstallerCommand, NoticeMethod::OriginalMethod] {
        assert!(!Available::new(release_at(recent), method, now).early(), "{method:?}");
    }
}

#[::core::prelude::v1::test]
fn a_copy_about_can_update_is_offered_install_update() {
    let now = SystemTime::now();
    for published in [None, Some(now - DAY), Some(now - 30 * DAY)] {
        let offer = Available::new(release_at(published), NoticeMethod::InApp, now);
        assert_eq!(offer.actions(), [Action::WhatsNew, Action::Install, Action::Later]);
        assert_eq!(offer.copy_command(), None, "About installs it; there is no command to copy");
        assert_eq!(offer.detail(), "You can install it from About Rex Ox. Your sessions keep running.");
        assert!(!offer.early(), "Later is final, as for every copy outside the repository");
    }
    // The ellipsis says the button opens another window before anything is installed.
    assert_eq!((Action::Install.label(), Action::Install.id()), ("Install update…", "update-notice-install"));
    for method in
        [NoticeMethod::InstallerCommand, NoticeMethod::OriginalMethod, NoticeMethod::SystemUpdater { command: true }]
    {
        for published in [Some(now - DAY), Some(now - 30 * DAY)] {
            assert!(!Available::new(release_at(published), method, now).actions().contains(&Action::Install));
        }
    }
}

const FINISH_FIRST_DETAIL: &str = "Finish the last update in About Rex Ox first.";
const FINISH_FIRST_ACTIONS: &[Action] = &[Action::WhatsNew, Action::About, Action::Later];

#[::core::prelude::v1::test]
fn a_copy_with_an_update_to_finish_is_sent_to_about_without_install_update() {
    let now = SystemTime::now();
    for installed in [None, Some([99, 0, 0])] {
        for published in [None, Some(now - DAY), Some(now - 30 * DAY)] {
            let offer = Available::new(release_at(published), NoticeMethod::FinishFirst { installed }, now);
            // About can't check for this copy yet, so nothing here says it installs.
            assert_eq!(offer.actions(), FINISH_FIRST_ACTIONS);
            assert_eq!(offer.detail(), FINISH_FIRST_DETAIL);
            assert_eq!(offer.copy_command(), None);
            assert!(!offer.early());
        }
    }
}

#[::core::prelude::v1::test]
fn a_copy_waiting_for_a_restart_is_not_offered_the_version_it_installed() {
    with_app("a_copy_waiting_for_a_restart_is_not_offered_the_version_it_installed", |app, window, rt| {
        let mut feed = Feed::start(rt);
        // The listing names 99.0.1, which this copy installed and has not restarted into.
        feed.fixture.method = NoticeMethod::FinishFirst { installed: Some([99, 0, 1]) };
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 1);
        let shown = |app: &mut TestApp| {
            app.update(|cx| card(window.into(), cx).map(|card| (card.message, card.detail, card.actions)))
        };
        assert_eq!(shown(app), None, "the listed release is already installed");

        // A release newer than the installed one is still news.
        *feed.tag.lock().unwrap() = "v99.0.2";
        let stamp = last_session::state_dir().unwrap().join("last-release-check");
        let old = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - DAY - Duration::from_secs(1);
        fs::write(&stamp, old.as_millis().to_string()).unwrap();
        advance(app, DAY);
        assert_eq!(feed.requests(), 2);
        assert_eq!(
            shown(app),
            Some(("Rex Ox 99.0.2 is available.".to_owned(), FINISH_FIRST_DETAIL, FINISH_FIRST_ACTIONS))
        );
    });
}

#[::core::prelude::v1::test]
fn about_rex_ox_on_an_offer_opens_about_and_dismisses_nothing() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "about_rex_ox_on_an_offer_opens_about_and_dismisses_nothing",
        |handle, view| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            view.update(|_, cx| {
                install(false, rt.handle(), cx);
                controller(cx).unwrap().update(cx, |notice, _| {
                    let method = NoticeMethod::FinishFirst { installed: None };
                    notice.offer = Some(Available::new(release_at(None), method, SystemTime::now()));
                    notice.owner = Some(handle.into());
                });
                assert!(!dispatch(handle.into(), Action::Install, "99.0.1", cx), "the card has no install button");
            });
            view.update(|window, cx| window.draw(cx).clear(cx));
            assert!(view.debug_bounds(Action::Install.id()).is_none());
            press(view, Action::About);
            view.update(|window, cx| {
                assert!(crate::about::is_open(cx), "About Rex Ox… opens About, which has the unfinished update");
                assert!(card(handle.into(), cx).is_none());
                assert!(!dismissed("99.0.1", false), "the release is offered again once the copy can take it");
                let workspace = window.root::<workspace::Workspace>().flatten().unwrap();
                assert!(workspace.read(cx).surface.focus.is_focused(window));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn repository_copies_point_to_the_system_updater_for_ten_days() {
    let now = UNIX_EPOCH + 1000 * DAY;
    let fresh =
        "Update Rex Ox with your system updater or package manager. Your updater may not list it for a few days.";
    for command in [false, true] {
        let method = NoticeMethod::SystemUpdater { command };
        // An unknown date, a future date after a clock change, and a release
        // inside the grace period all trust the repository.
        for published in [None, Some(now + DAY), Some(now), Some(now - 10 * DAY + Duration::from_secs(1))] {
            let offer = Available::new(release_at(published), method, now);
            assert_eq!(offer.actions(), [Action::WhatsNew, Action::Later], "{published:?}");
            assert_eq!(offer.copy_command(), None);
            assert_eq!(offer.detail(), fresh);
            assert!(offer.early());
        }
        for published in [now - 10 * DAY, now - 400 * DAY] {
            let offer = Available::new(release_at(Some(published)), method, now);
            assert!(!offer.early());
            if command {
                assert_eq!(offer.actions(), [Action::WhatsNew, Action::Copy, Action::Later]);
                assert_eq!(offer.copy_command(), Some(UPDATE_COMMAND));
                assert_eq!(
                    offer.detail(),
                    "This release came out over a week ago. If your system updater doesn't offer it, run the update command in a terminal, then restart Rex Ox."
                );
            } else {
                assert_eq!(offer.actions(), [Action::WhatsNew, Action::Later]);
                assert_eq!(offer.copy_command(), None);
                assert_eq!(
                    offer.detail(),
                    "This release came out over a week ago. If your system updater doesn't offer it, check the updater for errors."
                );
            }
        }
    }
}
