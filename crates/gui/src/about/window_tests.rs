use super::tests::{CHECKS, RESTART_LINE, about_with, counted, drawn, press};
use super::*;
use crate::workspace::{Command, Link, tests as peer_fixture, with_pending_clipboard_read};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{net::TcpListener, runtime::Runtime, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;

async fn serve_workspace(listener: TcpListener, input: mpsc::UnboundedSender<String>) {
    let mut peer = peer_fixture::accept_test_peer(&listener, false).await;
    while let Some(Ok(frame)) = peer.next().await {
        let Message::Text(text) = frame else { continue };
        let rpc: Value = serde_json::from_str(&text).unwrap();
        let payload = match rpc["method"].as_str().unwrap() {
            "session.bootstrap" => {
                json!({"attach_all":{"sessions":[{"session_id":"fixture","label":"Lab Alpha"}]}})
            }
            "session.attach" => {
                assert_eq!(rpc["payload"]["session_id"], "fixture");
                let view = peer_fixture::focused_pane_view("com.superlogical.terminal.shell");
                json!({"view":view})
            }
            "client.key" => {
                let payload = &rpc["payload"];
                assert_eq!(payload["session_id"], "fixture");
                assert!(payload.get("block_id").is_none(), "typing follows the peer's focused terminal");
                if payload["key"]["action"] == "press" {
                    input.send(payload["key"]["text"].as_str().unwrap().into()).unwrap();
                }
                json!({})
            }
            _ => json!({}),
        };
        let reply = json!({"type":"response", "id":rpc["id"], "seq":2, "payload":payload});
        peer.send(Message::text(reply.to_string())).await.unwrap();
    }
}

fn drive(app: &mut TestApp, rt: &Runtime) {
    // Control replies reach Tokio first. The workspace applies them on GPUI.
    rt.block_on(async { tokio::time::sleep(Duration::from_millis(2)).await });
    app.run_until_parked();
}

fn drive_until(app: &mut TestApp, rt: &Runtime, mut reached: impl FnMut(&mut TestApp) -> bool, step: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        drive(app, rt);
        if reached(app) {
            return;
        }
        assert!(Instant::now() < deadline, "workspace did not finish {step}");
    }
}

#[::core::prelude::v1::test]
fn only_the_explicit_about_action_requests_release_metadata() {
    use crate::{activation::Publication, settings_window::SettingsWindow, workspace};

    if !workspace::tests::test_workspace_child(
        module_path!(),
        "only_the_explicit_about_action_requests_release_metadata",
        |_, _| {},
    ) {
        return;
    }
    updates::CHECK_FIXTURE.set(Some(counted));
    let idle = |step: &str| assert_eq!(CHECKS.get(), 0, "{step} checked for updates");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let (input, mut received) = mpsc::unbounded_channel();
    let peer = rt.spawn(serve_workspace(listener, input));
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let mut app = TestApp::with_text_system_and_assets(platform.text_system(), Arc::new(crate::icons::AppIcons));
    let owner = app.update(|cx| {
        gpui_kit::init(cx);
        workspace::bind_keys(cx);
        workspace::open_workspace(
            rt.handle().clone(),
            server.clone(),
            server,
            workspace::Opening::Pick(None),
            false,
            Publication::BestEffort,
            cx,
        )
        .unwrap();
        workspace::workspace_windows(cx)[0]
    });
    assert_eq!(app.windows().len(), 1);
    idle("opening the workspace before attachment");
    drive_until(
        &mut app,
        &rt,
        |app| app.update(|cx| matches!(owner.read(cx).unwrap().status(), Link::Up)),
        "startup attachment",
    );
    idle("connected startup");
    let day = Duration::from_secs(24 * 60 * 60);
    app.advance_clock(day);
    drive(&mut app, &rt);
    idle("startup and periodic timers");

    app.update(|cx| {
        owner
            .update(cx, |ws, window, _| {
                window.activate_window();
                assert_eq!(ws.focused_block().as_deref(), Some("b1"));
            })
            .unwrap();
    });
    for letter in ["r", "e", "x"] {
        app.update(|cx| cx.update_window(owner.into(), |_, window, cx| press(window, cx, letter)).unwrap());
    }
    let mut typed = Vec::new();
    drive_until(
        &mut app,
        &rt,
        |_| {
            assert!(!peer.is_finished(), "the fake peer stopped");
            while let Ok(text) = received.try_recv() {
                typed.push(text);
            }
            typed.len() >= 3
        },
        "sending terminal input",
    );
    assert_eq!(typed, ["r", "e", "x"]);
    idle("typing into the connected workspace terminal");

    let command = |app: &mut TestApp, command| {
        app.update(|cx| owner.update(cx, |ws, window, cx| ws.command_in(command, window, cx)).unwrap());
    };
    command(&mut app, Command::OpenSettings);
    drive(&mut app, &rt);
    let settings = app.windows().into_iter().find_map(|window| window.downcast::<SettingsWindow>()).unwrap();
    idle("opening Settings");
    assert!(!app.windows().iter().any(|window| window.downcast::<AboutWindow>().is_some()));
    app.update(|cx| {
        cx.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        settings
            .update(cx, |view, window, cx| {
                let button = view.rendered_control_focus("general-updates").expect("Updates in General");
                button.focus(window, cx);
            })
            .unwrap();
        cx.update_window(settings.into(), |_, window, cx| press(window, cx, "enter")).unwrap();
    });
    drive(&mut app, &rt);
    let about = app.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap();
    assert!(app.update(|cx| about.is_active(cx).unwrap()));
    // The test binary is a source build, which About can't update.
    app.update(|cx| {
        about
            .update(cx, |view, _, cx| {
                assert!(matches!(&view.install, InstallGuidance::Ready(copy) if !copy.can_install()));
                view.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(true, false)));
                cx.notify();
            })
            .unwrap()
    });
    idle("activating the About Rex Ox button in Settings");

    app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
    assert!(app.update(|cx| owner.is_active(cx).unwrap()));
    assert!(!app.update(|cx| about.is_active(cx).unwrap()));
    command(&mut app, Command::About);
    assert!(app.update(|cx| about.is_active(cx).unwrap()));
    assert_eq!(app.windows().iter().filter(|w| w.downcast::<AboutWindow>().is_some()).count(), 1);
    idle("deactivating and raising About Rex Ox");

    let key = |app: &mut TestApp, key| {
        app.update(|cx| cx.update_window(about.into(), |_, window, cx| press(window, cx, key)).unwrap());
    };
    key(&mut app, "tab");
    app.update(|cx| about.update(cx, |view, window, _| assert!(view.update_focus.is_focused(window))).unwrap());
    for letter in ["r", "e", "x"] {
        key(&mut app, letter);
    }
    idle("typing with Check for updates focused");
    app.advance_clock(day);
    drive(&mut app, &rt);
    idle("idle eligible About Rex Ox timers");

    app.update(|cx| {
        about
            .update(cx, |view, window, cx| {
                // A check still awaiting its reply.
                view.check = Some(Task::ready(()));
                view.check_updates(window, cx);
                view.check = None;
                cx.notify();
            })
            .unwrap()
    });
    idle("dispatch during an in-flight check");

    key(&mut app, "enter");
    assert_eq!(CHECKS.get(), 1);
    drive(&mut app, &rt);
    app.update(|cx| {
        about
            .update(cx, |view, _, cx| {
                assert_eq!(view.outcome.as_ref().unwrap().message(), "You have the current version.");
                view.set_outcome(updates::Outcome::fixture_offer("1.3.1", Duration::from_secs(2)), cx);
            })
            .unwrap()
    });
    app.advance_clock(Duration::from_secs(2));
    app.run_until_parked();
    assert_eq!(CHECKS.get(), 1, "an offer expires without another check");
    app.update(|cx| {
        about
            .update(cx, |view, _, _| {
                assert!(matches!(&view.outcome, Some(updates::Outcome::Expired)));
            })
            .unwrap()
    });
}

#[::core::prelude::v1::test]
fn clipboard_about_version_info_wins_over_a_terminal_copy() {
    with_pending_clipboard_read(
        module_path!(),
        "clipboard_about_version_info_wins_over_a_terminal_copy",
        |source, cx| {
            source.update(cx, |ws, window, cx| ws.command_in(Command::About, window, cx)).unwrap();
            let about = cx.active_window().unwrap().downcast::<AboutWindow>().unwrap();
            about
                .update(cx, |about, _, cx| {
                    let expected = about.report.version_info();
                    about.copy(Copied::Version, cx);
                    Some(expected)
                })
                .unwrap()
        },
    );
}

#[::core::prelude::v1::test]
fn about_scrollbar_tracks_wheel_and_drag_and_hides_when_content_fits() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "about_scrollbar_tracks_wheel_and_drag_and_hides_when_content_fits",
        |_, cx| {
            let handle = cx.update(|_, cx| {
                let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
                open_window(report, Theme::kiln(), cx).unwrap()
            });
            cx.simulate_window_decorations_change(handle.into(), Decorations::Client { tiling: Default::default() });
            let scroll = cx.update(|_, cx| {
                handle
                    .update(cx, |about, _, cx| {
                        about._install_task = Task::ready(());
                        about.install = InstallGuidance::Ready(Arc::new(updates::fixture_tarball(false, true)));
                        about.confirm_restart = true;
                        about.mutation_message = "Lab update needs verification before restart. Check the installed version and review the update instructions. Lab update needs verification before restart. Check the installed version and review the update instructions.".into();
                        cx.notify();
                        about.scroll.clone()
                    })
                    .unwrap()
            });
            // The window takes the new content's height first. A size
            // set after that stands, and this one makes it scroll.
            let mut window = VisualTestContext::from_window(handle.into(), cx);
            window.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|_, cx| handle.update(cx, |about, window, cx| about.fit_height(window, cx)).unwrap());
            cx.simulate_window_resize(handle.into(), size(px(WIDTH), px(420.0)));
            let mut window = VisualTestContext::from_window(handle.into(), cx);
            let thumb = |window: &mut VisualTestContext| {
                window.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| {
                            quad.bounds.size.width == crate::scrollbar_style::WIDTH.scale(window.scale_factor())
                                && quad.background.as_solid()
                                    == Some(crate::scrollbar_style::thumb_color(&Theme::kiln()))
                        })
                        .map(|quad| quad.bounds.center().map(|p| px(p.0 / window.scale_factor())))
                })
            };
            assert!(thumb(&mut window).is_none(), "the bar hides at rest");
            let edge = point(scroll.bounds().right() - px(2.0), scroll.bounds().center().y);
            window.simulate_mouse_move(edge, None, Default::default());
            // Off the bar again it holds, in its resting colour.
            window.simulate_mouse_move(scroll.bounds().center(), None, Default::default());
            let top = thumb(&mut window).expect("overflowing About content needs a thumb");
            assert!(scroll.max_offset().y > px(0.0));
            window.simulate_event(ScrollEvent {
                position: scroll.bounds().center(),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-30.0))),
                ..Default::default()
            });
            assert!(thumb(&mut window).unwrap().y > top.y);
            let grab = thumb(&mut window).unwrap();
            window.simulate_mouse_down(grab, MouseButton::Left, Default::default());
            let to = grab + point(px(0.0), px(50.0));
            window.simulate_mouse_move(to, MouseButton::Left, Default::default());
            window.simulate_mouse_up(to, MouseButton::Left, Default::default());
            assert!(scroll.offset().y < px(-30.0), "the client frame must not consume thumb drags");
            cx.simulate_window_resize(handle.into(), size(px(WIDTH), px(1000.0)));
            assert!(thumb(&mut window).is_none());
            assert_eq!(scroll.max_offset().y, px(0.0));
        },
    );
}

#[::core::prelude::v1::test]
fn keyboard_reaches_check_for_updates_and_escape_closes_about() {
    updates::CHECK_FIXTURE.set(Some(counted));
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    let press = |app: &mut TestAppContext, key| {
        app.update_window(handle.into(), |_, window, cx| press(window, cx, key)).unwrap();
    };
    press(&mut app, "tab");
    press(&mut app, "enter");
    assert_eq!(CHECKS.get(), 1, "Enter reaches Check for updates");
    press(&mut app, "escape");
    app.run_until_parked();
    assert!(app.windows().is_empty(), "Escape closes About Rex Ox");
}

#[::core::prelude::v1::test]
fn about_window_uses_the_desktop_title() {
    let app = TestAppContext::single();
    let handle = app.update(|cx| {
        let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        open_window(report, Theme::kiln(), cx).unwrap()
    });
    let mut window = VisualTestContext::from_window(handle.into(), &app);
    assert_eq!(window.window_title().as_deref(), Some("About Rex Ox"));
}

#[::core::prelude::v1::test]
fn about_names_the_linked_libghostty_vt() {
    let line = library_line();
    assert!(line.starts_with("libghostty-vt ") && line.ends_with(rex_core::version::libghostty_vt()), "{line}");
    assert_ne!(rex_core::version::libghostty_vt(), "unknown");
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, updates::fixture_tarball(true, false));
    assert!(drawn(&mut app, handle, "about-libghostty-vt"));
}

#[::core::prelude::v1::test]
fn open_and_check_raises_the_one_about_and_asks_it_to_check() {
    let mut app = TestAppContext::single();
    let report = || crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
    let about = app.update(|cx| {
        assert!(!is_open(cx));
        open_and_check(report(), Theme::kiln(), "1.3.1", cx).unwrap();
        assert!(is_open(cx));
        cx.windows().into_iter().find_map(|window| window.downcast::<AboutWindow>()).unwrap()
    });
    about.update(&mut app, |about, _, _| assert!(about.notice_check.is_some())).unwrap();
    app.update(|cx| open_and_check(report(), Theme::kiln(), "1.3.1", cx).unwrap());
    assert_eq!(app.windows().len(), 1);
}

fn fitted_size(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> Size<Pixels> {
    let mut view = VisualTestContext::from_window(handle.into(), app);
    view.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx);
    });
    view.run_until_parked();
    view.update(|window, _| window.bounds().size)
}

#[::core::prelude::v1::test]
fn about_keeps_the_desktops_size_when_an_update_is_ready() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    for (tiling, assigned) in [
        (Tiling::tiled(), size(px(WIDTH), px(HEIGHT))),
        (Tiling::default(), size(px(714.), px(928.))),
        (Tiling::default(), size(px(WIDTH), px(420.))),
    ] {
        let mut app = TestAppContext::single();
        let handle = about_with(&mut app, updates::fixture_tarball(true, false));
        // The desktop assigns the tile after the initial layout, before the queued fit runs.
        let mut view = VisualTestContext::from_window(handle.into(), &mut app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        app.simulate_window_decorations_change(handle.into(), Decorations::Client { tiling });
        app.simulate_window_resize(handle.into(), assigned);
        assert_eq!(fitted_size(&mut app, handle), assigned);
        app.update(|cx| {
            updates::notice::fixture_ready(rt.handle(), cx);
            listing_changed(Some("1.3.1"), cx);
        });
        assert!(drawn(&mut app, handle, "about-install-update"));
        assert_eq!(fitted_size(&mut app, handle), assigned);
    }
}

#[::core::prelude::v1::test]
fn about_takes_its_contents_height_up_to_a_cap() {
    let mut app = TestAppContext::single();
    let handle = about_with(&mut app, RunningCopy::Other);
    let short = fitted_size(&mut app, handle).height;
    assert!(short < px(HEIGHT) && short >= px(MIN_HEIGHT), "{short:?}");
    app.simulate_window_resize(handle.into(), size(px(WIDTH), short));
    handle
        .update(&mut app, |about, _, cx| {
            about.mutation_message = "Lab Alpha needs a longer line. ".repeat(80);
            cx.notify();
        })
        .unwrap();
    let long = fitted_size(&mut app, handle).height;
    assert_eq!(long, px(MAX_HEIGHT), "past the cap, the content scrolls");
}

#[::core::prelude::v1::test]
fn the_status_heads_the_row_with_its_first_sentence() {
    let heads = |line: &str| {
        let status = Status::line(IconName::Check, Tone::Good, line.into());
        assert_eq!(status.line, line, "screen readers get the whole line");
        (status.title, status.detail)
    };
    assert_eq!(
        heads(RESTART_LINE),
        ("Version 1.3.1 is installed".into(), "Restart Rex Ox to use it. Your sessions keep running.".into())
    );
    assert_eq!(heads("You have the current version."), ("You have the current version".into(), String::new()));
    assert_eq!(heads("Downloading version 1.3.1…"), ("Downloading version 1.3.1…".into(), String::new()));
}

/// A second About would only repeat the first, so invoking it again
/// brings the open window forward.
#[::core::prelude::v1::test]
fn one_about_window_at_a_time() {
    assert_eq!(show(0), Show::Open);
    assert_eq!(show(1), Show::Raise);
    // Two can only come from a stray window the app didn't open; the
    // first one is still the one to bring forward.
    assert_eq!(show(2), Show::Raise);
}
