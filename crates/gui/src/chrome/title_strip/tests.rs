use gpui_kit::{
    App, AppContext, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, Window, point, px,
};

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
                .open_window(Default::default(), |window, cx| {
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
