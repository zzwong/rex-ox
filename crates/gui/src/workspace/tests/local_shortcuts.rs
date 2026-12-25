//! Recorded shortcuts for commands Rex has no action name for, which its key map can't return.

use super::{
    scoped_keys::{FS, Fixture, scoped, with_fixture_in},
    *,
};
use crate::{
    keybind::{Chord, LookupWinner, command, lookup_chord},
    settings::{ShortcutEntry, default_shortcuts},
};

const CLEAR: &str = "pane.clear_terminal";
const TERMINAL: &str = "com.superlogical.terminal";

struct Keys {
    f: Fixture,
    messages: mpsc::UnboundedReceiver<Msg>,
}

/// A window on a shell, `b2`, beside a file browser, `b1`.
fn with_keys(name: &str, tab_window: bool, run: impl FnOnce(Keys, &mut App) + 'static) {
    with_fixture_in(module_path!(), name, tab_window, |f, app| {
        f.focus(app, "b2");
        let messages = f
            .owner
            .update(app, |ws, _, _| {
                start_ordered_worker(ws, &f.rt);
                let (tx, messages) = mpsc::unbounded_channel();
                ws.msg_tx = tx;
                messages
            })
            .unwrap();
        run(Keys { f, messages }, app);
    });
}

impl Keys {
    fn with<R>(&self, app: &mut App, run: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R) -> R {
        self.f.owner.update(app, |ws, _, cx| run(ws, cx)).unwrap()
    }

    /// Saves only these keys as **Settings > Shortcuts** does, and gives the key map request that follows.
    fn record(&mut self, app: &mut App, keys: &[(&str, &str)]) -> Value {
        self.f
            .owner
            .update(app, |ws, window, cx| {
                let mut entries = default_shortcuts();
                for (id, key) in keys {
                    let entry = entries.iter_mut().find(|e| e.id == *id).unwrap();
                    entry.custom_keys.get_or_insert_default().push((*key).to_owned());
                }
                ws.apply_shortcuts(entries, window, cx);
            })
            .unwrap();
        self.keymap_request()
    }

    fn keymap_request(&mut self) -> Value {
        let request = self.f.next_request(Duration::from_secs(2)).expect("a key map request");
        assert_eq!(request["method"], "client.keymap");
        request
    }

    /// Answers as Rex does: the recorded keys it was sent, last first, above `init.lua`.
    fn answer(&mut self, app: &mut App, request: &Value, init_lua: &[Value], modes: &Value) {
        let sent = request["payload"]["overrides"][0]["bindings"].as_array().unwrap();
        let mut bindings: Vec<_> = sent.iter().rev().cloned().collect();
        bindings.iter_mut().for_each(|b| b["source"] = json!("settings"));
        bindings.extend(init_lua.iter().cloned());
        self.f.reply(request, json!({"bindings":bindings, "modes":modes}));
        let msg = self.f.rt.block_on(self.messages.recv()).unwrap();
        self.with(app, |ws, cx| ws.on_msg(msg, cx));
    }

    /// Taps a key and lists the requests that causes.
    fn tap(&mut self, app: &mut App, key: &'static str, code: u32) -> Vec<String> {
        self.f.key(app, key, code, "press", None);
        self.f.key(app, key, code, "release", None);
        let mut methods = Vec::new();
        while let Some(request) = self.f.next_request(Duration::from_millis(80)) {
            self.f.reply(&request, json!({"handled":false}));
            methods.push(request["method"].as_str().unwrap().to_owned());
        }
        methods.retain(|method| method != "session.view");
        methods
    }
}

fn host_binding(keys: &[&str]) -> Value {
    json!({"keys":keys, "action":"lab", "source":"init.lua:1"})
}

fn unnamed(entry: &ShortcutEntry) -> bool {
    crate::commands::shortcut_action(&entry.id).is_none() && command(&entry.id).is_some()
}

#[::core::prelude::v1::test]
fn every_command_without_an_action_name_runs_from_its_recorded_key() {
    let name = "every_command_without_an_action_name_runs_from_its_recorded_key";
    with_keys(name, false, |mut k, app| {
        let ids: Vec<_> = default_shortcuts().into_iter().filter(unnamed).map(|e| e.id).collect();
        assert!(ids.iter().any(|id| id == CLEAR));
        for id in ids {
            let expected = command(&id).unwrap();
            let request = k.record(app, &[(&id, "F6")]);
            for map in ["before the map", "after it"] {
                if map == "after it" {
                    k.answer(app, &request, &[host_binding(&["f6"])], &json!([]));
                }
                k.f.key(app, "f6", 72, "press", None);
                k.with(app, |ws, _| {
                    let ran = ws.key_repeat.as_ref().map(|(_, repeat)| repeat);
                    assert!(matches!(ran, Some(KeyRepeat::Shortcut(cmd)) if *cmd == expected), "{id} {map}");
                    assert_eq!(ws.keys.hint(&expected).as_deref(), Some("F6"), "{id} {map}");
                    let found = lookup_chord(&ws.settings.shortcuts, &Chord::parse("f6").unwrap(), Some(&ws.keys));
                    assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == id), "{id} {map}");
                });
                k.f.key(app, "f6", 72, "release", None);
            }
            k.tap(app, "f7", 73);
        }
    });
}

#[::core::prelude::v1::test]
fn a_recorded_key_ranks_with_the_named_commands_in_the_main_window() {
    ranks_with_the_named_commands("a_recorded_key_ranks_with_the_named_commands_in_the_main_window", false);
}

#[::core::prelude::v1::test]
fn a_recorded_key_ranks_with_the_named_commands_in_a_tab_window() {
    ranks_with_the_named_commands("a_recorded_key_ranks_with_the_named_commands_in_a_tab_window", true);
}

fn ranks_with_the_named_commands(name: &str, tab_window: bool) {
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
        for (id, runs) in [("pane.zoom", "session.zoom_block"), (CLEAR, "block.method")] {
            for (case, init_lua, modes, expected) in &cases {
                let in_mode = modes != &json!([]);
                // Only the main window has modes.
                if in_mode && tab_window {
                    continue;
                }
                let request = k.record(app, &[(id, "F6")]);
                k.answer(app, &request, init_lua, modes);
                k.with(app, |ws, _| {
                    if in_mode {
                        ws.key_state.enter("nav", false);
                    }
                });
                assert_eq!(k.tap(app, "f6", 72), expected.unwrap_or(&[runs]), "{id} with {case}");
                k.with(app, |ws, _| {
                    assert!(ws.key_state.pending.is_empty(), "{id} with {case}");
                    ws.key_state.exit_all();
                });
                k.record(app, &[]);
            }
        }
    });
}

#[::core::prelude::v1::test]
fn a_recorded_key_outlives_a_reload_and_follows_a_change() {
    with_keys("a_recorded_key_outlives_a_reload_and_follows_a_change", false, |mut k, app| {
        let (clears, host, terminal) = (["block.method"], ["client.action"], ["client.key", "client.key"]);
        let init_lua = [host_binding(&["f6"])];
        let request = k.record(app, &[(CLEAR, "F6")]);
        assert_eq!(k.tap(app, "f6", 72), clears, "before the first map");
        k.answer(app, &request, &init_lua, &json!([]));
        assert_eq!(k.tap(app, "f6", 72), clears, "after it");

        k.with(app, |ws, _| ws.fetch_keymap());
        let request = k.keymap_request();
        k.answer(app, &request, &init_lua, &json!([]));
        assert_eq!(k.tap(app, "f6", 72), clears, "after a reload");

        let request = k.record(app, &[(CLEAR, "F7")]);
        assert_eq!(k.tap(app, "f7", 73), clears, "before the map for the new key");
        k.answer(app, &request, &init_lua, &json!([]));
        assert_eq!(k.tap(app, "f7", 73), clears, "after it");
        assert_eq!(k.tap(app, "f6", 72), host, "the old key is the host's again");

        let request = k.record(app, &[]);
        assert_eq!(k.tap(app, "f7", 73), terminal, "before the map without the key");
        k.answer(app, &request, &init_lua, &json!([]));
        assert_eq!(k.tap(app, "f7", 73), terminal, "after it");
    });
}

#[::core::prelude::v1::test]
fn menus_and_key_hints_show_the_recorded_key() {
    with_keys("menus_and_key_hints_show_the_recorded_key", false, |mut k, app| {
        let request = k.record(app, &[(CLEAR, "Ctrl+Alt+K"), (CLEAR, "F6"), ("pane.zoom", "F7"), ("pane.zoom", "F8")]);
        k.answer(app, &request, &[], &json!([]));
        k.with(app, |ws, _| {
            let menu = ws.terminal_menu("b2");
            let hint = |title: &str| {
                menu.iter().find_map(|entry| match entry {
                    crate::contextmenu::Entry::Item(item) if item.label.as_ref() == title => Some(item.hint.clone()),
                    _ => None,
                })
            };
            // Rex lists the last recorded key first, so that is the one both show.
            assert_eq!(hint("Zoom Pane").unwrap().as_deref(), Some("F8"));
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
            let request = k.record(app, &[(id, "F6"), (CLEAR, "F7")]);
            k.answer(app, &request, &[], &json!([]));
            assert_eq!(k.tap(app, "f6", 72), [""; 0], "{id}");
            assert_eq!(k.tap(app, "f7", 73), ["block.method"]);
        }
        assert_eq!(k.with(app, |ws, _| ws.settings.opacity), opacity);
    });
}
