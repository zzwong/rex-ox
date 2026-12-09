use super::*;
use crate::{settings::Settings, updates, workspace};

fn test_app(name: &str, test: impl FnOnce(&mut TestApp, WindowHandle<workspace::Workspace>, &tokio::runtime::Runtime)) {
    if !workspace::tests::test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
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

fn advance(app: &mut TestApp, duration: Duration) {
    app.advance_clock(duration);
    settle(app);
}

fn settle(app: &mut TestApp) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.run_until_parked();
        if app.update(|cx| {
            let entity = controller(cx).unwrap();
            let state = entity.read(cx);
            state.check.is_none() && state.mutation.is_none()
        }) {
            return;
        }
        assert!(Instant::now() < deadline, "waiting for the update helper");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn assert_check(feed: &mut updates::test_feed::Recorder, version: &str) {
    let metadata =
        format!("/zzwong/rex-ox/releases/download/v{version}/rex-ox-{version}-linux-x86_64.manifest-v1.json");
    let proof = format!("{metadata}.sigstore.json");
    assert_eq!(
        feed.requests(),
        [
            ["GET", "api.github.com", "/repos/zzwong/rex-ox/releases/latest"],
            ["GET", "github.com", &metadata],
            ["GET", "github.com", &proof],
        ]
    );
}

#[::core::prelude::v1::test]
fn scheduled_checks_respect_the_live_setting_and_dismissals() {
    test_app("scheduled_checks_respect_the_live_setting_and_dismissals", |app, window, rt| {
        let mut feed = updates::test_feed::Recorder::available();
        app.update(|cx| install(Settings::default().check_for_updates_automatically, cx));
        app.run_until_parked();
        advance(app, FIRST_CHECK - Duration::from_secs(1));
        feed.assert_idle("before the first delay");
        advance(app, Duration::from_secs(1));
        assert_check(&mut feed, "1.2.5");
        let message = |app: &mut TestApp| app.update(|cx| card(window.into(), cx).map(|card| card.message));
        assert_eq!(message(app).as_deref(), Some("Rex Ox 1.2.5 is available."));
        let second = app.update(|cx| workspace::tests::open_test_workspace(rt.handle(), cx));
        assert!(app.update(|cx| card(second.into(), cx).is_none()));
        advance(app, CHECK_INTERVAL - Duration::from_secs(1));
        feed.assert_idle("before the periodic interval");
        advance(app, Duration::from_secs(1));
        assert_check(&mut feed, "1.2.5");
        assert_eq!(message(app).as_deref(), Some("Rex Ox 1.2.5 is available."));
        assert!(app.update(|cx| card(second.into(), cx).is_none()));
        assert!(!app.update(|cx| dispatch(window.into(), Action::Later, Some("1.2.5"), cx)));
        assert_eq!(message(app), None);
        assert!(dismissed("1.2.5"));
        // A fresh controller has no in-memory dismissal to consult.
        app.update(|cx| install(true, cx));
        app.run_until_parked();
        advance(app, FIRST_CHECK);
        assert_check(&mut feed, "1.2.5");
        assert_eq!(message(app), None);

        let toggle = |app: &mut TestApp, enabled| {
            app.update(|cx| {
                window
                    .update(cx, |ws, window, cx| {
                        let settings = Settings { check_for_updates_automatically: enabled, ..Settings::default() };
                        ws.apply_settings_from_window(settings, window, cx);
                    })
                    .unwrap();
            })
        };
        toggle(app, false);
        feed.publish("1.2.6");
        advance(app, CHECK_INTERVAL * 2);
        assert_eq!(message(app), None);
        feed.assert_idle("while automatic checks are disabled");
        toggle(app, true);
        app.run_until_parked();
        advance(app, FIRST_CHECK);
        assert_check(&mut feed, "1.2.6");
        assert_eq!(message(app).as_deref(), Some("Rex Ox 1.2.6 is available."));
    });
}

#[::core::prelude::v1::test]
fn background_errors_are_silent_and_ineligible_installs_do_not_use_the_feed() {
    test_app("background_errors_are_silent_and_ineligible_installs_do_not_use_the_feed", |app, window, _| {
        for eligible in [false, true] {
            let mut feed = if eligible {
                updates::test_feed::Recorder::start()
            } else {
                updates::test_feed::Recorder::ineligible()
            };
            app.update(|cx| install(true, cx));
            app.run_until_parked();
            advance(app, FIRST_CHECK);
            if eligible {
                assert_check(&mut feed, "1.2.5");
            } else {
                feed.assert_idle("an install that cannot check");
            }
            assert!(app.update(|cx| card(window.into(), cx).is_none()));
        }
    });
}

#[::core::prelude::v1::test]
fn about_hides_only_the_notice_for_its_current_offer() {
    test_app("about_hides_only_the_notice_for_its_current_offer", |app, window, _| {
        let mut feed = updates::test_feed::Recorder::available();
        app.update(|cx| install(true, cx));
        app.run_until_parked();
        advance(app, FIRST_CHECK);
        assert_check(&mut feed, "1.2.5");
        let about = app.update(|cx| {
            let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
            about::open_or_raise(report, crate::theme::Theme::kiln(), cx).unwrap();
            cx.windows().into_iter().find_map(|window| window.downcast::<about::AboutWindow>()).unwrap()
        });
        app.run_until_parked();
        assert!(app.update(|cx| card(window.into(), cx).is_some()));
        let key = |app: &mut TestApp, key| {
            app.update(|cx| {
                cx.update_window(about.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    let keystroke = Keystroke::parse(key).unwrap();
                    window.dispatch_keystroke(keystroke.clone(), cx);
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                })
                .unwrap();
            })
        };
        key(app, "tab");
        key(app, "enter");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.update(|cx| about::shows_offer("1.2.5", cx)) {
            assert!(Instant::now() < deadline, "waiting for About to show the offer");
            std::thread::sleep(Duration::from_millis(2));
            app.run_until_parked();
        }
        assert_check(&mut feed, "1.2.5");
        assert!(app.update(|cx| card(window.into(), cx).is_none()));
        key(app, "escape");
        assert!(app.update(|cx| card(window.into(), cx).is_some()));
    });
}

#[::core::prelude::v1::test]
fn update_rechecks_an_expired_offer_and_installs_only_the_version_clicked() {
    test_app("update_rechecks_an_expired_offer_and_installs_only_the_version_clicked", |app, window, _| {
        let mut feed = updates::test_feed::Recorder::available();
        app.update(|cx| {
            restart::Restart::default().install(true, cx);
            install(true, cx);
        });
        app.run_until_parked();
        advance(app, FIRST_CHECK);
        assert_check(&mut feed, "1.2.5");
        let expire = |app: &mut TestApp| {
            app.update(|cx| {
                controller(cx).unwrap().update(cx, |notice, _| {
                    let Phase::Offered(available) = &mut notice.phase else { panic!("missing offer") };
                    available.offer.expires = Instant::now();
                })
            })
        };
        expire(app);
        feed.publish("1.2.6");
        let update = |app: &mut TestApp, version| {
            assert!(!app.update(|cx| dispatch(window.into(), Action::Update, Some(version), cx)));
            settle(app);
        };
        update(app, "1.2.5");
        assert_check(&mut feed, "1.2.6");
        assert_eq!(app.update(|cx| card(window.into(), cx).unwrap().message), "Rex Ox 1.2.6 is available.");
        update(app, "1.2.5");
        feed.assert_idle("a stale Update button from an older frame");
        expire(app);
        update(app, "1.2.6");
        let request = "/zzwong/rex-ox/releases/download/v1.2.6/rex-ox-1.2.6-linux-x86_64.manifest-v1.json";
        let metadata = [["GET", "github.com", request], ["GET", "github.com", &format!("{request}.sigstore.json")]];
        assert_eq!(
            feed.requests(),
            [
                ["GET", "api.github.com", "/repos/zzwong/rex-ox/releases/latest"],
                metadata[0],
                metadata[1],
                metadata[0],
                metadata[1]
            ]
        );
        app.update(|cx| {
            let card = card(window.into(), cx).unwrap();
            assert_eq!(card.message, "Rex Ox 1.2.6 is installed.");
            assert!(card.actions.contains(&(Action::Restart, true)));
            assert!(!dispatch(window.into(), Action::Restart, None, cx));
            assert!(matches!(controller(cx).unwrap().read(cx).phase, Phase::Restart { confirm: true, .. }));
        });
    });
}

#[::core::prelude::v1::test]
fn update_button_opens_about_when_it_cannot_install() {
    workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "update_button_opens_about_when_it_cannot_install",
        |window, view| {
            view.update(|_, cx| {
                install(false, cx);
                let updates::Outcome::Available(offer) =
                    updates::fixture_offer(Arc::new(updates::fixture_status()), Duration::from_secs(30))
                else {
                    unreachable!()
                };
                let status = Arc::new(updates::fixture_package_status());
                assert!(!status.can_check());
                controller(cx).unwrap().update(cx, |notice, _| {
                    notice.phase = Phase::Offered(Available { version: "1.2.5".into(), status, offer });
                    notice.owner = Some(window.into());
                });
            });
            view.update(|window, cx| window.draw(cx).clear(cx));
            let button = view.debug_bounds(Action::Update.id()).expect("Update notice button").center();
            view.simulate_mouse_move(button, MouseButton::Left, Default::default());
            view.simulate_mouse_down(button, MouseButton::Left, Default::default());
            view.simulate_mouse_up(button, MouseButton::Left, Default::default());
            view.update(|_, cx| {
                assert!(cx.windows().iter().any(|window| window.downcast::<about::AboutWindow>().is_some()));
                assert!(matches!(controller(cx).unwrap().read(cx).phase, Phase::Idle));
            });
        },
    );
}
