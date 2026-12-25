use super::*;
use crate::contextmenu::Entry;

fn with_presenter_test(name: &str, run: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
    with_test_workspace_using(module_path!(), name, true, run);
}

/// The file browser has the interface that this client draws as a terminal.
fn show_browser(ws: &mut Workspace, floating: bool) {
    let mut view = commands_view(floating);
    view["revision"] = json!(2);
    for layer in view["windows"][1]["layers"].as_array_mut().unwrap() {
        for row in layer["blocks"].as_array_mut().unwrap() {
            row["ui"] = json!(["terminal"]);
            if row["block_id"] == TARGET {
                row["creator_name"] = json!("com.superlogical.fs");
                row["flavor"] = json!("com.superlogical.fs.browser");
            }
        }
    }
    rex_core::block_view::stamp_rows(&mut view, 73);
    show_test_snapshot(ws, view);
    assert!(ws.is_terminal_block(TARGET));
}

fn refused(name: &str, action: &'static str, pane_window: bool, why: &'static str) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, presenter) = setup_scoped_commands(owner, cx, action, pane_window, pane_window);
        owner.update(cx, |ws, _, _| show_browser(ws, pane_window)).unwrap();
        press(presenter, cx, &binding_press());
        let token = presenter.read(cx).unwrap().token;
        let ws = owner.read(cx).unwrap();
        assert_eq!(ws.surface_for(SurfaceKey::Presenter(token)).unwrap().pane_window_notice, Some(why));
        assert!(ws.toast.is_none(), "the notice belongs to the window in use");
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn a_tab_window_clears_only_a_terminal() {
    let name = "a_tab_window_clears_only_a_terminal";
    refused(name, "pane.clear_terminal", false, "Only a terminal pane can be cleared");
}

#[::core::prelude::v1::test]
fn a_pane_window_resets_only_a_terminal() {
    let name = "a_pane_window_resets_only_a_terminal";
    refused(name, "pane.reset_terminal", true, "Only a terminal pane can be reset");
}

#[::core::prelude::v1::test]
fn a_pane_windows_menu_clears_only_a_terminal() {
    with_presenter_test("a_pane_windows_menu_clears_only_a_terminal", |owner, cx| {
        let (_rt, _peer, _presenter) = setup_scoped_commands(owner, cx, "pane.copy_id", true, true);
        owner
            .update(cx, |ws, _, _| {
                let key = SurfaceKey::Presenter(ws.lent_pane_presenter(TARGET).unwrap());
                for terminal in [true, false] {
                    if !terminal {
                        show_browser(ws, true);
                    }
                    let menu = ws.with_surface(key, |ws| ws.terminal_menu(TARGET)).unwrap();
                    let rows = menu
                        .into_iter()
                        .find_map(|entry| match entry {
                            Entry::Item(item) if item.label.as_ref() == "Terminal" => item.submenu,
                            _ => None,
                        })
                        .unwrap();
                    let enabled = |title: &str| {
                        rows.iter().any(
                            |entry| matches!(entry, Entry::Item(item) if item.label.as_ref() == title && item.enabled),
                        )
                    };
                    assert_eq!(enabled("Clear Terminal"), terminal);
                    assert_eq!(enabled("Reset Terminal"), terminal);
                    assert!(enabled("Select All") && enabled("Rename Pane…"));
                }
            })
            .unwrap();
    });
}
