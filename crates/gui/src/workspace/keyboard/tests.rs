use gpui_kit::Modifiers;
use serde_json::json;

use super::*;

#[::core::prelude::v1::test]
fn pane_menu_key_waits_for_a_known_focus_target() {
    use crate::workspace::tests::{
        focused_pane_view, install_test_terminal_peer, show_test_snapshot, with_test_workspace,
    };

    with_test_workspace(module_path!(), "pane_menu_key_waits_for_a_known_focus_target", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let _peer = install_test_terminal_peer(ws);
                let mut view = focused_pane_view("com.superlogical.terminal.shell");
                view["windows"][0]["layers"][0]["layout"] = json!({"block_id": "b1"});
                show_test_snapshot(ws, view);
                ws.surface.painted.push(("b1".into(), Bounds::new(Point::default(), size(px(400.), px(300.)))));
                ws.surface.focus.focus(window, cx);
                let key = KeyDownEvent {
                    keystroke: Keystroke::parse("menu").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                let pending = ws.expect_pane_focus(None, None);
                ws.on_key_down(&key, window, cx);
                assert!(ws.surface.menu.is_none(), "the old pane is still visible");
                drop(pending);
                let queued = ws.focus_order.track_pane_input(ws.accepted_epoch());
                ws.on_key_down(&key, window, cx);
                assert!(ws.surface.menu.is_none(), "a key still waits on relative focus");
                drop(queued);
                ws.on_key_down(&key, window, cx);
                assert_eq!(ws.surface.menu.as_ref().unwrap().target.as_deref(), Some("b1"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_held_sequence_key_cannot_borrow_the_prefix_press() {
    use crate::server_keymap::{KeyState, Outcome, ServerKeymap};

    let event = |key: &str, control, is_held| KeyDownEvent {
        keystroke: Keystroke {
            key: key.to_owned(),
            key_char: None,
            modifiers: Modifiers { control, ..Modifiers::default() },
        },
        is_held,
        prefer_character_input: false,
    };
    let map = ServerKeymap::parse(&json!({"bindings": [{"keys": ["ctrl+b", "c"], "action": "client.tab.new"}]}));
    let mut state = KeyState::default();
    let prefix = event("b", true, false);
    let last = RepeatKey::new(PressId(1), &prefix.keystroke, None);
    let press = KeyPress::new(&prefix.keystroke, None).unwrap();
    assert_eq!(map.resolve(&mut state, &press, |_| true), Outcome::Wait { mode: None });
    let held = event("c", false, true);
    assert!(!last.matches(&held.keystroke.key, None));
    assert_eq!(map.held(&state, |_| false), Outcome::Swallow);
    assert_eq!(state.pending, [press]);
}

fn press(key: &str, control: bool, shift: bool) -> Option<Command> {
    let k =
        Keystroke { modifiers: Modifiers { control, shift, ..Modifiers::default() }, key: key.into(), key_char: None };
    shortcut(&k, &crate::keybind::Keymap::default())
}

fn forward_from_fixture(sequence: &[&str], key: &str, control: bool, physical: Physical, is_held: bool) -> ServerKey {
    use crate::server_keymap::{KeyState, Outcome, ServerKeymap};

    let map = ServerKeymap::parse(&json!({"bindings": [{"keys": sequence, "action": crate::actions::KEY_FORWARD}]}));
    let event = KeyDownEvent {
        keystroke: Keystroke {
            key: key.into(),
            key_char: (!control).then(|| key.to_owned()),
            modifiers: Modifiers { control, ..Modifiers::default() },
        },
        is_held,
        prefer_character_input: false,
    };
    let first = Keystroke {
        key: sequence[0].strip_prefix("ctrl+").unwrap().into(),
        modifiers: Modifiers { control: true, ..Modifiers::default() },
        key_char: None,
    };
    let mut state = KeyState::default();
    assert_eq!(map.resolve(&mut state, &KeyPress::new(&first, None).unwrap(), |_| true), Outcome::Wait { mode: None });
    let press = KeyPress::new(&event.keystroke, Some(physical)).unwrap();
    let Outcome::Forward { prefix, key, mode: None } = map.resolve(&mut state, &press, |_| true) else {
        panic!("fixture must resolve to a forward");
    };
    assert!(state.pending.is_empty());
    ServerKey::forward(&event, Some(physical), &key, &prefix, false)
}

#[::core::prelude::v1::test]
fn a_printable_sequence_forwards_only_the_committed_key() {
    for (binding, text, position, unshifted, shift) in
        [("c", "c", "key_c", 'c', false), ("shift+5", "%", "digit_5", '5', true)]
    {
        let physical = keys::test_physical(position, shift, Some(unshifted));
        let ServerKey::CommitText(by) = forward_from_fixture(&["ctrl+b", binding], text, false, physical, false) else {
            panic!("printable forwards must wait for the input method");
        };
        let (keys, prefix) = TypedBy::commit(Some(by), text);
        assert_eq!(prefix, ["ctrl+b"]);
        let keys: Vec<_> = keys.map(|key| key.to_json()).collect();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0]["text"], text);
        assert_eq!(keys[0]["key"], position);
        assert_eq!(keys[0]["mods"], if shift { "shift" } else { "" });
    }
}

#[::core::prelude::v1::test]
fn a_modified_sequence_forwards_the_pressed_position_and_repeat_state() {
    let physical = keys::test_physical("key_s", false, Some('s'));
    for (held, action) in [(false, "press"), (true, "repeat")] {
        let ServerKey::Forward(key, prefix) = forward_from_fixture(&["ctrl+x", "ctrl+s"], "s", true, physical, held)
        else {
            panic!("modified forwards must go directly to the terminal");
        };
        assert_eq!(prefix, ["ctrl+x"]);
        assert_eq!(key.to_json()["key"], "key_s");
        assert_eq!(key.to_json()["action"], action);
    }
}

#[::core::prelude::v1::test]
fn a_dead_key_does_not_lend_its_sequence_to_a_later_commit() {
    let prefix = [crate::server_keymap::parse_key("ctrl+b").unwrap()];
    for (chord, name, position, composing, text) in [
        ("[Quote]", "'", "quote", false, None),
        ("[Quote]", "'", "quote", true, Some("´")),
        ("[Equal]", "dead_acute", "equal", true, None),
    ] {
        let key = crate::server_keymap::parse_key(chord).unwrap();
        let physical = keys::test_physical(position, false, None);
        let ev = KeyDownEvent {
            keystroke: Keystroke {
                key: name.into(),
                key_char: text.map(str::to_owned),
                modifiers: Modifiers::default(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(matches!(
            (composing, ServerKey::forward(&ev, Some(physical), &key, &prefix, composing)),
            (_, ServerKey::ForwardAsInput)
        ));
    }
}

#[::core::prelude::v1::test]
fn only_text_matching_a_physical_down_has_a_physical_key() {
    let mut by = TypedBy::new(Some(keys::test_physical("key_a", false, Some('a'))), false);
    let matching_code = |by: &TypedBy, text, code| by.physical_key(text, code).map(|key| key.code);
    assert_eq!(matching_code(&by, "a", Some(38)), None, "an IME-only commit has no terminal down");
    by.physical_commit = Some((PhysicalKey { code: 38, pair_release: true }, 'a'));
    assert_eq!(matching_code(&by, "a", Some(38)), Some(38));
    assert_eq!(matching_code(&by, "a", None), None);
    assert_eq!(matching_code(&by, "a", Some(56)), None);
    assert_eq!(matching_code(&by, "ab", Some(38)), None);
    assert_eq!(matching_code(&by, "á", Some(38)), None);
    by.at -= TYPED_BY_WINDOW;
    assert_eq!(matching_code(&by, "a", Some(38)), None);
}

#[::core::prelude::v1::test]
fn an_unrelated_delayed_or_multi_character_commit_drops_the_sequence() {
    let physical = keys::test_physical("key_c", false, Some('c'));
    for (delay, text) in [(TYPED_BY_WINDOW, "c"), (Duration::ZERO, "あい"), (Duration::ZERO, ""), (Duration::ZERO, "d")]
    {
        let mut by = TypedBy::new(Some(physical), true);
        by.forward = Some(('c', vec!["ctrl+b".into()]));
        by.at -= delay;
        let (keys, prefix) = TypedBy::commit(Some(by), text);
        assert!(prefix.is_empty());
        assert_eq!(keys.collect::<Vec<_>>(), text.chars().map(|c| keys::typed(c, None)).collect::<Vec<_>>());
    }
}

#[::core::prelude::v1::test]
fn dismiss_notice_has_its_own_shortcut() {
    let key = Keystroke {
        modifiers: Modifiers { control: true, alt: true, shift: true, ..Modifiers::default() },
        key: ".".into(),
        key_char: None,
    };
    assert_eq!(shortcut(&key, &crate::keybind::Keymap::default()), Some(Command::DismissNotice));
    let shortcuts = crate::settings::default_shortcuts();
    let owners: Vec<_> = shortcuts.iter().filter(|row| row.default_keys.contains(&"Ctrl+Alt+Shift+.")).collect();
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].id, "client.notice.dismiss");
}

// The glob import of gpui_kit brings GPUI's own `test` attribute.
#[::core::prelude::v1::test]
fn shifted_symbol_shortcuts_arrive_without_shift() {
    assert_eq!(press("@", true, false), Some(Command::GoToTabNumber(2)));
    assert_eq!(press("}", true, false), Some(Command::NextTab));
    assert_eq!(press("t", true, true), Some(Command::NewTab));
}

#[::core::prelude::v1::test]
fn go_to_tab_digits_follow_shortcut_settings() {
    let default_keys = Keymap::default();
    let mut entries = crate::settings::default_shortcuts();
    entries.iter_mut().find(|e| e.id == "client.tab.goto=3").unwrap().custom_keys = Some(vec![]);
    let custom_keys = Keymap::new(&entries);
    for n in 1..=9 {
        let k = Keystroke {
            modifiers: Modifiers { control: true, shift: true, ..Modifiers::default() },
            key: n.to_string(),
            key_char: None,
        };
        assert_eq!(shortcut(&k, &default_keys), Some(Command::GoToTabNumber(n)));
        assert_eq!(shortcut(&k, &custom_keys), (n != 3).then_some(Command::GoToTabNumber(n)));
    }
}

#[::core::prelude::v1::test]
fn the_new_actions_have_free_keys() {
    assert_eq!(press("\"", true, false), Some(Command::NavigateBack));
    assert_eq!(press("a", true, true), Some(Command::SelectAll));
    assert_eq!(press("pageup", true, true), Some(Command::PromptJump(true)));
    assert_eq!(press("pagedown", true, true), Some(Command::PromptJump(false)));
    // The unshifted keys keep their jobs.
    assert_eq!(press("pageup", true, false), Some(Command::PrevTab));
    assert_eq!(press("'", true, false), None);
    assert_eq!(press("a", true, false), None);
}

#[::core::prelude::v1::test]
fn the_browser_and_refresh_keys_are_free() {
    assert_eq!(press("g", true, true), Some(Command::GoToDirectory));
    assert_eq!(press("i", true, true), Some(Command::InsertPath));
    assert_eq!(press("r", true, true), Some(Command::RefreshSessions));
    // Plain ctrl with these letters stays with the terminal: ctrl+g is
    // bell or abort, ctrl+i is tab, ctrl+r is history search.
    for k in ["g", "i", "r"] {
        assert_eq!(press(k, true, false), None);
    }
}

#[::core::prelude::v1::test]
fn settings_shortcut_uses_ctrl_shift_comma() {
    assert_eq!(press("<", true, false), Some(Command::OpenSettings));
    assert_eq!(press(",", true, true), Some(Command::OpenSettings));
    assert_eq!(press(",", true, false), None);
}

#[::core::prelude::v1::test]
fn plain_ctrl_keys_stay_with_the_terminal() {
    assert_eq!(press("[", true, false), None);
    assert_eq!(press("t", true, false), None);
    assert_eq!(press("c", true, false), None);
    assert_eq!(press("pagedown", true, false), Some(Command::NextTab));
}

#[::core::prelude::v1::test]
fn show_key_hints_lists_the_next_keys_and_keeps_the_sequence_waiting() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "show_key_hints_lists_the_next_keys_and_keeps_the_sequence_waiting",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.take_keymap(&json!({"bindings": [
                        {"keys": ["ctrl+b", "shift+/"], "action": crate::hints::SHOW_KEY_HINTS},
                        {"keys": ["ctrl+b", "x"], "action": "client.mode.exit_all"},
                    ]}));
                    let mut key = |text: &'static str, ws: &mut Workspace| {
                        let ev = KeyDownEvent {
                            keystroke: Keystroke::parse(text).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        };
                        let press = KeyPress::new(&ev.keystroke, None).unwrap();
                        matches!(ws.server_key(&ev, None, Some(&press), false, window, cx), ServerKey::Taken)
                    };
                    assert!(key("ctrl-b", ws));
                    assert!(ws.key_hints.is_none());
                    assert!(key("shift-/", ws));
                    let hints = ws.key_hints.clone().expect("the card is up");
                    assert_eq!(hints.typed, ["Ctrl+B"]);
                    assert_eq!(
                        hints.keys,
                        [
                            ("Shift+/".to_owned(), "Show Key Hints".to_owned()),
                            ("X".to_owned(), "Exit All Modes".to_owned()),
                        ]
                    );
                    assert_eq!(ws.key_state.pending.len(), 1, "the sequence still waits for its next key");
                    assert!(key("x", ws));
                    assert!(ws.key_state.pending.is_empty());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn show_key_hints_keeps_the_one_shot_mode_it_lists() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "show_key_hints_keeps_the_one_shot_mode_it_lists",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let keymap = json!({
                        "bindings": [
                            {"keys": ["ctrl+b"], "action": "client.mode.enter", "args": {"name": "prefix", "once": true}},
                            {"keys": ["shift+/"], "action": crate::hints::SHOW_KEY_HINTS, "mode": "prefix"},
                            {"keys": ["x"], "action": "client.mode.enter", "args": {"name": "next"}, "mode": "prefix"},
                        ],
                        "modes": [{"name": "prefix"}, {"name": "next"}],
                    });
                    ws.take_keymap(&keymap);
                    let mut key = |text: &'static str, ws: &mut Workspace| {
                        let ev = KeyDownEvent {
                            keystroke: Keystroke::parse(text).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        };
                        let press = KeyPress::new(&ev.keystroke, None).unwrap();
                        matches!(ws.server_key(&ev, None, Some(&press), false, window, cx), ServerKey::Taken)
                    };
                    let modes = |ws: &Workspace| ws.key_state.modes.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
                    assert!(key("ctrl-b", ws));
                    assert!(key("shift-/", ws));
                    assert_eq!(modes(ws), ["prefix"], "the one-shot mode outlasts its hints");
                    let hints = ws.key_hints.clone().expect("the card is up");
                    assert!(hints.keys.iter().any(|(key, what)| key == "X" && what == "Enter Mode: next"));
                    assert!(key("x", ws), "a key the card lists still runs in the mode");
                    assert_eq!(modes(ws), ["next"]);

                    assert!(key("ctrl-b", ws));
                    assert!(key("shift-/", ws));
                    ws.take_keymap(&keymap);
                    assert!(ws.key_hints.is_none(), "a new keymap takes down rows from the old one");
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn show_key_hints_closes_on_a_fresh_press_or_tab_but_not_a_repeat() {
    use gpui_kit::{Action, PlatformInput};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "show_key_hints_closes_on_a_fresh_press_or_tab_but_not_a_repeat",
        |workspace, cx| {
            let open_card = |cx: &mut App| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.take_keymap(&json!({
                            "bindings": [
                                {"keys": ["ctrl+b", "shift+/"], "action": crate::hints::SHOW_KEY_HINTS},
                                {"keys": ["ctrl+b", "tab"], "action": "client.mode.enter", "args": {"name": "next"}},
                            ],
                            "modes": [{"name": "next"}],
                        }));
                        for text in ["ctrl-b", "shift-/"] {
                            let ev = KeyDownEvent {
                                keystroke: Keystroke::parse(text).unwrap(),
                                is_held: false,
                                prefer_character_input: false,
                            };
                            let press = KeyPress::new(&ev.keystroke, None).unwrap();
                            ws.server_key(&ev, None, Some(&press), false, window, cx);
                        }
                        assert!(ws.key_hints.is_some());
                    })
                    .unwrap();
            };
            let key_down = |text: &'static str, is_held: bool, cx: &mut App| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    let keystroke = Keystroke::parse(text).unwrap();
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held, prefer_character_input: false }),
                        cx,
                    );
                })
                .unwrap();
            };
            let card_up = |cx: &mut App| workspace.update(cx, |ws, _, _| ws.key_hints.is_some()).unwrap();

            open_card(cx);
            key_down("shift-/", true, cx);
            assert!(card_up(cx), "holding the key that opened the card leaves it up");
            key_down("shift", false, cx);
            assert!(card_up(cx), "a modifier alone leaves it up");
            key_down("tab", false, cx);
            assert!(!card_up(cx), "Tab closes it like any other key");

            open_card(cx);
            cx.update_window(workspace.into(), |_, window, cx| {
                window.dispatch_action(crate::workspace::SendTab.boxed_clone(), cx);
            })
            .unwrap();
            assert!(!card_up(cx), "the Tab action closes it before any key listener runs");
        },
    );
}

fn send_key(workspace: WindowHandle<Workspace>, text: &'static str, cx: &mut App) {
    use gpui_kit::PlatformInput;
    cx.update_window(workspace.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let keystroke = Keystroke::parse(text).unwrap();
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held: false, prefer_character_input: false }),
            cx,
        );
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn tab_from_a_terminal_completes_the_sequence_the_card_lists() {
    use ghostty_vt::{Terminal, terminal::Options};

    use crate::workspace::tests::{focused_pane_view, install_test_mirror, mark_test_attached, show_test_snapshot};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "tab_from_a_terminal_completes_the_sequence_the_card_lists",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.take_keymap(&json!({
                        "bindings": [
                            {"keys": ["ctrl+b", "shift+/"], "action": crate::hints::SHOW_KEY_HINTS},
                            {"keys": ["ctrl+b", "tab"], "action": "client.mode.enter", "args": {"name": "next"}},
                        ],
                        "modes": [{"name": "next"}],
                    }));
                    show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                    mark_test_attached(ws);
                    let terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    install_test_mirror(ws, "b1", rex_core::pane::Pane::for_terminal(terminal).unwrap());
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
            send_key(workspace, "ctrl-b", cx);
            send_key(workspace, "shift-/", cx);
            workspace
                .update(cx, |ws, _, _| {
                    let hints = ws.key_hints.as_ref().expect("the card is up");
                    assert!(hints.keys.iter().any(|(key, _)| key == "Tab"), "{:?}", hints.keys);
                })
                .unwrap();
            send_key(workspace, "tab", cx);
            workspace
                .update(cx, |ws, _, _| {
                    let modes = ws.key_state.modes.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
                    assert_eq!(modes, ["next"], "Tab ran the binding the card listed");
                    assert!(ws.key_state.pending.is_empty());
                    assert!(ws.key_hints.is_none());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_click_or_a_mode_change_closes_the_card() {
    use gpui_kit::{MouseButton, MouseDownEvent, PlatformInput};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_click_or_a_mode_change_closes_the_card",
        |workspace, cx| {
            let card = || crate::hints::KeyHints {
                at: std::time::Instant::now(),
                typed: Vec::new(),
                keys: vec![("X".to_owned(), "Enter Mode: next".to_owned())],
            };
            workspace
                .update(cx, |ws, _, _| {
                    ws.settings.toolbar_behavior = crate::settings::ToolbarBehavior::AlwaysShow;
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    ws.motion = crate::motion::Style::Off;
                })
                .unwrap();
            // Empty space in the sidebar's top row takes a right-click for the
            // toolbar menu and stops it there; try a few places along it.
            let mut found = false;
            'grid: for y in [4., 10., 20., 30., 40.] {
                for x in [10., 30., 60., 120., 200., 400.] {
                    workspace.update(cx, |ws, _, _| ws.key_hints = Some(card())).unwrap();
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        window.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button: MouseButton::Right,
                                position: gpui_kit::point(gpui_kit::px(x), gpui_kit::px(y)),
                                modifiers: Default::default(),
                                click_count: 1,
                                first_mouse: false,
                            }),
                            cx,
                        );
                    })
                    .unwrap();
                    let (menu, card_up) =
                        workspace.update(cx, |ws, _, _| (ws.surface.menu.is_some(), ws.key_hints.is_some())).unwrap();
                    if menu {
                        assert!(!card_up, "a right-click on the toolbar closes the card");
                        found = true;
                        break 'grid;
                    }
                }
            }
            assert!(found, "no press reached the toolbar's empty space");
            workspace
                .update(cx, |ws, _, _| {
                    ws.key_hints = Some(card());
                    ws.mode_action(crate::actions::MODE_ENTER, Some(&json!({"name": "next"})));
                    assert!(ws.key_hints.is_none(), "rows from the old modes go");
                })
                .unwrap();
        },
    );
}

/// A shortcut the user set in Settings > Shortcuts still chooses the SSH
/// agent after the server's keymap arrives, because that keymap only echoes
/// the settings layer the client handed it. A binding only the server names
/// is refused.
#[::core::prelude::v1::test]
fn the_users_own_shortcut_still_chooses_the_ssh_agent() {
    use crate::setting_actions::SSH_AGENT;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "the_users_own_shortcut_still_chooses_the_ssh_agent",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let id = format!("{SSH_AGENT}=system");
                    let entry = ws.settings.shortcuts.iter_mut().find(|e| e.id == id).expect("the value row");
                    entry.custom_keys = Some(vec!["Ctrl+Alt+J".to_owned()]);
                    ws.settings.ssh_agent_socket = "/var/tmp/example.sock".to_owned();
                    ws.take_keymap(&json!({"bindings": [
                        {"keys": ["ctrl+alt+j"], "action": SSH_AGENT, "args": {"value": "system"}, "source": "settings"},
                        {"keys": ["ctrl+alt+k"], "action": SSH_AGENT, "args": {"value": "system"}},
                    ]}));
                    let mut press = |ws: &mut Workspace, text: &'static str| {
                        let ev = KeyDownEvent {
                            keystroke: Keystroke::parse(text).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        };
                        ws.handle_shortcut_ordinary(&ev, None, false, window, cx);
                    };
                    press(ws, "ctrl-alt-k");
                    assert_eq!(
                        ws.settings.ssh_agent_socket, "/var/tmp/example.sock",
                        "a binding only the server names does not clear the socket"
                    );
                    press(ws, "ctrl-alt-j");
                    assert_eq!(ws.settings.ssh_agent_socket, "", "the user's own shortcut clears the socket");
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn losing_the_connection_discards_unfinished_sequences_and_hints() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "losing_the_connection_discards_unfinished_sequences_and_hints",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.take_keymap(&json!({"bindings": [
                        {"keys": ["ctrl+b", "t"], "action": "client.tab.new", "source":"init.lua:1"}
                    ]}));
                    let key = |text| KeyPress::exact(crate::keybind::Chord::parse(text).unwrap());
                    let press = |ws: &mut Workspace, text| {
                        ws.server_keymap.as_ref().unwrap().resolve(&mut ws.key_state, &key(text), |_| true)
                    };
                    assert!(matches!(press(ws, "ctrl+b"), crate::server_keymap::Outcome::Wait { .. }));
                    ws.show_key_hints(cx);
                    assert!(ws.key_hints.is_some());
                    ws.observe_test_host_lost(window, cx);
                    assert!(ws.key_state.pending.is_empty());
                    assert!(ws.key_hints.is_none());
                    assert_eq!(press(ws, "t"), crate::server_keymap::Outcome::Pass);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn text_commit_redraws_local_feedback_without_a_reply() {
    use std::{cell::Cell, rc::Rc};

    use crate::workspace::tests::{
        bootstrap_test_terminal_peer, replace_test_terminal_stream, test_terminal_snapshot, with_test_workspace,
    };

    let name = "text_commit_redraws_local_feedback_without_a_reply";
    with_test_workspace(module_path!(), name, |workspace, cx| {
        let _peer = workspace
            .update(cx, |ws, window, cx| {
                let peer = bootstrap_test_terminal_peer(ws);
                ws.surface.focus.focus(window, cx);
                let output = b"one\r\ntwo\r\nthree\r\nfour\r\nlive\x1b[?25l";
                replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(20, 3, output));
                peer
            })
            .unwrap();
        let notified = Rc::new(Cell::new(false));
        let observed = notified.clone();
        let entity = workspace.entity(cx).unwrap();
        let _observer = cx.observe(&entity, move |_, _| observed.set(true));
        let commit = |cx: &mut App, text: &str| {
            notified.set(false);
            workspace.update(cx, |ws, window, cx| ws.replace_text_in_range(None, text, window, cx)).unwrap();
            notified.get()
        };

        assert!(!commit(cx, "x"), "nothing local changed");
        workspace.update(cx, |ws, _, _| assert!(ws.terminals.present("b1").unwrap().select_all())).unwrap();
        assert!(commit(cx, "x"), "clear the selection");
        assert!(workspace.read(cx).unwrap().terminals.get("b1").unwrap().pane.selection_text().is_none());

        workspace.update(cx, |ws, _, _| assert!(ws.terminals.present("b1").unwrap().select_all())).unwrap();
        notified.set(false);
        workspace.update(cx, |ws, _, cx| ws.send_key(rex_core::keys::RexKey::named("enter"), cx)).unwrap();
        assert!(notified.get(), "Enter must repaint the selection before the next commit");
        assert!(!commit(cx, "x"));

        workspace.update(cx, |ws, _, _| ws.terminals.present("b1").unwrap().scroll_edge(true)).unwrap();
        assert!(workspace.read(cx).unwrap().terminals.get("b1").unwrap().pane.scrolled().is_some());
        assert!(commit(cx, "x"), "return to live output");
        assert!(workspace.read(cx).unwrap().terminals.get("b1").unwrap().pane.scrolled().is_none());

        workspace
            .update(cx, |ws, _, _| {
                ws.surface.cursor_at = Some(("b1".into(), (0, 0), Bounds::default()));
                let next = Instant::now() + Duration::from_secs(1);
                ws.surface.cursor_blink_timer = Some((next, false, Task::ready(())));
            })
            .unwrap();
        assert!(commit(cx, "x"), "show the cursor during its dark phase");
        assert!(workspace.read(cx).unwrap().surface.cursor_blink_timer.is_none());

        workspace.update(cx, |ws, window, cx| ws.replace_and_mark_text_in_range(None, "´", None, window, cx)).unwrap();
        assert!(commit(cx, "é"), "remove the preedit");
        assert!(workspace.read(cx).unwrap().surface.marked_text.is_none());
        assert!(commit(cx, "x"), "finish the visible commit");
        assert!(!commit(cx, "x"));

        workspace.update(cx, |ws, window, cx| ws.replace_and_mark_text_in_range(None, "", None, window, cx)).unwrap();
        assert!(commit(cx, "x"), "an invisible mark can suppress the tab hints");

        workspace.update(cx, |ws, _, _| ws.switch_to("destination".into())).unwrap();
        assert!(workspace.read(cx).unwrap().session_input_paused());
        assert!(commit(cx, "x"), "show the paused-input notice");
        assert!(workspace.read(cx).unwrap().toast.as_ref().unwrap().text.starts_with("Input wasn’t sent"));
    });
}

#[::core::prelude::v1::test]
fn printable_keys_clear_the_prefix_chip_without_a_reply() {
    use std::{cell::Cell, rc::Rc};

    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    with_test_workspace(module_path!(), "printable_keys_clear_the_prefix_chip_without_a_reply", |workspace, cx| {
        let _peer = workspace
            .update(cx, |ws, window, cx| {
                let peer = install_test_terminal_peer(ws);
                ws.surface.focus.focus(window, cx);
                ws.take_keymap(&json!({"bindings": [
                    {"keys": ["ctrl+b", "c"], "action": crate::actions::KEY_FORWARD},
                ]}));
                peer
            })
            .unwrap();
        let notified = Rc::new(Cell::new(false));
        let observed = notified.clone();
        let entity = workspace.entity(cx).unwrap();
        let _observer = cx.observe(&entity, move |_, _| observed.set(true));
        send_key(workspace, "x->x", cx);
        assert!(!notified.get(), "a plain key has no prefix chip to remove");
        for key in ["x->x", "c->c"] {
            send_key(workspace, "ctrl-b", cx);
            assert_eq!(workspace.read(cx).unwrap().key_state.pending.len(), 1);
            notified.set(false);
            send_key(workspace, key, cx);
            assert!(workspace.read(cx).unwrap().key_state.pending.is_empty());
            assert!(notified.get(), "{key} removes the prefix chip");
            let by = workspace.read(cx).unwrap().surface.typed_by.as_ref().unwrap();
            assert_eq!(by.forward.is_some(), key == "c->c");
        }
    });
}
