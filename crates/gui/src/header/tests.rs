mod scene;

use gpui_kit::{Bounds, point, px, size};

use unicode_segmentation::UnicodeSegmentation as _;

use super::*;
use crate::split::Float;

fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
}

#[::core::prelude::v1::test]
fn header_contrast_uses_the_veil_over_both_paper_and_ink() {
    let paper = HeaderBackdrop { veil: Some((Theme::kiln().chrome, 0.6)), ..HeaderBackdrop::solid(0xffffff) };
    let white = color(0xffffff);
    assert_eq!(paper.ratio(white), 1.0);
    let ink = header_ink(white, Some(paper), 4.5);
    assert!(paper.ratio(ink) >= 3.0);
    assert_eq!(header_ink(ink, Some(paper), 3.0), ink);
    assert_eq!(header_ink(white, None, 4.5), white);
}

#[::core::prelude::v1::test]
fn header_tiles_follow_tab_focus_and_keep_the_ground_during_motion() {
    let theme = Theme::kiln();
    let look = || MarkLook { focused: true, fade: 1.0, show_artwork: true };
    for (setting, pane_focused, eligible) in [
        (TabIconColor::Always, false, true),
        (TabIconColor::ActiveOnly, false, true),
        (TabIconColor::ActivePanes, true, true),
        (TabIconColor::ActivePanes, false, false),
        (TabIconColor::Never, true, false),
    ] {
        for program in [Program::Lua, Program::ClaudeCode] {
            let TitleIcon::Program(tile) = look().icon(program, &theme, setting, pane_focused) else {
                panic!("expected a program tile")
            };
            assert_eq!(tile.colour, eligible);
        }
    }
    for moving in [MarkLook { fade: 0.5, ..look() }, MarkLook { show_artwork: false, ..look() }] {
        let (fade, show_artwork) = (moving.fade, moving.show_artwork);
        let TitleIcon::Program(tile) = moving.icon(Program::Lua, &theme, TabIconColor::Always, true) else {
            panic!("expected a program tile")
        };
        assert!(tile.colour);
        assert_eq!(tile.opacity, fade);
        assert_eq!(tile.show_artwork, show_artwork);
    }
}

#[::core::prelude::v1::test]
fn neutral_header_tiles_keep_their_focus_ink_and_fade() {
    let theme = Theme::kiln();
    for (focused, expected) in [(true, theme.text), (false, theme.muted)] {
        let look = MarkLook { focused, fade: 0.5, show_artwork: false };
        let TitleIcon::Program(tile) = look.icon(Program::ClaudeCode, &theme, TabIconColor::Never, focused) else {
            panic!("expected a program tile")
        };
        assert_eq!(tile.ink, color(expected));
        assert_eq!(tile.opacity, 0.5);
        assert!(!tile.colour);
    }
}

#[::core::prelude::v1::test]
fn translucent_header_ink_does_not_assume_an_opaque_chrome() {
    let theme = Theme::kiln();
    let paper = HeaderBackdrop::translucent(0xffffff, theme.chrome, 0.3);
    let ink = header_ink(color(theme.text), Some(paper), 4.5);
    assert_eq!(ink, Theme::on_color(0xffffff));
    assert!(paper.ratio(ink) > paper.ratio(color(theme.text)));
}

#[::core::prelude::v1::test]
fn only_an_always_shown_bar_takes_room_from_the_grid() {
    assert_eq!(tiled_inset(HeaderMode::Always), HEADER);
    assert_eq!(tiled_inset(HeaderMode::Hover), 0.0);
    assert_eq!(tiled_inset(HeaderMode::Hidden), 0.0);
}

#[::core::prelude::v1::test]
fn pane_inset_uses_the_float_bar_for_floating_panes_whatever_the_mode() {
    let r = b(100.0, 120.0, 400.0, 300.0);
    let placement = Placement {
        panes: vec![("tiled".into(), r), ("floated".into(), r)],
        dividers: Vec::new(),
        floats: vec![Float { layer: "l1".into(), bounds: r, wire_bounds: [0.0; 4], blocks: vec!["floated".into()] }],
    };
    for mode in HeaderMode::ALL {
        assert_eq!(pane_inset(&placement, "floated", r, mode), HEADER);
        assert_eq!(pane_inset(&placement, "tiled", r, mode), tiled_inset(mode));
    }
    let lower = Bounds { origin: r.origin + point(px(0.0), px(10.0)), ..r };
    assert_eq!(pane_inset(&placement, "floated", lower, HeaderMode::Always), HEADER - 10.0);
    let below_bar = Bounds { origin: r.origin + point(px(0.0), px(200.0)), ..r };
    assert_eq!(pane_inset(&placement, "floated", below_bar, HeaderMode::Always), 0.0);
}

#[::core::prelude::v1::test]
fn compact_titles_use_the_icon_slot_without_moving_the_controls() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "compact_titles_use_the_icon_slot_without_moving_the_controls",
        |workspace, cx| {
            workspace
                .update(cx, |_, window, _| {
                    for (width, controls) in [(173., TILED), (197., FLOATING)] {
                        let hb = bar(b(10.5, 30., width, 200.));
                        let buttons = button_rects(hb, controls);
                        let max = title_max(hb, &buttons);
                        let title = HeaderTitle::plain("sleep ~");
                        let label = title_line(hb, title, [color(0); 2], max, false, window).unwrap();
                        assert!(!label.beside_icon);
                        assert_eq!(label.at.x, hb.left() + px(TITLE_ICON_PAD));
                        assert!(label.line.text.starts_with('s'));
                        assert!(label.at.x + label.line.width < buttons[0].1.left());
                        assert!(buttons.iter().all(|(_, b)| b.size.width == px(BTN)));
                        assert!(title_line(hb, title, [color(0); 2], max, true, window).is_none());
                        assert!(drag_handle_rect(hb, max).unwrap().right() <= buttons[0].1.left());
                    }
                    for title in ["Tests", "Build queue", "数据更新"] {
                        let mut shown = 0;
                        for width in 165..=280 {
                            let hb = bar(b(0., 0., width as f32, 100.));
                            let max = title_max(hb, &button_rects(hb, TILED));
                            let label = title_line(hb, HeaderTitle::plain(title), [color(0); 2], max, false, window);
                            let len = label.map_or(0, |l| l.line.text.trim_end_matches('…').len());
                            assert!(len >= shown, "{title} lost text at width {width}");
                            shown = len;
                        }
                        assert_eq!(shown, title.len());
                    }
                    let hb = bar(b(0., 0., 400., 100.));
                    let title = HeaderTitle::plain("sleep ~");
                    let wide = title_line(hb, title, [color(0); 2], 200., false, window).unwrap();
                    assert!(wide.beside_icon);
                    assert_eq!(wide.at.x, px(TITLE_START));
                    assert_eq!(wide.line.text.as_ref(), "sleep ~");
                    assert!(title_line(hb, title, [color(0); 2], 4., false, window).is_none());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn pane_titles_truncate_at_complete_graphemes() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pane_titles_truncate_at_complete_graphemes",
        |workspace, cx| {
            workspace
                .update(cx, |_, window, _| {
                    let title = "e\u{301}quipe 👩‍💻 数据 — Lab";
                    let mut saw_shortened = false;
                    for width in (12..180).step_by(3) {
                        let Some(line) = HeaderTitle::plain(title).shape(width as f32, [color(0); 2], window) else {
                            continue;
                        };
                        assert!(line.width <= px(width as f32));
                        if let Some(head) = line.text.strip_suffix('…') {
                            saw_shortened = true;
                            assert!(!head.is_empty() && title.starts_with(head));
                            assert!(title.grapheme_indices(true).any(|(i, _)| i == head.len()));
                        } else {
                            assert_eq!(line.text.as_ref(), title);
                        }
                    }
                    assert!(saw_shortened);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn buttons_pack_against_the_right_end_in_order() {
    let hb = bar(b(0.0, 50.0, 400.0, 300.0));
    let rects = button_rects(hb, TILED);
    assert_eq!(rects.iter().map(|(b, _)| *b).collect::<Vec<_>>(), TILED);
    let last = rects.last().unwrap().1;
    assert_eq!(last.right(), hb.right() - px(BTN_INSET));
    for pair in rects.windows(2) {
        assert_eq!(pair[1].1.origin.x - pair[0].1.origin.x, px(BTN_PITCH));
    }
    for (_, r) in &rects {
        assert!(r.origin.y >= hb.origin.y && r.bottom() <= hb.bottom());
    }
}

#[::core::prelude::v1::test]
fn tiled_drag_handle_hits_the_visible_pill_over_the_height_of_the_bar() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "tiled_drag_handle_hits_the_visible_pill_over_the_height_of_the_bar",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, _| {
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.settings.pane_headers = HeaderMode::Always;
                    let pane = b(60.0, 54.0, 400.0, 100.0);
                    ws.surface.placement = Placement { panes: vec![("tile".into(), pane)], ..Placement::default() };
                    ws.surface.painted = ws.surface.placement.panes.clone();
                    ws.surface.pointer = None;
                    ws.surface.header_hover = None;
                    let at = |x, y| point(px(x), px(y));
                    ws.surface.painted_drag_pills.insert("tile".into(), b(66., 54., 75., HEADER));
                    let hit = |ws: &Workspace, x, y, window: &mut Window| {
                        ws.tiled_drag_handle_at(at(x, y), window, |b| b == "tile")
                    };

                    assert_eq!(hit(ws, 77.0, 68.0, window).as_deref(), Some("tile"));
                    assert_eq!(ws.tiled_drag_handle_at(at(77.0, 68.0), window, |_| false), None);
                    assert_eq!(hit(ws, 105.0, 81.0, window).as_deref(), Some("tile"));
                    assert_eq!(hit(ws, 65.0, 68.0, window), None);
                    assert_eq!(hit(ws, 250.0, 68.0, window), None);
                    assert_eq!(hit(ws, 77.0, 50.0, window), None);
                    for (_, action) in button_rects(bar(pane), TILED) {
                        let p = action.center();
                        assert!(ws.button_at(p).is_some());
                        assert_eq!(ws.tiled_drag_handle_at(p, window, |_| true), None);
                    }

                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                    ws.sidebar.snap(0.0);
                    let lead = if matches!(window.window_decorations(), Decorations::Client { .. }) {
                        crate::toolbar::CONTROLS_W
                    } else {
                        0.0
                    };
                    ws.surface.painted_drag_pills.insert("tile".into(), b(92. + lead, 54., 75., HEADER));
                    assert_eq!(ws.sidebar_toggle_at(at(76.0 + lead, 68.0), window).as_deref(), Some("tile"));
                    assert_eq!(hit(ws, 76.0 + lead, 68.0, window), None);
                    assert_eq!(hit(ws, 109.0 + lead, 68.0, window).as_deref(), Some("tile"));

                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.settings.pane_headers = HeaderMode::Hidden;
                    ws.surface.header_shown.insert("tile".into(), Spring::new(0.0, Feel::Quick));
                    assert_eq!(hit(ws, 77.0, 68.0, window), None);
                    ws.settings.pane_headers = HeaderMode::Hover;
                    let opening = ws.surface.header_shown.get_mut("tile").unwrap();
                    opening.snap(0.5);
                    opening.set(1.0);
                    let visible = ws.painted_tiled_bar("tile", pane).unwrap().intersect(&pane);
                    ws.surface.painted_drag_pills.insert("tile".into(), b(66., 54., 75., visible.size.height.as_f32()));
                    assert_eq!(hit(ws, 77.0, 55.0, window).as_deref(), Some("tile"));
                    assert_eq!(hit(ws, 77.0, 51.0, window), None);
                    assert_eq!(hit(ws, 77.0, 74.0, window).as_deref(), Some("tile"));
                    assert_eq!(hit(ws, 77.0, 76.0, window), None);

                    let float = b(65.0, 40.0, 180.0, 90.0);
                    ws.surface.placement.floats.push(Float {
                        layer: "float".into(),
                        bounds: float,
                        wire_bounds: [0.0; 4],
                        blocks: vec!["a".into()],
                    });
                    ws.surface.painted.push(("a".into(), float));
                    assert_eq!(hit(ws, 77.0, 55.0, window), None);

                    ws.toolbar.header_buttons = [Some(b(60.0, 54.0, 32.0, 28.0)), Some(b(396.0, 54.0, 64.0, 28.0))];
                    assert_eq!(ws.header_action_band(bar(pane)), b(92.0, 54.0, 304.0, 28.0));
                    let lower = b(60.0, 162.0, 400.0, 28.0);
                    assert_eq!(ws.header_action_band(lower), lower);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn handle_has_room_after_sidebar_toggle_and_controls_or_is_omitted() {
    let hb = bar(b(4.0, 0.0, 400.0, 50.0));
    let lead = crate::toolbar::CONTROLS_W;
    let toggle = b(4.0 + lead + 4.0, 2.0, 24.0, 24.0);
    let title = title_bar(hb, lead, Some(toggle));
    let buttons = button_rects(hb, TILED);
    let handle = drag_handle_rect(title, title_max(title, &buttons)).unwrap();
    assert_eq!(handle, b(hb.origin.x.as_f32() + lead + 39.0, 3.0, 24.0, 22.0));
    assert!(!handle.contains(&toggle.center()));
    assert!(handle.right() <= buttons[0].1.origin.x);

    let hb = bar(b(4.0, 0.0, 140.0, 50.0));
    let title = title_bar(hb, lead, Some(toggle));
    assert_eq!(drag_handle_rect(title, title_max(title, &button_rects(hb, TILED))), None);
}

impl Workspace {
    pub(crate) fn test_main_resting_title_end(&self, block: &str, pane: Bounds<Pixels>, window: &mut Window) -> Pixels {
        // Main shapes inactive titles without button or icon reservations.
        let layout = self.tiled_header_layout(block, bar(pane), None);
        let base = self.block_presentation(block).title;
        let title = HeaderTitle { base: &base, host: self.pane_host_label(block) };
        let label = title_line(layout.title, title, [color(0); 2], layout.title_max(), false, window).unwrap();
        label.at.x + label.line.width
    }

    pub(crate) fn test_painted_title_end(&self, block: &str) -> Option<Pixels> {
        self.surface.painted_drag_pills.get(block).map(|pill| pill.right() - px(TITLE_ICON_PAD))
    }
}

#[::core::prelude::v1::test]
fn the_drag_pill_encloses_the_title_and_stops_before_the_buttons() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "the_drag_pill_encloses_the_title_and_stops_before_the_buttons",
        |workspace, cx| {
            workspace
                .update(cx, |_, window, _| {
                    let title = HeaderTitle::plain("sleep ~/projects/lab-alpha");
                    let [mut icon_only, mut shortened, mut whole] = [0; 3];
                    for width in 150..500 {
                        let hb = bar(b(10., 30., width as f32, 200.));
                        let layout = HeaderLayout { title: hb, toggle: None, buttons: button_rects(hb, TILED) };
                        let max = layout.title_max();
                        let label = title_line(hb, title, [color(0); 2], max, true, window);
                        let pill = drag_pill_rect(&layout, label.as_ref());
                        let icon = drag_handle_rect(hb, max);
                        let Some(label) = label else {
                            assert_eq!(pill, icon, "at {width}");
                            icon_only += usize::from(pill.is_some());
                            continue;
                        };
                        let (pill, end) = (pill.unwrap(), label.at.x + label.line.width);
                        assert_eq!((pill.left(), pill.size.height), (hb.left() + px(6.), px(22.)));
                        assert_eq!(pill.center().y, hb.center().y);
                        assert!(pill.right() < layout.buttons[0].1.left(), "at {width}");
                        assert!(pill.right() >= end + px(4.), "at {width}");
                        if label.line.text.ends_with('…') {
                            shortened += 1;
                        } else if pill.right() == end + px(8.) {
                            whole += 1;
                        }
                    }
                    assert!(icon_only > 0 && shortened > 0 && whole > 0);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn narrow_cards_fit_all_six_buttons() {
    let hb = bar(b(0.0, 50.0, 80.0, 300.0));
    let rects = button_rects(hb, FLOATING);
    assert_eq!(rects.iter().map(|(b, _)| *b).collect::<Vec<_>>(), FLOATING);
    assert!(rects[0].1.origin.x >= hb.origin.x);
    assert_eq!(rects.last().unwrap().1.right(), hb.right() - px(BTN_INSET));
    assert!(rects.windows(2).all(|pair| pair[0].1.right() < pair[1].1.origin.x));
}

#[::core::prelude::v1::test]
fn zoomed_buttons_follow_the_zoomed_block_not_keyboard_focus() {
    for field in ["zoomed_block_id", "tiled_zoomed_block_id"] {
        let w = serde_json::json!({(field): "a", "focused_block_id": "f"});
        let w = Some(RexWindow::of(&w));
        let zoomed = Allow::for_block(w, "a");
        let other = Allow::for_block(w, "f");
        assert_eq!(zoomed.tiled_buttons(), &[Zoom, Close]);
        assert_eq!(other.tiled_buttons(), &[SplitRight, SplitDown, FloatButton, Zoom, Close]);
        assert_eq!(Zoom.label(zoomed.zoomed), "Restore Pane");
        assert_eq!(Zoom.label(other.zoomed), "Zoom Pane");
    }
}

#[::core::prelude::v1::test]
fn a_lone_pane_can_split_but_not_float_zoom_or_close() {
    let lone = Allow { panes: 1, zoomed: false };
    assert!(lone.enabled(HeaderBtn::SplitRight) && lone.enabled(HeaderBtn::SplitDown));
    assert!(!lone.enabled(HeaderBtn::Float) && !lone.enabled(HeaderBtn::Zoom) && !lone.enabled(HeaderBtn::Close));
    let two = Allow { panes: 2, zoomed: false };
    assert!(TILED.iter().all(|b| two.enabled(*b)));
    // A zoom can always be undone.
    assert!(Allow { panes: 1, zoomed: true }.enabled(HeaderBtn::Zoom));
}

#[::core::prelude::v1::test]
fn floating_buttons_and_tooltips_use_the_configurable_shortcuts() {
    assert_eq!(FLOATING, &[SplitRight, SplitDown, Dock, Zoom, Minimize, Close]);
    let keys = crate::keybind::Keymap::default();
    assert_eq!(Dock.label(false), "Dock Pane");
    assert_eq!(Dock.hint(&keys).as_deref(), Some("Ctrl+Alt+⏎"));
    assert_eq!(FloatButton.hint(&keys), Dock.hint(&keys));
    assert_eq!(Minimize.label(false), "Minimize Floating Window");
    assert_eq!(Minimize.hint(&keys).as_deref(), Some("Ctrl+Shift+M"));
    assert_eq!(Zoom.hint(&keys).as_deref(), Some("Ctrl+Shift+⏎"));
}

#[::core::prelude::v1::test]
fn hover_uses_the_whole_frontmost_surface_including_a_floats_split_gap() {
    let placement = Placement {
        panes: vec![
            ("tile".into(), b(0.0, 0.0, 800.0, 600.0)),
            ("a".into(), b(200.0, 100.0, 190.0, 300.0)),
            ("b".into(), b(400.0, 100.0, 190.0, 300.0)),
        ],
        floats: vec![Float {
            layer: "card".into(),
            bounds: b(200.0, 100.0, 390.0, 300.0),
            wire_bounds: [0.0; 4],
            blocks: vec!["a".into(), "b".into()],
        }],
        ..Placement::default()
    };
    let shelf = crate::float_shelf::FloatShelf::default();
    let hover = |x, y| {
        surface_at(&placement, &placement.panes, point(px(x), px(y)), &shelf, None).map(|(surface, _)| surface.key())
    };
    assert_eq!(hover(50.0, 300.0), Some("tile"));
    assert_eq!(hover(310.0, 300.0), Some("card"));
    assert_eq!(hover(395.0, 300.0), Some("card"));
    assert_eq!(hover(900.0, 300.0), None);
}
