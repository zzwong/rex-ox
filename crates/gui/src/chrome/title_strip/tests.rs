use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui_kit::{base::ElementExt as _, prelude::*, *};

use crate::{
    settings::{HeaderMode, PaneStyle, ToolbarLayout},
    workspace::{
        Link, Workspace,
        tests::{
            focused_pane_view, hold_test_root, install_test_switch, mark_test_attached, test_workspace_root,
            with_test_workspace,
        },
    },
};

#[derive(Default)]
struct StripBounds {
    row: Option<Bounds<Pixels>>,
    restore: Option<Bounds<Pixels>>,
    controls: Option<Bounds<Pixels>>,
    stage: Option<Bounds<Pixels>>,
}

struct StripFixture {
    width: f32,
    compact: bool,
    style: PaneStyle,
    left: bool,
    title: &'static str,
    bounds: Rc<RefCell<StripBounds>>,
    restores: Rc<Cell<usize>>,
}

impl Render for StripFixture {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::theme::Theme::kiln();
        let bounds = self.bounds.clone();
        let restores = self.restores.clone();
        let group = crate::chrome::frame::ButtonGroup::FALLBACK;
        let empty = Default::default();
        let groups = if self.left { [group, empty] } else { [empty, group] };
        let pads = super::row_pads(groups, crate::chrome::stage_edges(self.style));
        let tight = super::tight_pane_controls(px(self.width), self.compact, groups, pads);
        let restore = super::presenter_restore_button(&theme, self.compact, tight)
            .on_prepaint(move |rect, _, _| bounds.borrow_mut().restore = Some(rect))
            .on_click(move |_, _, _| restores.set(restores.get() + 1));
        let bounds = self.bounds.clone();
        let controls = group
            .render_named(self.left, &theme, window, None, tight, None)
            .map(|group| group.on_prepaint(move |rect, _, _| bounds.borrow_mut().controls = Some(rect)));
        let buttons = if self.left { [controls, None] } else { [None, controls] };
        let bounds = self.bounds.clone();
        let row = super::presenter_title_row(
            super::presenter_title_content(&super::PresenterTitle::plain(self.title), false, &theme),
            &theme,
            window,
            restore,
            buttons,
            tight.is_none().then_some(pads),
            |_, _| {},
        )
        .on_prepaint(move |rect, _, _| bounds.borrow_mut().row = Some(rect));
        let bounds = self.bounds.clone();
        div().w(px(self.width)).h(px(100.0)).flex().flex_col().child(row).child(
            div().flex_1().min_h_0().w_full().on_prepaint(move |rect, _, _| bounds.borrow_mut().stage = Some(rect)),
        )
    }
}

#[::core::prelude::v1::test]
fn pane_restore_and_three_window_controls_fit_the_smallest_float_on_either_side() {
    with_test_workspace(
        module_path!(),
        "pane_restore_and_three_window_controls_fit_the_smallest_float_on_either_side",
        |_, cx| {
            // A peer can supply an 80 px card even though the local resize floor is 180 px.
            for width in [80.0, 150.0, 180.0] {
                for left in [false, true] {
                    for title in ["Pane", "A synthetic pane title that must yield its width to every control"] {
                        let bounds = Rc::new(RefCell::new(StripBounds::default()));
                        let restores = Rc::new(Cell::new(0));
                        let fixture = cx
                            .open_window_sync(Default::default(), |window, cx| {
                                window.set_rem_size(px(14.0));
                                cx.new(|_| StripFixture {
                                    width,
                                    compact: true,
                                    style: PaneStyle::Comfortable,
                                    left,
                                    title,
                                    bounds: bounds.clone(),
                                    restores: restores.clone(),
                                })
                            })
                            .unwrap();
                        cx.update_window(fixture.into(), |_, window, cx| {
                            window.draw(cx).clear(cx);
                            let (row, restore, controls, stage) = {
                                let bounds = bounds.borrow();
                                (
                                    bounds.row.unwrap(),
                                    bounds.restore.unwrap(),
                                    bounds.controls.unwrap(),
                                    bounds.stage.unwrap(),
                                )
                            };
                            assert_eq!(row.size, size(px(width), px(super::TITLE_H)));
                            let (button_width, group_width, padding) =
                                if width == 80.0 { (18.0, 54.0, 4.0) } else { (22.0, 70.0, 8.0) };
                            assert_eq!(restore.size, size(px(button_width), px(22.0)));
                            assert_eq!(controls.size, size(px(group_width), px(22.0)));
                            for control in [restore, controls] {
                                assert!(control.left() >= row.left() + px(padding));
                                assert!(control.right() <= row.right() - px(padding));
                                assert!(control.top() >= row.top());
                                assert!(control.bottom() <= row.bottom());
                            }
                            if left {
                                assert!(controls.right() <= restore.left());
                            } else {
                                assert!(restore.right() <= controls.left());
                            }
                            assert_eq!(stage.size, size(px(width), px(100.0 - super::TITLE_H)));
                            assert_eq!(stage.top(), row.bottom());
                            press(window, cx, restore.center(), 1);
                            release(window, cx, restore.center());
                            assert_eq!(restores.get(), 1, "Restore must remain clickable at {width}px, left={left}");
                            let close = point(controls.right() - px(button_width / 2.0), controls.center().y);
                            press(window, cx, close, 1);
                            release(window, cx, close);
                        })
                        .unwrap();
                        assert!(fixture.read(cx).is_err(), "Close must remain clickable at {width}px, left={left}");
                    }
                }
            }
        },
    );
}

#[::core::prelude::v1::test]
fn pane_window_titles_keep_host_in_a_narrow_strip() {
    with_test_workspace(module_path!(), "pane_window_titles_keep_host_in_a_narrow_strip", |owner, cx| {
        owner
            .update(cx, |_, window, _| {
                let width = px(220.0);
                let base = "Build and test the entire application before lunch";
                for host in ["Lab Beta", "Another host"] {
                    let title = super::PresenterTitle::pane(base.into(), Some(host));
                    for suspended in [false, true] {
                        let line = super::presenter_title_line(&title, suspended, width, transparent_black(), window)
                            .expect("visible strip title");
                        assert!(line.text.ends_with(host), "visible strip title: {}", line.text);
                        assert!(line.text.contains("… · "));
                        assert!(line.width <= width);
                        assert_eq!(
                            title.full(suspended).as_ref(),
                            format!("{base} · {host}{}", super::presenter_status(suspended))
                        );
                    }
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn tab_presenter_keeps_its_text_restore_button() {
    with_test_workspace(module_path!(), "tab_presenter_keeps_its_text_restore_button", |_, cx| {
        for left in [false, true] {
            let bounds = Rc::new(RefCell::new(StripBounds::default()));
            let fixture = cx
                .open_window_sync(Default::default(), |window, cx| {
                    window.set_rem_size(px(14.0));
                    cx.new(|_| StripFixture {
                        width: 530.0,
                        compact: false,
                        style: PaneStyle::Comfortable,
                        left,
                        title: "Synthetic tab",
                        bounds: bounds.clone(),
                        restores: Rc::new(Cell::new(0)),
                    })
                })
                .unwrap();
            cx.update_window(fixture.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let restore = bounds.borrow().restore.unwrap();
                assert!(restore.size.width > px(100.0), "tab Restore must keep its full label and padding");
                assert_eq!(bounds.borrow().row.unwrap().size.height, px(super::TITLE_H));
                window.remove_window();
            })
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn strip_window_controls_keep_the_pane_button_edge() {
    with_test_workspace(module_path!(), "strip_window_controls_keep_the_pane_button_edge", |_, cx| {
        // The pane area inset plus the header's button inset.
        for (style, edge) in [(PaneStyle::Comfortable, 12.0), (PaneStyle::Compact, 6.0)] {
            for compact in [false, true] {
                for left in [false, true] {
                    let bounds = Rc::new(RefCell::new(StripBounds::default()));
                    let fixture = cx
                        .open_window_sync(Default::default(), |window, cx| {
                            window.set_rem_size(px(14.0));
                            cx.new(|_| StripFixture {
                                width: 530.0,
                                compact,
                                style,
                                left,
                                title: "Synthetic tab",
                                bounds: bounds.clone(),
                                restores: Rc::new(Cell::new(0)),
                            })
                        })
                        .unwrap();
                    cx.update_window(fixture.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        let (row, controls) = {
                            let bounds = bounds.borrow();
                            (bounds.row.unwrap(), bounds.controls.unwrap())
                        };
                        let what = format!("{style:?}, compact={compact}, left={left}");
                        if left {
                            assert_eq!(controls.left() - row.left(), px(edge), "{what}");
                        } else {
                            assert_eq!(row.right() - controls.right(), px(edge), "{what}");
                        }
                        window.remove_window();
                    })
                    .unwrap();
                }
            }
        }
    });
}

#[::core::prelude::v1::test]
fn only_sidebar_layouts_arm_a_window_move_from_the_pane_inset() {
    with_test_workspace(
        module_path!(),
        "only_sidebar_layouts_arm_a_window_move_from_the_pane_inset",
        |workspace, cx| {
            for layout in [ToolbarLayout::Left, ToolbarLayout::Right, ToolbarLayout::Above, ToolbarLayout::Below] {
                for open in [true, false] {
                    for style in [PaneStyle::Comfortable, PaneStyle::Compact] {
                        workspace
                            .update(cx, |ws, _, _| {
                                ws.on_view(focused_pane_view("com.superlogical.terminal.shell"));
                                ws.settings.toolbar_layout = layout;
                                ws.settings.pane_style = style;
                                ws.settings.pane_headers = HeaderMode::Always;
                                ws.sidebar_open = open;
                                ws.motion = crate::motion::Style::Off;
                                ws.surface.last_click = None;
                            })
                            .unwrap();
                        cx.update_window(workspace.into(), |view, window, cx| {
                            window.draw(cx).clear(cx);
                            let view = view.downcast::<Workspace>().unwrap();
                            let pane = view.read(cx).surface.stage_area;
                            let strip = point(pane.center().x, pane.top() - px(1.0));
                            let header = point(strip.x, pane.top() + px(10.0));
                            for (position, moves_window) in [(strip, layout.has_sidebar()), (header, false)] {
                                press(window, cx, position, 1);
                                assert_eq!(
                                    view.read(cx).sidebar_top_press,
                                    moves_window.then_some(position),
                                    "{layout:?}, open={open}, {style:?}, position={position:?}"
                                );
                                release(window, cx, position);
                                assert!(view.read(cx).sidebar_top_press.is_none());
                            }
                        })
                        .unwrap();
                    }
                }
            }
        },
    );
}

fn move_pointer(window: &mut Window, cx: &mut App, position: Point<Pixels>, held: bool) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: held.then_some(MouseButton::Left),
            ..Default::default()
        }),
        cx,
    );
}

fn press(window: &mut Window, cx: &mut App, position: Point<Pixels>, click_count: usize) {
    move_pointer(window, cx, position, false);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        }),
        cx,
    );
}

fn release(window: &mut Window, cx: &mut App, position: Point<Pixels>) {
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

#[::core::prelude::v1::test]
fn strip_tracks_motion_and_release_without_a_terminal_stage() {
    with_test_workspace(module_path!(), "strip_tracks_motion_and_release_without_a_terminal_stage", |template, cx| {
        let rt = template.read(cx).unwrap().rt.clone();
        for link in [
            Link::Up,
            Link::Paused { host_name: "Test Host".into(), resume_session: None },
            Link::Disconnected { host_name: "Test Host".into(), resume_session: None },
        ] {
            let workspace = cx
                .open_window_sync(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        let mut ws = test_workspace_root(&rt, window, cx);
                        // Exercise title chrome without opening a transport or changing host settings.
                        match &link {
                            Link::Up => mark_test_attached(&mut ws),
                            Link::Paused { host_name, .. } => hold_test_root(&mut ws, true, host_name),
                            Link::Disconnected { host_name, .. } => hold_test_root(&mut ws, false, host_name),
                            _ => unreachable!(),
                        }
                        assert_eq!(ws.status(), &link);
                        ws
                    })
                })
                .unwrap();
            workspace
                .update(cx, |ws, _, cx| {
                    let empty = serde_json::json!({"session_id": "empty", "windows": []});
                    assert!(install_test_switch(ws, "empty", empty, cx));
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.settings.pane_style = PaneStyle::Comfortable;
                    assert!(ws.shows_empty_session());
                })
                .unwrap();
            cx.update_window(workspace.into(), |view, window, cx| {
                window.draw(cx).clear(cx);
                let view = view.downcast::<Workspace>().unwrap();
                let start = point(crate::chrome::frame_viewport(window).width * 0.75, px(5.0));
                press(window, cx, start, 1);
                assert_eq!(view.read(cx).sidebar_top_press, Some(start), "{link:?}");
                move_pointer(window, cx, start + point(px(2.0), px(0.0)), true);
                assert_eq!(view.read(cx).sidebar_top_press, Some(start));
                move_pointer(window, cx, start + point(px(2.0), px(16.0)), true);
                assert!(view.read(cx).sidebar_top_press.is_none(), "{link:?}: motion did not take the pending move");
                release(window, cx, start);

                press(window, cx, start, 1);
                assert_eq!(view.read(cx).sidebar_top_press, Some(start));
                release(window, cx, start + point(px(0.0), px(16.0)));
                assert!(view.read(cx).sidebar_top_press.is_none(), "{link:?}: release did not clear the pending move");
                window.remove_window();
            })
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn strip_requires_a_platform_double_click_on_the_same_title_area() {
    with_test_workspace(
        module_path!(),
        "strip_requires_a_platform_double_click_on_the_same_title_area",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.settings.pane_style = PaneStyle::Comfortable;
                    ws.sidebar_open = false;
                    ws.motion = crate::motion::Style::Off;
                })
                .unwrap();
            cx.update_window(workspace.into(), |view, window, cx| {
                window.draw(cx).clear(cx);
                let view = view.downcast::<Workspace>().unwrap();
                let width = crate::chrome::frame_viewport(window).width;
                let first = point(width * 0.25, px(5.0));
                let second = point(width * 0.75, px(5.0));

                press(window, cx, first, 1);
                release(window, cx, first);
                press(window, cx, second, 1);
                assert_eq!(
                    view.read(cx).sidebar_top_press,
                    Some(second),
                    "a distant single click must arm another move"
                );
                release(window, cx, second);
                press(window, cx, second, 2);
                assert!(view.read(cx).sidebar_top_press.is_none(), "a genuine double-click must not arm a move");
                release(window, cx, second);

                // The platform may count a press starting outside the drag area.
                press(window, cx, second, 2);
                assert_eq!(
                    view.read(cx).sidebar_top_press,
                    Some(second),
                    "a double-click without a preceding strip press must arm a move"
                );
                release(window, cx, second);
            })
            .unwrap();
        },
    );
}
