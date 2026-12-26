use gpui_kit::{px, size};
use rex_core::{program::Program, session};

use super::{
    tab_icon::{IconFace, SHELL_GREEN, SHELL_NEUTRAL, SHELL_PLATE, icon_tile},
    *,
};
use crate::{
    activity::TabStatusMark,
    icons::IconName,
    marks::optical::Variant,
    settings::{ShellIconTheme, TabIconColor},
};

#[::core::prelude::v1::test]
fn browser_tab_icon_and_program_precedence() {
    use rex_core::block_view::Interface;
    use serde_json::json;

    let row = |flavor| json!({"flavor": flavor, "ui": ["terminal"], "client_api_revision": 47});
    let mark = |flavor, program| {
        let p = crate::block_view::interface_presentation(&Interface::of_row(&row(flavor)), None);
        tab_mark_for_presentation(&p, program)
    };
    let browser = "com.superlogical.fs.browser";
    let folder = mark(browser, None);
    assert_eq!(folder, Some(TabMark::FileBrowser));
    let style = TabIconStyle { tint: TabIconColor::Never, shell: ShellIconTheme::Default };
    assert!(matches!(
        style.resolve(&Theme::kiln(), folder.as_ref(), IconFocus::default(), true, true),
        IconFace::Symbol { glyph: Some((IconName::Folder, _)), .. }
    ));
    assert_eq!(mark(browser, Some(TabMark::Known(Program::Lua))), Some(TabMark::Known(Program::Lua)));
    assert_eq!(mark("com.superlogical.terminal.shell", None), None);
    assert_eq!(mark("com.superlogical.fs.browser.extra", None), None);
    assert_eq!(mark("org.example.unknown", None), None);
}

#[::core::prelude::v1::test]
fn untinted_dark_tab_strip_uses_the_interface_well_and_raised_surfaces() {
    let interface = Theme::kiln().for_interface(false, true);
    let strip = StripColors::new(&interface);
    assert_eq!(strip.track, interface.bg);
    assert_eq!(strip.front, interface.raised);
}

#[::core::prelude::v1::test]
fn tab_icon_colour_picks_the_panes_or_the_tabs_that_are_live() {
    // Always colours every icon; Never none.
    for (tab_active, pane_focused) in [(false, false), (false, true), (true, false), (true, true)] {
        assert!(icon_tinted(TabIconColor::Always, tab_active, pane_focused));
        assert!(!icon_tinted(TabIconColor::Never, tab_active, pane_focused));
    }
    // For active panes colours the focused pane's icon in any tab.
    assert!(icon_tinted(TabIconColor::ActivePanes, false, true));
    assert!(!icon_tinted(TabIconColor::ActivePanes, true, false));
    // For active tabs colours every icon of the tab on screen.
    assert!(icon_tinted(TabIconColor::ActiveOnly, true, false));
    assert!(!icon_tinted(TabIconColor::ActiveOnly, false, true));
}

#[::core::prelude::v1::test]
fn tab_icon_colour_follows_tab_and_pane_focus_even_when_artwork_is_hidden() {
    let theme = Theme::kiln();
    for &tint in TabIconColor::ALL {
        let style = TabIconStyle { tint, shell: ShellIconTheme::Default };
        for program in [Program::ClaudeCode, Program::Lua] {
            for (tab_active, pane_focused) in [(false, false), (false, true), (true, false), (true, true)] {
                let focus = IconFocus { tab_active, pane_focused };
                let allowed = icon_tinted(tint, tab_active, pane_focused);
                for show_artwork in [false, true] {
                    let mark = TabMark::Known(program);
                    let IconFace::Program(tile) = style.resolve(&theme, Some(&mark), focus, true, show_artwork) else {
                        panic!("expected a program tile")
                    };
                    assert_eq!(tile.colour, allowed);
                    assert_eq!(tile.show_artwork, show_artwork);
                    assert_eq!(tile.backdrop, theme.bg);
                }
            }
        }
    }
}

#[::core::prelude::v1::test]
fn tab_icon_colour_shell_roles_only_replace_the_glyph() {
    let role = crate::shell_roles::ShellRole::Manual;
    let mark = TabMark::Shell(role);
    for theme in [Theme::kiln(), Theme::paper()] {
        for &tint in TabIconColor::ALL {
            for &shell in ShellIconTheme::ALL {
                let style = TabIconStyle { tint, shell };
                for tab_active in [true, false] {
                    for pane_focused in [true, false] {
                        let focus = IconFocus { tab_active, pane_focused };
                        let plain = style.resolve(&theme, None, focus, true, true);
                        let IconFace::Symbol { glyph: Some((IconName::Terminal, ink)), fill, edge } = plain else {
                            panic!("expected shell tile")
                        };
                        let command = style.resolve(&theme, Some(&mark), focus, true, true);
                        assert_eq!(command, IconFace::Symbol { glyph: Some((role.icon(), ink)), fill, edge });
                        if shell == ShellIconTheme::Default {
                            let tinted = icon_tinted(tint, tab_active, pane_focused);
                            assert_eq!(ink, color(if tinted { SHELL_GREEN } else { SHELL_NEUTRAL }));
                        }
                    }
                }
            }
        }
    }
}

/// A shell symbol scales with its tile: it stays inside a small tile and
/// grows past the toolbar's compact size on a large one.
#[::core::prelude::v1::test]
fn shell_glyph_scales_with_its_tile() {
    use crate::marks::test_scene::SceneProbe;

    struct Tiles;

    impl Render for Tiles {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tile = |height: f32| {
                icon_tile(
                    IconFace::Symbol {
                        glyph: Some((IconName::Terminal, color(0xf0f0f0))),
                        fill: SHELL_PLATE,
                        edge: tile_paint::neutral_edge(0xffffff, true),
                    },
                    height,
                )
            };
            div().flex().gap(px(8.0)).p(px(10.0)).child(tile(16.0)).child(tile(48.0))
        }
    }

    let probe = SceneProbe::default();
    let mut app = probe.app();
    let handle = app.open_window(size(px(120.0), px(80.0)), |_, cx| cx.new(|_| Tiles)).unwrap();
    app.update_window(handle.into(), |_, window, _| {
        let scene = probe.capture(window);
        let scale = window.scale_factor();
        let plate = |height: f32| {
            let size = tile_paint::dimensions(height).map(|v| window.pixel_snap(v)).scale(scale);
            scene.quads.iter().find(|quad| quad.bounds.size == size).expect("the shell tile").bounds
        };
        let glyph = |height: f32| {
            let plate = plate(height);
            *scene
                .glyphs
                .iter()
                .find(|glyph| plate.contains(&glyph.bounds.center()))
                .expect("the shell glyph in its tile")
        };
        let inside = |outer: Bounds<ScaledPixels>, inner: Bounds<ScaledPixels>| {
            outer.left() <= inner.left()
                && outer.right() >= inner.right()
                && outer.top() <= inner.top()
                && outer.bottom() >= inner.bottom()
        };
        let (small_tile, large_tile) = (plate(16.0), plate(48.0));
        let (small, large) = (glyph(16.0), glyph(48.0));
        assert!(inside(small_tile, small.bounds), "the glyph stays inside a 16 px tile");
        assert!(inside(large_tile, large.bounds), "the glyph stays inside a 48 px tile");
        assert!(small.bounds.size.height.as_f32() < small_tile.size.height.as_f32());
        assert!(large.bounds.size.height.as_f32() > 16.0 * scale, "the glyph grows with a large tile");
    })
    .unwrap();
}

/// Each tile behind the lead sits a whole number of device pixels right
/// and up from its neighbour at every display scale, so the gap does not
/// come out as a different fraction per pair. A tile centred in a
/// fractional slot lands on whole device pixels too.
#[::core::prelude::v1::test]
fn stacked_cards_step_by_whole_device_pixels_at_each_scale() {
    use crate::marks::test_scene::SceneProbe;

    struct Stacked;

    impl Render for Stacked {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let icons: [Option<TabMark>; 4] = std::array::from_fn(|_| Some(TabMark::Known(Program::ClaudeCode)));
            div().child(
                tab_icon_group(
                    &Theme::paper(),
                    &icons,
                    IconFocus { tab_active: true, pane_focused: true },
                    None,
                    TabIconStyle { tint: TabIconColor::Always, shell: ShellIconTheme::Theme },
                    stack_step(window),
                    1.0,
                    true,
                )
                .unwrap(),
            )
        }
    }

    let probe = SceneProbe::default();
    let mut app = probe.app();
    let window = app.open_window(size(px(80.0), px(40.0)), |_, cx| cx.new(|_| Stacked)).unwrap();
    for scale in [1.0, 1.25, 1.5, 2.0] {
        app.simulate_window_scale_factor_change(window.into(), scale);
        app.update_window(window.into(), |_, window, _| {
            let scene = probe.capture(window);
            let expected = f32::from(stack_step(window)) * scale;
            assert_eq!(expected.fract(), 0.0, "the step is whole device pixels at {scale}x");
            let tile = tile_paint::dimensions(TAB_ICON_HEIGHT).map(|v| window.pixel_snap(v)).scale(scale);
            let mut cards: Vec<(f32, f32)> = scene
                .quads
                .iter()
                .filter(|quad| quad.bounds.size == tile && quad.background.as_solid().is_none())
                .map(|quad| {
                    for edge in [quad.bounds.left(), quad.bounds.top(), quad.bounds.size.width, quad.bounds.size.height]
                    {
                        assert!((edge.as_f32() - edge.as_f32().round()).abs() < 0.001, "{edge:?} at {scale}x");
                    }
                    (quad.bounds.left().as_f32(), quad.bounds.top().as_f32())
                })
                .collect();
            cards.sort_by(|a, b| a.0.total_cmp(&b.0));
            cards.dedup();
            assert_eq!(cards.len(), 4, "four tiles at {scale}x");
            for pair in cards.windows(2) {
                assert_eq!(pair[1].0 - pair[0].0, expected, "each tile sits {expected} right at {scale}x");
                assert_eq!(pair[0].1 - pair[1].1, expected, "and {expected} above at {scale}x");
            }

            // Layout rounds a card's own offset, so the fractional slot is
            // made here and handed to the centring the cards use.
            let dimensions = tile_paint::dimensions(TAB_ICON_HEIGHT);
            let slot = Bounds { origin: point(px(2.5), px(1.5)), size: dimensions };
            let centred = tile_paint::centered(slot, dimensions, window);
            for edge in [centred.left(), centred.top(), centred.size.width, centred.size.height] {
                let device = edge.as_f32() * scale;
                assert!(
                    (device - device.round()).abs() < 0.001,
                    "a centred tile lands on the device grid at {scale}x: {edge:?}"
                );
            }
        })
        .unwrap();
    }
}

#[::core::prelude::v1::test]
fn tab_icon_colour_paints_one_plate_and_dims_the_presented_stack() {
    use crate::marks::{artwork, test_scene::SceneProbe, tiles};

    struct TabTile(f32);

    impl Render for TabTile {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let icons = [Some(TabMark::Known(Program::Lua))];
            tab_icon_group(
                &Theme::paper(),
                &icons,
                IconFocus { tab_active: true, pane_focused: true },
                None,
                TabIconStyle { tint: TabIconColor::Always, shell: ShellIconTheme::Default },
                stack_step(window),
                self.0,
                true,
            )
            .unwrap()
        }
    }

    let probe = SceneProbe::default();
    let mut app = probe.app();
    let viewport = size(px(120.0), px(40.0));
    let failed = app
        .open_window(viewport, |window, cx| {
            let bounds = Bounds { origin: Point::default(), size: tile_paint::dimensions(TAB_ICON_HEIGHT) };
            let bounds = window.pixel_snap_bounds(bounds);
            artwork::fail_raster_for_test(
                Program::Lua,
                tile_paint::glyph_bounds(bounds, Program::Lua, Variant::Colour, window),
                window,
                cx,
            );
            cx.new(|_| TabTile(1.0))
        })
        .unwrap();
    let presented = app.open_window(viewport, |_, cx| cx.new(|_| TabTile(0.55))).unwrap();
    let capture =
        |app: &mut HeadlessAppContext, window| app.update_window(window, |_, window, _| probe.capture(window)).unwrap();
    let failure = capture(&mut app, failed.into());
    let [glyph] = failure.glyphs.as_slice() else { panic!("expected a painted terminal glyph") };
    let tile = tiles::tile(Program::Lua);
    let fill = tile_paint::gradient(tile.top, tile.bottom, 1.0);
    let dim = fill.opacity(0.55);
    assert_eq!(glyph.color, color(0x171717));
    assert!(failure.artwork.is_empty());
    assert!(
        failure.quads.iter().any(|plate| { plate.background == fill && plate.bounds.contains(&glyph.bounds.center()) })
    );

    app.simulate_window_scale_factor_change(presented.into(), 1.0);
    let pending = capture(&mut app, presented.into());
    assert!(pending.artwork.is_empty());
    assert_eq!(pending.glyphs.len(), 1);
    assert!(pending.quads.iter().any(|plate| plate.background == dim));
    app.run_until_parked();
    let ready = capture(&mut app, presented.into());
    assert!(ready.glyphs.is_empty());
    let [logo] = ready.artwork.as_slice() else { panic!("expected a painted Lua logo") };
    assert_eq!(logo.opacity, 0.55);
    assert_eq!(logo.bounds.size, size(px(8.0), px(8.0)).scale(1.0));
    let plate = ready.quads.iter().position(|plate| plate.background == dim).unwrap();
    let plate_batch =
        ready.batches.iter().position(|batch| matches!(batch, PrimitiveBatch::Quads(range) if range.contains(&plate)));
    let logo_batch = ready.batches.iter().position(|batch| matches!(batch, PrimitiveBatch::PolychromeSprites { .. }));
    assert!(plate_batch.unwrap() < logo_batch.unwrap());
}

#[::core::prelude::v1::test]
fn stacked_tiles_paint_white_dark_and_colour_glyphs_with_their_plates() {
    use crate::marks::{
        test_scene::SceneProbe,
        tiles::{self, Glyph},
    };

    const PROGRAMS: [Program; 3] = [Program::GeminiCli, Program::Pi, Program::Git];
    struct Stacked(TabIconColor);
    impl Render for Stacked {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            tab_icon_group(
                &Theme::kiln(),
                &PROGRAMS.map(|p| Some(TabMark::Known(p))),
                IconFocus { tab_active: true, pane_focused: true },
                None,
                TabIconStyle { tint: self.0, shell: ShellIconTheme::Default },
                stack_step(window),
                1.0,
                true,
            )
            .unwrap()
        }
    }
    let probe = SceneProbe::default();
    let mut app = probe.app();
    let window = app.open_window(size(px(100.0), px(40.0)), |_, cx| cx.new(|_| Stacked(TabIconColor::Always))).unwrap();
    app.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    app.run_until_parked();
    app.update_window(window.into(), |root, window, cx| {
        let scene = probe.capture(window);
        let [white, dark, colour] = PROGRAMS.map(tiles::tile);
        assert_eq!([white.glyph, dark.glyph, colour.glyph], [Glyph::White, Glyph::Dark, Glyph::Colour]);
        for (i, tile) in [white, dark, colour].into_iter().enumerate() {
            let plate =
                scene.quads.iter().find(|q| q.background == tile_paint::gradient(tile.top, tile.bottom, 1.0)).unwrap();
            assert!(
                (plate.bounds.left().as_f32() - (stack_step(window) * i as f32).scale(window.scale_factor()).as_f32())
                    .abs()
                    < 0.01
            );
            if let Some(ink) = [Some(0xffffff), Some(0x171717), None][i] {
                assert!(
                    scene.glyphs.iter().any(|g| g.color == color(ink) && plate.bounds.contains(&g.bounds.center()))
                );
            } else {
                assert_eq!(scene.artwork.len(), 1);
                assert!(plate.bounds.contains(&scene.artwork[0].bounds.center()));
            }
        }
        root.downcast::<Stacked>().unwrap().update(cx, |stacked, cx| {
            stacked.0 = TabIconColor::Never;
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let scene = probe.capture(window);
        let mut grounds: Vec<_> = scene
            .quads
            .iter()
            .filter(|q| q.background.as_solid() == Some(color(Theme::kiln().bg)))
            .map(|q| q.bounds.left().as_f32())
            .collect();
        grounds.sort_by(f32::total_cmp);
        grounds.dedup();
        assert_eq!(grounds.len(), 3);
        assert!(scene.artwork.is_empty());
        assert_eq!(scene.glyphs.len(), 3);
        assert!(scene.glyphs.iter().all(|g| g.color == color(Theme::kiln().text)));
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn tab_icon_colour_stacks_mixed_tiles_and_paints_status_on_the_lead() {
    use crate::{
        marks::test_scene::SceneProbe,
        workspace::tests::{test_workspace_child, test_workspace_root},
    };

    const NAME: &str = "tab_icon_colour_stacks_mixed_tiles_and_paints_status_on_the_lead";
    if !test_workspace_child(module_path!(), NAME, |_, _| {}) {
        return;
    }

    struct PillScene(Entity<Workspace>, TabStatusMark, TabIconColor);

    impl Render for PillScene {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = Theme::paper();
            let pill = PillInfo {
                id: "sample-tab".to_owned(),
                title: "Feature work".to_owned(),
                active: true,
                status: TabStatus { mark: Some(self.1), ..TabStatus::default() },
                icons: vec![
                    Some(TabMark::Known(Program::Lua)),
                    Some(TabMark::Shell(crate::shell_roles::ShellRole::Top)),
                ],
                has_focused_pane: true,
                renaming: false,
                presenter: None,
            };
            div().relative().size_full().child(self.0.update(cx, |ws, cx| {
                let focus = ws.toolbar.focus.clone();
                ws.settings.tab_icon_color = self.2;
                ws.pill(
                    &pill,
                    0.0,
                    PILL_IDEAL,
                    1.0,
                    0.0,
                    false,
                    false,
                    &StripColors::new(&theme),
                    &theme,
                    &focus,
                    &TabNumbers::default(),
                    None,
                    window,
                    Instant::now(),
                    &mut false,
                    cx,
                )
            }))
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let probe = SceneProbe::default();
    let mut app = probe.app();
    let tab = app
        .open_window(size(px(PILL_IDEAL), px(60.0)), |window, cx| {
            gpui_kit::init(cx);
            let workspace = cx.new(|cx| {
                let mut ws = test_workspace_root(rt.handle(), window, cx);
                ws.settings.shell_icon_theme = ShellIconTheme::Default;
                ws
            });
            cx.new(|_| PillScene(workspace, TabStatusMark::Done, TabIconColor::Always))
        })
        .unwrap();
    app.update_window(tab.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    app.run_until_parked();

    let theme = Theme::paper();
    let mut dot_bounds = None;
    for (mark, tint) in [
        (TabStatusMark::Done, TabIconColor::Always),
        (TabStatusMark::Done, TabIconColor::Never),
        (TabStatusMark::Blocked { percent: Some(25) }, TabIconColor::Never),
        (TabStatusMark::Error, TabIconColor::Never),
        (TabStatusMark::Progress(50), TabIconColor::Always),
    ] {
        app.update_window(tab.into(), |root, window, cx| {
            root.downcast::<PillScene>().unwrap().update(cx, |root, cx| {
                root.1 = mark;
                root.2 = tint;
                cx.notify();
            });
            window.draw(cx).clear(cx);
            let scene = probe.capture(window);
            let scale = window.scale_factor();
            let tile_size = tile_paint::dimensions(TAB_ICON_HEIGHT).map(|v| window.pixel_snap(v)).scale(scale);
            let tile = |background| {
                scene.quads.iter().find(|quad| quad.bounds.size == tile_size && quad.background == background).unwrap()
            };
            let rear = tile(color(SHELL_PLATE).into());
            let branded = tint == TabIconColor::Always && mark == TabStatusMark::Done;
            let lua = crate::marks::tiles::tile(Program::Lua);
            let lead =
                tile(if branded { tile_paint::gradient(lua.top, lua.bottom, 1.0) } else { color(theme.bg).into() });
            let step = stack_step(window);
            assert_eq!(rear.bounds.origin - lead.bounds.origin, point(step, -step).scale(scale));
            let shell = scene.glyphs.iter().position(|glyph| glyph.bounds.center() == rear.bounds.center()).unwrap();
            let shell_batch = scene
                .batches
                .iter()
                .position(
                    |batch| matches!(batch, PrimitiveBatch::MonochromeSprites { range, .. } if range.contains(&shell)),
                )
                .unwrap();
            // Rounded tiles can split their fill into quads with different clip bounds.
            // Check the part of the lead that actually overlaps the rear glyph.
            let lead_index = scene
                .quads
                .iter()
                .position(|quad| {
                    quad.bounds == lead.bounds
                        && quad.background.as_solid() == lead.background.as_solid()
                        && quad.content_mask.bounds.contains(&rear.bounds.center())
                })
                .unwrap();
            let lead_batch = scene
                .batches
                .iter()
                .position(|batch| matches!(batch, PrimitiveBatch::Quads(range) if range.contains(&lead_index)))
                .unwrap();
            assert!(lead_batch > shell_batch, "the lead tile covers the rear glyph: {mark:?}, {tint:?}");
            if mark == TabStatusMark::Done {
                if tint == TabIconColor::Always {
                    let [logo] = scene.artwork.as_slice() else { panic!("expected one Lua logo") };
                    let offset = logo.bounds.center() - lead.bounds.center();
                    assert!(offset.x.as_f32().abs() <= 0.5 && offset.y.as_f32().abs() <= 0.5);
                    assert_eq!(logo.opacity, 1.0);
                } else {
                    assert!(scene.artwork.is_empty());
                }
                let dot =
                    scene.quads.iter().find(|quad| quad.background.as_solid() == Some(color(theme.ansi[4]))).unwrap();
                assert!(dot.bounds.intersects(&lead.bounds));
                assert!(dot.bounds.center().x > lead.bounds.center().x);
                assert!(dot.bounds.center().y < lead.bounds.center().y);
                if let Some(on) = dot_bounds.replace(dot.bounds) {
                    assert_eq!(on, dot.bounds, "artwork and fallback use the same status inset");
                }
            } else if matches!(mark, TabStatusMark::Error | TabStatusMark::Blocked { .. }) {
                let failed = mark == TabStatusMark::Error;
                let tone = if failed { theme.danger } else { theme.ansi[4] };
                let badge = scene.quads.iter().find(|q| q.background.as_solid() == Some(color(tone))).unwrap();
                assert!(badge.bounds.intersects(&lead.bounds));
                let strokes: Vec<_> = scene
                    .quads
                    .iter()
                    .filter(|q| {
                        q.background.as_solid() == Some(Theme::on_color(tone))
                            && badge.bounds.contains(&q.bounds.center())
                    })
                    .map(|q| q.bounds.center())
                    .collect();
                assert_eq!(strokes.len(), 2);
                assert_eq!(strokes[0].x == strokes[1].x, failed);
                assert_eq!(strokes[0].y == strokes[1].y, !failed);
            } else {
                assert!(scene.artwork.is_empty(), "progress replaces the lead logo");
                let pie = scene.glyphs.iter().find(|glyph| glyph.color == color(theme.ok)).unwrap();
                assert_eq!(pie.bounds.center(), lead.bounds.center());
            }
        })
        .unwrap();
    }
}

#[::core::prelude::v1::test]
fn live_tab_icons_match_id_lookups_across_layers_and_stale_focus() {
    use serde_json::json;
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "live_tab_icons_match_id_lookups_across_layers_and_stale_focus",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let mut w = json!({"window_id":"tab", "layers":[
                        {"blocks":[{"block_id":"shell", "label":"Build"}, {}]},
                        {"blocks":[{"block_id":"help","flavor":"com.superlogical.onboarding.onboarding"},
                                   {"block_id":"other","flavor":"example.invalid"}]}
                    ]});
                    ws.on_view(json!({"revision":1, "windows":[w], "active_window_id":"tab"}));
                    for focus in [Some("help"), Some("shell"), Some("gone"), None] {
                        w["focused_block_id"] = json!(focus);
                        for limit in [0, 1, 2, 4] {
                            let ids = session::window_blocks(&w).filter_map(|b| b["block_id"].as_str());
                            assert_eq!(ws.window_tab_icons(&w, limit), ws.tab_icons(focus, ids, limit));
                        }
                    }
                    w["focused_block_id"] = json!("shell");
                    assert_eq!(ws.window_name(&w, 0), "Build");
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn stacked_icons_count_panes_including_idle_shells_up_to_the_setting() {
    use rex_core::program::Program::{self, ClaudeCode, Codex, Pi};
    assert!(select_tab_icons([Some(ClaudeCode), Some(Pi)], 0).is_empty());
    assert_eq!(select_tab_icons::<Program>([], 3), vec![None]);
    assert_eq!(select_tab_icons::<Program>([None; 5], 3), vec![None; 3]);
    assert_eq!(
        select_tab_icons([Some(ClaudeCode), Some(ClaudeCode), Some(Pi)], 3),
        vec![Some(ClaudeCode), Some(ClaudeCode), Some(Pi)]
    );
    assert_eq!(select_tab_icons([Some(ClaudeCode), Some(Pi), Some(Codex)], 2), vec![Some(ClaudeCode), Some(Pi)]);
}

#[::core::prelude::v1::test]
fn a_shell_icon_in_the_theme_accent_reads_on_its_tile() {
    use crate::marks::test_tones::{ToneProbe, faint_tones};

    for theme in [false, true].map(faint_tones) {
        let seen = ToneProbe::new().swatches(theme.chrome, move |_, _| {
            let style = TabIconStyle { tint: TabIconColor::Always, shell: ShellIconTheme::Accent };
            let tile = |tab_active| {
                let focus = IconFocus { tab_active, pane_focused: true };
                tab_icon_group(&theme, &[None], focus, None, style, px(4.0), 1.0, true).unwrap().into_any_element()
            };
            vec![tile(true), tile(false)]
        });
        assert_eq!(seen, 2);
    }
}
