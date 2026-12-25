//! A read-only view of the keymap already installed by the workspace.
//! Walk the same prefixes as Show Key Hints, without running any action.

use crate::{
    actions::{ClientActions, KEY_FORWARD},
    hints::binding_title,
    keybind::{Chord, KeyPress},
    server_keymap::{BindingSource, KeyState, ModeEntry, Outcome, ServerKeymap},
};

pub(super) struct Row {
    keys: Vec<Chord>,
    block: Option<(String, String)>,
    pub title: String,
    pub note: String,
}

impl Row {
    pub fn is_scoped(&self) -> bool {
        self.block.is_some()
    }

    pub fn matches(&self, query: &str, chord: Option<&Chord>) -> bool {
        let query = query.trim();
        if let Some((key, action)) = &self.block {
            if let Some((prefix, exact)) = query.split_once(':')
                && prefix.eq_ignore_ascii_case("key")
            {
                return exact.trim() == key;
            }
            if chord.is_some() {
                return query == key;
            }
            if action.to_ascii_lowercase().contains(&query.to_ascii_lowercase()) {
                return true;
            }
        } else if let Some(chord) = chord {
            return self.keys.first() == Some(chord);
        }
        let query = query.to_ascii_lowercase();
        self.title.to_ascii_lowercase().contains(&query) || self.note.to_ascii_lowercase().contains(&query)
    }
}

pub(super) struct ActiveModes {
    state: KeyState,
    map: ServerKeymap,
    actions: ClientActions,
}

impl ActiveModes {
    pub fn new(map: &ServerKeymap, actions: &ClientActions, modes: &[ModeEntry]) -> Option<Self> {
        if modes.is_empty() {
            return None;
        }
        let mut state = KeyState::default();
        state.modes = modes.to_vec();
        Some(Self { state, map: map.clone(), actions: actions.clone() })
    }

    pub fn modes(&self) -> &[ModeEntry] {
        &self.state.modes
    }

    pub fn label(&self) -> String {
        let names = self.modes().iter().rev().map(|mode| mode.name.as_str()).collect::<Vec<_>>().join(" → ");
        format!("Active modes in priority order · {names}")
    }

    /// Resolve an exact first key on a copy. In particular, looking up
    /// Escape must never leave the mode it is explaining.
    pub fn lookup(&self, chord: &Chord) -> Option<Vec<Row>> {
        let mut state = self.state.clone();
        let press = KeyPress::exact(chord.clone());
        let outcome = self.map.resolve(&mut state, &press, |name| self.actions.performs(name));
        let note = |title: &str| {
            vec![Row { keys: vec![chord.clone()], block: None, title: title.into(), note: chord.to_string() }]
        };
        match outcome {
            Outcome::Swallow if state.modes != self.state.modes => Some(note("Leave the active mode")),
            Outcome::Swallow => Some(note("The active mode ignores this key")),
            Outcome::Blocked => Some(note("The active mode sends this key to the terminal")),
            Outcome::Wait { .. } | Outcome::Run { mode: Some(_), .. } | Outcome::Forward { mode: Some(_), .. } => {
                let mut rows = Vec::new();
                collect(&mut rows, &self.map, &self.actions, self.state.clone(), Some(chord));
                if rows.is_empty() {
                    return Some(note("No next key is available in the active modes"));
                }
                Some(rows)
            }
            _ => None,
        }
    }
}

pub(super) fn rows(map: &ServerKeymap, actions: &ClientActions) -> Vec<Row> {
    let mut rows = Vec::new();
    let modes = std::iter::once(None).chain(map.modes.iter().map(|mode| Some(mode.name.as_str())));
    for mode in modes {
        let mut state = KeyState::default();
        if let Some(name) = mode {
            state.enter(name, false);
        }
        collect(&mut rows, map, actions, state, None);
    }
    rows.extend(map.block_bindings().map(|(creator, binding)| {
        let pane = if creator == "com.superlogical.fs" { "File Browser" } else { creator };
        Row {
            keys: Vec::new(),
            block: Some((binding.spelling.clone(), binding.action.clone())),
            title: binding.title.as_ref().unwrap_or(&binding.action).clone(),
            note: format!("{} · {pane} · {}", binding.spelling, binding.source.as_deref().unwrap_or("Host keymap")),
        }
    }));
    rows
}

fn collect(rows: &mut Vec<Row>, map: &ServerKeymap, actions: &ClientActions, state: KeyState, first: Option<&Chord>) {
    let layer = state.modes.last().map(|mode| mode.name.clone());
    let mut prefixes = vec![state];
    while let Some(state) = prefixes.pop() {
        for next in map.next_keys(&state, |name| actions.performs(name)) {
            let binding = next.binding;
            let mode = binding.mode.as_deref();
            if let Some(first) = first {
                if &binding.keys[0] != first {
                    continue;
                }
            } else if mode != layer.as_deref() {
                continue;
            }
            if next.more {
                let mut prefix = state.clone();
                prefix.pending.push(KeyPress::exact(next.key.clone()));
                prefixes.push(prefix);
                continue;
            }
            if binding.source == BindingSource::Default && mode.is_none() && binding.keys.len() == 1 {
                continue;
            }
            let source = match binding.source {
                BindingSource::Default => "Default",
                BindingSource::Settings => "Settings",
                BindingSource::Configuration => "Host configuration",
                BindingSource::Other => "Host keymap",
            };
            let keys = binding.keys.iter().map(ToString::to_string).collect::<Vec<_>>().join(" → ");
            let title = if binding.action == KEY_FORWARD {
                "Host key handler".to_owned()
            } else {
                binding_title(map, binding, actions)
            };
            let note = match mode {
                Some(name) => format!("{keys} · {name} mode · {source}"),
                None => format!("{keys} · {source}"),
            };
            rows.push(Row { keys: binding.keys.clone(), block: None, title, note });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn block_rows_take_their_title_from_the_action() {
        let (creator, action) = ("com.example.lab", "com.example.lab.step");
        for (published, title) in [
            (json!({"name":action,"kind":"block","keys":[{"key":"j","title":"Step"}]}), action),
            (json!({"name":action,"kind":"block","title":"Step","no_palette":true,"keys":[{"key":"j"}]}), "Step"),
            (json!({"name":action,"kind":"block"}), action),
            (json!({"name":"com.example.lab.step_any","kind":"block","title":"Step"}), action),
        ] {
            let map = ServerKeymap::parse(&json!({
                "bindings":[{"keys":["J"],"action":action,"block_type":creator,"source":"init.lua:1"}],
                "actions":[published]
            }));
            let rows = rows(&map, &ClientActions::new());
            let row = rows.iter().find(|row| row.is_scoped()).unwrap();
            assert_eq!((row.title.as_str(), row.note.as_str()), (title, "J · com.example.lab · init.lua:1"));
        }
    }

    #[test]
    fn active_modes_match_blocked_exclusive_and_stacked_key_dispatch() {
        let actions = ClientActions::new();
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys":["ctrl+k"],"action":"client.tab.new"},
                {"keys":["ctrl+b", "t"],"action":"client.tab.new"},
                {"keys":["x"],"action":"client.tab.next","mode":"nav"},
                {"keys":["ctrl+j"],"action":"client.tab.next","mode":"nav"},
                {"keys":["ctrl+j","t"],"action":"client.tab.previous","mode":"resize"}
            ],
            "modes":[
                {"name":"nav","blocked":[["ctrl+k"],["ctrl+b", "t"]]},
                {"name":"resize"},
                {"name":"quiet","exclusive":true}
            ]
        }));
        let mut state = KeyState::default();
        let lookup = |state: &KeyState, key: &str| {
            let modes = ActiveModes::new(&map, &actions, &state.modes)?;
            let mut found = modes.lookup(&crate::keybind::parse_filter_chord(key).unwrap())?;
            assert_eq!(1, found.len());
            Some(found.remove(0).title)
        };
        assert_eq!(lookup(&state, "ctrl+k"), None);
        state.enter("nav", false);
        assert_eq!(lookup(&state, "ctrl+b").unwrap(), "No next key is available in the active modes");
        let mut dispatch = state.clone();
        let mut press = |key| {
            map.resolve(&mut dispatch, &KeyPress::exact(Chord::parse(key).unwrap()), |name| actions.performs(name))
        };
        assert_eq!(press("ctrl+b"), Outcome::Wait { mode: None });
        assert_eq!(press("t"), Outcome::Blocked);
        assert_eq!(lookup(&state, "key:x").unwrap(), "Show Next Tab");
        assert_eq!(lookup(&state, "ctrl+k").unwrap(), "The active mode sends this key to the terminal");
        assert_eq!(lookup(&state, "ctrl+j").unwrap(), "Show Next Tab");
        state.enter("resize", false);
        assert_eq!(lookup(&state, "ctrl+j").unwrap(), "Show Previous Tab");
        assert_eq!(lookup(&state, "ctrl+k").unwrap(), "The active mode sends this key to the terminal");
        state.enter("quiet", false);
        assert_eq!(lookup(&state, "ctrl+k").unwrap(), "The active mode ignores this key");
        assert_eq!(lookup(&state, "key:Escape").unwrap(), "Leave the active mode");
        assert_eq!(state.modes.len(), 3, "inspection must never exit a mode");
        state.exit_all();
        assert_eq!(lookup(&state, "ctrl+k"), None);
    }

    #[test]
    fn inspection_matches_dispatch_while_a_recording_or_reconnect_waits_for_the_keymap() {
        use crate::{keybind::Keymap, settings::Settings, workspace::Command};
        let actions = ClientActions::new();
        let mut entries = Settings::default().shortcuts;
        let entry = entries.iter_mut().find(|e| e.id == "tab.next").unwrap();
        entry.custom_keys = Some(vec!["Ctrl+K".into(), "Ctrl+J".into()]);
        let local = Keymap::new(&entries);
        let recorded = Chord::parse("ctrl+k").unwrap();
        assert_eq!(local.chord_command(&recorded), Some(Command::NextTab));
        let old = ServerKeymap::parse(&json!({"bindings": [
            {"keys":["ctrl+k"],"action":"client.tab.new","source":"init.lua:1"}
        ]}));
        let resolved = Keymap::from_server(&old, &actions);
        for fallback in [&local, &resolved] {
            let shown = fallback.inspection(&old, &actions);
            for chord in [&recorded, &Chord::parse("ctrl+j").unwrap()] {
                let dispatch = old
                    .resolve(&mut KeyState::default(), &KeyPress::exact(chord.clone()), |name| actions.performs(name));
                let command = match dispatch {
                    Outcome::Run { action, args, .. } => actions.command(&action, args.as_ref()),
                    Outcome::Pass => fallback.chord_command(chord),
                    _ => panic!("{dispatch:?}"),
                };
                assert_eq!(shown.chord_command(chord), command);
            }
        }
        let refreshed = ServerKeymap::parse(&json!({"bindings":[
            {"keys":["ctrl+k"],"action":"client.tab.next","source":"settings"}
        ]}));
        let current = Keymap::from_server(&refreshed, &actions);
        assert_eq!(current.inspection(&refreshed, &actions).chord_command(&recorded), Some(Command::NextTab));
    }

    #[test]
    fn host_bindings_follow_dispatch_order_for_prefixes_modes_and_overrides() {
        let actions = ClientActions::new();
        for (action, expected) in [("client.tab.new", "New Tab"), ("client.tab.next", "Show Next Tab")] {
            let map = ServerKeymap::parse(&json!({
                "bindings": [
                    {"keys":["ctrl+b","t"],"action":action,"source":"init.lua:1"},
                    {"keys":["ctrl+b"],"action":"client.tab.previous","source":"default"},
                    {"keys":["ctrl+b","t"],"action":"client.tab.previous","source":"default"},
                    {"keys":["ctrl+k"],"action":"client.tab.new","source":"settings"},
                    {"keys":["ctrl+k","t"],"action":action,"source":"init.lua:2"},
                    {"keys":["x"],"action":action,"mode":"nav","source":"init.lua:3"},
                    {"keys":["x"],"action":"client.tab.previous","mode":"nav","source":"default"},
                    {"keys":["ctrl+g"],"action":"client.key.forward","source":"init.lua:4"},
                ],
                "modes":[{"name":"nav"}]
            }));
            let found = rows(&map, &actions);
            assert_eq!(found.len(), 4);
            for (keys, mode, title, source) in [
                ("ctrl+b>t", None, expected, "Host configuration"),
                ("ctrl+k", None, "New Tab", "Settings"),
                ("x", Some("nav"), expected, "nav mode · Host configuration"),
                ("ctrl+g", None, "Host key handler", "Host configuration"),
            ] {
                let keys = keys.split('>').map(|s| Chord::parse(s).unwrap()).collect::<Vec<_>>();
                let row = found.iter().find(|row| row.keys == keys).unwrap();
                assert_eq!(row.title, title);
                assert!(row.note.ends_with(source));
                let mut state = KeyState::default();
                if let Some(name) = mode {
                    state.enter(name, false);
                }
                let mut result = Outcome::Pass;
                for key in keys {
                    result = map.resolve(&mut state, &KeyPress::exact(key), |name| actions.performs(name));
                }
                match result {
                    Outcome::Run { action, .. } => {
                        assert_eq!(actions.entry(&action).unwrap().title.trim_end_matches('…'), title)
                    }
                    Outcome::Forward { .. } => assert_eq!(title, "Host key handler"),
                    _ => panic!("{result:?}"),
                }
            }
        }
    }
}
