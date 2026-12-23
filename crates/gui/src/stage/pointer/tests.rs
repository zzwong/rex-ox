//! Pointer routing regressions for the stage's handlers and click policy.

use std::time::Instant;

use gpui_kit::{ScrollDelta, point, px, size};
use rex_core::pane::Wheel;

use super::{
    CustomSchemes, Drag, Press, ReportWheel, ScrollRoute, ScrollRows, SelectionClick, Term, links, press_action,
    report_mods, scroll_in_pane, scroll_route, terminal_entries, wheel_delta,
};
use crate::{
    settings::ToolbarLayout,
    stage::{
        GridView,
        tests::{
            box_at, drag_narrower, mouse_pane, mouse_term, painted_view, preview_view, preview_workspace,
            preview_workspace_with_view,
        },
    },
    workspace::tests::{feed_test_terminal, install_test_mirror},
};

mod exit_notes;
mod menu;
mod report_dispatch;
mod wheel_and_links;

fn press(
    button: gpui_kit::MouseButton,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    alt: bool,
) -> gpui_kit::MouseDownEvent {
    gpui_kit::MouseDownEvent {
        button,
        position,
        modifiers: gpui_kit::Modifiers { alt, ..gpui_kit::Modifiers::default() },
        click_count: 1,
        first_mouse: false,
    }
}

fn exited_panes(ws: &mut crate::workspace::Workspace, code: Option<i64>, headers: crate::settings::HeaderMode) {
    use serde_json::json;
    ws.settings.focus_follows_mouse = false;
    ws.settings.pane_headers = headers;
    let mut view = preview_view();
    let tab = &mut view["windows"][0];
    tab["focused_block_id"] = json!("b2");
    let layer = &mut tab["layers"][0];
    layer["kind"] = json!("tiled");
    layer["layout"] = json!({"split": {"direction": "horizontal", "ratio": 0.5,
        "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}});
    let blocks = layer["blocks"].as_array_mut().unwrap();
    let mut second = blocks[0].clone();
    second["block_id"] = json!("b2");
    blocks.push(second);
    preview_workspace_with_view(ws, b"", view);
    let mut pane = mouse_pane(b"lab$ exit 3");
    pane.exit_code = code;
    install_test_mirror(ws, "b1", pane);
    install_test_mirror(ws, "b2", mouse_pane(b"lab$ "));
}
