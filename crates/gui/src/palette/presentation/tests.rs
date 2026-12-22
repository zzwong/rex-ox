use std::sync::Arc;

use gpui_wgpu::CosmicTextSystem;
use serde_json::json;

use super::*;
use crate::{
    marks::test_scene::SceneProbe,
    palette::{CommandAvailability, rows::mode_items},
    tab_menu::TabMoveUnavailable,
    workspace::tests::{test_workspace_child, test_workspace_root},
};

struct RowScene {
    item: Item,
    width: f32,
    look: crate::anything::Look,
}

impl Render for RowScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::kiln();
        let m = crate::fuzzy::score("st", &self.item.title).unwrap();
        card(&theme, self.width).child(row(&self.item, &m, false, true, &theme, &self.look, None))
    }
}

#[::core::prelude::v1::test]
fn palette_detail_yields_to_the_painted_title() {
    if !test_workspace_child(module_path!(), "palette_detail_yields_to_the_painted_title", |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let probe = SceneProbe::default();
    let mut app = probe.app_with_text_system(Arc::new(CosmicTextSystem::new("IBM Plex Sans")));
    let theme = Theme::kiln();
    let mut paint = |width, title, detail: Option<&str>, keys| {
        let item = Item { detail: detail.map(str::to_owned), keys, ..Item::new(title, Action::Back) };
        let window = app
            .open_window(size(px(width), px(80.0)), |window, cx| {
                gpui_kit::init(cx);
                let workspace = cx.new(|cx| test_workspace_root(rt.handle(), window, cx));
                let look = crate::anything::Look::of(workspace.read(cx), Instant::now());
                cx.new(|_| RowScene { item, width, look })
            })
            .unwrap();
        app.update_window(window.into(), |_, window, _| {
            let scene = probe.capture(window);
            let bounds = |colors: &[Hsla]| {
                scene
                    .glyphs
                    .iter()
                    .filter(|glyph| colors.contains(&glyph.color))
                    .map(|glyph| glyph.bounds.intersect(&glyph.content_mask.bounds))
                    .filter(|glyph| !glyph.is_empty())
                    .reduce(|a, b| a.union(&b))
            };
            (
                bounds(&[color(theme.text), color(theme.accent)]).unwrap(),
                bounds(&[color(theme.faint)]),
                bounds(&[color(theme.muted)]),
            )
        })
        .unwrap()
    };

    let title = "Stop Forwarding 127.0.0.1:48650";
    let detail = Some("127.0.0.1:48650 on the lab server");
    let (wide_title, wide_detail, _) = paint(720.0, title, detail, None);
    let (title_ink, detail_ink, _) = paint(360.0, title, detail, None);
    let detail_ink = detail_ink.expect("the detail still has room to paint");
    assert!(title_ink.right() <= detail_ink.left(), "title {title_ink:?} overlaps detail {detail_ink:?}");
    assert_eq!(title_ink, wide_title, "the full title should fit");
    assert!(detail_ink.size.width < wide_detail.unwrap().size.width);

    let long_title = "Stop Forwarding a very long synthetic endpoint that takes more than the width of one row";
    let keys = Some("Ctrl+P".to_owned());
    let (short_title, detail, shortcut) = paint(360.0, "Stop", Some("Lab"), keys.clone());
    let (short_only, _, shortcut_only) = paint(360.0, "Stop", None, keys.clone());
    let (_, wide_short_detail, _) = paint(720.0, "Stop", Some("Lab"), keys.clone());
    let (wide_long, _, _) = paint(960.0, long_title, Some("Lab"), keys.clone());
    let (long, long_detail, long_shortcut) = paint(360.0, long_title, Some("Lab"), keys);
    assert_eq!(short_title, short_only);
    let shortcut = shortcut.expect("a trailing shortcut");
    assert_eq!(Some(shortcut), shortcut_only);
    assert_eq!(Some(shortcut), long_shortcut);
    assert_eq!(detail, wide_short_detail);
    assert!(detail.unwrap().right() < shortcut.left());
    assert!(long.size.width < wide_long.size.width);
    assert!(long.right() < shortcut.left());
    assert!(long_detail.is_none(), "an overlong title leaves no room for detail");
}

#[::core::prelude::v1::test]
fn command_option_exports_selection_and_availability_without_changing_row_id() {
    let title = "Move Tab to New Window";
    let action = Action::Run(Command::MoveTabToNewWindow);
    let availability = CommandAvailability { tab_move: Some(TabMoveUnavailable::OnlyTab), ..Default::default() };
    for (reason, selected, interactive) in
        [(availability.why(&action), true, true), (None, false, true), (None, true, false)]
    {
        let row = result_option(
            div().id("command").on_click(|_, _, _| {}),
            title.into(),
            None,
            selected,
            reason,
            interactive,
        );
        assert_eq!(Element::id(&row), Some("command".into()));
        let mut node = accesskit::Node::new(row.a11y_role().unwrap());
        row.write_a11y_info(&mut node);
        assert_eq!(node.role(), accesskit::Role::ListBoxOption);
        assert_eq!(node.label(), Some(title));
        assert_eq!(node.is_selected(), Some(selected));
        assert_eq!(node.is_disabled(), !interactive || reason.is_some());
        assert_eq!(node.description(), reason);
        assert_eq!(node.supports_action(accesskit::Action::Click), interactive && reason.is_none());
    }
}

#[::core::prelude::v1::test]
fn command_keycaps_keep_the_shortcut_in_the_accessible_description() {
    let hint = crate::keybind::Keymap::default().hint(&Command::OpenPalette).unwrap();
    for unavailable in [None, Some("Unavailable")] {
        let row = result_option(div().id("command"), "Command Palette".into(), Some(&hint), true, unavailable, true);
        let mut node = accesskit::Node::new(row.a11y_role().unwrap());
        row.write_a11y_info(&mut node);
        assert_eq!(node.description(), unavailable.or(Some("Ctrl+Shift+P")));
    }
}

fn palette_nodes(cx: &mut VisualTestContext) -> Vec<serde_json::Value> {
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let tree: serde_json::Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
        tree["nodes"].as_object().unwrap().values().map(|node| node["aria"].clone()).collect()
    })
}

#[::core::prelude::v1::test]
fn close_session_cancel_exports_both_back_shortcuts() {
    use crate::workspace::tests::{install_test_terminal_peer, show_test_snapshot, with_test_native_input_workspace};
    with_test_native_input_workspace(
        module_path!(),
        "close_session_cancel_exports_both_back_shortcuts",
        |workspace, cx| {
            let _peer = workspace
                .update(cx, |ws, window, cx| {
                    let peer = install_test_terminal_peer(ws);
                    show_test_snapshot(
                        ws,
                        json!({
                            "session_id": "fixture", "active_window_id": null,
                            "windows": []
                        }),
                    );
                    ws.open_palette(Mode::Commands, window, cx);
                    ws.push_page(Mode::Confirm(Command::CloseSession), window, cx);
                    let palette = ws.palette.as_mut().unwrap();
                    palette.selected =
                        palette.shown.iter().position(|(i, _)| palette.items[*i].title == "Cancel").unwrap();
                    peer
                })
                .unwrap();
            let nodes = palette_nodes(cx);
            for value in ["Back Esc", "Back ↩"] {
                assert_eq!(nodes.iter().filter(|node| node["value"] == value).count(), 1, "{value}");
            }
        },
    );
}

#[::core::prelude::v1::test]
fn change_keybinding_exposes_the_selected_chord() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "change_keybinding_exposes_the_selected_chord",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    ws.push_page(Mode::Keybinding { id: "session.new", title: "New Session".into() }, window, cx);
                })
                .unwrap();
            let nodes = palette_nodes(cx);
            assert!(nodes.iter().any(|node| node["label"] == "Ctrl+Shift+N" && node["selected"] == true));
        },
    );
}

#[::core::prelude::v1::test]
fn package_palette_refuses_shared_tarball_shortcuts() {
    crate::workspace::tests::with_test_clipboard_workspace_configured(
        module_path!(),
        "package_palette_refuses_shared_tarball_shortcuts",
        |child, _| {
            child.env("FLATPAK_ID", "invalid.example.LabAlpha");
        },
        |workspace, app| {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.settings =
                            crate::settings::Settings::parse(r#"{"shortcuts":{"client.update.install":"Alt+F9"}}"#);
                        ws.open_palette(Mode::Commands, window, cx);
                        ws.push_page(
                            Mode::Keybinding { id: "client.about", title: crate::ABOUT_REX_OX.into() },
                            window,
                            cx,
                        );
                        ws.palette_shortcut_key(&gpui_kit::Keystroke::parse("alt-f9").unwrap(), window, cx);
                        let warning = ws.palette.as_ref().unwrap().key_error.as_ref().unwrap();
                        assert_eq!(
                            warning.as_ref(),
                            "Alt+F9 is saved for Install Update and Relaunch on tarball installs."
                        );
                        assert!(ws.keys.hint(&crate::workspace::Command::About).is_none());
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn keybinding_conflict_paints_caps_and_exports_the_sentence() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "keybinding_conflict_paints_caps_and_exports_the_sentence",
        |workspace, cx| {
            let ink = workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    ws.push_page(Mode::Keybinding { id: "session.new", title: "New Session".into() }, window, cx);
                    ws.palette_shortcut_key(&gpui_kit::Keystroke::parse("ctrl-shift-t").unwrap(), window, cx);
                    ws.theme = crate::marks::test_tones::faint_tones(false);
                    ws.settings.tint_with_theme = true;
                    let theme = ws.interface_theme();
                    let ink = crate::keycaps::legible_ink(&theme, theme.danger, theme.raised);
                    assert_ne!(ink.text, color(theme.danger), "the text is adjusted");
                    color(theme.danger)
                })
                .unwrap();
            let nodes = palette_nodes(cx);
            assert!(nodes.iter().any(|node| node["value"] == "Ctrl+Shift+T is already New Tab"));
            cx.update(|window, _| {
                let mut caps: Vec<_> = window
                    .painted_quads()
                    .into_iter()
                    .filter(|q| {
                        q.bounds.size.height == px(crate::keycaps::HEIGHT).scale(window.scale_factor())
                            && q.border_color == ink.opacity(0.16)
                    })
                    .map(|q| q.bounds)
                    .collect();
                caps.sort_by(|a, b| a.left().0.total_cmp(&b.left().0));
                caps.dedup();
                assert_eq!(caps.len(), 3);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn float_tab_reason_has_a_line_below_its_title() {
    let item = Item::new("Float Tab", Action::Run(Command::FloatTab(None)));
    let reason = "Only single-pane tabs can be floated. The tab hasn't moved.";
    assert_eq!(reason_line(&item, Some(reason)), Some(reason));
    assert!(row_height(&item, Some(reason)) > row_height(&item, None));
}

#[::core::prelude::v1::test]
fn move_tab_reasons_have_a_line_below_their_titles() {
    let reason = TabMoveUnavailable::OnlyTab.message();
    for (title, command) in [
        ("Move Tab to New Window", Command::MoveTabToNewWindow),
        ("Move Tab to Previous Session", Command::MoveTabToSession(false)),
        ("Move Tab to Next Session", Command::MoveTabToSession(true)),
    ] {
        let item = Item::new(title, Action::Run(command));
        assert_eq!(reason_line(&item, Some(reason)), Some(reason), "{title}");
        assert!(row_height(&item, Some(reason)) > row_height(&item, None), "{title}");
    }
}

#[::core::prelude::v1::test]
fn transfer_checks_are_independent_of_the_highlight() {
    let mut item = Item::new("notes.txt", Action::Dir(Step::Pick { path: "/fixture/notes.txt".into(), dir: false }));
    for checked in [false, true] {
        item.current = checked;
        for highlighted in [false, true] {
            let row = transfer_row(div().id("file"), &item, highlighted, true);
            let mut node = accesskit::Node::new(row.a11y_role().unwrap());
            row.write_a11y_info(&mut node);
            assert_eq!(node.role(), AccessibleRole::ListBoxOption);
            assert_eq!(node.label(), Some("notes.txt"));
            assert_eq!(node.is_selected(), Some(highlighted));
            assert_eq!(node.toggled(), Some(if checked { Toggled::True } else { Toggled::False }));
        }
    }
    let cancel = Item::new("Cancel", Action::Back);
    let row = transfer_row(div().id("cancel"), &cancel, true, false);
    let mut node = accesskit::Node::new(row.a11y_role().unwrap());
    row.write_a11y_info(&mut node);
    assert_eq!(node.role(), AccessibleRole::Button);
    assert_eq!(node.is_selected(), Some(true));
    assert_eq!(node.toggled(), None);
}

#[::core::prelude::v1::test]
fn transfer_review_exports_its_text_as_the_label_value() {
    let summary = transfer_summary(
        &["notes.txt".into(), "from ~/work on Studio".into()],
        "Saved in ~/Downloads. Nothing there is replaced.",
    );
    let label = transfer_review_label(summary.clone());
    let mut node = accesskit::Node::new(label.a11y_role().unwrap());
    label.write_a11y_info(&mut node);
    assert_eq!(node.role(), AccessibleRole::Label);
    assert_eq!(node.value(), Some(summary.as_str()));
}

#[::core::prelude::v1::test]
fn transfer_browser_rows_follow_the_action_not_the_index() {
    let row_id = |step| transfer_browser_row_id(&Action::Dir(step)).unwrap();
    let pick = |path: &str, dir| Step::Pick { path: path.into(), dir };
    let download = |dir: &str, name: &str| Step::Download { dir: dir.into(), names: vec![name.into()] };
    let checked = pick("/fixture/a", false);
    let other = pick("/fixture/b", false);
    let pinned = download("/fixture", "a");
    let before = [checked.clone(), other.clone()].map(row_id);
    let after = [pinned.clone(), checked.clone(), other].map(row_id);
    assert_eq!(before, after[1..]);
    assert_ne!(after[0], row_id(download("/fixture", "b")));
    assert_ne!(after[0], row_id(download("/other", "a")));
    assert_ne!(after[1], row_id(pick("/fixture/a", true)));
    assert_ne!(row_id(Step::Open("/fixture/a".into())), row_id(Step::UploadTo("/fixture/a".into())));
}

#[::core::prelude::v1::test]
fn startup_command_paste_does_not_accept_text_the_field_would_rewrite() {
    assert_eq!(startup_paste_error("printf '%s' 'two words'"), None);
    for changed in ["echo a\nb", "echo a\rb", "echo 'a\tb'", "echo\0"] {
        assert!(startup_paste_error(changed).is_some());
    }
}

#[::core::prelude::v1::test]
fn mode_rows_keep_their_mouse_identity_across_reloads() {
    let rows = |names: &[&str]| {
        let modes = names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>();
        mode_items(Some(&crate::server_keymap::ServerKeymap::parse(&json!({"modes": modes}))))
    };
    let before = rows(&["resize", "copy"]);
    let after = rows(&["copy", "navigate"]);
    assert_eq!(mode_row_id(&before[0]), mode_row_id(&after[0]));
    assert_eq!(mode_row_id(&before[2]), mode_row_id(&after[1]));
    assert_ne!(mode_row_id(&before[0]), mode_row_id(&after[1]));
    assert_ne!(mode_row_id(&before[1]), mode_row_id(&after[1]));
    assert_ne!(mode_row_id(&before[1]), mode_row_id(&after[2]));
}

#[::core::prelude::v1::test]
fn folders_matches_and_errors_read_on_the_card() {
    use crate::marks::test_tones::{ToneProbe, faint_tones};
    for theme in [false, true].map(faint_tones) {
        let seen = ToneProbe::new().swatches(theme.raised, move |_, _| {
            let found = crate::fuzzy::score("lab", "Lab").unwrap();
            let key = gpui_kit::Keystroke::parse("ctrl-k").unwrap();
            let chord = crate::keybind::Chord::from_keystroke(&key).unwrap();
            vec![
                glyph(Glyph::Folder, false, &theme).into_any_element(),
                glyph(Glyph::Here, false, &theme).into_any_element(),
                highlighted("Lab", &found, &theme, false).into_any_element(),
                host_message(crate::keycaps::Message::recording(&chord, "Ctrl+K is taken".into()), true, &theme)
                    .into_any_element(),
            ]
        });
        assert_eq!(seen, 2 + "Lab".len() + "CtrlKistaken".len());
    }
}
