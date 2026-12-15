//! A read-only view of the keymap already installed by the workspace.
//! Walk the same prefixes as Show Key Hints, without running any action.

use crate::{
    actions::{ClientActions, KEY_FORWARD},
    hints::binding_title,
    keybind::{Chord, KeyPress},
    server_keymap::{BindingSource, KeyState, ServerKeymap},
};

pub(super) struct Row {
    keys: Vec<Chord>,
    pub title: String,
    pub note: String,
}

impl Row {
    pub fn matches(&self, query: &str, chord: Option<&Chord>) -> bool {
        match chord {
            Some(chord) => self.keys.first() == Some(chord),
            None => self.title.to_ascii_lowercase().contains(query) || self.note.to_ascii_lowercase().contains(query),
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
        let mut prefixes = vec![state];
        while let Some(state) = prefixes.pop() {
            for next in map.next_keys(&state, |name| actions.performs(name)) {
                let binding = next.binding;
                if binding.mode.as_deref() != mode {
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
                rows.push(Row { keys: binding.keys.clone(), title, note });
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_keymap::Outcome;
    use serde_json::json;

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
