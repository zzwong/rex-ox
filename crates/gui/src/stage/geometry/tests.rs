//! Geometry regressions for the stage's grid, clipping, and hit calculations.

use std::time::{Duration, Instant};

use gpui_kit::{AppContext, Bounds, point, px, size};

use super::{
    FONT_FAMILY, GAP, GAP_COMPACT, GridView, MIN_PANE_COLS, MIN_PANE_ROWS, PaddingPaper, Paper, badge_corner,
    badge_origin, divider_at_for_placement, fallbacks_for, padding_regions, pane_area_insets, progress_track,
    usable_family,
};
use crate::{
    float_resize::float_drawn_bounds,
    float_shelf::{Slot, Target},
    header::{HEADER, float_header_inset},
    motion::Style,
    settings::{PanePaddingColor, PaneStyle, TerminalAnchoring, ToolbarLayout},
    split::{Divider, Float, Placement},
    stage::{
        program_header_bg,
        tests::{box_at, drag_narrower, edge_row, mouse_term, painted_view, preview_workspace, test_metrics},
    },
    term::{Frame, RowPaint, Term},
    workspace::tests::{
        feed_test_terminal, install_test_mirror, replace_test_terminal_stream, show_test_snapshot,
        test_terminal_registration, test_terminal_snapshot, with_test_workspace,
    },
};

#[test]
fn tab_fade_skips_only_invisible_snappy_frames_after_the_slide() {
    let name = "tab_fade_skips_only_invisible_snappy_frames_after_the_slide";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let start = Instant::now();
                for (style, floating) in
                    [(Style::Snappy, false), (Style::Natural, false), (Style::Off, false), (Style::Snappy, true)]
                {
                    ws.motion = style;
                    ws.surface.placement.floats.clear();
                    if floating {
                        ws.surface.placement.floats.push(Float {
                            layer: "layer".into(),
                            bounds: box_at(0.0, 0.0, 240.0, 120.0),
                            wire_bounds: [0.0; 4],
                            blocks: vec!["pane".into()],
                        });
                    }
                    for hz in [60, 120, 144] {
                        ws.surface.tab_shift.snap(super::TAB_SLIDE);
                        ws.surface.tab_shift.set(0.0);
                        ws.surface.tab_fade.snap(super::TAB_FADE_FROM);
                        ws.surface.tab_fade.set(1.0);
                        let mut reference = ws.surface.tab_fade;
                        let mut finished_early = false;
                        for frame in 0..hz {
                            let now = start + Duration::from_secs_f64(f64::from(frame) / f64::from(hz));
                            let opacity = reference.step(style, now);
                            ws.surface.tab_shift.step(style, now);
                            ws.step_tab_fade(now);
                            let slide_done = ws.surface.tab_shift.settled();
                            if ws.surface.tab_fade.settled() && !reference.settled() {
                                assert!(slide_done && 1.0 - opacity <= super::TAB_VEIL_CUTOFF);
                                assert_eq!(ws.surface.tab_fade.value(), 1.0);
                                finished_early = true;
                            } else {
                                assert_eq!(ws.surface.tab_fade.value(), opacity);
                                assert_eq!(ws.surface.tab_fade.settled(), reference.settled());
                            }
                            if let Some(float) = ws.surface.placement.floats.first() {
                                assert_eq!(ws.float_resize_enabled(float), slide_done && reference.settled());
                            }
                        }
                        assert_eq!(finished_early, style == Style::Snappy && !floating, "{style:?}, {hz} Hz");
                    }
                }
            })
            .unwrap();
    });
}

#[test]
fn tab_fade_keeps_a_layout_after_the_slide_for_shelf_restores() {
    let name = "tab_fade_keeps_a_layout_after_the_slide_for_shelf_restores";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let now = Instant::now();
                ws.motion = Style::Snappy;
                ws.surface.tab_shift.snap(0.0);
                for (target, hidden) in [(Target::Layer("layer".into()), 0), (Target::Overflow, 2)] {
                    let slot = Slot { target, bounds: box_at(0.0, 0.0, 175.0, 30.0), hidden };
                    ws.surface.float_shelf.layout(None, vec![slot], ws.motion, now);
                    ws.surface.tab_fade.snap(0.9975);
                    ws.surface.tab_fade.set(1.0);
                    ws.step_tab_fade(now);
                    assert!(1.0 - ws.surface.tab_fade.value() <= super::TAB_VEIL_CUTOFF);
                    assert!(!ws.surface.tab_fade.settled());
                }
            })
            .unwrap();
    });
}

#[test]
fn color_emoji_precedes_the_default_symbol_fallback() {
    let fallback = fallbacks_for(&[]);
    assert_eq!(&fallback[..2], &["Noto Color Emoji", "Symbola"]);
}

#[test]
fn explicit_font_order_precedes_the_default_emoji_slot() {
    let fallback = fallbacks_for(&["Lab Mono".into(), "Symbola".into(), "Lab Mono".into(), "".into()]);
    assert_eq!(&fallback[..3], &["Lab Mono", "Symbola", "Noto Color Emoji"]);
    assert_eq!(fallback.iter().filter(|name| name.as_str() == "Symbola").count(), 1);
}

/// The mirror's painted text, a row per line.
fn frame_text(t: &Term) -> String {
    let rows = t.frame.rows.iter().map(|row| row.spans.iter().map(|s| s.text.as_str()).collect::<String>());
    rows.collect::<Vec<_>>().join("\n")
}

#[test]
fn drawing_and_previewing_keep_the_mirror_and_its_follower() {
    let name = "drawing_and_previewing_keep_the_mirror_and_its_follower";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        let draw = |cx: &mut gpui_kit::App| {
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        };
        cx.update_window(workspace.into(), |_, window, cx| {
            window.resize(size(px(960.), px(600.)));
            window.bounds_changed(cx);
        })
        .unwrap();
        let (registration, stamp) = workspace
            .update(cx, |ws, _, _| {
                show_test_snapshot(
                    ws,
                    serde_json::json!({"active_window_id": "w", "windows": [{
                        "window_id": "w", "focused_block_id": "b1", "layers": [{"layer_id": "base", "kind": "tiled",
                            "layout": {"block_id": "b1", "flavor": "com.superlogical.terminal.shell"}}],
                    }]}),
                );
                let snapshot = test_terminal_snapshot(20, 3, b"a line long enough to wrap\r\n$ ");
                replace_test_terminal_stream(ws, "b1", snapshot);
                feed_test_terminal(ws, "b1", b"marker");
                (test_terminal_registration(ws, "b1"), ws.terminals.get("b1").unwrap().view_stamp().unwrap())
            })
            .unwrap();
        draw(cx);
        let text = workspace
            .update(cx, |ws, _, _| {
                assert!(ws.surface.painted.iter().any(|(block, _)| block == "b1"), "the fixture draws its pane");
                let t = ws.terminals.get("b1").unwrap();
                assert!(stamp.same_screen_geometry(t.view_stamp().unwrap()), "draw keeps the mirror's identity");
                let text = frame_text(t);
                // Spans leave out blank cells.
                assert!(text.ends_with("$marker"), "{text:?}");
                text
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, _, _| {
                let t = ws.terminals.get("b1").unwrap();
                assert!(stamp.same_screen_geometry(t.view_stamp().unwrap()), "redraw keeps the mirror's identity");
                assert_eq!(frame_text(t), text, "another frame keeps the mirror's text");
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                let m = test_metrics(8.0, 20.0);
                ws.surface.metrics = Some(m.clone());
                let narrower = drag_narrower(ws, &m, Instant::now());
                assert!(narrower.projected, "the narrower pane draws a preview");
                let t = ws.terminals.get("b1").unwrap();
                assert!(t.resize_preview.term().is_some_and(|p| p.frame.cols < 20));
                assert!(t.pane.ready());
                assert_eq!(t.frame.cols, 20, "the preview reflows a copy, never the mirror");
                assert!(stamp.same_screen_geometry(t.view_stamp().unwrap()), "preview keeps the mirror's identity");
                assert_eq!(frame_text(t), text);
                assert_eq!(test_terminal_registration(ws, "b1"), registration);
            })
            .unwrap();
    });
}

#[test]
fn a_new_open_still_clears_find_copy_and_painted_pins() {
    let name = "a_new_open_still_clears_find_copy_and_painted_pins";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                show_test_snapshot(ws, crate::stage::tests::preview_view());
                let snapshot = test_terminal_snapshot(20, 3, b"needle needle\r\n$ ");
                replace_test_terminal_stream(ws, "b1", snapshot.clone());
                let m = test_metrics(8.0, 20.0);
                ws.surface.metrics = Some(m.clone());
                ws.surface.painted = vec![("b1".into(), box_at(0.0, 0.0, 220.0, 140.0))];
                ws.update_painted_grids(&m, box_at(0.0, 0.0, 2000.0, 2000.0), 1.0, Instant::now());
                assert!(ws.surface.painted_grids.contains_key("b1"));

                ws.command_on("b1", crate::workspace::Command::CopyMode, window, cx);
                let pane = &ws.terminals.get("b1").unwrap().pane;
                ws.surface.copy.as_mut().unwrap().search_for("needle", false, pane);
                assert!(ws.surface.copy.as_ref().unwrap().hits().is_some());
                ws.surface.last_find = "needle".into();
                ws.open_find(window, cx);
                assert_eq!(ws.surface.find.as_ref().unwrap().total, 2);

                replace_test_terminal_stream(ws, "b1", snapshot);
                assert!(!ws.surface.painted_grids.contains_key("b1"), "a new snapshot unpins the painted grid");
                let f = ws.surface.find.as_ref().unwrap();
                assert!(f.hits.is_empty() && f.total == 0, "Find lets go of the old grid");
                assert!(ws.surface.copy.as_ref().unwrap().hits().is_none(), "copy mode lets go of the old grid");
                assert!(ws.terminals.get("b1").unwrap().pane.ready());
            })
            .unwrap();
    });
}

#[test]
fn fractional_hit_inverts_translation_inside_only_the_painted_clip() {
    let origin = point(px(10.0), px(20.0));
    let view = GridView {
        origin,
        clip: Bounds { origin, size: size(px(50.0), px(60.0)) },
        cell_w: px(10.0),
        line_h: px(20.0),
        painted_cell_px: (10, 20),
        fraction: 0.25,
        stamp: None,
        link_view: None,
        projected: false,
    };
    let edge = point(px(21.0), px(79.0));
    let cell = view.fractional_cell(edge).unwrap();
    assert_eq!((cell.x, cell.y), (1, 3));
    let (rebased, advance) = view.selection_point(cell, 3);
    assert_eq!((rebased.x, rebased.y, advance), (1, 2, 1));
    assert_eq!(view.cell(edge, false).y, 2);
    assert_eq!(view.cell(point(px(21.0), px(83.0)), false).y, 3);
    assert!(view.fractional_cell(point(px(21.0), px(80.0))).is_none());
    assert!(view.fractional_cell(point(px(21.0), px(19.0))).is_none());
    assert!(view.fractional_cell(point(px(60.0), px(79.0))).is_none());
}

#[test]
fn pixel_mouse_reports_distinguish_positions_within_a_cell() {
    use ghostty_vt::{
        key::Mods,
        mouse::{Action, Button},
    };
    let mut term = mouse_term(b"\x1b[?1003h\x1b[?1016h");
    let view = GridView { origin: point(px(320.0), px(40.0)), ..painted_view(&mut term) };
    let mut report = |action, button, x, y| {
        let hit = view.report_hit(point(px(x), px(y))).unwrap();
        term.pane.encode_mouse_hit(action, button, Mods::empty(), button.is_some(), hit)
    };
    assert_eq!(report(Action::Press, Some(Button::Left), 320.0, 40.0), b"\x1b[<0;0;0M");
    assert_eq!(report(Action::Press, Some(Button::Left), 339.0, 70.0), b"\x1b[<0;19;30M");
    assert_eq!(report(Action::Press, Some(Button::Left), 340.0, 70.0), b"\x1b[<0;20;30M");
    assert_eq!(report(Action::Motion, None, 339.0, 70.0), b"\x1b[<35;19;30M");
    assert_eq!(report(Action::Motion, None, 340.0, 70.0), b"\x1b[<35;20;30M");
    assert_eq!(report(Action::Press, Some(Button::Four), 340.0, 70.0), b"\x1b[<64;20;30M");
    assert_eq!(report(Action::Release, Some(Button::Left), 479.0, 99.0), b"\x1b[<0;159;59m");
    assert_eq!(report(Action::Release, Some(Button::Left), 510.0, 120.0), b"\x1b[<0;159;59m");
}

#[test]
fn mouse_reports_use_the_size_of_the_live_grid_at_fractional_scale() {
    use ghostty_vt::{
        key::Mods,
        mouse::{Action, Button},
    };
    let mut term = mouse_term(b"\x1b[?1000h\x1b[?1016h");
    let view = GridView {
        origin: point(px(320.0), px(40.0)),
        cell_w: px(10.5),
        line_h: px(24.25),
        painted_cell_px: (13, 30),
        ..painted_view(&mut term)
    };
    let click = |term: &mut super::Term, x| {
        let hit = view.report_hit(point(px(x), px(76.375))).unwrap();
        term.pane.encode_mouse_hit(Action::Press, Some(Button::Left), Mods::empty(), true, hit)
    };
    assert_eq!(click(&mut term, 346.25), b"\x1b[<0;20;30M");
    term.pane.feed_local(b"\x1b[?1016l\x1b[?1006h");
    assert_eq!(click(&mut term, 341.25), b"\x1b[<0;3;2M");
    assert_eq!(click(&mut term, 351.49997), b"\x1b[<0;3;2M");
    assert_eq!(click(&mut term, 351.5), b"\x1b[<0;4;2M");
}

#[test]
fn a_stale_fractional_hit_cannot_select_or_resolve_a_rewritten_cell() {
    let mut term = mouse_term(b"one\r\ntwo\r\nthree\r\nfour");
    term.smooth_scroll(0.25);
    let view = painted_view(&mut term);
    assert!(view.fraction > 0.0);
    let at = point(px(19.0), px(50.0));
    assert!(view.hit_cell(&term, at).is_some());
    term.pane.feed_local(b"\rreplacement link");
    term.after_output();
    assert_eq!(view.stamp, term.view_stamp());
    assert!(view.hit_cell(&term, at).is_none());
    let view = painted_view(&mut term);
    term.pane.scroll(1);
    assert!(view.hit_cell(&term, at).is_none());
}

#[test]
fn a_projected_view_names_no_cell() {
    let mut term = mouse_term(b"one\r\ntwo\r\nthree");
    let view = GridView { projected: true, ..painted_view(&mut term) };
    let at = point(px(19.0), px(10.0));
    assert!(painted_view(&mut term).hit_cell(&term, at).is_some());
    assert!(view.hit_cell(&term, at).is_none());
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(view.fractional_cell(at).is_none());
    assert!(view.report_hit(at).is_none());
}

#[test]
fn ten_resize_previews_rebuild_within_four_frames_in_priority_order() {
    use crate::resize_preview::REBUILDS_PER_FRAME;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "ten_resize_previews_rebuild_within_four_frames_in_priority_order",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let blocks: Vec<_> = (2..=10).chain([1]).map(|n| format!("b{n}")).collect();
                    let mut view = crate::stage::tests::preview_view();
                    view["windows"][0]["layers"][0]["blocks"] = serde_json::json!(
                        blocks
                            .iter()
                            .map(|block| serde_json::json!({
                                "block_id": block, "flavor": "com.superlogical.terminal.shell"
                            }))
                            .collect::<Vec<_>>()
                    );
                    let m = crate::stage::tests::preview_workspace_with_view(
                        ws,
                        b"one two three four five six seven eight nine ten\r\n$ ",
                        view,
                    );
                    for block in &blocks {
                        install_test_mirror(ws, block, mouse_term(b"one two three four five six\r\n$ ").pane);
                    }
                    let now = Instant::now();
                    let clip = box_at(0.0, 0.0, 2000.0, 2000.0);
                    for width in [240.0, 224.0] {
                        ws.surface.painted = blocks
                            .iter()
                            .enumerate()
                            .map(|(i, block)| (block.clone(), box_at(0.0, i as f32 * 140.0, width, 140.0)))
                            .collect();
                        // A fresh episode can copy only one mirror per frame.
                        for _ in &blocks {
                            ws.update_painted_grids(&m, clip, 1.0, now);
                        }
                    }
                    let preview_cols = |ws: &crate::workspace::Workspace, block: &str| {
                        ws.terminals.get(block).unwrap().resize_preview.term().unwrap().frame.cols
                    };
                    let old = preview_cols(ws, "b1");
                    let targets: Vec<_> = ws
                        .surface
                        .painted
                        .iter_mut()
                        .enumerate()
                        .map(|(i, (_, r))| {
                            let distance = if i == 9 { 1 } else { i + 2 };
                            r.size.width -= m.cell_w * distance as f32;
                            old - distance as u16
                        })
                        .collect();
                    let priority = [9, 8, 7, 6, 5, 4, 3, 2, 1, 0];
                    let frames = blocks.len().div_ceil(REBUILDS_PER_FRAME);
                    assert_eq!(frames, 4);
                    for frame in 1..=frames {
                        let prepared = ws.update_painted_grids(&m, clip, 1.0, now);
                        let done = (frame * REBUILDS_PER_FRAME).min(blocks.len());
                        assert_eq!(prepared.again, done < blocks.len());
                        for (rank, &i) in priority.iter().enumerate() {
                            let block = &blocks[i];
                            assert!(ws.surface.painted_grids[block].projected);
                            assert_eq!(preview_cols(ws, block), if rank < done { targets[i] } else { old });
                            assert!(ws.surface.painted_grids[block].clip.right() <= ws.surface.painted[i].1.right());
                        }
                    }
                })
                .unwrap();
        },
    );
}

#[test]
fn with_the_setting_off_a_resized_pane_draws_its_mirror_as_before() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "with_the_setting_off_a_resized_pane_draws_its_mirror_as_before",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let m = preview_workspace(ws, b"a line long enough to wrap\r\n$ ");
                    let now = Instant::now();
                    let on = drag_narrower(ws, &m, now);
                    assert!(on.projected);
                    let preview = ws.terminals.get("b1").unwrap().resize_preview.term().unwrap();
                    assert_eq!(on.clip.size.width, px(8.0 * f32::from(preview.frame.cols)));
                    assert!(on.stamp.is_none() && on.link_view.is_none());

                    ws.settings.smooth_terminal_resizing = false;
                    let off = drag_narrower(ws, &m, now);
                    let t = ws.terminals.get("b1").unwrap();
                    assert!(!off.projected);
                    assert!(t.resize_preview.term().is_none(), "turning it off drops the preview");
                    // The view is the mirror's, as it is with no preview at all.
                    assert_eq!(off.origin, on.origin);
                    let mirror = Bounds { origin: off.origin, size: size(px(8.0 * 20.0), px(20.0 * 3.0)) };
                    assert_eq!(off.clip, mirror.intersect(&box_at(0.0, 0.0, 150.0, 140.0)));
                    assert_eq!(off.fraction, 0.0);
                    assert!(off.stamp.is_none(), "an aligned view keeps no stamp");
                    assert_eq!(off.link_view, t.frame_link_view());
                })
                .unwrap();
        },
    );
}

#[test]
fn the_pane_area_keeps_the_same_gap_on_every_edge_in_a_sidebar_layout() {
    for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
        let comfortable = pane_area_insets(layout, PaneStyle::Comfortable);
        assert_eq!(
            (comfortable.top, comfortable.right, comfortable.bottom, comfortable.left),
            (GAP, GAP, GAP, GAP),
            "{layout:?}"
        );
        let compact = pane_area_insets(layout, PaneStyle::Compact);
        assert_eq!(
            (compact.top, compact.right, compact.bottom, compact.left),
            (GAP_COMPACT, GAP_COMPACT, GAP_COMPACT, GAP_COMPACT),
            "{layout:?}"
        );
    }
    // Above and Below keep the top they had under their own bar.
    for layout in [ToolbarLayout::Above, ToolbarLayout::Below] {
        let comfortable = pane_area_insets(layout, PaneStyle::Comfortable);
        assert_eq!(
            (comfortable.top, comfortable.right, comfortable.bottom, comfortable.left),
            (2.0, GAP, GAP, GAP),
            "{layout:?}"
        );
        assert_eq!(pane_area_insets(layout, PaneStyle::Compact).top, 2.0, "{layout:?}");
    }
}

fn sampled_paper(paper: &PaddingPaper, x: f32, y: f32) -> Paper {
    match paper {
        PaddingPaper::Solid(c) => *c,
        PaddingPaper::Regions(parts) => {
            let p = point(px(x), px(y));
            let mut hits = parts.iter().filter(|(r, _)| r.contains(&p));
            let (_, color) = hits.next().expect("every point inside the pane has paper");
            assert!(hits.next().is_none(), "disjoint paper at {p:?}");
            *color
        }
    }
}

#[test]
fn padding_projects_edge_runs_and_coalesces_equal_side_samples() {
    let pane = box_at(0.0, 0.0, 52.5, 59.5);
    let content = box_at(0.0, 8.0, 52.5, 51.5);
    let origin = point(px(7.0), px(12.0));
    let cell = size(px(10.0), px(12.0));
    let f = Frame {
        bg: 1,
        cols: 3,
        rows: vec![edge_row(&[(0, 1, 2), (2, 1, 3)]), edge_row(&[(0, 1, 2)]), edge_row(&[(1, 2, 4)])],
        ..Frame::default()
    };
    let painted =
        padding_regions(pane, content, (origin, cell, 0.0), Some(&f), PanePaddingColor::Always, 0, Paper::Cell(9));
    for (x, y, color) in [
        (1.0, 1.0, 9),
        (0.5, 8.5, 2),
        (18.0, 8.5, 1),
        (51.0, 8.5, 3),
        (1.0, 24.5, 2),
        (50.0, 24.5, 1),
        (1.0, 40.5, 1),
        (50.0, 40.5, 4),
        (1.0, 58.5, 1),
        (18.0, 58.5, 4),
        (52.0, 58.5, 4),
        (8.0, 13.0, 1),
    ] {
        assert_eq!(sampled_paper(&painted, x, y).rgb(), color, "at {x},{y}");
    }
    let PaddingPaper::Regions(parts) = painted else { panic!("the pane has distinct papers") };
    assert!(parts.contains(&(box_at(0.0, 12.0, 7.0, 24.0), Paper::Cell(2))));
    let off =
        padding_regions(pane, content, (origin, cell, 0.0), Some(&f), PanePaddingColor::Off, 0, Paper::Surface(0));
    assert_eq!(sampled_paper(&off, 51.0, 8.5), Paper::Surface(0));
    assert_eq!(sampled_paper(&off, 8.0, 13.0), Paper::Surface(f.bg));
}

#[test]
fn automatic_padding_extends_only_whole_rows_above_and_below() {
    let pane = box_at(0.0, 0.0, 50.0, 60.0);
    let grid = (point(px(10.0), px(10.0)), size(px(10.0), px(20.0)), 0.0);
    let paper = |last: &[(u16, u16, u32)], mode| {
        let f =
            Frame { bg: 1, cols: 3, rows: vec![edge_row(&[(0, 1, 2), (1, 2, 3)]), edge_row(last)], ..Frame::default() };
        let painted = padding_regions(pane, pane, grid, Some(&f), mode, 0, Paper::Surface(0));
        [(15.0, 5.0), (25.0, 5.0), (5.0, 40.0), (15.0, 55.0), (25.0, 55.0)]
            .map(|(x, y)| sampled_paper(&painted, x, y).rgb())
    };
    let cursor = [(1, 1, 7)];
    assert_eq!(paper(&cursor, PanePaddingColor::Automatic), [2, 3, 1, 1, 1]);
    assert_eq!(paper(&cursor, PanePaddingColor::Always), [2, 3, 1, 1, 7]);
    let selected = [(0, 2, 8)];
    assert_eq!(paper(&selected, PanePaddingColor::Automatic), [2, 3, 8, 1, 1]);
    let whole = [(0, 1, 5), (1, 2, 6)];
    assert_eq!(paper(&whole, PanePaddingColor::Automatic), [2, 3, 5, 5, 6]);
}

#[test]
fn fractional_padding_follows_the_visible_rows_without_moving_chrome() {
    let pane = box_at(0.0, 0.0, 40.0, 70.0);
    let content = box_at(0.0, 8.0, 40.0, 62.0);
    let grid = (point(px(10.0), px(15.0)), size(px(10.0), px(20.0)), 0.25);
    let frame = Frame {
        bg: 1,
        cols: 2,
        rows: vec![edge_row(&[(0, 2, 2)]), edge_row(&[(0, 2, 3)])],
        edge: Some(edge_row(&[(0, 1, 4), (1, 1, 5)])),
        ..Frame::default()
    };
    let painted = padding_regions(pane, content, grid, Some(&frame), PanePaddingColor::Always, 0, Paper::Cell(9));
    for (x, y, rgb) in [
        (3.0, 5.0, 9),  // header
        (3.0, 12.0, 2), // top margin
        (3.0, 29.0, 2),
        (3.0, 31.0, 3), // next row begins at 30, not 35
        (3.0, 49.0, 3),
        (3.0, 51.0, 4),
        (37.0, 51.0, 5),
        (3.0, 56.0, 4), // bottom margin samples the trailing row
        (37.0, 56.0, 5),
        (15.0, 52.0, 1), // grid clipping does not move
    ] {
        assert_eq!(sampled_paper(&painted, x, y).rgb(), rgb, "at {x},{y}");
    }
}

#[test]
fn explicit_padding_and_header_paper_use_grid_alpha_even_when_rgb_matches_default() {
    let bg = 0xffedac;
    let frame = Frame { bg, cols: 2, rows: vec![edge_row(&[(0, 2, bg)]), edge_row(&[])], ..Frame::default() };
    let pane = box_at(0.0, 0.0, 40.0, 60.0);
    let content = box_at(0.0, 10.0, 40.0, 50.0);
    let grid = (point(px(10.0), px(20.0)), size(px(10.0), px(12.0)), 0.0);
    let header = program_header_bg(Some(&frame), PanePaddingColor::Always, true).unwrap();
    let paper = padding_regions(pane, content, grid, Some(&frame), PanePaddingColor::Always, bg, header);
    let grid_ink = Paper::Cell(bg).fill(0x112233, 0.2, 1.0);
    let fill_at = |x, y| sampled_paper(&paper, x, y).fill(0x112233, 0.2, 0.65);
    assert_eq!(grid_ink.a, 1.0);
    for (x, y) in [(20.0, 5.0), (20.0, 15.0), (5.0, 25.0), (35.0, 25.0)] {
        assert_eq!(fill_at(x, y), grid_ink);
    }
    for (x, y) in [(20.0, 25.0), (5.0, 37.0), (20.0, 55.0)] {
        assert_eq!(fill_at(x, y).a, 0.65);
    }
    let mut frame = frame;
    frame.rows[0] = edge_row(&[(0, 1, bg)]);
    let header = program_header_bg(Some(&frame), PanePaddingColor::Always, true).unwrap();
    assert_eq!(header.opacity(0.65), 0.65);
}

#[test]
fn paper_is_clipped_to_the_pane_and_uses_either_text_origin() {
    let m = test_metrics(10.0, 12.0);
    let pane = box_at(0.0, 0.0, 55.5, 53.5);
    let (cols, rows) = m.grid_for(pane, 0.0);
    let f = Frame { cols, rows: vec![RowPaint::default(); usize::from(rows)], bg: 1, ..Frame::default() };
    let cell = size(m.cell_w, m.line_h);
    for (anchor, y) in [(TerminalAnchoring::Top, 8.0), (TerminalAnchoring::Bottom, 9.5)] {
        let origin = super::text_origin(&m, pane, 0.0, anchor);
        assert_eq!(origin.y, px(y));
        let part =
            padding_regions(pane, pane, (origin, cell, 0.0), Some(&f), PanePaddingColor::Off, 0, Paper::Surface(0));
        assert_eq!(sampled_paper(&part, 12.0, y - 0.25), Paper::Surface(0));
        assert_eq!(sampled_paper(&part, 12.0, y + 0.25), Paper::Surface(1));
        assert_eq!(sampled_paper(&part, 45.25, y + 0.25), Paper::Surface(0));
    }
    // A transient grid from the previous layout can be bigger than its card.
    let narrow = box_at(0.0, 0.0, 25.0, 25.0);
    let part = padding_regions(
        narrow,
        pane,
        (point(px(5.0), px(0.0)), cell, 0.0),
        Some(&f),
        PanePaddingColor::Off,
        0,
        Paper::Surface(0),
    );
    let PaddingPaper::Regions(parts) = part else { panic!("different default and margin paper") };
    assert!(parts.iter().all(|(r, _)| r.intersect(&narrow) == *r));
    assert!(parts.contains(&(box_at(5.0, 0.0, 20.0, 25.0), Paper::Surface(1))));
}

#[test]
fn progress_track_clamps_to_the_gutter_or_hides_without_two_pixels() {
    let pane = box_at(20.0, 40.0, 100.0, 80.0);
    for inset in [0.0, HEADER] {
        let top = 40.0 + inset;
        assert!(progress_track(pane, inset, px(top)).is_none());
        assert!(progress_track(pane, inset, px(top + 1.99)).is_none());
        assert_eq!(progress_track(pane, inset, px(top + 2.0)), Some(box_at(30.0, top, 80.0, 2.0)));
        let preferred = if inset > 0.0 { 2.0 } else { 3.0 };
        assert_eq!(progress_track(pane, inset, px(top + 8.0)), Some(box_at(30.0, top + preferred, 80.0, 2.0)));
    }
    assert!(progress_track(box_at(20.0, 40.0, 20.0, 80.0), 0.0, px(50.0)).is_none());
    let short = box_at(20.0, 40.0, 100.0, 3.0);
    assert_eq!(progress_track(short, 0.0, px(100.0)), Some(box_at(30.0, 41.0, 80.0, 2.0)));
}

#[::core::prelude::v1::test]
fn usable_family_replaces_a_missing_font_with_an_installed_monospace() {
    let installed: Vec<String> = ["Adwaita Sans", "DejaVu Sans Mono", "jetbrains mono"].map(String::from).into();
    assert_eq!(usable_family(&installed, "DejaVu Sans Mono"), "DejaVu Sans Mono");
    assert_eq!(usable_family(&installed, "SF Mono"), FONT_FAMILY);
    let no_jetbrains: Vec<String> = ["Adwaita Sans", "Liberation Mono", "DejaVu Sans Mono"].map(String::from).into();
    assert_eq!(usable_family(&no_jetbrains, "SF Mono"), "DejaVu Sans Mono");
    assert_eq!(usable_family(&["Adwaita Sans".to_owned()], "SF Mono"), "SF Mono");
}

#[::core::prelude::v1::test]
fn default_terminal_font_prefers_the_installed_nerd_font_over_generic_mono() {
    let installed = ["Adwaita Sans", "DejaVu Sans Mono", "JetBrainsMono Nerd Font"].map(String::from);
    assert_eq!(usable_family(&installed, FONT_FAMILY), "JetBrainsMono Nerd Font");
    assert_eq!(usable_family(&installed, "DejaVu Sans Mono"), "DejaVu Sans Mono");
}

/// Copy mode's badge keeps to the bottom right unless the cursor is
/// there, when it moves to the top right so it covers no text the cursor
/// is on.
#[::core::prelude::v1::test]
fn the_copy_badge_moves_off_the_cursor() {
    use super::BadgeCorner;

    let pane = Bounds { origin: point(px(40.0), px(20.0)), size: size(px(800.0), px(600.0)) };
    let side = size(px(80.0), px(20.0));
    let cell = |x: f32, y: f32| Bounds { origin: point(px(x), px(y)), size: size(px(8.0), px(18.0)) };
    // Bottom and top right, 10 px in from the pane's edges.
    let bottom = point(px(40.0 + 800.0 - 10.0 - 80.0), px(20.0 + 600.0 - 10.0 - 20.0));
    let top = point(px(40.0 + 800.0 - 10.0 - 80.0), px(20.0 + 24.0 + 10.0));

    assert_eq!(badge_corner(pane, side, None), BadgeCorner::BottomRight);
    assert_eq!(badge_origin(pane, side, 24.0, None, None), bottom);
    // A cursor anywhere else in the pane leaves the badge where it is.
    assert_eq!(badge_origin(pane, side, 24.0, None, Some(cell(44.0, 24.0))), bottom);
    assert_eq!(badge_origin(pane, side, 24.0, None, Some(cell(400.0, 500.0))), bottom);
    // Under the badge, it goes to the top right, below the pane's header.
    let under = cell(40.0 + 800.0 - 10.0 - 8.0, 20.0 + 600.0 - 10.0 - 18.0);
    assert_eq!(badge_corner(pane, side, Some(under)), BadgeCorner::TopRight);
    assert_eq!(badge_origin(pane, side, 24.0, None, Some(under)), top);
    // A cell touching the badge's edge counts as under it.
    let touching = Bounds { origin: point(bottom.x, bottom.y - px(9.0)), size: size(px(8.0), px(18.0)) };
    assert_eq!(badge_corner(pane, side, Some(touching)), BadgeCorner::TopRight);
    // With the find bar up at the top right, the badge starts below it.
    for height in [crate::chrome::FIND_BAR_H, 80.0] {
        let bar = crate::chrome::FIND_INSET + height + 8.0;
        assert_eq!(badge_origin(pane, side, 24.0, Some(px(height)), Some(under)), point(top.x, top.y + px(bar)));
        assert_eq!(
            badge_origin(pane, side, 24.0, Some(px(height)), None),
            bottom,
            "a corner of its own needs no room made"
        );
    }
}

#[::core::prelude::v1::test]
fn can_split_allows_roomy_panes_and_rejects_tiny_ones() {
    let m = test_metrics(8.4, 18.0);
    let wide_enough_for_24x8 =
        Bounds { origin: point(px(0.0), px(0.0)), size: size(px(24.0 * 8.4 + 20.0), px(8.0 * 18.0 + 16.0)) };
    assert!(m.can_split(wide_enough_for_24x8, 0.0, 0.0, false, GAP));
    assert!(m.can_split(wide_enough_for_24x8, 0.0, 0.0, true, GAP));

    let eleven_by_three =
        Bounds { origin: point(px(0.0), px(0.0)), size: size(px(11.0 * 8.4 + 20.0), px(3.0 * 18.0 + 16.0)) };
    assert!(!m.can_split(eleven_by_three, 0.0, 0.0, false, GAP));
    assert!(!m.can_split(eleven_by_three, 0.0, 0.0, true, GAP));
}

#[::core::prelude::v1::test]
fn can_split_accounts_for_headers_and_axis_independence() {
    let m = test_metrics(8.4, 18.0);
    // Vertical split of a float: top half pays HEADER, bottom pays 0.
    // At 196px height, usable = 188 -> 94/94 -> top has 94 - 28 - 16 = 50px (2 rows < 3).
    let short_float = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(300.0), px(196.0)) };
    assert!(!m.can_split(short_float, HEADER, 0.0, true, GAP));
    // At 208px height, usable = 200 -> 100/100 -> top has 100 - 28 - 16 = 56px (3 rows >= 3).
    let tall_float = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(300.0), px(208.0)) };
    assert!(m.can_split(tall_float, HEADER, 0.0, true, GAP));
    // Tiled panes with always-shown headers pay HEADER in both halves.
    let tall_tiled = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(300.0), px(236.0)) };
    assert!(m.can_split(tall_tiled, HEADER, HEADER, true, GAP));
    let squat_tiled = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(300.0), px(200.0)) };
    assert!(m.can_split(squat_tiled, 0.0, 0.0, true, GAP));
    assert!(!m.can_split(squat_tiled, HEADER, HEADER, true, GAP));
    // Side by side, both halves keep the header and its rows.
    let short_wide = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(400.0), px(60.0)) };
    assert!(m.can_split(short_wide, 0.0, 0.0, false, GAP));
    assert!(!m.can_split(short_wide, HEADER, HEADER, false, GAP));

    // Wide-but-short pane can split horizontally, not vertically.
    let wide_short = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(360.0), px(52.0)) };
    assert!(m.can_split(wide_short, 0.0, 0.0, false, GAP));
    assert!(!m.can_split(wide_short, 0.0, 0.0, true, GAP));

    // Narrow-but-tall pane can split vertically, not horizontally.
    let narrow_tall = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(72.0), px(196.0)) };
    assert!(!m.can_split(narrow_tall, 0.0, 0.0, false, GAP));
    assert!(m.can_split(narrow_tall, 0.0, 0.0, true, GAP));

    // Zero-cell perpendicular dimension still blocks splitting.
    let too_thin = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(24.0), px(196.0)) };
    assert!(!m.can_split(too_thin, 0.0, 0.0, true, GAP));
}

#[::core::prelude::v1::test]
fn min_pane_size_scales_with_cell_metrics() {
    let small = test_metrics(8.0, 16.0);
    let large = test_metrics(12.0, 24.0);
    let (sw, sh) = small.min_pane_size(0.0);
    let (lw, lh) = large.min_pane_size(0.0);
    assert_eq!((sw, sh), (f32::from(MIN_PANE_COLS) * 8.0 + 20.0, f32::from(MIN_PANE_ROWS) * 16.0 + 16.0));
    assert_eq!((lw, lh), (f32::from(MIN_PANE_COLS) * 12.0 + 20.0, f32::from(MIN_PANE_ROWS) * 24.0 + 16.0));
    assert_eq!(small.min_pane_size(HEADER).1, sh + HEADER);
}

#[::core::prelude::v1::test]
fn float_header_inset_applies_only_to_floating_panes() {
    let bounds = Bounds { origin: point(px(100.0), px(120.0)), size: size(px(400.0), px(300.0)) };
    let placement = Placement {
        panes: vec![("tiled".into(), bounds), ("floated".into(), bounds)],
        dividers: Vec::new(),
        floats: vec![Float { layer: "l1".into(), bounds, wire_bounds: [0.0; 4], blocks: vec!["floated".into()] }],
    };
    assert_eq!(float_header_inset(&placement, "tiled", bounds), 0.0);
    assert_eq!(float_header_inset(&placement, "floated", bounds), HEADER);

    let shifted_down = Bounds { origin: bounds.origin + point(px(0.0), px(10.0)), ..bounds };
    assert_eq!(float_header_inset(&placement, "floated", shifted_down), HEADER - 10.0);
}

#[::core::prelude::v1::test]
fn float_occludes_tiled_divider_behind_it_while_keeping_internal_divider() {
    let top = Bounds { origin: point(px(120.0), px(100.0)), size: size(px(300.0), px(120.0)) };
    let bottom = Bounds { origin: point(px(120.0), px(228.0)), size: size(px(300.0), px(120.0)) };
    let float_outer = Bounds { origin: point(px(120.0), px(100.0)), size: size(px(300.0), px(248.0)) };
    let tiled_div = Divider {
        layer: "tiled".into(),
        bounds: Bounds { origin: point(px(380.0), px(40.0)), size: size(px(8.0), px(500.0)) },
        direction: "horizontal",
        before: "t1".into(),
        after: "t2".into(),
        start: 0.0,
        len: 800.0,
        ratio: 380.0 / 792.0,
    };
    let internal_div = Divider {
        layer: "float".into(),
        bounds: Bounds { origin: point(px(120.0), px(220.0)), size: size(px(300.0), px(8.0)) },
        direction: "vertical",
        before: "f_top".into(),
        after: "f_bot".into(),
        start: 100.0,
        len: 248.0,
        ratio: 0.5,
    };
    let placement = Placement {
        panes: vec![
            ("t1".into(), Bounds { origin: point(px(0.0), px(40.0)), size: size(px(380.0), px(500.0)) }),
            ("t2".into(), Bounds { origin: point(px(388.0), px(40.0)), size: size(px(380.0), px(500.0)) }),
            ("f_top".into(), top),
            ("f_bot".into(), bottom),
        ],
        dividers: vec![tiled_div, internal_div],
        floats: vec![Float {
            layer: "l1".into(),
            bounds: float_outer,
            wire_bounds: [0.0; 4],
            blocks: vec!["f_top".into(), "f_bot".into()],
        }],
    };

    let shelf = crate::float_shelf::FloatShelf::default();
    let divider = |x, y| divider_at_for_placement(&placement, &[], point(px(x), px(y)), &shelf, |_| true);
    // Clicking a tiled divider inside the float's header (close/dock strip) or body is ignored.
    assert_eq!(divider(384.0, 112.0), None);
    assert_eq!(divider(384.0, 160.0), None);
    // Outside the float, the tiled divider still hits.
    assert_eq!(divider(384.0, 60.0).map(|d| d.before.as_str()), Some("t1"));
    // An internal divider inside the float's split still hits outside the corner grip.
    assert_eq!(divider(220.0, 224.0).map(|d| d.before.as_str()), Some("f_top"));
    // Corner grip wins over internal dividers near bottom-right.
    assert_eq!(divider(415.0, 343.0), None);
}

#[::core::prelude::v1::test]
fn float_drawn_bounds_unions_split_panes_in_layer() {
    let top = Bounds { origin: point(px(100.0), px(80.0)), size: size(px(300.0), px(100.0)) };
    let bottom = Bounds { origin: point(px(100.0), px(188.0)), size: size(px(300.0), px(120.0)) };
    let f = Float { layer: "l1".into(), bounds: top, wire_bounds: [0.0; 4], blocks: vec!["a".into(), "b".into()] };
    let drawn = vec![("a".into(), top), ("b".into(), bottom)];
    let union = float_drawn_bounds(&f, &drawn, point(px(0.0), px(0.0)));
    assert_eq!(union, Bounds { origin: point(px(100.0), px(80.0)), size: size(px(300.0), px(228.0)) });
}

#[::core::prelude::v1::test]
fn scaled_line_height_adjusts_and_clamps() {
    let base = super::scaled_line_height(18.0, 14.0, 0);
    assert_eq!(base, 20.0);
    assert_eq!(super::scaled_line_height(18.0, 14.0, 20), 24.0);
    assert_eq!(super::scaled_line_height(18.0, 14.0, -25), 15.0);
    assert_eq!(super::scaled_line_height(18.0, 14.0, -90), 15.0);
    assert_eq!(super::scaled_line_height(18.0, 14.0, 100), 40.0);
}

#[::core::prelude::v1::test]
fn character_spacing_scales_the_cell() {
    use crate::settings::CharacterSpacingUnit::{Percent, Pixels};
    assert_eq!(super::spaced_cell(10.0, 0, Percent), 10.0);
    assert_eq!(super::spaced_cell(10.0, 20, Percent), 12.0);
    assert_eq!(super::spaced_cell(10.0, -90, Percent), 5.0);
    assert_eq!(super::spaced_cell(10.0, 100, Percent), 20.0);
    assert_eq!(super::spaced_cell(10.0, -5, Pixels), 5.0);
    assert_eq!(super::spaced_cell(10.0, 20, Pixels), 30.0);
}

#[::core::prelude::v1::test]
fn bottom_anchoring_moves_text_down_by_the_spare_part_of_a_row() {
    use crate::settings::TerminalAnchoring;

    let m = test_metrics(8.4, 20.0);
    let b = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(300.0), px(110.0)) };
    let rows = m.grid_for(b, 0.0).1;
    let spare = (b.size.height.as_f32() - 2.0 * m.pad_y - f32::from(rows) * m.line_h.as_f32()).max(0.0);
    assert!(spare > 0.0, "the case needs a partial row");

    let top = super::text_origin(&m, b, 0.0, TerminalAnchoring::Top);
    let bottom = super::text_origin(&m, b, 0.0, TerminalAnchoring::Bottom);
    assert_eq!(top, super::content_origin_for(&m, b, 0.0));
    assert_eq!(bottom, super::content_origin_for(&m, b, 0.0) + point(px(0.0), px(spare)));
    assert_eq!((bottom.y - top.y).as_f32(), spare);
}

#[::core::prelude::v1::test]
fn preedit_stays_on_the_cursor_row_and_inside_the_pane() {
    use super::preedit_bounds;

    let pane = Bounds { origin: point(px(10.0), px(20.0)), size: size(px(100.0), px(80.0)) };
    let h = px(18.0);
    let at = point(px(30.0), px(50.0));
    assert_eq!(preedit_bounds(at, pane, px(32.0), h), Bounds { origin: at, size: size(px(32.0), h) });
    let at = point(px(100.0), px(50.0));
    let near_edge = preedit_bounds(at, pane, px(32.0), h);
    assert_eq!(near_edge.origin, point(px(78.0), px(50.0)));
    assert_eq!(near_edge.right(), pane.right());
    let too_wide = preedit_bounds(at, pane, px(150.0), h);
    assert_eq!(too_wide.origin, point(px(10.0), px(50.0)));
    assert_eq!(too_wide.size.width, pane.size.width);
}
