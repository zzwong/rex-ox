use gpui_kit::{Bounds, MouseButton, Pixels, VisualTestContext, Window, WindowHandle, point, px, size};
use rex_core::session::SHELL_FLAVOR;
use serde_json::{Value, json};

use crate::{
    motion::{Feel, Spring},
    settings::{AnimationStyle, ToolbarBehavior, ToolbarLayout},
    workspace::{
        Command, Workspace,
        tests::{
            mark_test_attached, replace_test_terminal_stream, show_test_session, show_test_snapshot,
            test_terminal_snapshot, with_test_native_input_workspace,
        },
    },
};

const LAYOUT_ACTION: &str = "client.setting.interface.toolbar.layout";
const INK: u32 = 0x35a7df;
const MARKED_PROMPT: &str = "\x1b[4;38;2;53;167;223mLab>\x1b[0m";

fn painted_prompt(window: &Window, pane: Bounds<Pixels>) -> Option<gpui_kit::Size<gpui_kit::ScaledPixels>> {
    let pane = pane.scale(window.scale_factor());
    // The text shaper paints this underline with the prompt's glyph run.
    window
        .painted_underlines()
        .into_iter()
        .find(|ink| {
            ink.color == crate::theme::color(INK)
                && pane.intersect(&ink.content_mask.bounds).contains(&ink.bounds.center())
        })
        .map(|ink| ink.bounds.size)
}

#[derive(Clone, Copy, Debug)]
enum Contents {
    Single,
    Split,
    Zoomed,
    Walkthrough,
}

impl Contents {
    fn view(self) -> Value {
        let flavor = if matches!(self, Self::Walkthrough) { crate::onboarding::FLAVOR } else { SHELL_FLAVOR };
        let mut blocks = vec![json!({"block_id": "a", "flavor": flavor})];
        let tile = if matches!(self, Self::Split | Self::Zoomed) {
            blocks.push(json!({"block_id": "b", "flavor": SHELL_FLAVOR}));
            json!({"split": {"direction": "horizontal", "ratio": 0.37,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}})
        } else {
            json!({"block_id": "a"})
        };
        let zoomed = matches!(self, Self::Zoomed).then_some("a");
        json!({"session_id": "fixture", "active_window_id": "w", "windows": [{
            "window_id": "w", "name": "Lab Tab", "focused_block_id": "a", "tiled_zoomed_block_id": zoomed,
            "layers": [{"layer_id": "tiles", "kind": "tiled", "blocks": blocks, "layout": tile}],
        }]})
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn set_layout(
    ws: &mut Workspace,
    layout: ToolbarLayout,
    style: AnimationStyle,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<Workspace>,
) {
    let mut settings = ws.settings.clone();
    settings.toolbar_layout = layout;
    settings.animation_style = style;
    ws.apply_settings_from_window(settings, window, cx);
}

fn check_frame(
    cx: &mut VisualTestContext,
    workspace: WindowHandle<Workspace>,
    layout: ToolbarLayout,
    contents: Contents,
    sidebar_open: bool,
) {
    let page = cx.debug_bounds("onboarding-page");
    let titlebar = cx.debug_bounds("titlebar");
    let toolbar = cx.debug_bounds("workspace-toolbar");
    let sidebar_rect = cx.debug_bounds("sidebar");
    workspace
        .update(cx, |ws, window, _| {
            let context = format!("{contents:?} {layout:?}, sidebar open: {sidebar_open}");
            assert_eq!(ws.settings.toolbar_layout, layout, "{context}");
            let sidebar = if layout.has_sidebar() && sidebar_open {
                ws.settings.sidebar_width_at(crate::chrome::frame_viewport(window).width.as_f32(), ws.sidebar_share)
            } else {
                0.0
            };
            assert!(ws.sidebar.settled(), "{context}: sidebar is still moving");
            assert_eq!(ws.sidebar.value(), sidebar, "{context}: sidebar width");
            let area = ws.surface.stage_area;
            let frame = crate::chrome::visible_frame(window);
            let viewport = crate::chrome::frame_viewport(window);
            if layout.has_sidebar() {
                assert!(titlebar.is_none() && toolbar.is_none(), "{context}: stray horizontal toolbar");
                if sidebar_open {
                    let rect = sidebar_rect.expect("sidebar was not drawn");
                    assert_eq!(rect.size.width, px(sidebar), "{context}: painted sidebar width");
                    if layout.is_right() {
                        assert_eq!(rect.right(), frame.right(), "{context}: sidebar edge");
                        assert!(area.right() < rect.left(), "{context}: panes beside sidebar");
                    } else {
                        assert_eq!(rect.left(), frame.left(), "{context}: sidebar edge");
                        assert!(area.left() > rect.right(), "{context}: panes beside sidebar");
                    }
                } else {
                    assert!(sidebar_rect.is_none(), "{context}: hidden sidebar was drawn");
                }
            } else {
                assert!(sidebar_rect.is_none(), "{context}: stray sidebar");
                let strip = titlebar.expect("missing toolbar strip");
                assert_eq!(toolbar, (ws.settings.toolbar_behavior == ToolbarBehavior::AlwaysShow).then_some(strip));
                if layout.is_below() {
                    assert_eq!(strip.bottom(), frame.bottom(), "{context}: bottom toolbar edge");
                    assert!(area.bottom() <= strip.top(), "{context}: panes above toolbar");
                } else {
                    assert_eq!(strip.top(), frame.top(), "{context}: top toolbar edge");
                    assert!(area.top() >= strip.bottom(), "{context}: panes below toolbar");
                }
            }
            let edges = crate::stage::pane_area_insets(layout, ws.settings.pane_style);
            assert_eq!(
                area.size.width,
                viewport.width - px(sidebar + edges.left + edges.right),
                "{context}: stage width"
            );
            let expected = if matches!(contents, Contents::Split) {
                let gap = ws.gap();
                let first = px(((area.size.width.as_f32() - gap) * 0.37).round());
                let divider = area.left() + first;
                vec![
                    ("a".into(), Bounds::from_corners(area.origin, point(divider, area.bottom()))),
                    ("b".into(), Bounds::from_corners(point(divider + px(gap), area.top()), area.bottom_right())),
                ]
            } else {
                vec![("a".into(), area)]
            };
            assert_eq!(ws.surface.painted, expected, "{context}: panes must paint at their new positions");
            if matches!(contents, Contents::Walkthrough) {
                let pane = ws.surface.painted[0].1;
                let top = pane.top() + px(ws.pane_inset("a", pane));
                let rect = Bounds::from_corners(point(pane.left(), top), pane.bottom_right());
                let page = page.unwrap_or_else(|| panic!("{context}: walkthrough missing from the frame"));
                for (actual, expected) in [
                    (page.left(), rect.left()),
                    (page.top(), rect.top()),
                    (page.right(), rect.right()),
                    (page.bottom(), rect.bottom()),
                ] {
                    assert!((actual - expected).as_f32().abs() <= 1.0, "{context}: page {page:?}, expected {rect:?}");
                }
            } else {
                for (block, rect) in &ws.surface.painted {
                    let grid = &ws.surface.painted_grids[block];
                    let term = ws.terminals.get(block).unwrap();
                    let metrics = ws.surface.metrics.as_ref().unwrap();
                    assert!(!grid.projected, "{context}: paint the mirror without waiting for or predicting a resize");
                    assert_eq!(term.frame.cols, 96);
                    assert_eq!(grid.cell_w, metrics.cell_w);
                    assert!(
                        !grid.clip.is_empty() && rect.contains(&grid.clip.center()),
                        "{context}: paint text in the new pane"
                    );
                    assert!(painted_prompt(window, *rect).is_some(), "{context}: the marked prompt did not paint");
                }
            }
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn every_toolbar_layout_cuts_panes_and_walkthrough_to_the_new_frame() {
    with_test_native_input_workspace(
        module_path!(),
        "every_toolbar_layout_cuts_panes_and_walkthrough_to_the_new_frame",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1120.0), px(720.0)));
            let view = workspace.update(cx, |_, _, cx| cx.entity()).unwrap();
            for (contents, shown) in [
                (Contents::Single, true),
                (Contents::Split, true),
                (Contents::Zoomed, true),
                (Contents::Walkthrough, true),
                (Contents::Split, false),
            ] {
                workspace
                    .update(cx, |ws, _, _| {
                        show_test_session(ws, "fixture");
                        show_test_snapshot(ws, contents.view());
                        mark_test_attached(ws);
                        ws.settings.smooth_terminal_resizing = false;
                        ws.settings.inactive_content_opacity = 100;
                        ws.sidebar_open = shown;
                        if matches!(contents, Contents::Walkthrough) {
                            ws.onboarding_steps.insert("a".into(), "appearance".into());
                        } else {
                            for block in ["a", "b"] {
                                replace_test_terminal_stream(
                                    ws,
                                    block,
                                    test_terminal_snapshot(96, 30, MARKED_PROMPT.as_bytes()),
                                );
                            }
                        }
                    })
                    .unwrap();
                for behavior in [ToolbarBehavior::AlwaysShow, ToolbarBehavior::ShowOnHover, ToolbarBehavior::Hidden] {
                    workspace
                        .update(cx, |ws, window, cx| {
                            ws.settings.toolbar_behavior = behavior;
                            ws.save_settings(window, cx);
                        })
                        .unwrap();
                    for &from in ToolbarLayout::ALL {
                        for &to in ToolbarLayout::ALL.iter().filter(|&&layout| layout != from) {
                            workspace
                                .update(cx, |ws, window, cx| set_layout(ws, from, AnimationStyle::Off, window, cx))
                                .unwrap();
                            draw(cx);
                            cx.update(|window, cx| {
                                view.update(cx, |ws, cx| {
                                    set_layout(ws, to, AnimationStyle::Natural, window, cx);
                                    // The page must be placed even without a previous pane paint to borrow.
                                    if matches!(contents, Contents::Walkthrough) {
                                        ws.surface.painted.clear();
                                    }
                                });
                                window.refresh();
                                window.draw(cx).clear(cx);
                            });
                            check_frame(cx, workspace, to, contents, shown);
                            // Draw each change before GPUI can schedule a follow-up frame.
                            cx.update(|window, cx| {
                                view.update(cx, |ws, cx| {
                                    ws.command_in(Command::Setting(LAYOUT_ACTION, Some(json!(from.key()))), window, cx);
                                });
                                window.refresh();
                                window.draw(cx).clear(cx);
                            });
                            check_frame(cx, workspace, from, contents, shown);
                        }
                    }
                }
            }
        },
    );
}

fn with_sidebar(name: &'static str, test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext)) {
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(1120.0), px(720.0)));
        workspace
            .update(cx, |ws, window, cx| {
                show_test_session(ws, "fixture");
                show_test_snapshot(ws, Contents::Split.view());
                mark_test_attached(ws);
                set_layout(ws, ToolbarLayout::Left, AnimationStyle::Off, window, cx);
            })
            .unwrap();
        draw(cx);
        test(workspace, cx);
    });
}

#[::core::prelude::v1::test]
fn sidebar_visibility_resizes_only_an_unconstrained_window_and_preserves_the_sidebar() {
    with_sidebar(
        "sidebar_visibility_resizes_only_an_unconstrained_window_and_preserves_the_sidebar",
        |workspace, cx| {
            let initial = size(px(1120.), px(720.));
            let toggle = |cx: &mut VisualTestContext, expected| {
                workspace.update(cx, |ws, window, cx| ws.command_in(Command::ToggleSidebar, window, cx)).unwrap();
                draw(cx);
                let requested = cx.update(|window, _| window.bounds().size);
                assert_eq!(requested, expected);
                cx.simulate_window_resize(workspace.into(), requested);
                draw(cx);
            };
            toggle(cx, initial);
            toggle(cx, initial);
            for (layout, fixed) in [(ToolbarLayout::Left, true), (ToolbarLayout::Right, false)] {
                let saved = if fixed { 300. } else { 240. };
                workspace
                    .update(cx, |ws, window, cx| {
                        set_layout(ws, layout, AnimationStyle::Off, window, cx);
                        ws.settings.preserve_window_width = false;
                        ws.settings.preserve_sidebar_width = fixed;
                        ws.settings.sidebar_width = saved;
                        let frame = crate::chrome::frame_viewport(window).width.as_f32();
                        ws.sidebar_share = (!fixed).then_some(300. / frame);
                        cx.notify();
                    })
                    .unwrap();
                draw(cx);
                for _ in 0..2 {
                    toggle(cx, size(px(820.), initial.height));
                    toggle(cx, initial);
                    workspace
                        .update(cx, |ws, _, _| {
                            assert!((ws.sidebar.value() - 300.).abs() < 0.01);
                            assert_eq!(ws.settings.sidebar_width, saved);
                        })
                        .unwrap();
                }
            }
            cx.simulate_window_decorations_change(
                workspace.into(),
                gpui_kit::Decorations::Client { tiling: gpui_kit::Tiling::tiled() },
            );
            toggle(cx, initial);
            toggle(cx, initial);
        },
    );
}

#[::core::prelude::v1::test]
fn hidden_sidebar_saves_the_open_width_and_revalidates_it_after_tiling() {
    use crate::workspace::window_state::Record;
    use gpui_kit::{Decorations, Tiling};

    with_sidebar("hidden_sidebar_saves_the_open_width_and_revalidates_it_after_tiling", |workspace, cx| {
        let normal = Decorations::Client { tiling: Tiling::default() };
        let bounds = |frame| size(px(frame + 2. * crate::chrome::WINDOW_SHADOW), px(720.));
        let capture = |cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, window, cx| Record::capture(ws, window, cx)).unwrap()
        };
        let toggle = |cx: &mut VisualTestContext, expected| {
            workspace.update(cx, |ws, window, cx| ws.command_in(Command::ToggleSidebar, window, cx)).unwrap();
            draw(cx);
            assert_eq!(cx.update(|window, _| window.bounds().size), bounds(expected));
            cx.simulate_window_resize(workspace.into(), bounds(expected));
        };
        workspace
            .update(cx, |ws, _, _| {
                ws.settings.preserve_window_width = false;
                ws.settings.preserve_sidebar_width = true;
                ws.settings.sidebar_width = 232.;
            })
            .unwrap();
        cx.simulate_window_decorations_change(workspace.into(), normal);
        for (open, closed, restored, expected) in
            [(1200., 968., 968., 1200.), (820., 720., 720., 820.), (820., 720., 750., 982.)]
        {
            cx.simulate_window_resize(workspace.into(), bounds(open));
            draw(cx);
            let initial = capture(cx);
            toggle(cx, closed);
            assert_eq!(capture(cx), initial, "bounds can arrive before layout");
            draw(cx);
            assert_eq!(capture(cx), initial, "startup shows the sidebar");

            cx.simulate_window_decorations_change(workspace.into(), Decorations::Client { tiling: Tiling::tiled() });
            cx.simulate_window_resize(workspace.into(), size(px(1600.), px(900.)));
            draw(cx);
            cx.simulate_window_decorations_change(workspace.into(), normal);
            cx.simulate_window_resize(workspace.into(), bounds(restored));
            draw(cx);
            if restored == closed {
                assert_eq!(capture(cx), initial);
            } else {
                assert_ne!(capture(cx), initial, "a changed normal frame breaks the pair");
            }
            toggle(cx, expected);
            draw(cx);
        }
    });
}

#[::core::prelude::v1::test]
fn toggle_sidebar_still_moves_but_changing_layout_ends_it() {
    with_sidebar("toggle_sidebar_still_moves_but_changing_layout_ends_it", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                set_layout(ws, ToolbarLayout::Left, AnimationStyle::Natural, window, cx);
                ws.command_in(Command::ToggleSidebar, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, window, cx| {
                assert!(!ws.sidebar_open);
                assert!(ws.sidebar.value() > 0.0 && !ws.sidebar.settled());
                set_layout(ws, ToolbarLayout::Right, AnimationStyle::Natural, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, _, _| {
                assert!(ws.sidebar.settled());
                assert_eq!(ws.sidebar.value(), 0.0);
                assert_eq!(ws.surface.painted.len(), 2);
                assert_eq!(ws.surface.painted, ws.surface.placement.panes);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn layout_change_discards_the_sidebar_drag_before_measuring_the_new_sidebar() {
    with_sidebar("layout_change_discards_the_sidebar_drag_before_measuring_the_new_sidebar", |workspace, cx| {
        for release_before_draw in [false, true] {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.settings.preserve_sidebar_width = false;
                    set_layout(ws, ToolbarLayout::Left, AnimationStyle::Off, window, cx);
                    cx.notify();
                })
                .unwrap();
            draw(cx);
            let sidebar = cx.debug_bounds("sidebar").unwrap();
            let grab = point(sidebar.right() - px(2.0), sidebar.center().y);
            let moved = grab + point(px(100.0), px(0.0));
            cx.simulate_mouse_move(grab, None, Default::default());
            cx.simulate_mouse_down(grab, MouseButton::Left, Default::default());
            cx.simulate_mouse_move(moved, MouseButton::Left, Default::default());
            draw(cx);
            assert_eq!(cx.debug_bounds("sidebar").unwrap().size.width, sidebar.size.width + px(100.0));
            workspace
                .update(cx, |ws, window, cx| {
                    set_layout(ws, ToolbarLayout::Right, AnimationStyle::Natural, window, cx);
                    assert!(ws.sidebar_resize.is_none(), "the old drag must not capture another event");
                })
                .unwrap();
            if release_before_draw {
                cx.simulate_mouse_up(moved, MouseButton::Left, Default::default());
            }
            draw(cx);
            assert_eq!(cx.debug_bounds("sidebar").unwrap().size.width, sidebar.size.width, "first Right frame");
            if !release_before_draw {
                cx.simulate_mouse_up(moved, MouseButton::Left, Default::default());
                draw(cx);
                assert_eq!(cx.debug_bounds("sidebar").unwrap().size.width, sidebar.size.width, "release is ignored");
            }
        }
    });
}

#[::core::prelude::v1::test]
fn split_and_float_changes_still_animate_during_a_sidebar_slide() {
    with_sidebar("split_and_float_changes_still_animate_during_a_sidebar_slide", |workspace, cx| {
        #[derive(Debug)]
        enum Change {
            Balance,
            Ratio,
            Float,
        }
        for case in [Change::Balance, Change::Ratio, Change::Float] {
            let mut view = Contents::Split.view();
            view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
                "layer_id": "float", "kind": "floating", "bounds": [0.25, 0.2, 0.3, 0.5],
                "blocks": [{"block_id": "c", "flavor": SHELL_FLAVOR}], "layout": {"block_id": "c"}
            }));
            workspace
                .update(cx, |ws, window, cx| {
                    show_test_snapshot(ws, view.clone());
                    ws.sidebar_open = false;
                    set_layout(ws, ToolbarLayout::Left, AnimationStyle::Off, window, cx);
                    cx.notify();
                })
                .unwrap();
            draw(cx);
            workspace
                .update(cx, |ws, window, cx| {
                    set_layout(ws, ToolbarLayout::Left, AnimationStyle::Natural, window, cx);
                    ws.command_in(Command::ToggleSidebar, window, cx);
                })
                .unwrap();
            draw(cx);
            let old_area = workspace.update(cx, |ws, _, _| ws.surface.stage_area).unwrap();
            workspace
                .update(cx, |ws, _, cx| {
                    let layout = &mut view["windows"][0]["layers"][0]["layout"];
                    match case {
                        Change::Balance => {
                            let ratio = crate::split::balance(layout)[0].ratio;
                            layout["split"]["ratio"] = json!(ratio);
                        }
                        Change::Ratio => layout["split"]["ratio"] = json!(0.7),
                        Change::Float => view["windows"][0]["layers"][1]["bounds"][0] = json!(0.65),
                    }
                    show_test_snapshot(ws, view);
                    cx.notify();
                })
                .unwrap();
            draw(cx);
            workspace
                .update(cx, |ws, _, _| {
                    assert!(!ws.sidebar.settled());
                    assert_ne!(ws.surface.stage_area, old_area, "sidebar must move on this draw");
                    assert_eq!(ws.surface.painted.len(), 3);
                    for (block, painted) in &ws.surface.painted {
                        let changed = (block == "c") == matches!(case, Change::Float);
                        assert_eq!(
                            Some(*painted) != ws.surface.placement.bounds_of(block),
                            changed,
                            "{case:?}: {block} should animate only if its geometry changed"
                        );
                    }
                })
                .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn layout_cut_shows_the_bottom_prompt_like_a_window_resize() {
    with_sidebar("layout_cut_shows_the_bottom_prompt_like_a_window_resize", |workspace, cx| {
        let initial = size(px(1120.0), px(720.0));
        for smooth in [true, false] {
            let mut smaller = None;
            let mut layout_prompt = None;
            for layout_cut in [true, false] {
                cx.simulate_window_resize(workspace.into(), initial);
                workspace
                    .update(cx, |ws, window, cx| {
                        show_test_session(ws, "fixture");
                        show_test_snapshot(ws, Contents::Single.view());
                        mark_test_attached(ws);
                        ws.settings.smooth_terminal_resizing = smooth;
                        ws.settings.inactive_content_opacity = 100;
                        set_layout(ws, ToolbarLayout::Left, AnimationStyle::Off, window, cx);
                        cx.notify();
                    })
                    .unwrap();
                draw(cx);
                let (old, cell) = workspace
                    .update(cx, |ws, _, cx| {
                        let rect = ws.painted_bounds("a").unwrap();
                        let metrics = ws.surface.metrics.as_ref().unwrap();
                        let (cols, rows) = metrics.grid_for(rect, ws.pane_inset("a", rect));
                        let cell = metrics.cell_w;
                        let text = format!("\x1b[{rows};1H{MARKED_PROMPT}");
                        replace_test_terminal_stream(ws, "a", test_terminal_snapshot(cols, rows, text.as_bytes()));
                        cx.notify();
                        (rect, cell)
                    })
                    .unwrap();
                draw(cx);
                let old_prompt = cx.update(|window, _| painted_prompt(window, old));
                assert!(old_prompt.is_some(), "prompt at the bottom of the initial grid");
                if layout_cut {
                    workspace
                        .update(cx, |ws, window, cx| {
                            set_layout(ws, ToolbarLayout::Above, AnimationStyle::Natural, window, cx)
                        })
                        .unwrap();
                } else {
                    cx.simulate_window_resize(workspace.into(), smaller.unwrap());
                }
                draw(cx);
                workspace
                    .update(cx, |ws, window, _| {
                        let rect = ws.painted_bounds("a").unwrap();
                        assert!(rect.size.height < old.size.height);
                        let prompt = painted_prompt(window, rect);
                        assert_eq!(ws.surface.painted_grids["a"].cell_w, cell);
                        if prompt.is_some() {
                            assert_eq!(prompt, old_prompt, "never stretch the prompt");
                        }
                        if layout_cut {
                            if smooth {
                                assert!(prompt.is_some(), "first frame must keep the prompt visible");
                            }
                            smaller = Some(size(
                                initial.width + rect.size.width - old.size.width,
                                initial.height + rect.size.height - old.size.height,
                            ));
                            layout_prompt = Some((rect.size, prompt));
                        } else {
                            assert_eq!(layout_prompt, Some((rect.size, prompt)), "match a window resize");
                        }
                    })
                    .unwrap();
            }
        }
    });
}

#[::core::prelude::v1::test]
fn switching_to_a_sidebar_does_not_replay_rows_added_while_hidden() {
    with_sidebar("switching_to_a_sidebar_does_not_replay_rows_added_while_hidden", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| set_layout(ws, ToolbarLayout::Above, AnimationStyle::Off, window, cx))
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, window, cx| {
                let mut row = Spring::new(0.0, Feel::Move);
                row.set(1.0);
                ws.session_rows.insert("fixture".into(), row);
                set_layout(ws, ToolbarLayout::Left, AnimationStyle::Natural, window, cx);
            })
            .unwrap();
        draw(cx);
        assert!(cx.debug_bounds("sidebar-title:w:w").is_some(), "the tab's title is laid out immediately");
        workspace.update(cx, |ws, _, _| assert!(ws.session_rows.is_empty())).unwrap();
    });
}

#[::core::prelude::v1::test]
fn changing_layout_uses_the_new_edges_hover_policy_without_a_partial_reveal() {
    with_sidebar("changing_layout_uses_the_new_edges_hover_policy_without_a_partial_reveal", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                ws.toolbar.reveal.snap(0.5);
                ws.toolbar.pointer_y = Some(crate::chrome::frame_viewport(window).height.as_f32() - 1.0);
                set_layout(ws, ToolbarLayout::Below, AnimationStyle::Natural, window, cx);
            })
            .unwrap();
        draw(cx);
        let toolbar = cx.debug_bounds("workspace-toolbar").expect("the new bottom toolbar is visible");
        workspace
            .update(cx, |ws, window, _| {
                let frame = crate::chrome::visible_frame(window);
                assert_eq!(toolbar.bottom(), frame.bottom() - px(crate::toolbar::TOOLBAR_STRIP));
                assert_eq!(ws.toolbar.pointer_y, Some(1.0));
                assert_eq!(ws.toolbar.reveal.value(), 1.0);
                assert!(ws.toolbar.reveal.settled());
            })
            .unwrap();
    });
}
