use gpui_kit::{VisualTestContext, px, size};

use super::layout::{SidebarTopRow, badge_trail_space, sidebar_top_row_width, visible_icon_count};
use super::reveal::reveal_target;
use super::*;
use crate::{
    settings::{ToolbarBehavior, ToolbarLayout},
    tab_status::{TRAIL_GAP, WIDEST_TRAIL},
};

#[::core::prelude::v1::test]
fn the_returning_toolbar_shows_new_tabs_and_the_active_tab_at_once() {
    use crate::workspace::tests::{mark_test_attached, show_test_snapshot, with_test_native_input_workspace};
    let name = "the_returning_toolbar_shows_new_tabs_and_the_active_tab_at_once";
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        use serde_json::json;
        let view = |count, active| {
            let windows: Vec<_> = (0..count)
                .map(|i| json!({"window_id": format!("w{i}"), "name": format!("Lab {i}"), "layers": []}))
                .collect();
            json!({"active_window_id": active, "windows": windows})
        };
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_window_resize(workspace.into(), size(px(920.0), px(620.0)));
        workspace
            .update(cx, |ws, _, _| {
                mark_test_attached(ws);
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.motion = Style::Natural;
                show_test_snapshot(ws, view(1, "w0"));
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, window, cx| {
                assert!(ws.toolbar.pills.contains_key("w0"));
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.follow_toolbar_layout(ToolbarLayout::Above, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, window, cx| {
                show_test_snapshot(ws, view(12, "w11"));
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.follow_toolbar_layout(ToolbarLayout::Left, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, _, _| {
                let tab = &ws.toolbar.pills["w11"];
                assert!(tab.w.settled() && tab.w.value() > 0.0);
                assert!(ws.toolbar.scroll.settled() && ws.toolbar.scroll.value() > 0.0);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_drop_tab_replaces_its_placeholder_at_full_width_without_changing_normal_tab_motion() {
    let start = || PillMotion { x: Spring::pixels(30.0, TOOLBAR_TAB), w: Spring::pixels(0.0, TOOLBAR_TAB) };
    let mut usual = start();
    usual.place(40.0, 140.0, false);
    assert!(!usual.w.settled());
    assert_eq!(usual.w.value(), 0.0);
    let mut dropped = start();
    dropped.place(40.0, 140.0, true);
    assert!(dropped.w.settled());
    assert_eq!(dropped.w.value(), 140.0);
    assert_eq!(dropped.x.value(), 40.0);
}

#[::core::prelude::v1::test]
fn reveal_follows_the_behavior() {
    use ToolbarBehavior::{AlwaysShow, Hidden, ShowOnHover};
    let hover = |y: Option<f32>, shown: bool, left_long_enough: bool| {
        reveal_target(ShowOnHover, y, if shown { 1.0 } else { 0.0 }, false, false, left_long_enough)
    };

    // Always show keeps the row out.
    assert_eq!(reveal_target(AlwaysShow, Some(400.0), 0.0, false, false, true), 1.0);

    // Hovering the strip, or the row it brought out, keeps it up. The
    // sidebar layouts use the same rule for their own top row.
    assert_eq!(hover(Some(TOOLBAR_STRIP - 1.0), false, true), 1.0);
    assert_eq!(hover(Some(TOOLBAR_H - 1.0), true, true), 1.0);
    assert_eq!(hover(Some(40.0), true, true), 1.0);
    assert_eq!(hover(Some(TOOLBAR_STRIP + TOOLBAR_H), true, true), 0.0);
    assert_eq!(reveal_target(ShowOnHover, Some(40.0), 0.8, false, false, true), 0.0);
    assert_eq!(reveal_target(ShowOnHover, Some(400.0), 0.0, false, true, true), 1.0);
    // Away from both, it lingers before it goes.
    assert_eq!(hover(Some(400.0), false, false), 1.0);
    assert_eq!(hover(Some(400.0), false, true), 0.0);
    // Shown on hover, a row that has not been seen yet starts folded.
    assert_eq!(hover(None, false, true), 0.0);

    // Hidden ignores the strip and waits to be asked.
    assert_eq!(reveal_target(Hidden, Some(1.0), 0.0, false, false, true), 0.0);
    assert_eq!(reveal_target(Hidden, Some(400.0), 0.0, false, false, true), 0.0);
    assert_eq!(reveal_target(Hidden, Some(1.0), 0.0, false, true, true), 1.0);
    assert_eq!(reveal_target(Hidden, None, 0.0, false, true, true), 1.0);
    // A pointer resting on a row that is out keeps it out.
    assert_eq!(reveal_target(Hidden, Some(TOOLBAR_H - 1.0), 1.0, false, false, true), 1.0);

    // Anything the row opened keeps it in reach, in both modes.
    for behavior in [ShowOnHover, Hidden] {
        assert_eq!(reveal_target(behavior, Some(400.0), 0.0, true, false, true), 1.0);
        assert_eq!(reveal_target(behavior, None, 0.0, true, false, true), 1.0);
    }
}

#[::core::prelude::v1::test]
fn the_bar_takes_the_strip_height_when_it_can_hide() {
    assert_eq!(bar_slot_height(ToolbarBehavior::AlwaysShow, true), TOOLBAR_H);
    assert_eq!(bar_slot_height(ToolbarBehavior::AlwaysShow, false), 0.0);
    for behavior in [ToolbarBehavior::ShowOnHover, ToolbarBehavior::Hidden] {
        assert_eq!(bar_slot_height(behavior, true), TOOLBAR_STRIP);
        assert_eq!(bar_slot_height(behavior, false), 0.0);
    }
}

#[::core::prelude::v1::test]
fn the_sidebar_top_row_holds_the_controls_at_each_end() {
    use SidebarControl::{Activity, Back, Commands, Forward, NewTab, Toggle, WindowControls};
    use ToolbarLayout::{Above, Below, Left, Right};

    // The toolbar layouts have no sidebar row and no header toggle.
    for layout in [Above, Below] {
        assert_eq!(sidebar_top_row(layout, true, true, true), SidebarTopRow::default());
        assert!(header_sidebar_controls(layout, false).is_empty());
    }

    // Left: the toggle at the window's leading edge with the window
    // controls outside it, and the actions right-aligned at the panes.
    assert_eq!(
        sidebar_top_row(Left, true, false, false),
        SidebarTopRow { leading: vec![Toggle], trailing: vec![Activity, Commands, NewTab] }
    );
    assert_eq!(
        sidebar_top_row(Left, true, true, true),
        SidebarTopRow {
            leading: vec![WindowControls, Toggle],
            trailing: vec![Back, Forward, Activity, Commands, NewTab],
        }
    );

    // Right: the actions at the panes and the toggle at the outer edge,
    // with Back and Forward mirrored beside Activity.
    assert_eq!(
        sidebar_top_row(Right, true, false, false),
        SidebarTopRow { leading: vec![NewTab, Commands, Activity], trailing: vec![Toggle] }
    );
    assert_eq!(
        sidebar_top_row(Right, true, true, true),
        SidebarTopRow {
            leading: vec![NewTab, Commands, Activity, Forward, Back],
            trailing: vec![Toggle, WindowControls],
        }
    );

    // Hiding the sidebar takes the row with it; only the toggle remains,
    // in the first pane's header.
    for layout in [Left, Right] {
        assert_eq!(sidebar_top_row(layout, false, true, true), SidebarTopRow::default());
        assert_eq!(header_sidebar_controls(layout, false), vec![Toggle]);
        assert!(header_sidebar_controls(layout, true).is_empty());
    }
}

#[::core::prelude::v1::test]
fn the_sidebar_top_row_drops_controls_until_it_fits() {
    use SidebarControl::{Activity, Commands, NewTab, Toggle, WindowControls};
    use ToolbarLayout::{Left, Right};

    let at = |width, client_side, back_forward| {
        fit_sidebar_top_row(sidebar_top_row(Left, true, client_side, back_forward), width, CONTROLS_W)
    };
    // 420 fits everything, with or without the window's own buttons.
    for client_side in [false, true] {
        for back_forward in [false, true] {
            assert_eq!(at(420.0, client_side, back_forward), sidebar_top_row(Left, true, client_side, back_forward));
        }
    }
    // At 180 the window's buttons leave room for the toggle and Activity
    // alone; without them the actions keep their room.
    assert_eq!(
        at(180.0, true, true),
        SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity] }
    );
    assert_eq!(
        at(180.0, true, false),
        SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity] }
    );
    assert_eq!(
        at(180.0, false, true),
        SidebarTopRow { leading: vec![Toggle], trailing: vec![Activity, Commands, NewTab] }
    );
    // At 214 with the window's buttons, Back and Forward go first, then
    // New Tab; the command key stays.
    assert_eq!(
        at(214.0, true, true),
        SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity, Commands] }
    );
    assert_eq!(
        at(214.0, true, false),
        SidebarTopRow { leading: vec![WindowControls, Toggle], trailing: vec![Activity, Commands] }
    );
    // The Right layout mirrors the same choices.
    assert_eq!(
        fit_sidebar_top_row(sidebar_top_row(Right, true, true, true), 180.0, CONTROLS_W),
        SidebarTopRow { leading: vec![Activity], trailing: vec![Toggle, WindowControls] }
    );
    for width in [180.0, 214.0, 420.0] {
        for layout in [Left, Right] {
            for client_side in [false, true] {
                for back_forward in [false, true] {
                    let top = fit_sidebar_top_row(
                        sidebar_top_row(layout, true, client_side, back_forward),
                        width,
                        CONTROLS_W,
                    );
                    assert!(
                        sidebar_top_row_width(&top, CONTROLS_W) <= width,
                        "{layout:?} {width} {client_side} {back_forward}"
                    );
                }
            }
        }
    }
}

#[::core::prelude::v1::test]
fn the_sidebar_rows_activity_button_is_anchored_by_its_end() {
    use ToolbarLayout::{Left, Right};
    let action_end = 2.0 * (BUTTON_W + BUTTON_GAP);
    // Left: actions right-aligned in the sidebar, so the eye is two
    // buttons in from its trailing edge.
    assert_eq!(sidebar_eye_right_inset(Left, 1280.0, 240.0), 1280.0 - 240.0 + PAD_X + action_end);
    // Right: actions left-aligned, so the eye is two buttons and itself
    // in from the sidebar's leading edge.
    assert_eq!(sidebar_eye_right_inset(Right, 1280.0, 240.0), 240.0 - PAD_X - action_end - BUTTON_W);
    // The Left layout's card opens to the right of the eye.
    assert_eq!(sidebar_eye_left(Left, 240.0), Some(240.0 - PAD_X - action_end - BUTTON_W));
    assert_eq!(sidebar_eye_left(Right, 240.0), None);
}

#[::core::prelude::v1::test]
fn the_wider_chip_label_sets_the_width() {
    assert_eq!(chip_natural_width(60.1, 50.0), chip_natural_width(60.1, 0.0));
    assert_eq!(chip_natural_width(60.0, 100.0), chip_natural_width(100.0, 0.0));
    assert_eq!(chip_natural_width(300.0, 400.0), chip_natural_width(CHIP_MAX_LABEL, 0.0));
}

#[::core::prelude::v1::test]
fn narrow_toolbar_keeps_fixed_actions_visible_with_long_chip_labels() {
    let fixed = ACTIONS_W + CONTROLS_W + LINK_W;
    let window = 474.0;
    let natural = chip_natural_width(300.0, 400.0);
    let (chip, track) = toolbar_widths(window, fixed, natural);
    assert!(chip < natural);
    assert!(track < PILL_MIN);
    assert!(2.0 * PAD_X + 8.0 + fixed + chip + track <= window);
}

#[::core::prelude::v1::test]
fn back_and_forward_take_their_room_before_the_chip_does() {
    let fixed = ACTIONS_W + CONTROLS_W + NAV_W + NAV_GAP;
    for window in [480.0, 640.0, 1280.0] {
        let (chip, track) = toolbar_widths(window, fixed, 360.0);
        assert!(2.0 * PAD_X + 8.0 + fixed + chip + track <= window, "{window}");
    }
    // With the connection notice up too, at the narrowest window.
    let (chip, track) = toolbar_widths(480.0, fixed + LINK_W, 360.0);
    assert!(2.0 * PAD_X + 8.0 + fixed + LINK_W + chip + track <= 480.0);
}

#[::core::prelude::v1::test]
fn pills_keep_their_width_when_they_fit() {
    let (w, overflow) = fit_pills(&[180.0, 200.0], &[76.0, 132.0], 500.0, 4.0);
    assert_eq!(w, [180.0, 200.0]);
    assert!(!overflow);
    assert_eq!(offsets(&w, 4.0), [0.0, 184.0]);
    assert_eq!(fit_pills(&[], &[], 100.0, 4.0), (vec![], false));
}

#[::core::prelude::v1::test]
fn the_widest_pills_give_way_first() {
    let (w, overflow) = fit_pills(&[240.0, 120.0, 240.0], &[76.0, 76.0, 76.0], 484.0, 2.0);
    assert!(!overflow);
    // 480 to share: the short pill keeps its 120, the wide ones split the rest.
    assert_eq!(w[1], 120.0);
    assert!((w[0] - 180.0).abs() <= 1.0 && (w[2] - 180.0).abs() <= 1.0, "{w:?}");
    assert!(w.iter().sum::<f32>() <= 480.0);
}

/// The toolbar's fixed controls beside three window buttons, including
/// the extra end padding that puts them on the Comfortable pane column.
fn fixed_with_controls() -> f32 {
    ACTIONS_W + CONTROLS_W + crate::chrome::stage_edges(crate::settings::PaneStyle::Comfortable)[1] - PAD_X
}

#[::core::prelude::v1::test]
fn tabs_that_dont_fit_all_shrink_alike_before_the_strip_scrolls() {
    // Twelve tabs in a 1326 px window with three window buttons, beside
    // a chip for a short session on This Computer.
    let (_, avail) = toolbar_widths(1326.0, fixed_with_controls(), chip_natural_width(20.0, 72.0));
    let room = avail - 2.0 * TRACK_INSET;
    let (w, overflow) = fit_pills(&[PILL_IDEAL; 12], &[PILL_MIN; 12], room, PILL_GAP);
    assert!(!overflow, "{room}");
    assert!(w.iter().all(|&x| x == w[0]), "{w:?}");
    assert!(w[0] < PILL_IDEAL && w[0] >= PILL_MIN);
    assert!(w.iter().sum::<f32>() <= room);
    // Three tabs in the same window keep their full width.
    let (w, overflow) = fit_pills(&[PILL_IDEAL; 3], &[PILL_MIN; 3], room, PILL_GAP);
    assert!(!overflow);
    assert_eq!(w, [PILL_IDEAL; 3]);
    // Only once every tab is at its floor does the strip scroll.
    let (w, overflow) = fit_pills(&[PILL_IDEAL; 30], &[PILL_MIN; 30], 1000.0, PILL_GAP);
    assert!(overflow);
    assert!(w.iter().all(|&x| x == PILL_MIN));
}

#[::core::prelude::v1::test]
fn a_squeezed_tab_leaves_room_for_marks_and_close_before_showing_more_icons() {
    assert_eq!(PILL_MIN, 72.0);
    let (floor, close) = (PILL_MIN, CLOSE);
    let lead = PILL_EDGES + PILL_PAD_L + TAB_ICON + PILL_INNER_GAP;
    // At the floor the close button keeps its whole target beside a letter.
    assert!(floor - lead - PILL_INNER_GAP - close - PILL_PAD_R >= MIN_TITLE);
    // At rest the widest trail fits once it takes the title's room
    // and the padding that keeps a cut title off the divider.
    assert!(floor - lead - PILL_PAD_R >= WIDEST_TRAIL);
    // A second icon waits until the trail fits beside a letter and the close button.
    let stack = floor + WIDEST_TRAIL + TRAIL_GAP;
    assert!(stack - lead - PILL_INNER_GAP - close - PILL_PAD_R >= WIDEST_TRAIL + TRAIL_GAP + MIN_TITLE);
    assert_eq!(visible_icon_count(0.0, 3), 1);
    assert_eq!(visible_icon_count(floor, 3), 1);
    assert_eq!(visible_icon_count(stack, 3), 1);
    for (count, grow) in [(2, 2.0), (3, 4.0), (4, 6.0), (5, 8.0)] {
        assert_eq!(tab_icons_width(count), TAB_ICON + grow);
        assert_eq!(visible_icon_count(stack + grow - 0.25, 5), count - 1);
        assert_eq!(visible_icon_count(stack + grow, 5), count);
        assert_eq!(visible_icon_count(stack + grow, 1), 1);
        let stack_lead = lead - TAB_ICON + tab_icons_width(count);
        let title_room = stack + grow - stack_lead - PILL_INNER_GAP - close - PILL_PAD_R;
        assert!(title_room >= WIDEST_TRAIL + TRAIL_GAP + MIN_TITLE);
    }
    assert_eq!(visible_icon_count(floor, 0), 0);
    assert_eq!(tab_icons_width(0), 0.0);
}

#[::core::prelude::v1::test]
fn tab_numbers_follow_shortcut_order_across_filters_moves_and_new_snapshots() {
    use crate::workspace::tests::{show_test_session, show_test_snapshot, with_test_workspace};
    use serde_json::json;
    with_test_workspace(
        module_path!(),
        "tab_numbers_follow_shortcut_order_across_filters_moves_and_new_snapshots",
        |handle, app| {
            handle
                .update(app, |ws, window, _| {
                    let view = |session: &str, n: usize| {
                        let tabs: Vec<_> =
                            (1..=n).map(|i| json!({"window_id":format!("w{i}"), "name":"Lab"})).collect();
                        json!({"session_id":session,"revision":n,"windows":tabs})
                    };
                    show_test_session(ws, "s");
                    show_test_snapshot(ws, view("s", 1));
                    assert_eq!(TabNumbers::new(ws, window).space(PILL_INNER_GAP), 0.0);
                    ws.settings.show_tab_numbers = true;
                    for count in [1, 9, 10, 12] {
                        show_test_snapshot(ws, view("s", count));
                        let numbers = TabNumbers::new(ws, window);
                        assert_eq!(numbers.position(&format!("w{count}")), Some((count, count)));
                    }
                    ws.sidebar_state.set_filter_query("w9".into());
                    assert_eq!(TabNumbers::new(ws, window).position("w9"), Some((9, 12)));
                    ws.tab_reorder
                        .submit("s".into(), chrome::tab_drag::Move { tab: "w12".into(), before: Some("w1".into()) });
                    let moved = TabNumbers::new(ws, window);
                    assert_eq!(moved.position("w12"), Some((1, 12)));
                    assert_eq!(moved.position("w9"), Some((10, 12)));
                    ws.tab_reorder = Default::default();
                    let mut closed = view("s", 11);
                    closed["revision"] = json!(13);
                    show_test_snapshot(ws, closed);
                    assert_eq!(TabNumbers::new(ws, window).position("w12"), None);
                    let mut restored = view("s", 12);
                    restored["revision"] = json!(14);
                    show_test_snapshot(ws, restored);
                    assert_eq!(TabNumbers::new(ws, window).position("w12"), Some((12, 12)));
                    show_test_session(ws, "other");
                    show_test_snapshot(ws, view("other", 1));
                    let other = TabNumbers::new(ws, window);
                    assert_eq!(other.position("w1"), Some((1, 1)));
                    assert_eq!(other.position("w9"), None);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn tab_shortcut_badge_keeps_clear_of_the_whole_fading_activity_trail() {
    let trail = WIDEST_TRAIL;
    assert_eq!(badge_trail_space(trail, 1.0), trail + TRAIL_GAP);
    assert_eq!(badge_trail_space(trail, 0.5), trail + TRAIL_GAP);
    assert_eq!(badge_trail_space(trail, 0.0), 0.0);
    assert_eq!(badge_trail_space(0.0, 1.0), 0.0);
}

#[::core::prelude::v1::test]
fn dividers_show_only_between_two_quiet_tabs() {
    assert_eq!(divider_shown((false, false), (0.0, 0.0)), 1.0);
    assert_eq!(divider_shown((true, false), (0.0, 0.0)), 0.0);
    assert_eq!(divider_shown((false, true), (0.0, 0.0)), 0.0);
    assert_eq!(divider_shown((false, false), (0.0, 1.0)), 0.0);
    assert_eq!(divider_shown((false, false), (0.25, 0.0)), 0.75);
}

#[::core::prelude::v1::test]
fn past_their_floors_pills_overflow_and_keep_their_floors() {
    let natural = [240.0; 8];
    let mut floors = [76.0; 8];
    floors[3] = 132.0;
    let (w, overflow) = fit_pills(&natural, &floors, 400.0, 4.0);
    assert!(overflow);
    assert_eq!(w[3], 132.0);
    assert!(w.iter().enumerate().all(|(i, &x)| i == 3 || x == 76.0));
    // A floor never makes a short pill wider than it wants.
    let (w, _) = fit_pills(&[60.0, 240.0], &[76.0, 76.0], 100.0, 0.0);
    assert_eq!(w[0], 60.0);
}

#[::core::prelude::v1::test]
fn compact_strip_follows_visible_tabs_when_number_width_changes() {
    use serde_json::json;
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "compact_strip_follows_visible_tabs_when_number_width_changes",
        |workspace, cx| {
            cx.simulate_resize(size(px(720.), px(480.)));
            let draw = |cx: &mut VisualTestContext, revision, count, numbered, selected| {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Above;
                        ws.settings.show_tab_numbers = numbered;
                        ws.motion = Style::Off;
                        let tabs: Vec<_> =
                            (1..=count).map(|i| json!({"window_id":format!("t{i}"),"layers":[]})).collect();
                        ws.on_view(
                            json!({"revision":revision,"windows":tabs,"active_window_id":format!("t{selected}")}),
                        );
                        cx.notify();
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                workspace
                    .update(cx, |ws, _, _| {
                        let bar = &ws.toolbar;
                        let x = bar.pills[&format!("t{selected}")].x.target() - bar.scroll.target();
                        let width = bar.pills[&format!("t{selected}")].w.target();
                        (x >= -0.01 && x + width <= bar.tab_view.1 + 0.01, bar.scroll.target())
                    })
                    .unwrap()
            };
            assert!(draw(cx, 1, 12, false, 12).0);
            assert!(draw(cx, 2, 12, true, 12).0);
            assert!(draw(cx, 3, 9, true, 9).0);
            assert!(draw(cx, 4, 10, true, 9).0);
            workspace.update(cx, |ws, _, _| ws.toolbar.scroll.snap(0.)).unwrap();
            assert_eq!(draw(cx, 5, 10, false, 9), (false, 0.));
        },
    );
}

#[::core::prelude::v1::test]
fn resize_checks_the_target_tab_bounds_during_motion() {
    let mut tab = PillMotion { x: Spring::pixels(564.0, TOOLBAR_TAB), w: Spring::pixels(186.0, TOOLBAR_TAB) };
    tab.x.set(225.0);
    tab.w.set(73.0);
    assert!(tab.visible_at_target(0.0, 298.0));
    assert!(tab.visible_at_target(150.0, 148.0));
    assert!(!tab.visible_at_target(0.0, 148.0));
    assert!(!tab.visible_at_target(298.0, 148.0));
    assert!(!tab.visible_at_target(230.0, 0.0));
}

#[::core::prelude::v1::test]
fn scrolling_brings_a_pill_clear_of_the_fades_and_no_further() {
    // A 300 wide view on 1000 of pills.
    assert_eq!(scroll_to_show(0.0, 100.0, 80.0, 300.0, 1000.0), 0.0);
    assert_eq!(scroll_to_show(0.0, 500.0, 100.0, 300.0, 1000.0), 600.0 + FADE_W - 300.0);
    assert_eq!(scroll_to_show(400.0, 200.0, 100.0, 300.0, 1000.0), 200.0 - FADE_W);
    assert_eq!(scroll_to_show(0.0, 900.0, 100.0, 300.0, 1000.0), 700.0);
    assert_eq!(scroll_to_show(50.0, 0.0, 100.0, 300.0, 1000.0), 0.0);
    // Nothing to scroll when everything fits.
    assert_eq!(scroll_to_show(0.0, 200.0, 100.0, 300.0, 250.0), 0.0);
}

#[::core::prelude::v1::test]
fn only_departing_tabs_lose_focus_and_fade() {
    use serde_json::json;
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "only_departing_tabs_lose_focus_and_fade",
        |workspace, cx| {
            let draw = |cx: &mut App, revision, ids: &[&str]| {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Above;
                        ws.motion = Style::Natural;
                        let tabs: Vec<_> =
                            ids.iter().map(|id| json!({"window_id":id, "label":id, "layers":[]})).collect();
                        ws.on_view(json!({"revision":revision,"windows":tabs,"active_window_id":"one"}));
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            draw(cx, 1, &["one", "two"]);
            draw(cx, 2, &["two", "one"]);
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.toolbar.leaving.is_empty());
                    assert!(ws.toolbar.tab_focus.contains_key("two"));
                })
                .unwrap();
            draw(cx, 3, &["one"]);
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.toolbar.tab_focus.contains_key("one"));
                    assert!(!ws.toolbar.tab_focus.contains_key("two"));
                    assert!(!ws.toolbar.pills.contains_key("two"));
                    assert_eq!(ws.toolbar.leaving.len(), 1);
                    assert_eq!(ws.toolbar.leaving[0].title, "two");
                })
                .unwrap();
        },
    );
}
