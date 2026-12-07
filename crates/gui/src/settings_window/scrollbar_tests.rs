use gpui_kit::{
    AppContext, Bounds, Context, Decorations, Hsla, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent,
    ParentElement, Pixels, Point, Quad, Render, ScrollDelta, ScrollEvent, StatefulInteractiveElement, Styled, TestApp,
    TestAppWindow, VisualTestContext, Window, WindowBounds, WindowOptions, div, point, px, size,
};

use super::{Page, ScrollId, Section, SettingsWindow};
use crate::{
    scrollbar_style,
    settings::{ColorScheme, Settings},
    theme::Theme,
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

fn sample<V: Render + 'static>(app: &mut TestApp, window: &TestAppWindow<V>) -> Vec<Quad> {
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
        .filter(|q| q.bounds.size.width == scrollbar_style::WIDTH.scale(2.0) && q.background.as_solid() == Some(ink))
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
                        scrollbar_style::thumb_color(&sw.interface_theme()),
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
                    panic!("both thumbs must remain visible after scrolling the sidebar")
                };
                assert!(sidebar_down.bounds.top() > sidebar_top.bounds.top());
                assert_eq!(detail_unchanged.bounds, detail_top.bounds);
                window.simulate_scroll(detail.bounds().center(), point(px(0.0), px(-80.0)));
                let [sidebar_unchanged, detail_down] = thumbs(&sample(app, &window), ink)[..] else {
                    panic!("both thumbs must remain visible after scrolling the page")
                };
                assert_eq!(sidebar_unchanged.bounds, sidebar_down.bounds);
                assert!(detail_down.bounds.top() > detail_top.bounds.top());

                window.update(|sw, _, cx| {
                    sw.shortcut_filter = "no-matching-shortcut-fixture".into();
                    cx.notify();
                });
                let quads = sample(app, &window);
                assert_eq!(detail.max_offset().y, px(0.0));
                let [only_sidebar] = thumbs(&quads, ink)[..] else {
                    panic!("the filtered page must hide its thumb while the sidebar still scrolls")
                };
                assert_eq!(only_sidebar.bounds, sidebar_down.bounds);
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

struct RegionFixture {
    content_height: Pixels,
    track_pressed: bool,
}

impl Render for RegionFixture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = div()
            .id("fixture-region")
            .w(px(100.0))
            .h(px(40.0))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(div().flex_shrink_0().h(self.content_height));
        super::scrollbars::region(
            viewport,
            &Theme::for_appearance(true),
            cx.listener(|fixture, _, _, _| fixture.track_pressed = true),
        )
    }
}

#[test]
fn a_region_paints_and_accepts_presses_only_when_it_overflows_by_more_than_half_a_pixel() {
    let mut app = TestApp::new();
    app.update(gpui_kit::init);
    let mut window = app.open_window(|window, _| {
        window.activate_window();
        RegionFixture { content_height: px(40.0), track_pressed: false }
    });
    let ink = scrollbar_style::thumb_color(&Theme::for_appearance(true));
    let track = point(px(98.0), px(20.0));
    for (height, overflowing) in [(40.0, false), (40.5, false), (41.0, true)] {
        window.update(|fixture, _, cx| {
            fixture.content_height = px(height);
            fixture.track_pressed = false;
            cx.notify();
        });
        let quads = thumbs(&sample(&mut app, &window), ink);
        assert_eq!(quads.len(), usize::from(overflowing), "content height {height}");
        window.simulate_click(track, MouseButton::Left);
        assert_eq!(window.read(|fixture, _| fixture.track_pressed), overflowing, "content height {height}");
    }
}

#[cfg(debug_assertions)]
#[test]
fn clicking_a_font_picker_row_at_its_right_edge_selects_it() {
    with_test_native_input_workspace(
        module_path!(),
        "clicking_a_font_picker_row_at_its_right_edge_selects_it",
        |_, cx| {
            let settings = cx.update(|_, cx| {
                super::open_window(
                    Section::Terminal,
                    Settings::default(),
                    None,
                    "fixture.invalid".into(),
                    crate::diagnostics::local("fixture.invalid", false, false),
                    cx,
                )
                .unwrap()
            });
            let scroll = cx.update(|_, cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        window.activate_window();
                        sw.mono_fonts = (0..12).map(|i| format!("Lab Mono {i:02}")).collect();
                        sw.open_font_picker(super::FontPickerTarget::Terminal, window, cx);
                        sw.font_picker_scroll.0.borrow().base_handle.clone()
                    })
                    .unwrap()
            });
            let mut window = VisualTestContext::from_window(settings.into(), cx);
            window.update(|window, cx| window.draw(cx).clear(cx));
            assert!(scroll.max_offset().y > px(scrollbar_style::OVERFLOW_TOLERANCE));
            let row = window.debug_bounds("font-pick-Lab Mono 00").expect("first font row");
            assert_eq!(row.right(), scroll.bounds().right() - super::scrollbars::TRACK_WIDTH);
            window.simulate_click(point(row.right() - px(1.0), row.center().y), Default::default());
            cx.update(|_, cx| {
                assert_eq!(settings.entity(cx).unwrap().read(cx).data.font_family.as_deref(), Some("Lab Mono 00"));
            });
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
                        scrollbar_style::thumb_color(&sw.interface_theme()),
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
            (sw.host_discovery.fields_scroll.clone(), scrollbar_style::thumb_color(&sw.interface_theme()))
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
