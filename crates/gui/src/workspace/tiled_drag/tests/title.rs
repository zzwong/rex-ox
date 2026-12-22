use super::*;
use crate::rename;

const ICON: f32 = 19.;
const TITLE: f32 = 50.;
const PANES: [(&str, &str); 2] = [("target", "source"), ("source", "target")];

fn on_header(ws: WindowHandle<Workspace>, cx: &App, block: &str, x: f32) -> Point<Pixels> {
    ws.read(cx).unwrap().painted_bounds(block).unwrap().origin + at(x, crate::header::HEADER / 2.)
}

fn empty_header(ws: WindowHandle<Workspace>, cx: &App, block: &str) -> Point<Pixels> {
    let width = ws.read(cx).unwrap().painted_bounds(block).unwrap().size.width;
    on_header(ws, cx, block, width.as_f32() - 132.)
}

fn use_sidebar(ws: WindowHandle<Workspace>, cx: &mut App) {
    ws.update(cx, |ws, _, _| {
        ws.settings.toolbar_layout = ToolbarLayout::Left;
        ws.sidebar_open = true;
        ws.motion = crate::motion::Style::Off;
    })
    .unwrap();
    draw(ws, cx);
}

fn dragged(ws: WindowHandle<Workspace>, cx: &App) -> Option<(String, bool)> {
    match &ws.read(cx).unwrap().surface.drag {
        Some(Drag::Tiled(c)) => Some((c.source.clone(), c.started)),
        _ => None,
    }
}

#[test]
fn the_icon_and_the_title_drag_focused_and_unfocused_panes() {
    with_drag_stage("title::the_icon_and_the_title_drag_focused_and_unfocused_panes", |ws, cx, rx, _, _| {
        for sidebar in [false, true] {
            if sidebar {
                use_sidebar(ws, cx);
            }
            for (block, other) in PANES {
                for x in [ICON, TITLE] {
                    let press = on_header(ws, cx, block, x);
                    let tile = ws.read(cx).unwrap().painted_bounds(other).unwrap();
                    let edge = point(tile.left() + px(5.), tile.center().y);
                    input(ws, cx, [down(press)]);
                    assert_eq!(dragged(ws, cx), Some((block.into(), false)), "{block} at {x}");
                    input(ws, cx, [motion(edge, Some(MouseButton::Left))]);
                    let state = ws.read(cx).unwrap();
                    assert!(state.surface.header_press.is_none(), "the press must not move the window");
                    assert_eq!(state.focused_block().as_deref(), Some("target"));
                    input(ws, cx, [up(edge)]);
                    let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else { panic!("{block} at {x}: no drop") };
                    assert_eq!(job.test_split(), Some(("horizontal", "before")));
                    assert!(rx.try_recv().is_err());
                }
            }
        }
    });
}

#[test]
fn a_click_on_the_pill_focuses_and_a_double_click_renames() {
    with_drag_stage("title::a_click_on_the_pill_focuses_and_a_double_click_renames", |ws, cx, rx, _, _| {
        for (block, _) in PANES {
            for x in [ICON, TITLE] {
                let press = on_header(ws, cx, block, x);
                input(ws, cx, [down(press), up(press)]);
                let state = ws.read(cx).unwrap();
                assert_eq!(state.chosen_pane(), Some(block));
                assert!(state.rename.is_none(), "a single click must not rename");
                input(ws, cx, [down(press)]);
                let state = ws.read(cx).unwrap();
                assert_eq!(state.rename.as_ref().map(|r| &r.target), Some(&rename::Target::Pane(block.into())));
                assert!(state.surface.drag.is_none());
                input(ws, cx, [up(press)]);
                ws.update(cx, |ws, _, _| {
                    assert!(ws.rename.take().is_some(), "the release must leave the field open");
                })
                .unwrap();
                while let Ok(job) = rx.try_recv() {
                    assert!(!matches!(job, Ordered::PaneDrop(_)));
                }
            }
        }
    });
}

#[test]
fn escape_cancels_a_focused_title_drag_and_the_next_press_does_not_rename() {
    with_drag_stage(
        "title::escape_cancels_a_focused_title_drag_and_the_next_press_does_not_rename",
        |ws, cx, rx, _, _| {
            let press = on_header(ws, cx, "target", TITLE);
            let over = ws.read(cx).unwrap().painted_bounds("source").unwrap().center();
            input(ws, cx, [down(press), motion(over, Some(MouseButton::Left))]);
            assert_eq!(dragged(ws, cx), Some(("target".into(), true)));
            dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
            assert_eq!(dragged(ws, cx), None);
            input(ws, cx, [up(over)]);
            assert!(rx.try_recv().is_err());
            input(ws, cx, [down(press)]);
            assert!(ws.read(cx).unwrap().rename.is_none());
            assert_eq!(dragged(ws, cx), Some(("target".into(), false)));
        },
    );
}

#[test]
fn empty_header_space_buttons_and_right_click_do_not_start_a_pane_drag() {
    with_drag_stage("title::empty_header_space_buttons_and_right_click_do_not_start_a_pane_drag", |ws, cx, _, _, _| {
        use_sidebar(ws, cx);
        for (block, _) in PANES {
            let empty = empty_header(ws, cx, block);
            input(ws, cx, [down(empty)]);
            assert_eq!(ws.read(cx).unwrap().surface.header_press, Some(empty), "a drag here moves the window");
            assert_eq!(dragged(ws, cx), None);
            input(ws, cx, [up(empty)]);

            let button = empty + at(21., 0.);
            assert!(ws.read(cx).unwrap().button_at(button).is_some());
            input(ws, cx, [down(button)]);
            assert!(
                matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::HeaderButton { block: b, .. }) if b == block)
            );
            input(ws, cx, [up(empty)]);

            let PlatformInput::MouseDown(mut right) = down(on_header(ws, cx, block, TITLE)) else { unreachable!() };
            right.button = MouseButton::Right;
            input(ws, cx, [PlatformInput::MouseDown(right)]);
            ws.update(cx, |ws, _, _| {
                assert!(ws.surface.drag.is_none());
                assert!(ws.surface.menu.take().is_some());
            })
            .unwrap();
            draw(ws, cx);
        }
    });
}

#[test]
fn the_pill_shows_on_the_icon_and_title_only_and_fades_only_with_animations() {
    with_drag_stage(
        "title::the_pill_shows_on_the_icon_and_title_only_and_fades_only_with_animations",
        |ws, cx, _, _, _| {
            for style in [crate::motion::Style::Off, crate::motion::Style::Snappy] {
                ws.update(cx, |ws, _, _| ws.motion = style).unwrap();
                for (block, _) in PANES {
                    for x in [ICON, TITLE] {
                        let hover = on_header(ws, cx, block, x);
                        input(ws, cx, [motion(hover, None)]);
                        draw(ws, cx);
                        let (shown, fade) = ws.read(cx).unwrap().surface.drag_pill.clone().expect("no pill");
                        assert_eq!(shown, block);
                        assert_eq!(fade.value() == 1., style == crate::motion::Style::Off, "{block} at {x}");
                        let empty = empty_header(ws, cx, block);
                        input(ws, cx, [motion(empty, None)]);
                        draw(ws, cx);
                        assert!(ws.read(cx).unwrap().surface.drag_pill.is_none(), "empty header space shows no pill");
                    }
                }
            }
        },
    );
}
