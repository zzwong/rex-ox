use gpui_kit::{Bounds, point, px, size};

use super::{
    FIND_ARROWS, FIND_BAR_H, FIND_INSET, FindDirection, IconName, TITLE_H, find_bar_origin, find_count,
    layout_for_width,
};

#[::core::prelude::v1::test]
fn the_counter_reads_the_match_and_how_many_there_are() {
    assert_eq!(find_count(false, 4, Some(0)), "4/4");
    assert_eq!(find_count(false, 4, Some(3)), "1/4");
    // A query with nothing found, and a search still catching up.
    assert_eq!(find_count(false, 0, None), "0/0");
    assert_eq!(find_count(false, 4, None), "0/4");
    // An empty field counts nothing, so the bar shows no counter.
    assert_eq!(find_count(true, 0, None), "");
}

#[::core::prelude::v1::test]
fn find_arrows_shortcuts_and_enter_agree_on_direction() {
    use gpui_kit::{Keystroke, Modifiers};

    use crate::chrome::tip_text;
    use crate::{
        keybind::Keymap,
        settings::default_shortcuts,
        workspace::{Command, shortcut},
    };

    let mut entries = default_shortcuts();
    for (id, key) in [("find.previous", "F7"), ("find.next", "F8")] {
        entries.iter_mut().find(|entry| entry.id == id).unwrap().custom_keys = Some(vec![key.into()]);
    }
    let keys = Keymap::new(&entries);
    let expected = [
        ("find-up", IconName::ChevronUp, "Find Previous", "f7", "F7", true, true),
        ("find-down", IconName::ChevronDown, "Find Next", "f8", "F8", false, false),
    ];
    for ((id, glyph, label, direction), (expected_id, expected_glyph, expected_label, key, hint, shift, older)) in
        FIND_ARROWS.into_iter().zip(expected)
    {
        assert_eq!((id, glyph, label), (expected_id, expected_glyph, expected_label));
        assert_eq!(direction.older(), older);
        assert_eq!(tip_text(label, &direction.command(), &keys), (expected_label.to_owned(), Some(hint.to_owned())));
        let press = Keystroke { key: key.into(), key_char: None, modifiers: Modifiers::default() };
        let Some(Command::FindNext(next)) = shortcut(&press, &keys) else {
            panic!("{key} did not resolve to a Find command");
        };
        assert_eq!(Command::FindNext(next), direction.command());
        assert_eq!(FindDirection::from_next(next), direction);
        assert_eq!(FindDirection::for_enter(shift), direction);
    }
}

#[::core::prelude::v1::test]
fn find_bar_top_clamp_reserves_only_top_chrome() {
    use crate::settings::ToolbarLayout;
    for layout in ToolbarLayout::ALL {
        let min_y = if layout.is_below() || layout.has_sidebar() { FIND_INSET } else { TITLE_H + 4.0 };
        assert_eq!(super::find_top_clamp(*layout), min_y);
        let pane = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(600.0), px(400.0)) };
        let bar = size(px(340.0), px(FIND_BAR_H));
        let pos = find_bar_origin(pane, 0.0, bar, None, pane.size, *layout);
        assert_eq!(pos.y, px(min_y));
    }
}

// The glob import of gpui_kit brings GPUI's own `test` attribute.
#[::core::prelude::v1::test]
fn find_bar_anchors_inside_the_searched_split() {
    let left = Bounds { origin: point(px(16.0), px(52.0)), size: size(px(500.0), px(700.0)) };
    let bar = size(px(340.0), px(FIND_BAR_H));
    let vp = size(px(1280.0), px(800.0));
    let pos = find_bar_origin(left, 0.0, bar, None, vp, crate::settings::ToolbarLayout::Above);
    assert_eq!(pos, point(px(516.0 - 340.0 - FIND_INSET), px(52.0 + FIND_INSET)));
    assert!(pos.x + bar.width <= left.right());
}

#[::core::prelude::v1::test]
fn find_bar_never_spills_from_narrow_rightmost_split() {
    let right = Bounds { origin: point(px(650.0), px(52.0)), size: size(px(150.0), px(700.0)) };
    let vp = size(px(808.0), px(800.0));
    let bar = layout_for_width(right.size.width.as_f32(), vp.width.as_f32(), 40.0).size;
    let pos = find_bar_origin(right, 0.0, bar, None, vp, crate::settings::ToolbarLayout::Above);
    assert!(bar.width <= right.size.width);
    assert!(pos.x >= right.origin.x);
    assert!(pos.x + bar.width <= right.right());
}

#[::core::prelude::v1::test]
fn find_bar_gives_the_query_and_controls_room_across_split_widths() {
    for (width, count, expected_width, expected_height, stacked, separate_count) in [
        (100.0, 36.0, 96.0, 80.0, true, true),
        (175.0, 36.0, 151.0, 60.0, true, false),
        (175.0, 62.0, 151.0, 80.0, true, true),
        (300.0, 62.0, 276.0, 38.0, false, false),
        (500.0, 62.0, 340.0, 38.0, false, false),
    ] {
        let bar = layout_for_width(width, 760.0, count);
        assert_eq!(bar.size, size(px(expected_width), px(expected_height)));
        assert_eq!((bar.stacked, bar.separate_count), (stacked, separate_count));
    }
}

#[::core::prelude::v1::test]
fn find_bar_reduces_its_margins_before_clipping_the_buttons() {
    for viewport in [100.0, 760.0] {
        let vp = size(px(viewport), px(520.0));
        let pane = Bounds { origin: point(px(viewport - 80.0), px(52.0)), size: size(px(80.0), px(460.0)) };
        let bar = layout_for_width(80.0, viewport, 36.0).size;
        let pos = find_bar_origin(pane, 0.0, bar, None, vp, crate::settings::ToolbarLayout::Above);
        assert!(bar.width >= px(96.0));
        assert!(pos.x >= px(0.0) && pos.x + bar.width <= vp.width);
    }
}

#[::core::prelude::v1::test]
fn find_bar_moves_off_a_hit_under_its_bottom_row() {
    let pane = Bounds { origin: point(px(652.0), px(52.0)), size: size(px(100.0), px(460.0)) };
    let vp = size(px(760.0), px(520.0));
    let bar = layout_for_width(100.0, 760.0, 36.0).size;
    let hit = Bounds { origin: point(px(660.0), px(126.0)), size: size(px(48.0), px(18.0)) };
    let pos = find_bar_origin(pane, 0.0, bar, Some(hit), vp, crate::settings::ToolbarLayout::Above);
    assert!(pos.x >= pane.origin.x && pos.x + bar.width <= pane.right());
    assert_eq!(pos.y + bar.height, pane.bottom() - px(FIND_INSET));
}

#[::core::prelude::v1::test]
fn find_bar_moves_when_selected_match_sits_at_top_right() {
    let pane = Bounds { origin: point(px(16.0), px(52.0)), size: size(px(500.0), px(700.0)) };
    let bar = size(px(340.0), px(FIND_BAR_H));
    let vp = size(px(1280.0), px(800.0));
    let hit = Bounds { origin: point(px(300.0), px(65.0)), size: size(px(80.0), px(18.0)) };
    let pos = find_bar_origin(pane, 0.0, bar, Some(hit), vp, crate::settings::ToolbarLayout::Above);
    assert_eq!(pos, point(px(516.0 - 340.0 - FIND_INSET), px(752.0 - FIND_BAR_H - FIND_INSET)));
}

#[::core::prelude::v1::test]
fn find_bar_clears_floating_pane_header_and_clamps_to_narrow_viewport() {
    let vp = size(px(480.0), px(320.0));
    let bar = size(px(340.0), px(FIND_BAR_H));
    let floated = Bounds { origin: point(px(20.0), px(60.0)), size: size(px(420.0), px(220.0)) };
    let pos = find_bar_origin(floated, 24.0, bar, None, vp, crate::settings::ToolbarLayout::Above);
    assert!(pos.y >= px(60.0 + 24.0 + FIND_INSET));
    assert!(pos.x >= px(FIND_INSET));
    assert!(pos.x + bar.width <= px(vp.width.as_f32() - FIND_INSET));

    let offscreen = Bounds { origin: point(px(0.0), px(10.0)), size: size(px(600.0), px(500.0)) };
    let clamped = find_bar_origin(offscreen, 0.0, bar, None, vp, crate::settings::ToolbarLayout::Above);
    assert!(clamped.x + bar.width <= px(vp.width.as_f32() - FIND_INSET));
    assert!(clamped.y >= px(TITLE_H + 4.0));
    assert!(clamped.y + bar.height <= px(vp.height.as_f32() - FIND_INSET));
}

#[::core::prelude::v1::test]
fn shrinking_find_keeps_the_unedited_caret_in_view() {
    use crate::workspace::tests::{
        focused_pane_view, replace_test_terminal_stream, test_terminal_snapshot, with_test_workspace,
    };
    use gpui_kit::{AppContext, Focusable};

    let name = "shrinking_find_keeps_the_unedited_caret_in_view";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        let needle = "deploy after build";
        let editor = workspace
            .update(cx, |ws, window, cx| {
                ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 6, b"build"));
                ws.open_find(window, cx);
                let editor = ws.active_find().unwrap().input.clone();
                editor.update(cx, |input, cx| input.replace(needle, window, cx));
                editor
            })
            .unwrap();

        for width in [500.0, 100.0] {
            for _ in 0..2 {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.surface.painted = vec![(
                            "b1".into(),
                            Bounds { origin: point(px(10.0), px(60.0)), size: size(px(width), px(420.0)) },
                        )];
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            }
            cx.update_window(workspace.into(), |_, window, cx| {
                let input = editor.read(cx);
                let caret = input.prepaint_caret_geometry().unwrap();
                assert!(input.focus_handle(cx).is_focused(window));
                assert_eq!(input.value().as_ref(), needle);
                assert_eq!(input.cursor(), needle.len());
                assert!(caret.cursor_bounds().right() <= caret.input_bounds().right());
                assert_eq!(caret.scroll_offset().x < px(0.0), width == 100.0);
            })
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn the_counter_reads_when_nothing_matches() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::{
            focused_pane_view, replace_test_terminal_stream, test_terminal_snapshot, test_workspace_child,
            test_workspace_root,
        },
    };
    if !test_workspace_child(module_path!(), "the_counter_reads_when_nothing_matches", |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    for dark in [false, true] {
        let theme = faint_tones(dark);
        let mut probe = ToneProbe::new();
        let window = probe.open([900.0, 500.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
        window
            .update(&mut probe.app, |ws, window, cx| {
                ws.settings.tint_with_theme = true;
                ws.theme = theme.clone();
                ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(40, 6, b"build"));
                ws.open_find(window, cx);
                let editor = ws.active_find().unwrap().input.clone();
                editor.update(cx, |input, cx| input.replace("absent", window, cx));
            })
            .unwrap();
        for _ in 0..3 {
            probe.app.run_until_parked();
            probe.check(window, theme.bg);
        }
        assert!(probe.check(window, theme.bg) >= 1);
        window.update(&mut probe.app, |ws, _, _| assert_eq!(ws.active_find().unwrap().total, 0)).unwrap();
    }
}
