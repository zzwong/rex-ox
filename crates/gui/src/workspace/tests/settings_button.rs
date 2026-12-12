//! The Settings button ends the toolbar's buttons, or the sidebar's bottom row
//! when the sidebar is shown, and the Quick Terminal leaves it out.

use gpui_kit::{Modifiers, VisualTestContext, WindowHandle, px, size};
use serde_json::json;

use super::{install_test_switch, mark_test_attached, with_test_native_input_workspace};
use crate::{
    motion::Style,
    settings::{ToolbarBehavior, ToolbarLayout},
    settings_window::SettingsWindow,
    workspace::{Workspace, WorkspaceRole},
};

const LAYOUTS: [ToolbarLayout; 4] =
    [ToolbarLayout::Above, ToolbarLayout::Below, ToolbarLayout::Left, ToolbarLayout::Right];

fn view(revision: u64) -> serde_json::Value {
    json!({"session_id": "fixture", "revision": revision, "active_window_id": "w", "windows": [{
        "window_id": "w", "focused_block_id": "a",
        "layers": [{"layer_id": "base", "kind": "tiled", "blocks": [{"block_id": "a"}], "layout": {"block_id": "a"}}],
    }]})
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

fn arrange(
    cx: &mut VisualTestContext,
    workspace: WindowHandle<Workspace>,
    layout: ToolbarLayout,
    sidebar: bool,
    role: WorkspaceRole,
    revision: u64,
) {
    workspace
        .update(cx, |ws, _, cx| {
            ws.motion = Style::Off;
            ws.role = role;
            ws.settings.toolbar_layout = layout;
            ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
            ws.sidebar_open = sidebar;
            mark_test_attached(ws);
            assert!(install_test_switch(ws, "fixture", view(revision), cx));
        })
        .unwrap();
    draw(cx);
}

fn with_window(name: &'static str, test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext)) {
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
        test(workspace, cx);
    });
}

#[::core::prelude::v1::test]
fn settings_button_ends_the_toolbar_or_the_sidebar_bottom_row() {
    with_window("settings_button_ends_the_toolbar_or_the_sidebar_bottom_row", |workspace, cx| {
        let mut revision = 0;
        for layout in LAYOUTS {
            for sidebar in [true, false] {
                revision += 1;
                arrange(cx, workspace, layout, sidebar, WorkspaceRole::Normal, revision);
                let what = format!("{layout:?}, sidebar {}", if sidebar { "shown" } else { "hidden" });
                let in_toolbar = cx.debug_bounds("toolbar-settings");
                let in_sidebar = cx.debug_bounds("sidebar-settings");
                if !layout.has_sidebar() {
                    let settings = in_toolbar.unwrap_or_else(|| panic!("{what}: the toolbar has Settings"));
                    let new_tab = cx.debug_bounds("toolbar-new-tab").expect("the toolbar has New Tab");
                    let commands = cx.debug_bounds("toolbar-commands").expect("the toolbar has Command Palette");
                    assert!(commands.right() <= new_tab.left(), "{what}");
                    assert!(new_tab.right() <= settings.left(), "{what}: Settings follows New Tab");
                    assert!(settings.left() - new_tab.right() < px(4.0), "{what}: Settings sits beside New Tab");
                    assert_eq!(settings.size, new_tab.size, "{what}: Settings matches its neighbours");
                    assert_eq!(settings.center().y, new_tab.center().y, "{what}");
                    assert!(in_sidebar.is_none(), "{what}: no sidebar Settings without a sidebar");
                } else if sidebar {
                    let settings =
                        in_sidebar.unwrap_or_else(|| panic!("{what}: the sidebar's bottom row has Settings"));
                    let new_session = cx.debug_bounds("sidebar-new-session").expect("the sidebar has New Session");
                    let add_host = cx.debug_bounds("sidebar-add-host").expect("the sidebar has Add Remote Host");
                    assert!(new_session.right() <= add_host.left(), "{what}");
                    assert!(add_host.right() <= settings.left(), "{what}: Settings ends the bottom row");
                    assert_eq!(settings.size, new_session.size, "{what}: Settings matches its neighbours");
                    assert_eq!(settings.center().y, new_session.center().y, "{what}");
                    assert!(in_toolbar.is_none(), "{what}: the sidebar layouts have no toolbar Settings");
                } else {
                    // With the sidebar hidden these layouts draw none of the
                    // window's own buttons; the shortcut and palette remain.
                    assert!(in_toolbar.is_none() && in_sidebar.is_none(), "{what}");
                    assert!(cx.debug_bounds("toolbar-new-tab").is_none(), "{what}");
                }
            }
        }
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_has_no_settings_button() {
    with_window("quick_terminal_has_no_settings_button", |workspace, cx| {
        let mut revision = 0;
        for layout in LAYOUTS {
            for sidebar in [true, false] {
                revision += 1;
                arrange(cx, workspace, layout, sidebar, WorkspaceRole::Quick, revision);
                let painted = workspace.read_with(cx, |ws, _| !ws.surface.painted.is_empty()).unwrap();
                assert!(painted, "{layout:?} sidebar {sidebar}: the Quick Terminal draws its pane");
                assert!(cx.debug_bounds("toolbar-settings").is_none(), "{layout:?} sidebar {sidebar}");
                assert!(cx.debug_bounds("sidebar-settings").is_none(), "{layout:?} sidebar {sidebar}");
            }
        }
    });
}

fn settings_windows(cx: &mut VisualTestContext) -> Vec<WindowHandle<SettingsWindow>> {
    cx.update(|_, cx| cx.windows().into_iter().filter_map(|w| w.downcast::<SettingsWindow>()).collect())
}

#[::core::prelude::v1::test]
fn settings_button_opens_settings_and_then_focuses_it() {
    with_window("settings_button_opens_settings_and_then_focuses_it", |workspace, cx| {
        for (revision, (layout, id)) in
            (1..).zip([(ToolbarLayout::Above, "toolbar-settings"), (ToolbarLayout::Left, "sidebar-settings")])
        {
            arrange(cx, workspace, layout, true, WorkspaceRole::Normal, revision);
            let mut first = None;
            for click in 0..2 {
                cx.update(|window, _| window.activate_window());
                draw(cx);
                assert_eq!(cx.update(|_, cx| cx.active_window()), Some(workspace.into()), "{layout:?} click {click}");
                let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{layout:?}: {id} is drawn")).center();
                cx.simulate_click(at, Modifiers::default());
                cx.run_until_parked();
                let open = settings_windows(cx);
                assert_eq!(open.len(), 1, "{layout:?} click {click}: one Settings window serves the app");
                let linked = workspace.read_with(cx, |ws, _| ws.settings_window).unwrap();
                assert_eq!(linked, Some(open[0]), "{layout:?} click {click}: the click opened Settings");
                assert_eq!(*first.get_or_insert(open[0]), open[0], "{layout:?} click {click}");
                if click == 1 {
                    let active = cx.update(|_, cx| cx.active_window());
                    assert_eq!(active, Some(open[0].into()), "{layout:?}: the second click focuses the open Settings");
                }
            }
            let open = settings_windows(cx);
            cx.update(|_, cx| open[0].update(cx, |_, window, _| window.remove_window()).unwrap());
            cx.run_until_parked();
        }
    });
}
