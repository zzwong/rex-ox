use super::*;
use crate::{fuzzy, palette::model::wrap_step};

#[::core::prelude::v1::test]
fn fractional_travel_uses_actual_row_heights_in_both_directions() {
    let layout = ListLayout { len: 50, room: 5. * ROW_H, height: |i| if i == 1 { SUB_ROW_H } else { ROW_H } };
    let (first, top) = layout.move_pixels(0, 0., ROW_H + 1.25);
    assert_eq!((first, top), (1, 1.25));
    assert_eq!(layout.move_pixels(first, top, -2.), (0, ROW_H - 0.75));
    assert_eq!(layout.move_pixels(first, top, SUB_ROW_H), (2, 1.25));
    assert_eq!(layout.move_pixels(first, top, -9999.), (0, 0.));
    assert_eq!(layout.move_pixels(first, top, 9999.), (45, 0.));
    assert_eq!(layout.intersecting(3, 0.5, 5. * ROW_H), 6);
}

#[::core::prelude::v1::test]
fn arrows_wrap_and_keep_the_filtered_selection_in_view() {
    let matches = fuzzy::rank("sw", ["Show Next Tab", "Show Previous Tab", "Split Pane Down", "New Tab"]);
    assert_eq!(matches.len(), 3);
    let len = matches.len();
    let layout = ListLayout { len, room: 2.0 * ROW_H, height: |_| ROW_H };
    let step = |selected, first, by| {
        let next = wrap_step(selected, len, by);
        (next, layout.keep_in_view(next, first))
    };
    assert_eq!(step(0, 0, -1), (2, 1));
    assert_eq!(step(2, 1, 1), (0, 0));
    assert_eq!(step(0, 0, 1), (1, 0));
    assert_eq!(step(1, 0, 1), (2, 1));
    assert_eq!(wrap_step(0, 0, -1), 0);
}

#[::core::prelude::v1::test]
fn page_keys_clamp_at_bounds_without_wrapping() {
    let layout = ListLayout { len: 40, room: VISIBLE as f32 * ROW_H, height: |_| ROW_H };
    assert_eq!(layout.page(0, 2, true), (15, 17));
    assert_eq!(layout.page(15, 17, true), (25, 39));
    assert_eq!(layout.page(25, 27, true), (25, 39));
    assert_eq!(layout.page(25, 39, true), (25, 39));
    assert_eq!(layout.page(25, 39, false), (10, 24));
    assert_eq!(layout.page(10, 24, false), (0, 0));
    assert_eq!(layout.page(0, 14, false), (0, 0));
}

#[::core::prelude::v1::test]
fn a_shortened_boundary_page_selects_the_directional_edge() {
    let layout = ListLayout { len: 8, room: 6.0 * ROW_H, height: |i| if i == 3 || i == 7 { SUB_ROW_H } else { ROW_H } };
    assert_eq!(layout.visible(0), 5);
    assert_eq!(layout.max_first(), 3);
    // The pages overlap on lines 3 and 4, where keeping the offset
    // would leave the selection on a line that was already visible.
    assert_eq!(layout.page(0, 0, true), (3, 7));
    assert_eq!(layout.page(3, 7, false), (0, 0));
}

#[::core::prelude::v1::test]
fn page_keys_do_not_skip_unseen_rows_when_the_next_page_fits_fewer() {
    let room = 6.0 * ROW_H;
    let down = ListLayout { len: 16, room, height: |i| if i < 6 { ROW_H } else { SUB_ROW_H } };
    assert_eq!(down.visible(0), 6);
    // From the last short row, adding six to the selection would land
    // on row 11, starting the new page at 8 and skipping rows 6 and 7.
    let (first, selected) = down.page(0, 5, true);
    assert_eq!((first, selected), (6, 9));
    assert_eq!(down.visible(first), 4);

    let up = ListLayout { len: 16, room, height: |i| if i < 8 { SUB_ROW_H } else { ROW_H } };
    assert_eq!(up.visible(8), 6);
    // Subtracting six from the first short row would start at 2, where
    // only four rows fit, also skipping two previously unseen rows.
    let (first, selected) = up.page(8, 8, false);
    assert_eq!((first, selected), (4, 4));
    assert_eq!(first + up.visible(first), 8);
}

/// The smallest window the client opens in.
const SMALL: Size<Pixels> = size(px(480.0), px(320.0));
const DESKTOP: Size<Pixels> = size(px(1280.0), px(820.0));

#[::core::prelude::v1::test]
fn the_card_keeps_its_margins_in_a_narrow_window() {
    assert_eq!(card_width(DESKTOP), WIDTH);
    assert_eq!(card_width(size(px(360.0), px(320.0))), 360.0 - 2.0 * EDGE);
}

#[::core::prelude::v1::test]
fn a_short_window_shows_fewer_rows_and_still_fits() {
    let visible =
        |viewport, section| ListLayout { len: 40, room: list_room(viewport, section), height: |_| ROW_H }.visible(0);
    assert_eq!(visible(DESKTOP, false), VISIBLE);
    assert_eq!(visible(DESKTOP, true), VISIBLE);

    for section in [false, true] {
        let rows = visible(SMALL, section);
        assert!((2..VISIBLE).contains(&rows), "expected a short list, got {rows}");
        // Top gap, card, rows, footer and the gap below all fit the window.
        let height = SMALL.height.as_f32();
        let heading = if section { SECTION_H } else { 0.0 };
        let card_h = card_top_for(height)
            + 2.0
            + CARD_PAD
            + FIELD_H
            + FIELD_GAP
            + heading
            + rows as f32 * ROW_H
            + LIST_PAD
            + FOOTER_H
            + BOTTOM_GAP;
        assert!(card_h <= height, "card {card_h} overflows {height}");
    }
    assert_eq!(visible(SMALL, true), visible(SMALL, false) - 1);
}

#[::core::prelude::v1::test]
fn mixed_height_results_fit_and_scroll_to_the_last_row() {
    let heights = [SECTION_H, SUB_ROW_H, SUB_ROW_H, SUB_ROW_H, SUB_ROW_H, SUB_ROW_H, ROW_H, ROW_H, ROW_H, ROW_H, ROW_H];
    let len = heights.len();
    let layout = ListLayout { len, room: list_room(SMALL, false), height: |i| heights[i] };
    assert_eq!(layout.visible(0), 4);
    assert_eq!(layout.max_first(), 5);
    let viewport = layout.viewport_height();
    assert!(viewport <= layout.room);
    for first in 0..=layout.max_first() {
        let end = first + layout.visible(first);
        let height: f32 = heights[first..end].iter().sum();
        assert!(height <= viewport, "page {first}..{end} overflows");
        assert!(end == len || height + heights[end] > layout.room);
    }
    let last = layout.scroll(0, len as isize);
    assert_eq!(last + layout.visible(last), len);
    let (top, h) = thumb_geometry(len, last as f32, layout.visible(last), layout.max_first(), viewport).unwrap();
    assert_eq!(top + h, viewport);
    for selected in 0..len {
        let first = layout.keep_in_view(selected, 0);
        assert!((first..first + layout.visible(first)).contains(&selected));
    }
}

#[::core::prelude::v1::test]
fn the_wheel_hands_the_selection_to_the_row_under_the_pointer() {
    let layout = ListLayout { len: 10, room: 3.0 * ROW_H, height: |i| if i == 0 { SUB_ROW_H } else { ROW_H } };
    let y = ROW_H + 6.0;
    assert_eq!(layout.line_at(0, y), Some(0));
    let first = layout.scroll(0, 1);
    // The pointer stays still as a shorter row takes the top slot.
    // The hit changes by two rows even though the list moved only one.
    assert_eq!(layout.line_at(first, y), Some(2));
    assert_eq!(layout.line_at(layout.scroll(first, -1), y), Some(0));
}

#[::core::prelude::v1::test]
fn the_wheel_viewport_covers_the_pointer_even_after_the_painted_page_shrinks() {
    let layout = ListLayout { len: 8, room: 3.0 * ROW_H, height: |i| if i < 2 { SUB_ROW_H } else { ROW_H } };
    let y = 75.0;
    assert_eq!(layout.line_at(0, y), Some(1));
    let first = layout.scroll(0, 1);
    assert_eq!(layout.line_at(first, y), None);
    assert_eq!(layout.viewport_height(), 3.0 * ROW_H);
    assert!(y < layout.viewport_height());
    assert_eq!(layout.line_at(layout.scroll(first, 1), y), Some(4));
}

#[::core::prelude::v1::test]
fn the_wheel_viewport_keeps_short_lists_compact_and_respects_the_row_cap() {
    let mut layout = ListLayout { len: 2, room: 1000.0, height: |_| SUB_ROW_H };
    assert_eq!(layout.viewport_height(), 2.0 * SUB_ROW_H);
    layout.len = VISIBLE + 2;
    assert_eq!(layout.viewport_height(), VISIBLE as f32 * SUB_ROW_H);
    layout.room = 0.0;
    assert_eq!(layout.viewport_height(), SUB_ROW_H);
}

#[::core::prelude::v1::test]
fn wheel_hits_use_painted_heights_and_ignore_lines_outside_the_view() {
    let header = 22.0;
    let layout = ListLayout { len: 10, room: 2.0 * ROW_H, height: |i| if i == 0 { header } else { ROW_H } };
    assert_eq!(layout.line_at(0, -1.0), None);
    assert_eq!(layout.line_at(0, header - 1.0), Some(0));
    assert_eq!(layout.line_at(0, header), Some(1));
    assert_eq!(layout.line_at(0, header + ROW_H), None);
}

#[::core::prelude::v1::test]
fn the_scrollbar_thumb_reports_the_visible_window() {
    let track = VISIBLE as f32 * ROW_H;
    assert_eq!(thumb_geometry(4, 0., 4, 0, 4.0 * ROW_H), None);

    let (top, h) = thumb_geometry(30, 0., VISIBLE, 15, track).expect("a long list scrolls");
    assert_eq!(top, 0.0);
    assert!((h - track * 15.0 / 30.0).abs() < 0.01);

    let (top, h) = thumb_geometry(30, 15., VISIBLE, 15, track).expect("a long list scrolls");
    assert!((top + h - track).abs() < 0.01, "thumb {top}+{h} misses the track end {track}");

    // A very long list keeps a thumb big enough to see and grab.
    let (top, h) = thumb_geometry(1000, 985., VISIBLE, 985, track).expect("a long list scrolls");
    assert_eq!(h, MIN_LENGTH);
    assert!(top >= 0.0 && top + h <= track);
}

#[::core::prelude::v1::test]
fn shrinking_the_window_pulls_scroll_so_the_selected_row_stays_visible() {
    let len = 40;
    let selected = len - 1;
    let layout = |viewport| ListLayout { len, room: list_room(viewport, false), height: |_| ROW_H };
    let tall = layout(DESKTOP);
    let first_at_tall = tall.max_first();

    let short = layout(SMALL);
    let clamped_short = short.keep_in_view(selected, first_at_tall);
    assert_eq!(clamped_short, short.max_first());
    assert!((clamped_short..clamped_short + short.visible(clamped_short)).contains(&selected));

    assert_eq!(tall.keep_in_view(selected, clamped_short), first_at_tall);
}

#[::core::prelude::v1::test]
fn the_viewport_measures_each_line_once_even_when_the_page_wraps() {
    let calls = std::cell::Cell::new(0);
    let layout = ListLayout {
        len: VISIBLE * 4,
        room: 500.0,
        height: |i| {
            calls.set(calls.get() + 1);
            if i >= VISIBLE * 3 { SUB_ROW_H } else { ROW_H }
        },
    };
    assert_eq!(layout.viewport_height(), 500.0);
    assert_eq!(calls.get(), layout.len);
}
