use std::time::Duration;

use gpui_kit::{
    App, AppContext, Corners, Edges, Focusable, KeyDownEvent, Keystroke, Point, Quad, ScaledPixels, Window,
    WindowHandle, point,
};

use super::{MIN_CONTRAST, RING_WIDTH};
use crate::{
    motion::{Style, SystemMotion},
    settings::{AnimationStyle, ColorScheme, Settings, ToolbarLayout},
    settings_window::{self, Section, model::Modal},
    theme::Theme,
    themes::{contrast_ratio, mix},
    workspace::tests::{focused_pane_view, with_test_clipboard_workspace},
};

const SCALE: f32 = 2.0; // The test platform's default display scale.

fn rgb(color: gpui_kit::Hsla) -> u32 {
    let color = color.to_rgb();
    [color.r, color.g, color.b].into_iter().fold(0, |rgb, c| (rgb << 8) | (c * 255.0).round() as u32)
}

fn rings(quads: &[Quad]) -> impl Iterator<Item = &Quad> {
    quads.iter().filter(|q| {
        q.border_widths == Edges::all(RING_WIDTH.scale(SCALE))
            && !q.border_color.is_transparent()
            && q.background.as_solid().is_some_and(|color| color.is_transparent())
    })
}

fn adjacent_surface(quads: &[Quad], p: Point<ScaledPixels>) -> u32 {
    // Test samples sit on straight sides, away from rounded corners and borders.
    let mut surface = None;
    for quad in quads {
        if quad.bounds.contains(&p)
            && quad.content_mask.bounds.contains(&p)
            && let Some(color) = quad.background.as_solid().filter(|c| !c.is_transparent())
        {
            surface =
                Some(if color.a == 1.0 { rgb(color) } else { mix(surface.unwrap_or_default(), rgb(color), color.a) });
        }
    }
    surface.expect("the ring must adjoin a painted surface")
}

fn assert_ring(quads: &[Quad], field: &Quad, radius: f32) {
    // GPUI splits a single rounded border into four masked strips.
    let strips = rings(quads).collect::<Vec<_>>();
    assert_eq!(strips.len(), 4, "expected exactly one focus ring");
    let bounds = field.bounds.dilate(RING_WIDTH.scale(SCALE));
    for strip in &strips {
        assert_eq!(strip.bounds, bounds);
        assert_eq!(strip.corner_radii, Corners::all(ScaledPixels((radius + 3.0) * SCALE)));
    }
    let center = bounds.center();
    let half = ScaledPixels(0.5);
    for (edge, outward) in [
        (point(center.x, bounds.top()), point(ScaledPixels(0.0), -half)),
        (point(center.x, bounds.bottom()), point(ScaledPixels(0.0), half)),
        (point(bounds.left(), center.y), point(-half, ScaledPixels(0.0))),
        (point(bounds.right(), center.y), point(half, ScaledPixels(0.0))),
    ] {
        let [ring] = strips
            .iter()
            .filter(|strip| strip.content_mask.bounds.contains(&(edge - outward)))
            .copied()
            .collect::<Vec<_>>()[..]
        else {
            panic!("ring clipped at {edge:?}")
        };
        let surface = adjacent_surface(quads, edge + outward);
        let color = mix(surface, rgb(ring.border_color), ring.border_color.a);
        assert!(contrast_ratio(color, surface) >= MIN_CONTRAST, "ring {color:06x} on {surface:06x} at {edge:?}");
    }
}

fn sample<V: 'static>(handle: WindowHandle<V>, cx: &mut App) -> Vec<Quad> {
    cx.update_window(handle.into(), |_, window: &mut Window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(window.scale_factor(), SCALE);
        assert!(window.is_window_active(), "inactive test window: {:?}", window.focused(cx));
        window.painted_quads()
    })
    .unwrap()
}

#[test]
fn settings_label_and_host_sheet_ring_only_the_focused_field() {
    with_test_clipboard_workspace(
        module_path!(),
        "settings_label_and_host_sheet_ring_only_the_focused_field",
        |_, app| {
            let window = app.update(|cx| {
                let settings =
                    Settings { color_scheme: ColorScheme::Dark, tint_with_theme: false, ..Settings::default() };
                settings_window::open_window(
                    Section::General,
                    settings,
                    None,
                    "fixture.invalid".into(),
                    crate::diagnostics::local("fixture.invalid", false, false),
                    cx,
                )
                .unwrap()
            });
            app.update(|cx| window.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.update(|cx| {
                let well = Theme::kiln().for_interface(false, true).bg;
                let fields = |quads: &[Quad], width| {
                    let mut fields = quads
                        .iter()
                        .copied()
                        .filter(|q| {
                            q.bounds.size.width.0 == width * SCALE
                                && q.bounds.size.height.0 == 28.0 * SCALE
                                && q.corner_radii.top_left.0 == 7.0 * SCALE
                                && q.background.as_solid().is_some_and(|c| c.a == 1.0 && rgb(c) == well)
                        })
                        .collect::<Vec<_>>();
                    fields.sort_by_key(|q| q.bounds.origin.y);
                    fields.dedup_by_key(|q| q.bounds);
                    fields
                };

                let idle = sample(window, cx);
                assert_eq!(rings(&idle).count(), 0);
                let [label] = fields(&idle, 180.0)[..] else { panic!("missing Settings Label well") };
                window
                    .update(cx, |sw, window, cx| sw.client_label_input.update(cx, |i, cx| i.focus(window, cx)))
                    .unwrap();
                let focused = sample(window, cx);
                assert_ring(&focused, &label, 7.0);
                assert_eq!(fields(&focused, 180.0)[0].bounds, label.bounds);

                window.update(cx, |sw, window, cx| sw.open_modal(Modal::Host { editing: None }, window, cx)).unwrap();
                let idle = sample(window, cx);
                assert_eq!(rings(&idle).count(), 0);
                let [address, name] = fields(&idle, 240.0)[..] else { panic!("missing host sheet wells") };
                for (name_focused, field) in [(false, address), (true, name)] {
                    window
                        .update(cx, |sw, window, cx| {
                            let input = if name_focused { &sw.host_name_input } else { &sw.host_address_input };
                            input.update(cx, |i, cx| i.focus(window, cx));
                        })
                        .unwrap();
                    let focused = sample(window, cx);
                    assert_ring(&focused, &field, 7.0);
                    assert_eq!(
                        fields(&focused, 240.0).iter().map(|q| q.bounds).collect::<Vec<_>>(),
                        [address.bounds, name.bounds]
                    );
                }
            });
        },
    );
}

#[test]
fn settings_search_label_ring_contrasts_with_the_spotlight_and_the_settled_card() {
    with_test_clipboard_workspace(
        module_path!(),
        "settings_search_label_ring_contrasts_with_the_spotlight_and_the_settled_card",
        |_, app| {
            let press = |key| KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            let theme = Theme::kiln().for_interface(true, true);
            for (motion, expected) in
                [(Style::Natural, theme.raised), (Style::Off, mix(theme.raised, theme.accent, 0.14))]
            {
                let window = app.update(|cx| {
                    cx.set_global(SystemMotion(motion));
                    let settings = Settings {
                        color_scheme: ColorScheme::Dark,
                        animation_style: AnimationStyle::Natural,
                        ..Settings::default()
                    };
                    settings_window::open_window(
                        Section::General,
                        settings,
                        None,
                        "fixture.invalid".into(),
                        crate::diagnostics::local("fixture.invalid", false, false),
                        cx,
                    )
                    .unwrap()
                });
                app.update(|cx| window.update(cx, |_, w, _| w.activate_window()).unwrap());
                app.update(|cx| {
                    sample(window, cx);
                    window
                        .update(cx, |sw, w, cx| {
                            sw.use_test_search_cue_clock();
                            sw.search_query = "Label".into();
                            sw.on_capture_key_down(&press("enter"), w, cx);
                        })
                        .unwrap();
                });
                // The draw queues the reveal; check focus after the update flushes it.
                assert!(
                    (0..10).any(|_| {
                        app.update(|cx| sample(window, cx));
                        app.update(|cx| {
                            window
                                .update(cx, |sw, w, cx| sw.client_label_input.read(cx).focus_handle(cx).is_focused(w))
                                .unwrap()
                        })
                    }),
                    "Settings search did not reveal and focus Label after 10 draws ({motion:?})"
                );
                if motion == Style::Natural {
                    // Sample the hold after the 90 ms entrance, before the cue can fade.
                    app.advance_clock(Duration::from_millis(100));
                }
                let surfaces = |cx: &mut App| {
                    let quads = sample(window, cx);
                    let field = quads
                        .iter()
                        .find(|q| {
                            q.bounds.size.width.0 == 180.0 * SCALE
                                && q.bounds.size.height.0 == 28.0 * SCALE
                                && q.background.as_solid().is_some_and(|c| c.a == 1.0 && rgb(c) == theme.bg)
                        })
                        .expect("missing Settings Label well");
                    assert_ring(&quads, field, 7.0);
                    let outside_ring = point(field.bounds.center().x, field.bounds.top() - ScaledPixels(7.0));
                    let sidebar = point(ScaledPixels(190.0 * SCALE), field.bounds.center().y);
                    (adjacent_surface(&quads, outside_ring), adjacent_surface(&quads, sidebar))
                };
                let (row, sidebar) = app.update(|cx| {
                    cx.update_window(window.into(), |_, w, cx| w.simulate_next_frame(cx)).unwrap();
                    surfaces(cx)
                });
                assert_eq!(row, expected);
                app.update(|cx| {
                    window
                        .update(cx, |sw, w, cx| {
                            assert!(sw.client_label_input.read(cx).focus_handle(cx).is_focused(w));
                            sw.on_capture_key_down(&press("shift"), w, cx);
                        })
                        .unwrap();
                });
                let (row, settled_sidebar) = app.update(surfaces);
                assert_eq!(row, theme.raised);
                if motion == Style::Natural {
                    assert!(sidebar < settled_sidebar, "the veil did not dim the sidebar");
                } else {
                    assert_eq!(sidebar, settled_sidebar);
                }
                app.update(|cx| window.update(cx, |_, w, _| w.remove_window()).unwrap());
            }
        },
    );
}

#[test]
fn muted_toolbar_tab_rename_paints_the_full_ring_on_the_tab_fill() {
    with_test_clipboard_workspace(
        module_path!(),
        "muted_toolbar_tab_rename_paints_the_full_ring_on_the_tab_fill",
        |workspace, app| {
            app.update(|cx| {
                let theme = crate::themes::parse(
                    "Muted fixture",
                    "background = #202020\nforeground = #f0f0f0\ncursor-color = #e04040\n",
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Above;
                        ws.settings.tint_with_theme = true;
                        ws.theme = theme.clone();
                        let mut view = focused_pane_view("com.superlogical.terminal.shell");
                        view["windows"].as_array_mut().unwrap().push(serde_json::json!({"window_id":"w2"}));
                        assert!(crate::workspace::tests::install_test_switch(ws, "fixture", view, cx));
                        ws.toggle_mute(Some("w1".into()), cx);
                        assert!(ws.tab_status(ws.snapshot().window("w1").unwrap().raw()).muted);
                        window.resize(gpui_kit::size(gpui_kit::px(1000.0), gpui_kit::px(700.0)));
                        cx.notify();
                    })
                    .unwrap();
            });
            assert_eq!(rings(&app.update(|cx| sample(workspace, cx))).count(), 0);
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| ws.start_rename(crate::rename::Target::Tab("w1".into()), window, cx))
                    .unwrap();
            });
            app.update(|cx| {
                let quads = sample(workspace, cx);
                let field = quads
                    .iter()
                    .find(|q| {
                        q.bounds.size.height.0 == 24.0 * SCALE
                            && q.corner_radii.top_left.0 == 6.0 * SCALE
                            && q.background.as_solid().is_some_and(|c| c.a == 1.0 && rgb(c) == 0x202020)
                    })
                    .expect("missing inline rename well");
                assert_ring(&quads, field, 6.0);
            });
        },
    );
}
