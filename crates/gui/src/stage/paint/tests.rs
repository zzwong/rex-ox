//! Checks the fade policy used by stage paint.

use std::time::Instant;

use gpui_kit::{Bounds, point, px, size};

use super::{PaneFade, cursor_edge, cursor_geometry, cursor_ink, sample_window_fade};
use crate::{
    contrast,
    motion::{Feel, Spring, Style},
    settings::{Fade, Settings},
    term::CursorShape,
};

#[test]
fn terminal_masks_and_ui_text_use_separate_tiles_in_one_window() {
    use std::{borrow::Cow, sync::Arc};

    use gpui_kit::{AppContext, Context, IntoElement, PlatformTextSystem, Render, TextAlign, TextRun, Window, canvas};
    use gpui_wgpu::CosmicTextSystem;

    use crate::{
        marks::test_scene::SceneProbe,
        stage::Metrics,
        term::{Look, Span},
    };

    struct Samples;
    impl Render for Samples {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            canvas(
                |_, _, _| (),
                |_, (), window, cx| {
                    let mut m = Metrics::measure(window.text_system(), "Lilex", 20., &Settings::default());
                    let look =
                        Look { fg: 0xffffff, bold: true, italic: true, faint: false, underline: false, strike: false };
                    let span = Span { col: 0, cells: 1, text: "m".into(), starts: vec![0], look, wide: false };
                    let ui = TextRun { len: 1, font: m.font.clone(), color: look.color(), ..Default::default() };
                    for i in 0..6 {
                        let ts = window.text_system();
                        let line = if i == 0 || i == 5 {
                            ts.shape_line("m".into(), m.size, std::slice::from_ref(&ui), None)
                        } else {
                            m.synthesize = i >= 3;
                            m.smoothing = i % 2 == 1;
                            super::set_span(&span, &m, look.color(), ts)
                        };
                        let origin = point(px(8. + i as f32 * 32.), px(8.));
                        line.paint(origin, m.line_h, TextAlign::Left, None, window, cx).unwrap();
                    }
                },
            )
        }
    }

    let renderer = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
    let bytes: &[u8] = include_bytes!("../../../tests/fixtures/regular-only-test.ttf");
    renderer.add_fonts(vec![Cow::Borrowed(bytes)]).unwrap();
    let probe = SceneProbe::default();
    let mut app = probe.app_with_text_system(renderer);
    let window = app.open_window(size(px(200.), px(48.)), |_, cx| cx.new(|_| Samples)).unwrap();
    for scale in [1., 1.25, 2.] {
        app.simulate_window_scale_factor_change(window.into(), scale);
        app.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let mut glyphs = probe.capture(window).glyphs;
            glyphs.sort_by(|a, b| a.bounds.left().as_f32().total_cmp(&b.bounds.left().as_f32()));
            assert_eq!(glyphs.len(), 6);
            assert_eq!(glyphs[0].tile, glyphs[1].tile);
            assert_eq!(glyphs[0].tile, glyphs[5].tile);
            assert!(glyphs[3].bounds.size.width > glyphs[1].bounds.size.width);
            for i in 1..=4 {
                assert!(glyphs[1..i].iter().all(|g| g.tile != glyphs[i].tile));
            }
        })
        .unwrap();
    }
}

#[test]
fn window_fade_switch_and_activation_apply_on_the_first_paint_with_motion_off() {
    let mut spring = Spring::new(0.0, Feel::Quick);
    let now = Instant::now();
    let mut sample = |enabled, active| sample_window_fade(&mut spring, enabled, Some(active), Style::Off, now);
    assert_eq!(sample(false, false), 0.0);
    assert_eq!(sample(true, false), 1.0);
    assert_eq!(sample(false, false), 0.0);
    assert_eq!(sample(true, false), 1.0);
    assert_eq!(sample(true, true), 0.0);
}

#[test]
fn hidden_paint_preserves_the_window_fade_until_focus_is_visible() {
    for initial in [0.0, 1.0] {
        let mut spring = Spring::new(initial, Feel::Quick);
        let now = Instant::now();
        assert_eq!(sample_window_fade(&mut spring, true, None, Style::Natural, now), initial);
        assert!(spring.settled());
        let back = now + std::time::Duration::from_secs(1);
        assert_eq!(sample_window_fade(&mut spring, true, Some(initial == 0.0), Style::Natural, back), initial);
    }
}

#[test]
fn separate_opacities_compose_to_the_requested_strengths() {
    for (content, surface) in [(20, 60), (60, 20), (0, 0), (100, 0)] {
        let settings =
            Settings { inactive_content_opacity: content, inactive_surface_opacity: surface, ..Settings::default() };
        for (dark, share) in [(true, 1.0), (false, 0.6)] {
            for dim in [0.0, 0.5, 1.0] {
                let fade = PaneFade::new(&settings, dark, dim, 0.0);
                for (opacity, extra) in [(content, fade.content), (surface, fade.surface)] {
                    let total = fade.veil + extra * (1.0 - fade.veil);
                    let expected = f32::from(100 - opacity) / 100.0 * share * dim;
                    assert!((total - expected).abs() < 1e-6, "{fade:?}: {total} != {expected}");
                }
            }
        }
    }
}

#[test]
fn fully_faded_terminals_keep_the_header_veil_translucent() {
    let settings = Settings { inactive_content_opacity: 0, inactive_surface_opacity: 0, ..Settings::default() };
    let fade = PaneFade::new(&settings, true, 1.0, 0.0);
    assert_eq!(fade.veil, 1.0);
    assert_eq!(fade.header_veil(), 0.6);
}

#[test]
fn pane_fade_uses_the_stronger_dim_in_each_mode() {
    let mut spring = Spring::new(0.0, Feel::Quick);
    let now = Instant::now();
    let partial = sample_window_fade(&mut spring, true, Some(false), Style::Snappy, now);
    assert!(partial > 0.0 && partial < 1.0);
    let inactive = sample_window_fade(&mut spring, true, Some(false), Style::Off, now);
    for pane_fade in Fade::ALL {
        let (inactive_content_opacity, inactive_surface_opacity) = pane_fade.opacities(40);
        let settings = Settings { inactive_content_opacity, inactive_surface_opacity, ..Settings::default() };
        for (dark, amount) in [(true, 0.4), (false, 0.4 * 0.6)] {
            for (focus, window, larger) in [
                (0.0, 0.0, 0.0),
                (1.0, 0.0, 1.0),
                (0.0, inactive, 1.0),
                (1.0, inactive, 1.0),
                (partial / 2.0, partial, partial),
                (partial, partial / 2.0, partial),
                (partial, partial, partial),
            ] {
                let strength = larger * amount;
                let expected = match pane_fade {
                    Fade::Off => PaneFade::default(),
                    Fade::Surface => PaneFade { surface: strength, ..PaneFade::default() },
                    Fade::Content => PaneFade { content: strength, ..PaneFade::default() },
                    Fade::SurfaceContent => PaneFade { veil: strength, ..PaneFade::default() },
                };
                assert_eq!(
                    PaneFade::new(&settings, dark, focus, window),
                    expected,
                    "{pane_fade:?}, {dark}, {focus}, {window}"
                );
            }
        }
    }
}

#[test]
fn cursor_effects_follow_cell_changes_and_stop_even_if_the_cursor_stays_put() {
    use crate::{
        settings::CursorShader,
        stage::tests::{box_at, preview_view, test_metrics},
        workspace::tests::{
            feed_test_terminal, replace_test_terminal_stream, show_test_snapshot, test_terminal_snapshot,
            with_test_workspace,
        },
    };
    use std::time::Duration;

    let name = "cursor_effects_follow_cell_changes_and_stop_even_if_the_cursor_stays_put";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                show_test_snapshot(ws, preview_view());
                replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(20, 3, b"a"));
                ws.terminals.present("b1").unwrap().refresh();
                let mut now = Instant::now();
                let pane = box_at(0.0, 0.0, 220.0, 140.0);
                ws.motion = Style::Snappy;
                ws.settings.cursor_trail = true;
                ws.settings.smooth_terminal_resizing = false;
                ws.surface.painted = vec![("b1".into(), pane)];
                ws.update_painted_grids(&test_metrics(8.0, 20.0), pane, 1.0, now);
                ws.update_trail(Some("b1"), now);
                assert!(ws.surface.trail.is_none());
                let advance = |ws: &mut crate::workspace::Workspace, now| {
                    feed_test_terminal(ws, "b1", b"x");
                    ws.terminals.present("b1").unwrap().refresh();
                    ws.update_trail(Some("b1"), now);
                };
                for &shader in CursorShader::ALL {
                    ws.settings.cursor_shader = shader;
                    advance(ws, now);
                    assert!(ws.surface.trail.is_some(), "{shader:?}");
                    ws.update_trail(Some("b1"), now + Duration::from_millis(100));
                    assert!(ws.surface.trail.is_some());
                    now += Duration::from_secs(1);
                    ws.update_trail(Some("b1"), now);
                    assert!(ws.surface.trail.is_none());
                }
                advance(ws, now);
                assert!(ws.surface.trail.is_some());
                ws.settings.cursor_trail = false;
                ws.update_trail(Some("b1"), now);
                assert!(ws.surface.trail.is_none());
                ws.settings.cursor_trail = true;
                ws.motion = Style::Off;
                advance(ws, now);
                assert!(ws.surface.trail.is_none());
                ws.motion = Style::Snappy;
                ws.surface.painted_grids.get_mut("b1").unwrap().projected = true;
                ws.update_trail(Some("b1"), now);
                assert!(ws.surface.cursor_at.is_none());
            })
            .unwrap();
    });
}

#[test]
fn only_the_block_cursor_rounds_its_corners() {
    let cell = Bounds { origin: point(px(10.0), px(20.0)), size: size(px(8.0), px(18.0)) };
    assert_eq!(cursor_geometry(CursorShape::Block, cell), (cell, px(2.0)));
    let (bar, radius) = cursor_geometry(CursorShape::Bar, cell);
    assert_eq!((bar.origin, bar.size, radius), (cell.origin, size(px(2.0), px(18.0)), px(0.0)));
    let (underline, radius) = cursor_geometry(CursorShape::Underline, cell);
    assert_eq!(
        (underline.origin, underline.size, radius),
        (point(px(10.0), px(36.0)), size(px(8.0), px(2.0)), px(0.0))
    );
}

#[test]
fn a_cursor_that_matches_its_selection_gets_an_edge() {
    // Catppuccin Latte selects with its own cursor color.
    let latte_cursor = 0xdc8a78;
    let edge = cursor_edge(latte_cursor, latte_cursor).expect("identical colors need an edge");
    assert!(contrast::ratio(edge, latte_cursor) >= 3.0);
    assert_eq!(cursor_edge(0x000000, 0x050505), Some(0xffffff));
    // Kiln's cursor on its tinted selection, and Paper's, already stand out.
    assert_eq!(cursor_edge(0xffb454, 0x5c4424), None);
    assert_eq!(cursor_edge(0xd9822b, 0xf0d4b4), None);
}

#[test]
fn block_text_stays_readable_on_any_cursor_color() {
    // A program sets a white cursor on the light theme, whose background is
    // the character's color.
    let (paper, white) = (0xfaf6ee, 0xffffff);
    assert_eq!(cursor_ink(paper, white, false), paper);
    let lifted = cursor_ink(paper, white, true);
    assert!(contrast::ratio(lifted, white) >= contrast::MIN_RATIO);
    // A legible pair is left to the theme.
    assert_eq!(cursor_ink(0x17140f, 0xffb454, true), 0x17140f);
}

#[::core::prelude::v1::test]
fn scroll_and_copy_badges_read_over_any_program_color() {
    use super::pill;
    use crate::marks::test_tones::{ToneProbe, faint_tones};
    use gpui_kit::{IntoElement, Styled};
    for theme in [false, true].map(faint_tones) {
        for behind in [0x000000, 0xffffff, theme.bg] {
            let theme = theme.clone();
            let seen = ToneProbe::new().swatches(behind, move |_, _| {
                let theme = theme.clone();
                let painted = gpui_kit::canvas(
                    |_, _, _| {},
                    move |b, (), window, cx| {
                        let m = crate::stage::tests::test_metrics(8.0, 20.0);
                        pill("COPY 12", b.origin, b.size, theme.accent, &theme, &m, window, cx);
                    },
                );
                vec![painted.w(px(120.0)).h(px(24.0)).into_any_element()]
            });
            assert_eq!(seen, "COPY12".len());
        }
    }
}

#[::core::prelude::v1::test]
fn a_terminal_error_reads_in_active_and_inactive_panes() {
    use super::{Paper, header::HeaderBackdrop, paint_waiting};
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        theme::alpha,
    };
    use gpui_kit::{IntoElement, Styled, fill};
    for theme in [false, true].map(faint_tones) {
        for (surface, content) in [(100, 100), (70, 70), (60, 100), (70, 60)] {
            let settings = Settings {
                inactive_surface_opacity: surface,
                inactive_content_opacity: content,
                ..Settings::default()
            };
            let fade = PaneFade::new(&settings, theme.dark, 1.0, 0.0);
            let paper = Paper::Surface(theme.bg).faded(theme.chrome, fade.surface);
            let theme = theme.clone();
            let seen = ToneProbe::new().swatches(paper, move |_, _| {
                let theme = theme.clone();
                let painted = gpui_kit::canvas(
                    |_, _, _| {},
                    move |b, (), window, cx| {
                        let backdrop = HeaderBackdrop::solid(paper).veiled(theme.chrome, fade.veil);
                        let m = crate::stage::tests::test_metrics(8.0, 20.0);
                        paint_waiting(Some("Lost".into()), b, Instant::now(), backdrop, &theme, &m, window, cx);
                        window.paint_quad(fill(b, alpha(theme.chrome, fade.veil)));
                    },
                );
                vec![painted.w(px(120.0)).h(px(24.0)).into_any_element()]
            });
            assert_eq!(seen, "Lost".len(), "{surface} {content}");
        }
    }
}

#[::core::prelude::v1::test]
fn errored_unready_pane_does_not_request_continuous_repaints() {
    use crate::{
        settings::ToolbarLayout,
        workspace::tests::{
            focused_pane_view, mark_test_attached, replace_test_terminal_stream, seed_test_terminal_follower,
            show_test_session, show_test_snapshot, with_test_native_input_workspace,
        },
    };

    with_test_native_input_workspace(
        module_path!(),
        "errored_unready_pane_does_not_request_continuous_repaints",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(900.0), px(600.0)));
            workspace
                .update(cx, |ws, window, cx| {
                    window.activate_window();
                    ws.motion = Style::Off;
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    ws.sidebar_open = false;
                    show_test_session(ws, "fixture");
                    show_test_snapshot(ws, focused_pane_view(rex_core::session::SHELL_FLAVOR));
                    mark_test_attached(ws);
                    seed_test_terminal_follower(ws, "b1");
                    cx.notify();
                })
                .unwrap();
            let draw = |cx: &mut gpui_kit::VisualTestContext| {
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };
            draw(cx);
            draw(cx);
            assert!(
                cx.update(|window, cx| window.simulate_next_frame(cx)) > 0,
                "the waiting dots keep animating while no error is shown"
            );

            workspace
                .update(cx, |ws, _, cx| {
                    replace_test_terminal_stream(ws, "b1", b"not a snapshot".to_vec());
                    assert!(ws.term_error("b1").is_some());
                    assert!(!ws.terminals.get("b1").unwrap().pane.ready());
                    cx.notify();
                })
                .unwrap();
            draw(cx);
            let _ = cx.update(|window, cx| window.simulate_next_frame(cx));
            draw(cx);
            assert_eq!(
                cx.update(|window, cx| window.simulate_next_frame(cx)),
                0,
                "a static terminal error must not pin continuous repaints"
            );
        },
    );
}
