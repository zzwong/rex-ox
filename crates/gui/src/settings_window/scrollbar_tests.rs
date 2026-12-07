use gpui_kit::{
    AppContext, Bounds, Decorations, Hsla, MouseButton, MouseMoveEvent, Pixels, Point, Quad, ScrollDelta, ScrollEvent,
    TestApp, TestAppWindow, VisualTestContext, WindowBounds, WindowOptions, point, px, size,
};

use super::{Page, ScrollId, Section, SettingsWindow};
use crate::{
    settings::{ColorScheme, Settings},
    theme::alpha,
    workspace::tests::{with_test_clipboard_workspace, with_test_native_input_workspace},
};

fn open(app: &mut TestApp, section: Section, scheme: ColorScheme, height: f32) -> TestAppWindow<SettingsWindow> {
    app.open_window_with_options(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(760.0), px(height)),
            ))),
            ..Default::default()
        },
        |window, cx| {
            SettingsWindow::new(
                Page::Section(section),
                false,
                Settings { color_scheme: scheme, tint_with_theme: false, ..Default::default() },
                None,
                "fixture.invalid".into(),
                Default::default(),
                crate::diagnostics::local("fixture.invalid", false, false),
                None,
                window,
                cx,
            )
        },
    )
}

fn sample(app: &mut TestApp, window: &TestAppWindow<SettingsWindow>) -> Vec<Quad> {
    app.update(|cx| {
        cx.update_window(window.handle().into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(window.scale_factor(), 2.0);
            window.painted_quads()
        })
        .unwrap()
    })
}

fn thumbs(quads: &[Quad], ink: Hsla) -> Vec<Quad> {
    let mut matches: Vec<_> = quads
        .iter()
        .filter(|q| q.bounds.size.width.0 == 6.0 && q.background.as_solid() == Some(ink))
        .copied()
        .collect();
    matches.sort_by(|a, b| a.bounds.left().0.total_cmp(&b.bounds.left().0));
    // GPUI may paint a rounded thumb with several masks over the same quad.
    matches.dedup_by_key(|q| q.bounds);
    matches
}

fn wheel(window: &mut TestAppWindow<SettingsWindow>, position: Point<Pixels>, dy: f32) {
    window.simulate_event(ScrollEvent { position, delta: ScrollDelta::Lines(point(0.0, dy)), ..Default::default() });
}

#[test]
fn settings_scrollbars_follow_each_viewport_and_hide_when_content_fits() {
    with_test_clipboard_workspace(
        module_path!(),
        "settings_scrollbars_follow_each_viewport_and_hide_when_content_fits",
        |_, app| {
            for scheme in [ColorScheme::Dark, ColorScheme::Light] {
                let mut window = open(app, Section::Shortcuts, scheme, 440.0);
                window.update(|_, window, _| window.activate_window());
                sample(app, &window);
                let (sidebar, detail, ink) = window.update(|sw, _, _| {
                    (
                        sw.page_list.scroll.clone(),
                        sw.detail_scroll(ScrollId::Page(Page::Section(Section::Shortcuts))),
                        alpha(sw.interface_theme().muted, 0.7),
                    )
                });
                assert!(sidebar.max_offset().y > px(0.0));
                assert!(detail.max_offset().y > px(0.0));
                let idle = thumbs(&sample(app, &window), ink);
                let [sidebar_top, detail_top] = idle[..] else {
                    panic!("each overflowing viewport needs its own thumb; found {}", idle.len())
                };
                assert_eq!(sidebar_top.bounds.top().0, (sidebar.bounds().top().as_f32() + 1.0) * 2.0);
                assert_eq!(detail_top.bounds.top().0, (detail.bounds().top().as_f32() + 1.0) * 2.0);

                // Wheel and precise pixel deltas must reach the existing scroll regions.
                wheel(&mut window, sidebar.bounds().center(), -4.0);
                let [sidebar_down, detail_unchanged] = thumbs(&sample(app, &window), ink)[..] else {
                    panic!("both thumbs remain visible")
                };
                assert!(sidebar_down.bounds.top() > sidebar_top.bounds.top());
                assert_eq!(detail_unchanged.bounds, detail_top.bounds);
                window.simulate_scroll(detail.bounds().center(), point(px(0.0), px(-80.0)));
                let [sidebar_unchanged, detail_down] = thumbs(&sample(app, &window), ink)[..] else {
                    panic!("both thumbs remain visible")
                };
                assert_eq!(sidebar_unchanged.bounds, sidebar_down.bounds);
                assert!(detail_down.bounds.top() > detail_top.bounds.top());

                let fitting = open(app, Section::General, scheme, 900.0);
                let quads = sample(app, &fitting);
                fitting.read(|sw, _| {
                    assert_eq!(sw.page_list.scroll.max_offset().y, px(0.0));
                    assert_eq!(sw.detail_scrolls[0].1.max_offset().y, px(0.0));
                });
                assert!(thumbs(&quads, ink).is_empty(), "content that fits needs no thumb");
            }
        },
    );
}

#[test]
fn detail_thumb_dismisses_an_outside_menu_and_drops_its_drag_if_content_fits() {
    with_test_clipboard_workspace(
        module_path!(),
        "detail_thumb_dismisses_an_outside_menu_and_drops_its_drag_if_content_fits",
        |_, app| {
            let mut window = open(app, Section::Shortcuts, ColorScheme::Dark, 440.0);
            let detail = window.update(|sw, window, cx| {
                window.activate_window();
                sw.open_menu = Some(super::option_menu::OpenMenu::Other("sc-more"));
                cx.notify();
                sw.detail_scroll(ScrollId::Page(Page::Section(Section::Shortcuts)))
            });
            sample(app, &window);
            let viewport = detail.bounds();
            let grab = point(viewport.right() - px(2.0), viewport.top() + px(8.0));
            window.simulate_mouse_move(grab);
            sample(app, &window);
            window.simulate_mouse_down(grab, MouseButton::Left);
            assert!(window.read(|sw, _| sw.open_menu.is_none()));

            window.update(|sw, _, cx| {
                sw.shortcut_filter = "no-matching-shortcut-fixture".into();
                cx.notify();
            });
            sample(app, &window);
            assert_eq!(detail.max_offset().y, px(0.0));
            window.simulate_mouse_up(grab, MouseButton::Left);
            window.update(|sw, _, cx| {
                sw.shortcut_filter.clear();
                cx.notify();
            });
            sample(app, &window);
            assert!(detail.max_offset().y > px(0.0));

            let outside_track = viewport.center();
            window.simulate_mouse_down(outside_track, MouseButton::Left);
            window.simulate_event(MouseMoveEvent {
                position: outside_track + point(px(0.0), px(80.0)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            window.simulate_mouse_up(outside_track, MouseButton::Left);
            assert_eq!(detail.offset().y, px(0.0));
        },
    );
}

#[test]
fn detail_thumb_drags_inside_client_decorations() {
    with_test_native_input_workspace(module_path!(), "detail_thumb_drags_inside_client_decorations", |_, cx| {
        let settings = cx.update(|_, cx| {
            super::open_window(
                Section::Shortcuts,
                Settings { color_scheme: ColorScheme::Dark, tint_with_theme: false, ..Default::default() },
                None,
                "fixture.invalid".into(),
                crate::diagnostics::local("fixture.invalid", false, false),
                cx,
            )
            .unwrap()
        });
        cx.simulate_window_resize(settings.into(), size(px(800.0), px(480.0)));
        let decorations = Decorations::Client { tiling: Default::default() };
        cx.simulate_window_decorations_change(settings.into(), decorations);
        let (detail, ink) = cx.update(|_, cx| {
            settings
                .update(cx, |sw, window, _| {
                    window.activate_window();
                    assert_eq!(window.window_decorations(), decorations);
                    (
                        sw.detail_scroll(ScrollId::Page(Page::Section(Section::Shortcuts))),
                        alpha(sw.interface_theme().muted, 0.7),
                    )
                })
                .unwrap()
        });
        let mut settings = VisualTestContext::from_window(settings.into(), cx);
        let grab = settings.update(|window, cx| {
            window.draw(cx).clear(cx);
            let thumb = thumbs(&window.painted_quads(), ink).pop().expect("detail thumb");
            thumb.bounds.center().map(|p| px(p.0 / window.scale_factor()))
        });
        settings.simulate_mouse_down(grab, MouseButton::Left, Default::default());
        let to = grab + point(px(0.0), px(80.0));
        settings.simulate_mouse_move(to, MouseButton::Left, Default::default());
        settings.simulate_mouse_up(to, MouseButton::Left, Default::default());
        assert!(detail.offset().y < px(0.0), "the frame must not consume drags on the painted thumb");
    });
}

#[test]
fn the_tailnet_thumb_drags_without_moving_the_host_sheet() {
    with_test_clipboard_workspace(module_path!(), "the_tailnet_thumb_drags_without_moving_the_host_sheet", |_, app| {
        let mut window = open(app, Section::RemoteHosts, ColorScheme::Dark, 440.0);
        let peers: serde_json::Map<_, _> = (1..=12)
            .map(|n| {
                (
                    format!("lab-{n}"),
                    serde_json::json!({
                        "HostName": format!("lab-{n}"), "Online": true, "TailscaleIPs": [format!("192.0.2.{n}")]
                    }),
                )
            })
            .collect();
        let list =
            crate::tailnet::test_list(&serde_json::json!({"BackendState": "Running", "Peer": peers}).to_string());
        crate::tailnet::TEST_LIST.set(Some(list.clone()));
        let (fields, ink) = window.update(|sw, window, cx| {
            window.activate_window();
            sw.open_tailnet_host(list, "lab-1", window, cx);
            (sw.host_discovery.fields_scroll.clone(), alpha(sw.interface_theme().muted, 0.7))
        });
        let before = sample(app, &window);
        assert!(fields.max_offset().y > px(0.0));
        let outer_x = (fields.bounds().right().as_f32() - 1.0) * 2.0;
        let inner_thumb = |quads: &[Quad]| {
            thumbs(quads, ink)
                .into_iter()
                .rev()
                .find(|q| {
                    let x = q.bounds.right().0;
                    x < outer_x && x > outer_x - 32.0
                })
                .expect("Tailnet Machines thumb inside the form")
        };
        let inner = inner_thumb(&before);
        let grab = point(px(inner.bounds.center().x.0 / 2.0), px(inner.bounds.top().0 / 2.0 + 4.0));
        let offset = fields.offset();
        window.simulate_mouse_move(grab);
        sample(app, &window);
        window.simulate_mouse_down(grab, MouseButton::Left);
        let to = grab + point(px(0.0), px(24.0));
        window.simulate_event(MouseMoveEvent {
            position: to,
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        });
        window.simulate_mouse_up(to, MouseButton::Left);
        window.simulate_mouse_move(fields.bounds().center());
        let after = sample(app, &window);
        assert_eq!(fields.offset(), offset);
        assert!(inner_thumb(&after).bounds.top() > inner.bounds.top());
    });
}
