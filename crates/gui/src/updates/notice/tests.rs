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
                        "draft": false, "prerelease": false, "published_at": "2020-01-02T03:04:05Z",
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
        assert!(!last_session::state_dir().unwrap().join("last-release-check").exists());

        write_preference(true);
        advance(app, DAY);
        assert_eq!(feed.requests(), 1, "the same driver must exercise the feed when allowed");
    });
}

#[::core::prelude::v1::test]
fn an_old_release_offers_the_command_to_repository_copies() {
    with_app("an_old_release_offers_the_command_to_repository_copies", |app, window, rt| {
        let mut feed = Feed::start(rt);
        feed.fixture.method = NoticeMethod::SystemUpdater { command: true };
        launch(app, rt, &feed, true);
        advance(app, FIRST_CHECK);
        assert_eq!(feed.requests(), 1);
        let card = app.update(|cx| card(window.into(), cx)).unwrap();
        assert_eq!(card.version, "99.0.1");
        assert_eq!(card.actions, [Action::WhatsNew, Action::Copy, Action::Later]);
        assert!(card.detail.starts_with("This release came out over a week ago."), "{}", card.detail);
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
}

#[::core::prelude::v1::test]
fn repository_copies_point_to_the_system_updater_until_the_release_is_a_week_old() {
    let now = UNIX_EPOCH + 1000 * DAY;
    let fresh =
        "Update Rex Ox with your system updater or package manager. New releases can take a few days to reach it.";
    for command in [false, true] {
        let method = NoticeMethod::SystemUpdater { command };
        // An unknown date, a future date after a clock change, and a release
        // inside the grace period all trust the repository.
        for published in [None, Some(now + DAY), Some(now), Some(now - 7 * DAY + Duration::from_secs(1))] {
            let offer = Available::new(release_at(published), method, now);
            assert_eq!(offer.actions(), [Action::WhatsNew, Action::Later], "{published:?}");
            assert_eq!(offer.copy_command(), None);
            assert_eq!(offer.detail(), fresh);
        }
        for published in [now - 7 * DAY, now - 400 * DAY] {
            let offer = Available::new(release_at(Some(published)), method, now);
            if command {
                assert_eq!(offer.actions(), [Action::WhatsNew, Action::Copy, Action::Later]);
                assert_eq!(offer.copy_command(), Some(UPDATE_COMMAND));
                assert_eq!(
                    offer.detail(),
                    "This release came out over a week ago. If your system updater doesn't offer it, close Rex Ox and run the update command in a terminal."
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
