//! Recorded shortcuts for commands Rex has no action name for, which its key map can't return.

use super::{
    scoped_keys::{FS, Fixture, scoped, with_fixture_in},
    *,
};
use crate::{
    commands::shortcut_action,
    keybind::{Chord, LookupWinner, command, lookup_chord},
    settings::{ShortcutEntry, default_shortcuts},
};

const CLEAR: &str = "pane.clear_terminal";
const TERMINAL: &str = "com.superlogical.terminal";

/// A window on a shell, `b2`, beside a file browser, `b1`.
fn with_keys(name: &str, tab_window: bool, run: impl FnOnce(Keys, &mut App) + 'static) {
    with_fixture_in(module_path!(), name, tab_window, |f, app| {
        f.focus(app, "b2");
        f.owner.update(app, |ws, _, _| start_ordered_worker(ws, &f.rt)).unwrap();
        run(Keys(f), app);
    });
}

struct Keys(Fixture);

impl Keys {
    fn with<R>(&self, app: &mut App, run: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R) -> R {
        self.0.owner.update(app, |ws, _, cx| run(ws, cx)).unwrap()
    }

    /// Records only these keys. The window's own key map is in use until Rex answers.
    fn record(&self, app: &mut App, keys: &[(&str, &str)]) {
        self.with(app, |ws, _| {
            ws.settings.shortcuts = default_shortcuts();
            for (id, key) in keys {
                let entry = ws.settings.shortcuts.iter_mut().find(|e| e.id == *id).unwrap();
                entry.custom_keys.get_or_insert_default().push((*key).to_owned());
            }
            ws.use_recorded_shortcuts();
        });
    }

    /// Takes Rex's answer, which never has the keys of a command it has no name for.
    fn answer(&self, app: &mut App, bindings: &[Value], modes: &Value) {
        self.with(app, |ws, _| ws.take_keymap(&json!({"bindings":bindings, "modes":modes})));
    }

    /// Taps a key and lists the requests that causes.
    fn tap(&mut self, app: &mut App, key: &'static str, code: u32) -> Vec<String> {
        self.0.key(app, key, code, "press", None);
        self.0.key(app, key, code, "release", None);
        let mut methods = Vec::new();
        while let Some(request) = self.0.next_request(Duration::from_millis(80)) {
            self.0.reply(&request, json!({"handled":false}));
            methods.push(request["method"].as_str().unwrap().to_owned());
        }
        methods.retain(|method| method != "session.view");
        methods
    }
}

#[::core::prelude::v1::test]
fn modifiers_on_a_held_pane_key_do_not_start_a_presenter_shortcut() {
    let name = "modifiers_on_a_held_pane_key_do_not_start_a_presenter_shortcut";
    with_keys(name, true, |mut k, app| {
        k.record(app, &[(CLEAR, "Ctrl+Alt+K")]);
        k.answer(app, &[host_binding(&["ctrl+alt+k"])], &json!([]));
        k.0.key(app, "ctrl-alt-k", 45, "repeat", None);
        k.0.quiet();
        k.0.key(app, "k", 45, "press", Some("k"));
        k.0.key(app, "f5", 71, "press", None);
        k.0.key(app, "f5", 71, "release", None);
        k.0.key(app, "ctrl-alt-k", 45, "repeat", None);
        k.0.key(app, "ctrl-alt-k", 45, "release", None);
        for action in ["press", "press", "release", "repeat", "release"] {
            let request = k.0.next_request(Duration::from_secs(2)).unwrap();
            assert_eq!(request["method"], "client.key", "{request}");
            assert_eq!(request["payload"]["block_id"], "b2");
            assert_eq!(request["payload"]["key"]["action"], action);
            k.0.reply(&request, json!({"handled":false}));
        }
        assert_eq!(k.tap(app, "ctrl-alt-k", 45), ["block.method"]);
    });
}

fn host_binding(keys: &[&str]) -> Value {
    json!({"keys":keys, "action":"lab", "source":"init.lua:1"})
}

fn unnamed(entry: &ShortcutEntry) -> bool {
    shortcut_action(&entry.id).is_none() && command(&entry.id).is_some()
}

#[::core::prelude::v1::test]
fn every_command_without_an_action_name_runs_from_its_recorded_key() {
    let name = "every_command_without_an_action_name_runs_from_its_recorded_key";
    with_keys(name, false, |mut k, app| {
        let ids: Vec<_> = default_shortcuts().into_iter().filter(unnamed).map(|e| e.id).collect();
        assert!(ids.iter().any(|id| id == CLEAR));
        for id in ids {
            let expected = command(&id).unwrap();
            k.with(app, |ws, _| ws.server_keymap = None);
            k.record(app, &[(&id, "F6")]);
            for map in ["before the map", "after it"] {
                if map == "after it" {
                    k.answer(app, &[host_binding(&["f6"])], &json!([]));
                }
                k.0.key(app, "f6", 72, "press", None);
                k.with(app, |ws, _| {
                    let ran = ws.key_repeat.as_ref().map(|(_, repeat)| repeat);
                    assert!(matches!(ran, Some(KeyRepeat::Shortcut(cmd)) if *cmd == expected), "{id} {map}");
                    assert_eq!(ws.keys.hint(&expected).as_deref(), Some("F6"), "{id} {map}");
                    let found = lookup_chord(&ws.settings.shortcuts, &Chord::parse("f6").unwrap(), Some(&ws.keys));
                    assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == id), "{id} {map}");
                });
                k.0.key(app, "f6", 72, "release", None);
            }
            k.tap(app, "f7", 73);
        }
        // The opacity notice's timer is still polled while the app shuts down.
        std::mem::forget(k.0.rt);
    });
}

#[::core::prelude::v1::test]
fn a_recorded_key_ranks_above_init_lua_in_the_main_window() {
    ranks_above_init_lua("a_recorded_key_ranks_above_init_lua_in_the_main_window", false);
}

#[::core::prelude::v1::test]
fn a_recorded_key_ranks_above_init_lua_in_a_tab_window() {
    ranks_above_init_lua("a_recorded_key_ranks_above_init_lua_in_a_tab_window", true);
}

fn ranks_above_init_lua(name: &str, tab_window: bool) {
    with_keys(name, tab_window, move |mut k, app| {
        let mut nav = host_binding(&["f6"]);
        nav["mode"] = json!("nav");
        let terminal: &[&str] = &["client.key", "client.key"];
        // `None` stands for the recorded command itself.
        let cases = [
            ("nothing else", vec![], json!([]), None),
            ("a single key", vec![host_binding(&["f6"])], json!([]), None),
            ("the first key of a sequence", vec![host_binding(&["f6", "x"])], json!([]), None),
            ("another pane type's key", vec![scoped("f6", FS)], json!([]), None),
            ("this pane type's key", vec![scoped("f6", TERMINAL)], json!([]), Some(terminal)),
            ("a mode without the key", vec![], json!([{"name":"nav"}]), None),
            ("a mode's key", vec![nav], json!([{"name":"nav"}]), Some(&["client.action"][..])),
            ("a mode that blocks it", vec![], json!([{"name":"nav", "blocked":[["f6"]]}]), Some(terminal)),
            ("an exclusive mode", vec![], json!([{"name":"nav", "exclusive":true}]), Some(&[][..])),
        ];
        for (case, init_lua, modes, expected) in &cases {
            let in_mode = modes != &json!([]);
            // Only the main window has modes.
            if in_mode && tab_window {
                continue;
            }
            k.record(app, &[(CLEAR, "F6")]);
            k.answer(app, init_lua, modes);
            k.with(app, |ws, _| {
                if in_mode {
                    ws.key_state.enter("nav", false);
                }
            });
            assert_eq!(k.tap(app, "f6", 72), expected.unwrap_or(&["block.method"]), "{case}");
            k.with(app, |ws, _| {
                assert!(ws.key_state.pending.is_empty(), "{case}");
                ws.key_state.exit_all();
            });
        }
    });
}

#[::core::prelude::v1::test]
fn a_recorded_key_outlives_a_reload_and_follows_a_change() {
    with_keys("a_recorded_key_outlives_a_reload_and_follows_a_change", false, |mut k, app| {
        let (clears, host, terminal) = (["block.method"], ["client.action"], ["client.key", "client.key"]);
        let (init_lua, no_modes) = ([host_binding(&["f6"])], json!([]));
        k.record(app, &[(CLEAR, "F6")]);
        assert_eq!(k.tap(app, "f6", 72), clears, "before the first map");
        for map in ["the first map", "a reload"] {
            k.answer(app, &init_lua, &no_modes);
            assert_eq!(k.tap(app, "f6", 72), clears, "after {map}");
        }

        k.record(app, &[(CLEAR, "F7")]);
        assert_eq!(k.tap(app, "f6", 72), host, "the old key is the host's before the map without it");
        assert_eq!(k.tap(app, "f7", 73), clears, "before the map for the new key");
        k.answer(app, &init_lua, &no_modes);
        assert_eq!(k.tap(app, "f7", 73), clears, "after it");
        assert_eq!(k.tap(app, "f6", 72), host, "the old key is still the host's");

        k.record(app, &[]);
        assert_eq!(k.tap(app, "f7", 73), terminal, "before the map without the key");
        k.answer(app, &init_lua, &no_modes);
        assert_eq!(k.tap(app, "f7", 73), terminal, "after it");
    });
}

#[::core::prelude::v1::test]
fn menus_and_key_hints_show_the_recorded_key() {
    with_keys("menus_and_key_hints_show_the_recorded_key", false, |k, app| {
        k.record(app, &[(CLEAR, "Ctrl+Alt+K"), (CLEAR, "F6")]);
        k.answer(app, &[], &json!([]));
        k.with(app, |ws, _| {
            let menu = ws.terminal_menu("b2");
            let hint = |title: &str| {
                menu.iter().find_map(|entry| match entry {
                    crate::contextmenu::Entry::Item(item) if item.label.as_ref() == title => Some(item.hint.clone()),
                    _ => None,
                })
            };
            // As Rex does for other commands, the last recorded key is the one shown.
            assert_eq!(hint("Clear Terminal").unwrap().as_deref(), Some("F6"));
            assert_eq!(hint("Reset Terminal").unwrap(), None);
            let map = ws.server_keymap.as_ref().unwrap();
            let rows = crate::hints::next_key_rows(map, &Default::default(), &ws.actions);
            for key in ["Ctrl+Alt+K", "F6"] {
                assert!(rows.contains(&(key.to_owned(), "Clear Terminal".to_owned())), "{rows:?}");
            }
        });
    });
}

#[::core::prelude::v1::test]
fn a_tab_window_takes_an_app_key_without_running_it() {
    takes_without_running("a_tab_window_takes_an_app_key_without_running_it", true);
}

#[::core::prelude::v1::test]
fn the_quick_terminal_takes_an_app_key_without_running_it() {
    takes_without_running("the_quick_terminal_takes_an_app_key_without_running_it", false);
}

/// Both windows treat every app command this way, whether or not Rex knows its name.
fn takes_without_running(name: &str, tab_window: bool) {
    with_keys(name, tab_window, move |mut k, app| {
        if !tab_window {
            k.with(app, |ws, _| pin_test_quick_tab(ws));
        }
        let opacity = k.with(app, |ws, _| ws.settings.opacity);
        for id in ["app.sidebar", "view.more_translucent"] {
            k.record(app, &[(id, "F6"), (CLEAR, "F7")]);
            let named =
                shortcut_action(id).map(|(action, _)| json!({"keys":["f6"], "action":action, "source":"settings"}));
            k.answer(app, named.as_slice(), &json!([]));
            assert_eq!(k.tap(app, "f6", 72), [""; 0], "{id}");
            assert_eq!(k.tap(app, "f7", 73), ["block.method"]);
        }
        assert_eq!(k.with(app, |ws, _| ws.settings.opacity), opacity);
    });
}
