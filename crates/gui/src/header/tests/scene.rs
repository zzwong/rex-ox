use gpui_kit::{HeadlessAppContext, MonochromeSprite, PrimitiveBatch};
use serde_json::json;

use super::*;
use crate::{
    marks::{artwork::fail_raster_for_test, optical::Variant, test_scene::SceneProbe},
    settings::{PaneStyle, ToolbarLayout},
    workspace::tests::{
        install_test_mirror, show_test_session, show_test_snapshot, test_workspace_child, test_workspace_root,
    },
};

const NAME: &str = "lua_header_paints_failed_fallback_and_ready_artwork_above_the_veil";
const SESSION: &str = "lab-session";
const LUA: &str = "lua-pane";
const SHELL: &str = "shell-pane";
const FADE: u8 = 45;

fn stage_clip() -> Bounds<Pixels> {
    b(40.0, 12.0, 450.0, 160.0)
}

fn seed_workspace(ws: &mut Workspace) {
    ws.settings.toolbar_layout = ToolbarLayout::Above;
    ws.settings.pane_style = PaneStyle::Compact;
    ws.settings.pane_headers = HeaderMode::Always;
    ws.settings.tab_icon_color = TabIconColor::Always;
    ws.settings.inactive_content_opacity = 100 - FADE;
    ws.settings.inactive_surface_opacity = 100 - FADE;
    ws.settings.fade_inactive_windows = false;
    ws.settings.pane_padding_program_background = false;
    show_test_session(ws, SESSION);
    show_test_snapshot(
        ws,
        json!({"session_id":SESSION, "active_window_id":"tab", "windows":[{
            "window_id":"tab", "focused_block_id":SHELL, "layers":[{
                "layer_id":"base", "kind":"tiled", "blocks":[
                    {"block_id":LUA, "flavor":"com.superlogical.terminal.shell"},
                    {"block_id":SHELL, "flavor":"com.superlogical.terminal.shell"}
                ],
                "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                    "before":{"block_id":LUA}, "after":{"block_id":SHELL}
                }}
            }]
        }]}),
    );
    ws.activity.apply_front(SESSION, LUA, &json!({"foreground":{"pid":42, "name":"lua", "argv0":"lua"}}), 1);
    for block in [LUA, SHELL] {
        let options = ghostty_vt::terminal::Options { cols: 20, rows: 5, max_scrollback: 1000 };
        let terminal = ghostty_vt::Terminal::new(options).unwrap();
        install_test_mirror(ws, block, rex_core::pane::Pane::for_terminal(terminal).unwrap());
    }
}

struct HeaderScene(Entity<Workspace>);

impl Render for HeaderScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let clip = stage_clip();
        div().relative().size_full().child(
            div()
                .absolute()
                .left(clip.left())
                .top(clip.top())
                .w(clip.size.width)
                .h(clip.size.height)
                .overflow_hidden()
                // Crop through the Lua icon without letting the clip change pane layout.
                .child(
                    div()
                        .absolute()
                        .left(px(-18.0))
                        .top(px(0.0))
                        .w(px(440.0))
                        .h_full()
                        .child(crate::stage::stage(self.0.clone(), false)),
                ),
        )
    }
}

fn header_glyphs(glyphs: &[MonochromeSprite], pane: Bounds<Pixels>, scale: f32) -> Vec<(usize, &MonochromeSprite)> {
    let center = title_icon(bar(pane)).center().scale(scale);
    glyphs
        .iter()
        .enumerate()
        .filter(|(_, glyph)| {
            let delta = glyph.bounds.center() - center;
            delta.x.as_f32().abs() <= 1.0 && delta.y.as_f32().abs() <= 1.0
        })
        .collect()
}

#[::core::prelude::v1::test]
fn lua_header_paints_failed_fallback_and_ready_artwork_above_the_veil() {
    if !test_workspace_child(module_path!(), NAME, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let probe = SceneProbe::default();
    let mut app = probe.app();
    let window = app
        .open_window(size(px(500.0), px(200.0)), |window, cx| {
            gpui_kit::init(cx);
            let bounds = window.pixel_snap_bounds(Bounds {
                origin: Point::default(),
                size: tile_paint::dimensions(TITLE_TILE_HEIGHT),
            });
            fail_raster_for_test(
                Program::Lua,
                tile_paint::glyph_bounds(bounds, Program::Lua, Variant::Colour, window),
                window,
                cx,
            );
            let workspace = cx.new(|cx| {
                let mut ws = test_workspace_root(rt.handle(), window, cx);
                seed_workspace(&mut ws);
                ws
            });
            cx.new(|_| HeaderScene(workspace))
        })
        .unwrap();

    let check = |app: &mut HeadlessAppContext, redraw: bool, ready: bool| {
        app.update_window(window.into(), |root, window, cx| {
            if redraw {
                window.draw(cx).clear(cx);
            }
            let scene = probe.capture(window);
            let root = root.downcast::<HeaderScene>().unwrap();
            let ws = root.read(cx).0.read(cx);
            let pane = ws.painted_bounds(LUA).expect("painted Lua pane");
            let scale = window.scale_factor();
            let fade = f32::from(FADE) / 100.0 * if ws.theme.dark { 1.0 } else { 0.6 };
            let clip = pane.intersect(&stage_clip()).scale(scale);
            let glyphs = header_glyphs(&scene.glyphs, pane, scale);
            let (bounds, mask, sprite) = if ready {
                let [logo] = scene.artwork.as_slice() else { panic!("expected one Lua artwork sprite") };
                assert!(glyphs.is_empty(), "ready artwork replaces the fallback");
                let tile =
                    tile_paint::centered(title_icon(bar(pane)), tile_paint::dimensions(TITLE_TILE_HEIGHT), window);
                let expected = tile_paint::glyph_bounds(tile, Program::Lua, Variant::Colour, window).scale(scale);
                assert_eq!(logo.bounds, expected);
                assert_eq!(logo.opacity, 1.0);
                assert!(!logo.grayscale.as_bool());
                (logo.bounds, logo.content_mask, 0)
            } else {
                assert!(scene.artwork.is_empty());
                let [(index, fallback)] = glyphs.as_slice() else { panic!("expected fallback in this frame") };
                assert_eq!(fallback.color, color(0x171717));
                (fallback.bounds, fallback.content_mask, *index)
            };
            assert_eq!(mask.bounds, clip);
            let visible = bounds.intersect(&clip);
            assert!(!visible.is_empty());
            assert_ne!(visible, bounds);
            // Primitives can share a draw order; compare the renderer's actual batch sequence.
            let sprite_batch = scene
                .batches
                .iter()
                .position(|batch| match batch {
                    PrimitiveBatch::MonochromeSprites { range, .. } if !ready => range.contains(&sprite),
                    PrimitiveBatch::PolychromeSprites { range, .. } if ready => range.contains(&sprite),
                    _ => false,
                })
                .expect("title sprite batch");
            let veil_batch = scene
                .batches
                .iter()
                .rposition(|batch| {
                    let PrimitiveBatch::Quads(range) = batch else { return false };
                    scene.quads[range.clone()].iter().any(|quad| {
                        quad.bounds == pane.scale(scale)
                            && quad.background.as_solid() == Some(alpha(ws.theme.chrome, fade))
                            && !visible.intersect(&quad.content_mask.bounds).is_empty()
                    })
                })
                .expect("pane veil overlapping the title icon");
            assert!(sprite_batch > veil_batch, "title icon must paint above the pane veil");
        })
        .unwrap();
    };

    check(&mut app, false, false);
    app.run_until_parked();
    check(&mut app, true, false);

    // A different device bucket goes through the real artwork worker.
    app.simulate_window_scale_factor_change(window.into(), 1.0);
    check(&mut app, true, false);
    app.run_until_parked();
    check(&mut app, true, true);

    app.update_window(window.into(), |root, window, cx| {
        let workspace = root.downcast::<HeaderScene>().unwrap().read(cx).0.clone();
        let capture = |window: &Window, cx: &App| {
            let pane = workspace.read(cx).painted_bounds(SHELL).unwrap();
            let scene = probe.capture(window);
            let [(_, glyph)] = header_glyphs(&scene.glyphs, pane, window.scale_factor())[..] else {
                panic!("expected one shell title glyph");
            };
            *glyph
        };
        let plain = capture(window, cx);
        workspace.update(cx, |ws, _| {
            ws.settings.show_tab_icons = 0;
            ws.activity.apply_front(SESSION, SHELL, &json!({"foreground":{"pid":43,"name":"sleep"}}), 2);
        });
        for &shell in crate::settings::ShellIconTheme::ALL {
            for &tint in TabIconColor::ALL {
                workspace.update(cx, |ws, _| {
                    ws.settings.shell_icon_theme = shell;
                    ws.settings.tab_icon_color = tint;
                });
                window.draw(cx).clear(cx);
                let role = capture(window, cx);
                assert_ne!(role.tile, plain.tile);
                assert_eq!(role.bounds, plain.bounds);
                assert_eq!(role.color, plain.color);
                assert_eq!(role.content_mask, plain.content_mask);
            }
        }
    })
    .unwrap();

    app.simulate_window_scale_factor_change(window.into(), 1.27);
    app.update_window(window.into(), |root, window, cx| {
        let workspace = root.downcast::<HeaderScene>().unwrap().read(cx).0.clone();
        workspace.update(cx, |ws, _| {
            ws.theme = Theme::kiln();
            ws.settings.inactive_content_opacity = 0;
            ws.settings.inactive_surface_opacity = 0;
        });
        window.draw(cx).clear(cx);
        let ws = workspace.read(cx);
        let pane = ws.painted_bounds(LUA).unwrap();
        let scale = window.scale_factor();
        let seam = bar(pane).bottom().as_f32() * scale;
        assert!((seam - seam.round()).abs() > 0.01, "expected a fractional header edge: {seam} at {scale}×");
        let scene = probe.capture(window);
        let x = pane.center().scale(scale).x;
        let mask = |amount, offset| {
            // Rounded quads split into strips. Inspect the one beside the seam, away from the corners.
            let y = seam.round() + offset;
            scene
                .quads
                .iter()
                .find_map(|quad| {
                    let mask = quad.content_mask.bounds;
                    (quad.background.as_solid() == Some(alpha(ws.theme.chrome, amount))
                        && mask.left() < x
                        && x < mask.right()
                        && mask.top().as_f32() < y
                        && y < mask.bottom().as_f32())
                    .then_some(mask)
                })
                .unwrap_or_else(|| panic!("missing pane veil at alpha {amount}"))
        };
        assert_eq!(mask(0.6, -1.0).bottom(), mask(1.0, 1.0).top());
    })
    .unwrap();
}
