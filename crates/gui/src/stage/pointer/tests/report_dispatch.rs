use super::*;
use crate::settings::SidebarSwipeMode;
use crate::workspace::{
    Command, Drag, Workspace,
    tests::{
        replace_test_terminal_stream, seed_test_terminal_follower, test_terminal_registration,
        with_test_native_input_workspace, with_test_workspace,
    },
};
use MouseButton::{Left, Middle, Right};
use gpui_kit::{
    App, AppContext, ClipboardItem, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollEvent, ScrollSource, TouchPhase, VisualTestContext, WindowHandle,
};
use serde_json::json;

fn draw(workspace: WindowHandle<Workspace>, cx: &mut App) {
    cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

fn input(workspace: WindowHandle<Workspace>, cx: &mut App, events: impl IntoIterator<Item = PlatformInput>) {
    cx.update_window(workspace.into(), |_, window, cx| {
        for event in events {
            window.dispatch_event(event, cx);
        }
    })
    .unwrap();
}

fn down(button: MouseButton, position: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false })
}

fn up(button: MouseButton, position: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 })
}

fn motion(position: Point<Pixels>, pressed_button: MouseButton, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(pressed_button), modifiers })
}

fn scroll(position: Point<Pixels>, x: f32, y: f32) -> PlatformInput {
    PlatformInput::Scroll(ScrollEvent {
        position,
        delta: ScrollDelta::Lines(point(x, y)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    })
}

fn tracking_panes(ws: &mut Workspace, mode: &[u8], split: bool) {
    let mut view = preview_view();
    let layer = &mut view["windows"][0]["layers"][0];
    layer["kind"] = json!("tiled");
    layer["layout"] = if split {
        json!({"split": {"direction": "horizontal", "ratio": 0.5,
            "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}})
    } else {
        json!({"block_id": "b1"})
    };
    if split {
        let blocks = layer["blocks"].as_array_mut().unwrap();
        let mut second = blocks[0].clone();
        second["block_id"] = json!("b2");
        blocks.push(second);
    }
    preview_workspace_with_view(ws, mode, view);
    if split {
        install_test_mirror(ws, "b2", mouse_pane(mode));
    }
}

fn at(grid: GridView, col: f32) -> Point<Pixels> {
    grid.origin + point(grid.cell_w * col, grid.line_h * 1.5)
}

fn finger_scroll(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    modifiers: Modifiers,
    phase: TouchPhase,
    x: f32,
    y: f32,
) {
    gpui_kit::with_finger_pointer_scroll(|| {
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(x, y)),
            modifiers,
            touch_phase: phase,
            source: ScrollSource::Pointer,
        });
    });
}

fn assert_reports<const N: usize>(ws: &Workspace, reports: [&str; N]) {
    assert_eq!(ws.test_writes.take(), reports.map(|s| ("b1".to_owned(), s.as_bytes().to_vec())));
}

fn ctrl_hover(workspace: WindowHandle<Workspace>, cx: &mut App, position: Point<Pixels>) {
    let modifiers = Modifiers { control: true, ..Default::default() };
    input(workspace, cx, [PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers })]);
}

fn painted_site(workspace: WindowHandle<Workspace>, cx: &mut App) -> Option<gpui_kit::SharedString> {
    crate::link_hint::PAINTED_SITE.take();
    draw(workspace, cx);
    crate::link_hint::PAINTED_SITE.take()
}

mod link_gestures;
mod reporting;
mod scroll_bottom;
mod swipe_and_scroll;
