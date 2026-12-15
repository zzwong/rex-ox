use gpui_kit::{Keystroke, Modifiers};
use serde_json::json;

use super::*;
use crate::{
    keybind::shifted_symbol, keys::test_physical, settings::default_shortcuts, workspace::tests::with_test_workspace,
};

fn key(evdev: u32, base: char, shifted: &str) -> PreviewKey {
    let modifiers = Modifiers { shift: shifted.len() > 1, ..ctrl_shift() };
    PreviewKey {
        code: evdev + 8,
        unshifted: u32::from(base),
        unshifted_key: if base.is_control() { shifted.into() } else { base.to_string() },
        keystroke: Keystroke { modifiers, key: shifted.into(), key_char: None },
    }
}

fn us() -> Vec<PreviewKey> {
    ('1'..='9')
        .zip(2..)
        .map(|(base, code)| key(code, base, &shifted_symbol(base).unwrap().to_string()))
        .chain([key(66, '\0', "f8")])
        .collect()
}

fn local(keys: &Keymap, order: &[&str]) -> Hints {
    hints(keys, None, &KeyState::default(), &ClientActions::new(), order, &us())
}

fn expected(pairs: &[(&str, &str)]) -> Hints {
    pairs.iter().map(|(tab, label)| (tab.to_string(), label.to_string())).collect()
}

fn ctrl_shift() -> Modifiers {
    Modifiers { control: true, shift: true, ..Modifiers::default() }
}

#[test]
fn hints_follow_the_shown_order_and_nine_is_an_index() {
    let keys = Keymap::default();
    assert_eq!(local(&keys, &[]), Hints::new());
    assert_eq!(local(&keys, &["a"]), expected(&[("a", "1")]));
    assert_eq!(local(&keys, &["a", "b", "c"]), expected(&[("a", "1"), ("b", "2"), ("c", "3")]));
    assert_eq!(local(&keys, &["c", "a", "b"]), expected(&[("c", "1"), ("a", "2"), ("b", "3")]));
    assert_eq!(local(&keys, &["c", "b"]), expected(&[("c", "1"), ("b", "2")]));
    let many = local(&keys, &["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]);
    assert_eq!(many.len(), 9);
    assert_eq!(many.get("i").map(String::as_str), Some("9"));
    assert!(!many.contains_key("k"));
}

#[test]
fn settings_rebind_and_clear_the_same_chords_that_dispatch_uses() {
    let mut entries = default_shortcuts();
    let set = |entry: &mut crate::settings::ShortcutEntry, spellings: &[&str]| {
        entry.custom_keys = Some(spellings.iter().map(|s| s.to_string()).collect());
    };
    for entry in &mut entries {
        match entry.id.as_str() {
            "client.tab.goto=1" => set(entry, &["Ctrl+Shift+F8"]),
            "client.tab.goto=2" => set(entry, &[]),
            "client.tab.goto=3" => set(entry, &["Ctrl+Shift+Alt+3", "Ctrl+Shift+Super+3", "Alt+3"]),
            _ => (),
        }
    }
    let keys = Keymap::new(&entries);
    assert_eq!(local(&keys, &["a", "b", "c"]), expected(&[("a", "F8")]));
    for (key, target) in [("f8", Some(Command::GoToTabNumber(1))), ("!", None), ("@", None), ("#", None)] {
        let press =
            KeyPress::new(&Keystroke { modifiers: ctrl_shift(), key: key.into(), key_char: None }, None).unwrap();
        assert_eq!(shortcut_for_press(&press, &keys), target);
    }
}

#[test]
fn editing_key_rebinds_have_badges() {
    let mut entries = default_shortcuts();
    let presses = [key(14, '\u{8}', "backspace"), key(111, '\u{7f}', "delete"), key(110, '\0', "insert")];
    for (index, press) in presses.iter().enumerate() {
        let id = format!("client.tab.goto={}", index + 1);
        entries.iter_mut().find(|e| e.id == id).unwrap().custom_keys =
            Some(vec![format!("Ctrl+Shift+{}", press.keystroke.key)]);
    }
    let shown =
        hints(&Keymap::new(&entries), None, &KeyState::default(), &ClientActions::new(), &["a", "b", "c"], &presses);
    assert_eq!(shown, expected(&[("a", "Backspace"), ("b", "Delete"), ("c", "Insert")]));
}

#[test]
fn logical_editing_keys_follow_the_layout_while_physical_bindings_keep_their_position() {
    let map = ServerKeymap::parse(&json!({"bindings":[
        {"keys":["ctrl+shift+delete"], "action":"client.tab.goto", "args":{"index":1}},
        {"keys":["ctrl+shift+backspace"], "action":"client.tab.goto", "args":{"index":2}},
        {"keys":["ctrl+shift+[Insert]"], "action":"client.tab.goto", "args":{"index":3}},
        {"keys":["ctrl+shift+end"], "action":"client.tab.goto", "args":{"index":4}}
    ]}));
    let actions = ClientActions::new();
    let keys = Keymap::from_server(&map, &actions);
    let presses = [
        key(14, '\u{7f}', "delete"),
        key(111, '\u{8}', "backspace"),
        key(110, '\0', "insert"),
        PreviewKey { unshifted_key: "home".into(), ..key(88, '\0', "end") },
    ];
    assert_eq!(
        hints(&keys, Some(&map), &KeyState::default(), &actions, &["a", "b", "c", "d"], &presses),
        expected(&[("a", "Delete"), ("b", "Backspace"), ("c", "[Insert]"), ("d", "Home")])
    );
}

#[test]
fn server_last_tab_is_not_tied_to_nine_or_to_a_specific_position() {
    let map = ServerKeymap::parse(&json!({"bindings":[
        {"keys":["ctrl+shift+9"], "action":"client.tab.goto", "args":{"index":-1}},
        {"keys":["ctrl+shift+8"], "action":"client.tab.goto", "args":{"index":9}},
        {"keys":["ctrl+shift+1"], "action":"client.tab.goto", "args":{"index":1}}
    ]}));
    let actions = ClientActions::new();
    let keys = Keymap::from_server(&map, &actions);
    let run = |order| hints(&keys, Some(&map), &KeyState::default(), &actions, order, &us());
    assert_eq!(run(&["a", "b"]), expected(&[("a", "1"), ("b", "9")]));
    let many = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
    assert_eq!(run(&many), expected(&[("a", "1"), ("i", "8"), ("j", "9")]));
    assert_eq!(run(&many[..9]), expected(&[("a", "1"), ("i", "8")]));
}

#[test]
fn effective_modes_can_replace_block_or_reserve_a_chord_without_changing_state() {
    let map = ServerKeymap::parse(&json!({
        "modes":[{"name":"nav", "blocked":[["ctrl+shift+2"]]}, {"name":"exclusive", "exclusive":true}],
        "bindings":[
            {"keys":["ctrl+shift+1"], "action":"client.tab.goto", "args":{"index":1}},
            {"keys":["ctrl+shift+2"], "action":"client.tab.goto", "args":{"index":2}},
            {"keys":["ctrl+shift+3"], "action":"client.tab.goto", "args":{"index":3}},
            {"keys":["ctrl+shift+4"], "action":"client.tab.goto", "args":{"index":4}},
            {"keys":["ctrl+shift+1"], "action":"client.tab.goto", "args":{"index":-1}, "mode":"nav"},
            {"keys":["ctrl+shift+3", "x"], "action":"client.tab.goto", "args":{"index":2}, "mode":"nav"},
            {"keys":["ctrl+shift+4"], "action":"client.key.forward", "mode":"nav"}
        ]
    }));
    let actions = ClientActions::new();
    let keys = Keymap::from_server(&map, &actions);
    let mut state = KeyState::default();
    let fixture = us();
    let run = |state: &KeyState| hints(&keys, Some(&map), state, &actions, &["a", "b", "c", "d"], &fixture);
    state.enter("nav", true);
    let snapshot = state.clone();
    assert_eq!(run(&state), expected(&[("d", "1")]));
    assert_eq!(state, snapshot);
    let press = |i: usize| KeyPress::new(&fixture[i].keystroke, None).unwrap();
    assert!(matches!(map.resolve(&mut state, &press(2), |n| actions.performs(n)), Outcome::Wait { .. }));
    assert!(run(&state).is_empty());
    state.pending.clear();
    state.enter("exclusive", false);
    assert!(run(&state).is_empty());
    state.exit();
    let Outcome::Run { action, args, mode } = map.resolve(&mut state, &press(0), |n| actions.performs(n)) else {
        panic!("expected a tab action")
    };
    assert_eq!(actions.command(&action, args.as_ref()), Some(Command::GoToLastTab));
    state.finish_binding(mode);
    assert_eq!(run(&state), expected(&[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")]));
}

#[test]
fn physical_positions_are_distinct_from_logical_keys() {
    let actions = ClientActions::new();
    let make_map = |physical_index| {
        ServerKeymap::parse(&json!({"bindings":[
            {"keys":["ctrl+shift+[Digit1]"], "action":"client.tab.goto", "args":{"index":physical_index}},
            {"keys":["ctrl+shift+1"], "action":"client.tab.goto", "args":{"index":1}}
        ]}))
    };
    let run = |map| {
        let keys = Keymap::from_server(map, &actions);
        hints(&keys, Some(map), &KeyState::default(), &actions, &["a", "b"], &us())
    };
    let map = make_map(2);
    assert_eq!(run(&map), expected(&[("b", "[Digit1]")]));
    let event = Keystroke { modifiers: ctrl_shift(), key: "!".into(), key_char: None };
    let press = KeyPress::new(&event, Some(test_physical("digit_1", true, Some('1')))).unwrap();
    assert!(matches!(map.resolve(&mut KeyState::default(), &press, |n| actions.performs(n)),
        Outcome::Run { args: Some(args), .. } if args == json!({"index":2})));
    assert_eq!(run(&make_map(1)), expected(&[("a", "1")]));
}

#[test]
fn german_digit_key_is_not_a_go_to_tab_shortcut_when_its_symbol_runs_navigate_back() {
    // The Linux backend reports German Shift+2 as a quote with Shift consumed.
    let presses = [key(2, '1', "!"), key(3, '2', "\""), key(5, '4', "$")];
    let keys = Keymap::default();
    let press = KeyPress::new(&presses[1].keystroke, Some(test_physical("digit_2", true, Some('2')))).unwrap();
    assert_eq!(shortcut_for_press(&press, &keys), Some(Command::NavigateBack));
    assert_eq!(
        hints(&keys, None, &KeyState::default(), &ClientActions::new(), &["a", "b", "c", "d"], &presses),
        expected(&[("a", "1"), ("d", "4")])
    );
}

#[test]
fn a_physical_binding_without_a_key_down_has_no_badge() {
    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "client.tab.goto=2").unwrap().custom_keys =
        Some(vec!["Ctrl+Shift+[ShiftRight]".into()]);
    let keys = Keymap::new(&entries);
    assert_eq!(local(&keys, &["a", "b"]), expected(&[("a", "1")]));
}

#[test]
fn remote_control_keysyms_do_not_mask_or_replace_keyboard_legends() {
    let mut presses = us();
    presses.extend([key(0x201, '1', "1"), key(0x20b, '#', "#")]);
    let shown =
        hints(&Keymap::default(), None, &KeyState::default(), &ClientActions::new(), &["a", "b", "c"], &presses);
    assert_eq!(shown, expected(&[("a", "1"), ("b", "2"), ("c", "3")]));
}

#[test]
fn advertised_chord_reaches_the_same_tab_through_workspace_dispatch() {
    use futures::{SinkExt, StreamExt};
    use gpui_kit::KeyDownEvent;
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;

    use crate::workspace::{
        Workspace,
        tests::{accept_test_terminal_generation, test_control_peer},
    };

    fn install_peer_before_back(ws: &mut Workspace, ctl: &rex_core::control::Control, rt: &tokio::runtime::Runtime) {
        ws.rt = rt.handle().clone();
        crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ws.accepted_epoch());
        crate::workspace::tests::show_test_session(ws, "s");
        crate::workspace::tests::mark_test_attached(ws);
        crate::workspace::tests::show_test_snapshot(
            ws,
            json!({"session_id":"s", "active_window_id":"front", "windows":[
                {"window_id":"front"}, {"window_id":"new-second"}, {"window_id":"old-second"}
            ]}),
        );
    }

    with_test_workspace(
        module_path!(),
        "advertised_chord_reaches_the_same_tab_through_workspace_dispatch",
        |handle, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _, mut peer) = rt.block_on(test_control_peer());
            handle
                .update(app, |ws, window, cx| {
                    install_peer_before_back(ws, &ctl, &rt);
                    ws.take_keymap(&json!({"bindings":[
                        {"keys":["ctrl+shift+1"], "action":"client.tab.goto", "args":{"index":2}},
                        {"keys":["ctrl+shift+9"], "action":"client.tab.goto", "args":{"index":-1}}
                    ]}));
                    let presses = us();
                    // The control can reconnect before the workspace processes its new welcome.
                    assert!(ws.is_connected());
                    assert_ne!(ws.accepted_epoch(), ctl.connection());
                    assert!(ws.tab_hints_for_keys(&presses).is_empty());
                    ws.settings.show_tab_numbers = true;
                    accept_test_terminal_generation(ws, false);
                    // The binding can choose any index. Numbers still identify
                    // the positions used by the server's index argument.
                    let numbers = crate::toolbar::TabNumbers::new(ws, window);
                    assert_eq!(numbers.position("new-second"), Some((2, 3)));
                    assert_eq!(numbers.position("old-second"), Some((3, 3)));
                    assert_eq!(ws.tab_hints_for_keys(&presses), expected(&[("new-second", "1"), ("old-second", "9")]));

                    let event = |key: &str| KeyDownEvent {
                        keystroke: Keystroke { modifiers: ctrl_shift(), key: key.into(), key_char: None },
                        is_held: false,
                        prefer_character_input: false,
                    };
                    ws.on_key_down(&event("@"), window, cx);
                    rt.block_on(async {
                        assert!(tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err());
                    });
                    for (key, tab) in [("!", "new-second"), ("(", "old-second")] {
                        ws.on_key_down(&event(key), window, cx);
                        rt.block_on(async {
                            let raw = tokio::time::timeout(Duration::from_secs(2), peer.next())
                                .await
                                .unwrap()
                                .unwrap()
                                .unwrap();
                            let value: serde_json::Value = serde_json::from_str(&raw.into_text().unwrap()).unwrap();
                            assert_eq!(value["method"], "session.focus_window");
                            assert_eq!(value["payload"], json!({"session_id":"s", "window_id":tab}));
                            peer.send(Message::text(
                                json!({"type":"response", "id":value["id"], "seq":0, "payload":{}}).to_string(),
                            ))
                            .await
                            .unwrap();
                        });
                    }
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[test]
fn tab_shortcut_chord_follows_modifiers_seen_by_a_prompt() {
    use gpui_kit::{
        AppContext, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
        ModifiersChangedEvent, PlatformInput, PromptLevel, PromptResponse, Render, WindowOptions, div,
    };

    use crate::workspace::tests::with_test_clipboard_workspace;

    struct TestPrompt(FocusHandle);

    impl EventEmitter<PromptResponse> for TestPrompt {}

    impl Focusable for TestPrompt {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.0.clone()
        }
    }

    impl Render for TestPrompt {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.0)
        }
    }

    fn set_modifiers(window: &mut Window, cx: &mut App, modifiers: Modifiers) {
        window.dispatch_event(
            PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, capslock: Default::default() }),
            cx,
        );
    }

    with_test_clipboard_workspace(
        module_path!(),
        "tab_shortcut_chord_follows_modifiers_seen_by_a_prompt",
        |ws, app| {
            app.run_until_parked();
            app.update(|cx| {
                ws.update(cx, |ws, window, cx| ws.surface.focus.focus(window, cx)).unwrap();
                let prompt = cx.new(|cx| TestPrompt(cx.focus_handle()));
                let view = prompt.clone();
                cx.set_prompt_builder(move |_, _, _, _, handle, window, cx| handle.with_view(view.clone(), window, cx));
                cx.update_window(ws.into(), |_, window, cx| {
                    assert!(!tab_hint_chord(window));
                    let _answer = window.prompt(PromptLevel::Info, "Fixture", None, &["OK"], cx);
                    set_modifiers(window, cx, ctrl_shift());
                    assert_eq!(window.modifiers(), ctrl_shift());
                    assert!(!tab_hint_chord(window));
                })
                .unwrap();
                cx.reset_prompt_builder();
                prompt.update(cx, |_, cx| cx.emit(PromptResponse(0)));
            });
            app.update(|cx| {
                cx.update_window(ws.into(), |_, window, cx| {
                    assert!(tab_hint_chord(window));
                    let mods = ctrl_shift();
                    for modifiers in [
                        Modifiers { control: false, ..mods },
                        Modifiers { shift: false, ..mods },
                        Modifiers { alt: true, ..mods },
                        Modifiers { platform: true, ..mods },
                        Modifiers { function: true, ..mods },
                    ] {
                        set_modifiers(window, cx, modifiers);
                        assert!(!tab_hint_chord(window));
                    }
                    set_modifiers(window, cx, mods);
                    assert!(tab_hint_chord(window));
                })
                .unwrap();
                let other = cx
                    .open_window_sync(WindowOptions::default(), |_, cx| cx.new(|cx| TestPrompt(cx.focus_handle())))
                    .unwrap();
                other.update(cx, |_, window, _| window.activate_window()).unwrap();
            });
            app.run_until_parked();
            app.update(|cx| {
                ws.update(cx, |_, window, _| {
                    assert!(!window.is_window_active());
                    assert!(!tab_hint_chord(window));
                })
                .unwrap();
            });
        },
    );
}
