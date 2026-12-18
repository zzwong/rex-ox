//! The keymap the Rex server resolves for this client from its built-in
//! shortcuts, the account's `init.lua` and the shortcuts changed in
//! Settings, and what each key press does with it: run an action, send the
//! key to a script, wait for the rest of a key sequence, or nothing.
//!
//! The server keeps no state between keys. Which modes are active and which
//! keys of a sequence came before are this client's to track, in
//! [`KeyState`].

use std::collections::HashSet;

use serde_json::Value;

use crate::keybind::{Chord, KeyPress};

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub keys: Vec<Chord>,
    pub action: String,
    pub args: Option<Value>,
    pub mode: Option<String>,
    pub source: BindingSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingSource {
    Default,
    Settings,
    Configuration,
    Other,
}

impl BindingSource {
    fn parse(source: &Value) -> Self {
        match source.as_str() {
            Some("default") => Self::Default,
            Some("settings") => Self::Settings,
            // The other named layers are not files. A file source ends in its line number.
            Some(source) if source.rsplit_once(':').is_some_and(|(_, line)| line.parse::<u64>().is_ok()) => {
                Self::Configuration
            }
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mode {
    pub name: String,
    /// Keys the mode doesn't bind do nothing while it's active.
    pub exclusive: bool,
    /// Keys that mustn't reach the bindings outside the mode.
    pub blocked: Vec<Vec<Chord>>,
}

/// An action `init.lua` defines with `rex.action`, for the palette.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptAction {
    pub name: String,
    pub title: String,
    pub category: String,
    pub keywords: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerKeymap {
    /// In the order to try them.
    pub bindings: Vec<Binding>,
    pub modes: Vec<Mode>,
    pub actions: Vec<ScriptAction>,
    /// Actions and methods of block creators, such as
    /// `com.superlogical.terminal.reset`, which the server runs.
    pub block_actions: HashSet<String>,
    repeating_actions: HashSet<String>,
    /// Problems in `init.lua`, ready to show.
    pub problems: Vec<String>,
    /// The configuration file's hash, to tell a `keymap_changed` event
    /// that changes nothing.
    pub hash: String,
    /// The server process that produced this keymap. Together with `hash`
    /// it identifies the keymap across a server restart.
    pub instance_id: String,
    /// Where `init.lua` is, on the server's machine.
    pub config_path: Option<String>,
}

/// Reads a key as the server spells it: `ctrl+shift+p`, `esc`, `cmd+k`, or
/// a physical key such as `cmd+[KeyK]`.
pub fn parse_key(text: &str) -> Option<Chord> {
    Chord::parse(text)
}

fn parse_keys(v: &Value) -> Option<Vec<Chord>> {
    v.as_array()?.iter().map(|k| parse_key(k.as_str()?)).collect::<Option<Vec<_>>>().filter(|k| !k.is_empty())
}

impl ServerKeymap {
    /// Reads a `client.keymap` result. Bindings with a key this client
    /// can't read are left out, since no key press could match them.
    pub fn parse(v: &Value) -> Self {
        let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        let bindings = list("bindings")
            .iter()
            .filter_map(|b| {
                Some(Binding {
                    keys: parse_keys(&b["keys"])?,
                    action: b["action"].as_str()?.to_owned(),
                    args: b.get("args").filter(|a| !a.is_null()).cloned(),
                    mode: b["mode"].as_str().map(str::to_owned),
                    source: BindingSource::parse(&b["source"]),
                })
            })
            .filter(|binding| crate::commands::shortcut_available(&binding.action))
            .collect();
        let modes = list("modes")
            .iter()
            .filter_map(|m| {
                Some(Mode {
                    name: m["name"].as_str()?.to_owned(),
                    exclusive: m["exclusive"].as_bool().unwrap_or(false),
                    blocked: m["blocked"].as_array().into_iter().flatten().filter_map(parse_keys).collect(),
                })
            })
            .collect();
        let declared = list("actions");
        let actions = declared
            .iter()
            .filter(|a| a["kind"] == "lua")
            .filter_map(|a| {
                let name = a["name"].as_str()?.to_owned();
                Some(ScriptAction {
                    title: a["title"].as_str().unwrap_or(&name).to_owned(),
                    category: a["category"].as_str().unwrap_or("Actions").to_owned(),
                    keywords: a["keywords"].as_str().unwrap_or_default().to_owned(),
                    description: a["description"].as_str().map(str::to_owned),
                    name,
                })
            })
            .collect();
        let repeating_actions = declared
            .iter()
            .filter(|a| matches!(a["kind"].as_str(), Some("lua" | "block")) && a["repeats"].as_bool() == Some(true))
            .filter_map(|a| a["name"].as_str().map(str::to_owned))
            .collect();
        let block_actions = declared
            .iter()
            .filter(|a| a["kind"] == "block")
            .filter_map(|a| a["name"].as_str())
            .map(str::to_owned)
            .collect();
        let problems = problems(&v["diagnostics"]);
        Self {
            bindings,
            modes,
            actions,
            block_actions,
            repeating_actions,
            problems,
            hash: v["config"]["hash"].as_str().unwrap_or_default().to_owned(),
            instance_id: v["config"]["instance_id"].as_str().unwrap_or_default().to_owned(),
            config_path: v["config"]["path"].as_str().filter(|p| !p.is_empty()).map(str::to_owned),
        }
    }

    /// Whether this keymap is the one with `hash`, and `instance_id` when known.
    pub fn identifies(&self, hash: &str, instance_id: Option<&str>) -> bool {
        self.hash == hash && instance_id.is_none_or(|id| self.instance_id == id)
    }

    pub(crate) fn available(&self, binding: &Binding, performs: &impl Fn(&str) -> bool) -> bool {
        !binding.action.contains('.') || self.block_actions.contains(&binding.action) || performs(&binding.action)
    }

    /// The first available binding that starts with each chord outside a mode.
    pub fn first_keys<'a>(&'a self, performs: impl Fn(&str) -> bool + 'a) -> impl Iterator<Item = &'a Binding> {
        let mut taken = HashSet::new();
        self.bindings
            .iter()
            .filter(move |b| b.mode.is_none() && self.available(b, &performs))
            .filter(move |&b| taken.insert(&b.keys[0]))
    }

    /// The available bindings outside every mode that one key runs.
    pub fn single_keys<'a>(
        &'a self,
        performs: impl Fn(&str) -> bool + 'a,
    ) -> impl Iterator<Item = (&'a Binding, &'a Chord)> {
        self.first_keys(performs).filter(|b| b.keys.len() == 1).map(|b| (b, &b.keys[0]))
    }

    /// The first single key that runs an action with these arguments.
    pub fn key_for<'a>(
        &'a self,
        action: &str,
        args: Option<&Value>,
        performs: impl Fn(&str) -> bool + 'a,
    ) -> Option<&'a Chord> {
        self.single_keys(performs).find(|(b, _)| b.action == action && b.args.as_ref() == args).map(|(_, key)| key)
    }

    pub fn mode(&self, name: &str) -> Option<&Mode> {
        self.modes.iter().find(|m| m.name == name)
    }

    /// The keys that can follow the keys typed so far, each with the binding
    /// [`Self::resolve`] would pick for it, searched through the modes the
    /// same way.
    pub fn next_keys<'a>(&'a self, state: &KeyState, performs: impl Fn(&str) -> bool) -> Vec<NextKey<'a>> {
        let len = state.pending.len();
        let follows = |keys: &[Chord]| keys.len() > len && state.pending.iter().zip(keys).all(|(p, k)| p.matches(k));
        let escape = KeyPress::bare_escape();
        // Escape that leaves the top mode or meets a block never reaches a
        // binding further down, whichever spelling either one uses.
        let mut escape_stops = false;
        let mut taken: Vec<&Chord> = Vec::new();
        let mut next = Vec::new();
        let layers = state.modes.iter().rev().map(|entry| Some(entry.name.as_str())).chain(std::iter::once(None));
        for (index, name) in layers.enumerate() {
            let mode = name.and_then(|name| self.mode(name));
            // An idle Escape the top mode neither binds nor blocks leaves that
            // mode, so a binding for it further down never runs.
            if index == 0 && name.is_some() && len == 0 && escape.is_bare_escape() {
                let blocks =
                    mode.is_some_and(|mode| mode.blocked.iter().any(|b| b.len() == 1 && escape.matches(&b[0])));
                let binds = mode.is_some()
                    && self.bindings.iter().any(|b| {
                        b.mode.as_deref() == name && escape.matches(&b.keys[0]) && self.available(b, &performs)
                    });
                escape_stops = !blocks && !binds;
            }
            if name.is_some() && mode.is_none() {
                continue;
            }
            for b in self.bindings.iter().filter(|b| b.mode.as_deref() == name && follows(&b.keys)) {
                let key = &b.keys[len];
                // Chords are compared, not presses, so a physical and a logical
                // spelling of the same key each get a row.
                if self.available(b, &performs) && !taken.contains(&key) && !(escape_stops && escape.matches(key)) {
                    taken.push(key);
                    next.push(NextKey { key, binding: b, more: b.keys.len() > len + 1 });
                }
            }
            if let Some(mode) = mode {
                if mode.exclusive {
                    break;
                }
                // A blocked key never reaches the layers below.
                let blocked = mode.blocked.iter().filter(|b| b.len() == len + 1 && follows(b)).map(|b| &b[len]);
                for key in blocked {
                    escape_stops |= escape.matches(key);
                    taken.push(key);
                }
            }
        }
        next
    }

    /// What a key does. `performs` says whether this client can perform a
    /// client action; any other name is the server's to run.
    pub fn resolve(&self, state: &mut KeyState, press: &KeyPress, performs: impl Fn(&str) -> bool) -> Outcome {
        let outcome = self.resolve_press(state, press, performs);
        state.last = Some(outcome.clone());
        outcome
    }

    /// Repeats continue the first press, even if that press changed modes.
    pub fn held(&self, state: &KeyState, client_repeats: impl Fn(&str) -> bool) -> Outcome {
        match &state.last {
            Some(Outcome::Run { action, args, .. })
                if client_repeats(action) || self.repeating_actions.contains(action) =>
            {
                Outcome::Run { action: action.clone(), args: args.clone(), mode: None }
            }
            Some(outcome @ (Outcome::Forward { .. } | Outcome::Pass | Outcome::Blocked)) => outcome.clone(),
            _ => Outcome::Swallow,
        }
    }

    fn resolve_press(&self, state: &mut KeyState, press: &KeyPress, performs: impl Fn(&str) -> bool) -> Outcome {
        let mut pending = std::mem::take(&mut state.pending);
        let len = pending.len() + 1;
        let matches_prefix = |keys: &[Chord]| {
            keys.len() >= len
                && pending.iter().chain(std::iter::once(press)).zip(keys).all(|(press, key)| press.matches(key))
        };
        let mut last_blocked = false;
        let layers = state.modes.iter().rev().map(Some).chain(std::iter::once(None));
        for (index, entry) in layers.enumerate() {
            let name = entry.map(|entry| entry.name.as_str());
            let mode = name.and_then(|name| self.mode(name));
            if (entry.is_none() || mode.is_some())
                && let Some(b) = self
                    .bindings
                    .iter()
                    .find(|b| b.mode.as_deref() == name && matches_prefix(&b.keys) && self.available(b, &performs))
            {
                let owner = entry.map(|entry| entry.id);
                return if b.keys.len() > len {
                    pending.push(press.clone());
                    state.pending = pending;
                    Outcome::Wait { mode: owner }
                } else if b.action == crate::actions::KEY_FORWARD {
                    Outcome::Forward { prefix: b.keys[..len - 1].to_vec(), key: b.keys[len - 1].clone(), mode: owner }
                } else {
                    Outcome::Run { action: b.action.clone(), args: b.args.clone(), mode: owner }
                };
            }
            let blocked = mode.is_some_and(|mode| mode.blocked.iter().any(|b| b.len() == len && matches_prefix(b)));
            if index == 0 && entry.is_some() && len == 1 && !blocked && press.is_bare_escape() {
                state.exit();
                return Outcome::Swallow;
            }
            if let Some(mode) = mode {
                if mode.exclusive {
                    return Outcome::Swallow;
                }
                if blocked {
                    return Outcome::Blocked;
                }
                // When a sequence fails, app fallback only sees the last press.
                last_blocked |=
                    len > 1 && mode.blocked.iter().any(|b| matches!(b.as_slice(), [key] if press.matches(key)));
            }
        }
        if last_blocked { Outcome::Blocked } else { Outcome::Pass }
    }
}

/// A key that can come next, and the binding that would take it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NextKey<'a> {
    pub key: &'a Chord,
    pub binding: &'a Binding,
    /// The binding waits for more keys after this one.
    pub more: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeId(u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeEntry {
    pub name: String,
    pub(crate) id: ModeId,
    once: bool,
}

/// The keys that came before, and the modes entered, newest last.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyState {
    pub modes: Vec<ModeEntry>,
    pub pending: Vec<KeyPress>,
    next_id: u64,
    last: Option<Outcome>,
}

impl KeyState {
    pub fn clear_repeat(&mut self) {
        self.last = None;
    }

    pub fn enter(&mut self, name: &str, once: bool) {
        self.next_id = self.next_id.checked_add(1).expect("mode id exhausted");
        self.modes.retain(|entry| entry.name != name);
        self.modes.push(ModeEntry { name: name.to_owned(), id: ModeId(self.next_id), once });
    }

    pub fn exit(&mut self) {
        self.modes.pop();
    }

    pub fn exit_all(&mut self) {
        self.modes.clear();
    }

    /// Call after running the action, so a newly entered mode survives even
    /// if it has the same name as the one-shot mode that owned the binding.
    pub fn finish_binding(&mut self, mode: Option<ModeId>) {
        if let Some(id) = mode {
            self.modes.retain(|entry| entry.id != id || !entry.once);
        }
    }

    /// Keep modes still defined by the new keymap, but don't carry a prefix
    /// or a held key from the previous keymap into it.
    pub fn reload(&mut self, map: &ServerKeymap) {
        self.modes.retain(|entry| map.mode(&entry.name).is_some());
        self.pending.clear();
        self.clear_repeat();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    // For a binding, the mode identifies its owner. Global bindings have no owner.
    /// Perform the action: the client's own, or the server's through
    /// `client.action`.
    Run { action: String, args: Option<Value>, mode: Option<ModeId> },
    /// Forward the press to `client.key` using the winning binding's final
    /// chord and prefix.
    Forward { prefix: Vec<Chord>, key: Chord, mode: Option<ModeId> },
    /// The key starts or continues a sequence; wait for the next one.
    Wait { mode: Option<ModeId> },
    /// Don't pass the key on: an exclusive mode took it, or Escape left a mode.
    Swallow,
    /// A mode blocks lower bindings and app shortcuts but lets the terminal have the key.
    Blocked,
    /// Nothing is bound: the key does what it would without a keymap.
    Pass,
}

/// A `diagnostics` list as lines to show, each led by where it is.
pub fn problems(diagnostics: &Value) -> Vec<String> {
    diagnostics
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let msg = d["message"].as_str()?;
            Some(match d["source"].as_str() {
                Some(at) => format!("{at}: {msg}"),
                None => msg.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};
    use serde_json::json;

    use super::*;
    use crate::keys::Physical;

    fn key(text: &str) -> Chord {
        parse_key(text).unwrap()
    }

    fn press(text: &str, physical: Option<&'static str>) -> KeyPress {
        let chord = key(text);
        let k = Keystroke {
            modifiers: Modifiers {
                control: chord.ctrl,
                alt: chord.alt,
                shift: chord.shift,
                platform: chord.sup,
                ..Modifiers::default()
            },
            key: chord.logical_key().unwrap().to_owned(),
            key_char: None,
        };
        let physical = physical.map(|name| crate::keys::test_physical(name, chord.shift, None));
        KeyPress::new(&k, physical).unwrap()
    }

    fn logical(text: &str) -> KeyPress {
        press(text, None)
    }

    /// The keymap a server returned for a scratch `init.lua` that binds a
    /// script action, a mode, a sequence and a Lua function.
    fn sample() -> ServerKeymap {
        ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["ctrl+shift+e"], "action": "pane.split.down", "source": "settings"},
                {"keys": ["ctrl+g"], "action": "client.key.forward", "source": "init.lua:10"},
                {"keys": ["ctrl+b", "c"], "action": "client.tab.new", "source": "init.lua:9"},
                {"keys": ["ctrl+b", "f"], "action": "client.key.forward"},
                {"keys": ["ctrl+pagedown"], "action": "client.tab.next"},
                {"keys": ["ctrl+shift+r"], "action": "cycle_layout"},
                {"keys": ["ctrl+shift+b"], "action": "com.example.block.step"},
                {"keys": ["esc"], "action": "client.mode.exit", "mode": "resize"},
                {"keys": ["h"], "action": "pane.split.right", "mode": "resize"},
                {"keys": ["ctrl+shift+m"], "action": "client.mode.enter", "args": {"name": "resize"}},
                {"keys": ["ctrl+shift+y"], "action": "dev_layout"},
                {"keys": ["ctrl+shift+t"], "action": "com.superlogical.terminal.reset"},
                {"keys": ["ctrl+shift+p"], "action": "client.palette.toggle", "source": "default"},
                {"keys": ["ctrl+shift+u"], "action": "pane.unknown"},
                {"keys": ["ctrl+shift+u"], "action": "pane.zoom"}
            ],
            "diagnostics": [{"severity": "warning", "source": "init.lua:3", "message": "unknown action"}],
            "actions": [
                {"name": "dev_layout", "kind": "lua", "title": "Open Dev Layout", "category": "Layouts"},
                {"name": "cycle_layout", "kind": "lua", "repeats": true},
                {"name": "com.example.block.step", "kind": "block", "repeats": true},
                {"name": "com.superlogical.terminal.reset", "kind": "block", "title": "Reset Terminal"}
            ],
            "modes": [{"name": "resize", "exclusive": false}, {"name": "vi", "exclusive": true, "blocked": [["ctrl+shift+p"]]}],
            "config": {"path": "/x/init.lua", "exists": true, "generation": 1, "instance_id": "i", "hash": "abc"}
        }))
    }

    /// What a client performs: everything here but `pane.unknown`, and
    /// never a block's action.
    fn performs(name: &str) -> bool {
        name != "pane.unknown" && !name.starts_with("com.")
    }

    fn run(action: &str) -> Outcome {
        Outcome::Run { action: action.to_owned(), args: None, mode: None }
    }

    fn run_in(action: &str, entry: &ModeEntry) -> Outcome {
        Outcome::Run { action: action.to_owned(), args: None, mode: Some(entry.id) }
    }

    fn assert_run(outcome: Outcome, expected_action: &str) -> Option<ModeId> {
        let Outcome::Run { action, mode, .. } = outcome else { panic!("expected Run, got {outcome:?}") };
        assert_eq!(action, expected_action);
        mode
    }

    fn mode_names(st: &KeyState) -> Vec<&str> {
        st.modes.iter().map(|entry| entry.name.as_str()).collect()
    }

    fn mode_map() -> ServerKeymap {
        ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["p"], "action": "client.palette.toggle"},
                {"keys": ["x"], "action": "client.tab.next"},
                {"keys": ["h"], "action": "pane.split.down", "mode": "nav"},
                {"keys": ["j"], "action": "pane.split.down", "mode": "nav"},
                {"keys": ["h"], "action": "pane.split.right", "mode": "resize"},
                {"keys": ["g", "h"], "action": "pane.zoom", "mode": "resize"},
                {"keys": ["esc", "h"], "action": "pane.unknown", "mode": "resize"},
                {"keys": ["e"], "action": "client.mode.exit", "mode": "resize"},
                {"keys": ["v"], "action": "client.mode.enter", "args": {"name": "vi"}, "mode": "resize"},
                {"keys": ["r"], "action": "client.mode.enter", "args": {"name": "resize", "once": true}, "mode": "resize"},
                {"keys": ["esc"], "action": "pane.zoom", "mode": "pick"},
                {"keys": ["esc", "esc"], "action": "pane.zoom", "mode": "prefix"},
            ],
            "modes": [
                {"name": "resize", "blocked": [["g"]]},
                {"name": "vi", "exclusive": true},
                {"name": "pick"},
                {"name": "nav", "blocked": [["x"], ["esc"]]},
                {"name": "prefix", "exclusive": true, "blocked": [["esc"]]},
            ],
        }))
    }

    #[::core::prelude::v1::test]
    fn reads_the_server_spelling() {
        assert_eq!(key("esc"), Chord::parse("Escape").unwrap());
        assert_eq!(key("cmd+[KeyK]").to_string(), "Super+[KeyK]");
        assert_eq!(key("ctrl+[Digit1]").to_string(), "Ctrl+[Digit1]");
        assert_eq!(key("ctrl+[Semicolon]").to_string(), "Ctrl+[Semicolon]");
        assert_eq!(parse_key("ctrl+[Foo]"), None);
        let map = sample();
        assert_eq!(map.hash, "abc");
        assert_eq!(map.config_path.as_deref(), Some("/x/init.lua"));
        assert_eq!(map.problems, ["init.lua:3: unknown action"]);
        assert_eq!(map.actions.len(), 2, "only init.lua actions go in the palette");
        assert_eq!(map.actions[0].title, "Open Dev Layout");
    }

    #[::core::prelude::v1::test]
    fn single_keys_run_their_action() {
        let (map, mut st) = (sample(), KeyState::default());
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+p"), performs), run("client.palette.toggle"));
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+y"), performs), run("dev_layout"));
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+t"), performs), run("com.superlogical.terminal.reset"));
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+z"), performs), Outcome::Pass);
    }

    #[test]
    fn held_replays_only_repeatable_actions() {
        let (map, mut st) = (sample(), KeyState::default());
        let actions = crate::actions::ClientActions::new();
        let repeats = |name: &str| actions.repeats(name);
        assert_eq!(map.held(&st, repeats), Outcome::Swallow);
        for (chord, action, held) in [
            ("ctrl+shift+u", "pane.zoom", Outcome::Swallow),
            ("ctrl+pagedown", "client.tab.next", run("client.tab.next")),
            ("ctrl+shift+y", "dev_layout", Outcome::Swallow),
            ("ctrl+shift+r", "cycle_layout", run("cycle_layout")),
            ("ctrl+shift+b", "com.example.block.step", run("com.example.block.step")),
            ("ctrl+shift+t", "com.superlogical.terminal.reset", Outcome::Swallow),
        ] {
            assert_eq!(map.resolve(&mut st, &logical(chord), performs), run(action));
            assert_eq!(map.held(&st, repeats), held);
            assert_eq!(map.held(&st, repeats), held);
        }
        assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Pass);
        assert_eq!(map.held(&st, repeats), Outcome::Pass);
        st.clear_repeat();
        assert_eq!(map.held(&st, repeats), Outcome::Swallow);
    }

    #[test]
    fn held_does_not_change_the_pending_sequence_or_mode() {
        let (map, mut st) = (sample(), KeyState::default());
        let repeats = |_: &str| false;
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        let waiting = st.clone();
        assert_eq!(map.held(&st, repeats), Outcome::Swallow);
        assert_eq!(st, waiting);
        assert_eq!(map.resolve(&mut st, &logical("c"), performs), run("client.tab.new"));
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        let forwarded = Outcome::Forward { prefix: vec![key("ctrl+b")], key: key("f"), mode: None };
        assert_eq!(map.resolve(&mut st, &logical("f"), performs), forwarded);
        st.enter("vi", false);
        assert_eq!(map.held(&st, repeats), forwarded);
        assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Swallow);
        assert_eq!(map.held(&st, repeats), Outcome::Swallow);
    }

    #[test]
    fn held_one_shot_binding_keeps_running_after_its_mode_exits() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["x"], "action": "pane.zoom"},
                {"keys": ["x"], "action": "client.tab.next", "mode": "once"}
            ],
            "modes": [{"name": "once"}]
        }));
        let mut state = KeyState::default();
        let repeats = |name: &str| name == "client.tab.next";
        state.enter("once", true);
        let mode = assert_run(map.resolve(&mut state, &logical("x"), performs), "client.tab.next");
        state.finish_binding(mode);
        assert!(state.modes.is_empty());
        assert_eq!(map.held(&state, repeats), run("client.tab.next"));
        state.reload(&map);
        assert_eq!(map.held(&state, repeats), Outcome::Swallow);
        assert_eq!(map.resolve(&mut state, &logical("x"), performs), run("pane.zoom"));
    }

    #[test]
    fn held_escape_exits_only_the_top_mode() {
        let map = sample();
        let mut state = KeyState::default();
        state.enter("resize", false);
        state.enter("vi", false);
        assert_eq!(map.resolve(&mut state, &logical("esc"), performs), Outcome::Swallow);
        assert_eq!(map.held(&state, |_| false), Outcome::Swallow);
        assert_eq!(mode_names(&state), ["resize"]);
    }

    #[test]
    fn physical_and_logical_bindings_match_without_candidate_preference() {
        let physical = json!({"keys": ["ctrl+[KeyA]"], "action": "pane.zoom"});
        let logical = json!({"keys": ["ctrl+a"], "action": "client.tab.next"});
        let on_us = press("ctrl+a", Some("key_a"));
        let on_other = press("ctrl+q", Some("key_a"));
        let elsewhere = press("ctrl+a", Some("key_q"));
        let without_code = press("ctrl+a", None);
        let mut st = KeyState::default();
        for (bindings, expected) in [
            (vec![physical.clone()], run("pane.zoom")),
            (vec![logical.clone()], run("client.tab.next")),
            (vec![physical.clone(), logical.clone()], run("pane.zoom")),
            (vec![logical.clone(), physical.clone()], run("client.tab.next")),
        ] {
            let map = ServerKeymap::parse(&json!({"bindings": bindings}));
            assert_eq!(map.resolve(&mut st, &on_us, performs), expected);
        }
        let map = ServerKeymap::parse(&json!({"bindings": [physical]}));
        assert_eq!(map.resolve(&mut st, &on_other, performs), run("pane.zoom"));
        assert_eq!(map.resolve(&mut st, &elsewhere, performs), Outcome::Pass);
        assert_eq!(map.resolve(&mut st, &without_code, performs), Outcome::Pass);
        let chord = key("ctrl+[KeyA]");
        assert_eq!(map.key_for("pane.zoom", None, performs), Some(&chord));
        assert_eq!(chord.hint(), "Ctrl+A");
        let map = ServerKeymap::parse(&json!({"bindings": [logical]}));
        assert_eq!(map.resolve(&mut st, &on_other, performs), Outcome::Pass);
        assert_eq!(map.resolve(&mut st, &elsewhere, performs), run("client.tab.next"));
    }

    #[::core::prelude::v1::test]
    fn an_action_shows_the_first_single_key_that_runs_it() {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["ctrl+b", "y"], "action": "dev_layout"},
            {"keys": ["ctrl+shift+u"], "action": "pane.zoom"},
            {"keys": ["ctrl+shift+u"], "action": "dev_layout"},
            {"keys": ["y"], "action": "dev_layout", "mode": "resize"},
            {"keys": ["ctrl+alt+y"], "action": "dev_layout"},
            {"keys": ["ctrl+alt+z"], "action": "dev_layout"},
            {"keys": ["ctrl+shift+m"], "action": "client.mode.enter", "args": {"name": "resize"}},
            {"keys": ["ctrl+b"], "action": "build"},
        ]}));
        // Not the sequence, the key another binding has, or the mode's key.
        assert_eq!(map.key_for("dev_layout", None, performs), Some(&key("ctrl+alt+y")));
        let resize = json!({"name": "resize"});
        assert_eq!(map.key_for("client.mode.enter", Some(&resize), performs), Some(&key("ctrl+shift+m")));
        assert_eq!(map.key_for("client.mode.enter", Some(&json!({"name": "vi"})), performs), None);
        assert_eq!(map.key_for("build", None, performs), None, "ctrl+b starts a sequence");
        assert_eq!(sample().key_for("dev_layout", None, performs), Some(&key("ctrl+shift+y")));
    }

    #[::core::prelude::v1::test]
    fn an_action_the_client_cant_perform_gives_way_to_the_next() {
        let (map, mut st) = (sample(), KeyState::default());
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+u"), performs), run("pane.zoom"));
        assert_eq!(map.key_for("pane.zoom", None, performs), Some(&key("ctrl+shift+u")));
        assert_eq!(map.key_for("pane.unknown", None, performs), None);
        let keys = crate::keybind::Keymap::from_server(&map, &crate::actions::ClientActions::new());
        assert_eq!(keys.hint(&crate::workspace::Command::Zoom).as_deref(), Some("Ctrl+Shift+U"));
    }

    #[::core::prelude::v1::test]
    fn unsupported_sequence_does_not_hide_a_single_key() {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["ctrl+b", "c"], "action": "pane.unknown"},
            {"keys": ["ctrl+b"], "action": "pane.zoom"}
        ]}));
        assert_eq!(map.resolve(&mut KeyState::default(), &logical("ctrl+b"), performs), run("pane.zoom"));
        assert_eq!(map.key_for("pane.zoom", None, performs), Some(&key("ctrl+b")));
    }

    #[::core::prelude::v1::test]
    fn sequences_wait_for_their_next_key() {
        let (map, mut st) = (sample(), KeyState::default());
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut st, &logical("c"), performs), run("client.tab.new"));
        assert!(st.pending.is_empty());
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Pass);
        assert!(st.pending.is_empty());
    }

    #[test]
    fn altgr_text_clears_a_pending_sequence_and_respects_exclusive_modes() {
        let map = ServerKeymap::parse(&json!({
            "modes": [{"name": "probe", "exclusive": true}],
            "bindings": [
                {"keys": ["ctrl+b", "[KeyQ]"], "action": "pane.zoom"},
                {"keys": ["[KeyQ]"], "mode": "probe", "action": "pane.zoom"}
            ]
        }));
        let k = Keystroke { modifiers: Modifiers::default(), key: "@".into(), key_char: Some("@".into()) };
        let p =
            Physical { altgr: Some(crate::keys::AltGr::Text), ..crate::keys::test_physical("key_q", false, Some('q')) };
        let altgr = KeyPress::new(&k, Some(p)).unwrap();
        let mut state = KeyState::default();
        assert_eq!(map.resolve(&mut state, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut state, &altgr, performs), Outcome::Pass);
        assert!(state.pending.is_empty());
        state.enter("probe", false);
        assert_eq!(map.resolve(&mut state, &altgr, performs), Outcome::Swallow);
        assert!(assert_run(map.resolve(&mut state, &press("q", Some("key_q")), performs), "pane.zoom").is_some());
    }

    #[test]
    fn sequences_keep_both_candidates_and_forward_the_winning_prefix() {
        let first = press("ctrl+q", Some("key_b"));
        for action in ["client.tab.new", crate::actions::KEY_FORWARD] {
            let map = ServerKeymap::parse(&json!({"bindings": [
                {"keys": ["ctrl+q", "x"], "action": "pane.zoom"},
                {"keys": ["ctrl+[KeyB]", "c"], "action": action},
            ]}));
            let mut st = KeyState::default();
            assert_eq!(map.resolve(&mut st, &first, performs), Outcome::Wait { mode: None });
            let outcome = map.resolve(&mut st, &logical("c"), performs);
            if action == crate::actions::KEY_FORWARD {
                let Outcome::Forward { prefix, key: final_chord, mode: None } = outcome else {
                    panic!("expected Forward, got {outcome:?}");
                };
                let prefix: Vec<_> = prefix.iter().map(Chord::server_spelling).collect();
                assert_eq!(prefix, ["ctrl+[KeyB]"]);
                assert_eq!(final_chord, key("c"));
            } else {
                assert_eq!(outcome, run(action));
            }
            assert!(st.pending.is_empty());
        }
    }

    #[::core::prelude::v1::test]
    fn lua_functions_get_the_key() {
        let (map, mut st) = (sample(), KeyState::default());
        assert_eq!(
            map.resolve(&mut st, &logical("ctrl+g"), performs),
            Outcome::Forward { prefix: Vec::new(), key: key("ctrl+g"), mode: None }
        );
    }

    #[test]
    fn forwarding_tracks_the_winning_final_chord_not_just_the_available_code() {
        let final_press = press("ctrl+pageup", Some("numpad_9"));
        for (first, second, code) in
            [("ctrl+[Numpad9]", "ctrl+pageup", Some("numpad_9")), ("ctrl+pageup", "ctrl+[Numpad9]", None)]
        {
            let map = ServerKeymap::parse(&json!({"bindings": [
                {"keys": [first], "action": crate::actions::KEY_FORWARD},
                {"keys": [second], "action": crate::actions::KEY_FORWARD},
                {"keys": ["ctrl+b", first], "action": crate::actions::KEY_FORWARD},
                {"keys": ["ctrl+b", second], "action": crate::actions::KEY_FORWARD},
            ]}));
            let mut st = KeyState::default();
            let outcome = map.resolve(&mut st, &final_press, performs);
            let Outcome::Forward { prefix, key: final_chord, mode: None } = outcome else {
                panic!("expected Forward, got {outcome:?}");
            };
            assert!(prefix.is_empty());
            assert_eq!(final_chord, key(first));
            assert_eq!(final_chord.physical_key(), code);
            assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
            assert_eq!(
                map.resolve(&mut st, &final_press, performs),
                Outcome::Forward { prefix: vec![key("ctrl+b")], key: key(first), mode: None }
            );
        }
    }

    #[::core::prelude::v1::test]
    fn a_mode_adds_its_keys_and_an_exclusive_one_takes_the_rest() {
        let (map, mut st) = (sample(), KeyState::default());
        assert_eq!(
            map.resolve(&mut st, &logical("ctrl+shift+m"), performs),
            Outcome::Run { action: "client.mode.enter".to_owned(), args: Some(json!({"name": "resize"})), mode: None }
        );
        assert_eq!(map.resolve(&mut st, &logical("h"), performs), Outcome::Pass, "h is a resize key only in resize");
        st.enter("resize", false);
        assert_eq!(map.resolve(&mut st, &logical("h"), performs), run_in("pane.split.right", &st.modes[0]));
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+p"), performs), run("client.palette.toggle"));
        assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Pass);
        assert_eq!(map.resolve(&mut st, &logical("esc"), performs), run_in("client.mode.exit", &st.modes[0]));
        st.enter("vi", false);
        assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Swallow);
        assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+p"), performs), Outcome::Swallow);
        st.exit();
        assert_eq!(mode_names(&st), ["resize"]);
        st.exit_all();
        assert!(st.modes.is_empty());
    }

    #[test]
    fn idle_escape_leaves_only_the_top_mode_unless_it_binds_or_blocks_escape() {
        let (mut map, mut st) = (mode_map(), KeyState::default());
        let escape = logical("esc");
        assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Pass);
        map.bindings.push(Binding {
            keys: vec![key("esc")],
            action: "client.tab.next".to_owned(),
            args: None,
            mode: None,
            source: BindingSource::Other,
        });

        st.enter("pick", false);
        for name in ["resize", "vi", "missing"] {
            st.enter(name, false);
            assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Swallow);
            assert_eq!(mode_names(&st), ["pick"]);
        }
        assert_eq!(map.resolve(&mut st, &escape, performs), run_in("pane.zoom", &st.modes[0]));
        assert_eq!(mode_names(&st), ["pick"]);
        st.exit();
        assert_eq!(map.resolve(&mut st, &escape, performs), run("client.tab.next"));

        st.enter("resize", false);
        assert_eq!(map.resolve(&mut st, &logical("shift+esc"), performs), Outcome::Pass);
        assert_eq!(mode_names(&st), ["resize"]);
        st.enter("nav", false);
        assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Blocked);
        assert_eq!(mode_names(&st), ["resize", "nav"]);

        let listed = |st: &KeyState| {
            let esc = Chord::parse("Escape").unwrap();
            map.next_keys(st, performs)
                .iter()
                .filter(|k| *k.key == esc)
                .map(|k| k.binding.action.clone())
                .collect::<Vec<_>>()
        };
        assert!(listed(&st).is_empty(), "a blocked Escape goes to the terminal");
        st.exit_all();
        assert_eq!(listed(&st), ["client.tab.next"]);
        st.enter("pick", false);
        assert_eq!(listed(&st), ["pane.zoom"]);
        for name in ["resize", "vi", "missing"] {
            st.enter(name, false);
            assert!(listed(&st).is_empty(), "Escape leaves {name} instead of running the binding below");
            st.exit();
        }

        // A press carries Escape by name and by position, so a binding for
        // either spelling loses to leaving the mode.
        st.exit_all();
        map.bindings.retain(|b| b.action != "client.tab.next");
        map.bindings.push(Binding {
            keys: vec![key("[Escape]")],
            action: "client.tab.previous".to_owned(),
            args: None,
            mode: None,
            source: BindingSource::Other,
        });
        let at_escape = |st: &KeyState| {
            map.next_keys(st, performs).iter().filter(|k| KeyPress::bare_escape().matches(k.key)).count()
        };
        assert_eq!(at_escape(&st), 1);
        st.enter("resize", false);
        assert_eq!(at_escape(&st), 0, "the physical binding never runs while Escape leaves the mode");
        assert_eq!(map.resolve(&mut st, &KeyPress::bare_escape(), performs), Outcome::Swallow);
        assert!(st.modes.is_empty());
        assert_eq!(map.resolve(&mut st, &KeyPress::bare_escape(), performs), run("client.tab.previous"));

        // nav blocks Escape by name; the press is blocked whichever spelling
        // the binding below uses.
        st.enter("nav", false);
        assert_eq!(at_escape(&st), 0, "a blocked Escape never reaches the physical binding");
        assert_eq!(map.resolve(&mut st, &KeyPress::bare_escape(), performs), Outcome::Blocked);
        assert_eq!(mode_names(&st), ["nav"]);
    }

    #[test]
    fn escape_can_start_or_finish_a_sequence_but_does_not_exit_on_failure() {
        let (map, mut st) = (mode_map(), KeyState::default());
        let escape = logical("esc");
        st.enter("prefix", false);
        assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Wait { mode: Some(st.modes.last().unwrap().id) });
        assert_eq!(map.resolve(&mut st, &escape, performs), run_in("pane.zoom", &st.modes[0]));
        assert_eq!(mode_names(&st), ["prefix"]);
        st.exit();

        st.enter("resize", false);
        assert_eq!(
            map.resolve(&mut st, &logical("g"), performs),
            Outcome::Wait { mode: Some(st.modes.last().unwrap().id) }
        );
        assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Pass);
        assert!(st.pending.is_empty());
        assert_eq!(mode_names(&st), ["resize"]);
    }

    #[test]
    fn one_shot_mode_is_used_only_after_its_own_binding_runs() {
        let (map, mut st) = (mode_map(), KeyState::default());
        st.enter("resize", true);
        assert_eq!(map.resolve(&mut st, &logical("u"), performs), Outcome::Pass);
        let owner = assert_run(map.resolve(&mut st, &logical("p"), performs), "client.palette.toggle");
        assert_eq!(owner, None);
        st.finish_binding(owner);
        assert_eq!(
            map.resolve(&mut st, &logical("g"), performs),
            Outcome::Wait { mode: Some(st.modes.last().unwrap().id) }
        );
        assert_eq!(mode_names(&st), ["resize"]);
        let owner = assert_run(map.resolve(&mut st, &logical("h"), performs), "pane.zoom");
        assert_eq!(owner, Some(st.modes[0].id));
        st.finish_binding(owner);
        assert!(st.modes.is_empty());

        st.enter("resize", false);
        for _ in 0..2 {
            let owner = assert_run(map.resolve(&mut st, &logical("h"), performs), "pane.split.right");
            assert_eq!(owner, Some(st.modes[0].id));
            st.finish_binding(owner);
            assert_eq!(mode_names(&st), ["resize"]);
        }
    }

    #[test]
    fn one_shot_cleanup_respects_explicit_exit_and_new_entries() {
        let (map, mut st) = (mode_map(), KeyState::default());
        st.enter("nav", false);
        st.enter("resize", true);
        let owner = assert_run(map.resolve(&mut st, &logical("e"), performs), "client.mode.exit");
        st.exit();
        st.finish_binding(owner);
        assert_eq!(mode_names(&st), ["nav"]);
        st.exit_all();

        for (chord, name, once) in [("v", "vi", false), ("r", "resize", true)] {
            st.enter("resize", true);
            let owner = assert_run(map.resolve(&mut st, &logical(chord), performs), "client.mode.enter");
            assert_eq!(owner, Some(st.modes[0].id));
            st.enter(name, once);
            st.finish_binding(owner);
            assert_eq!(mode_names(&st), [name]);
            assert_ne!(owner, Some(st.modes[0].id));
            st.exit_all();
        }
    }

    #[test]
    fn modes_check_newest_first_and_report_the_owner_even_when_it_is_lower() {
        let (map, mut st) = (mode_map(), KeyState::default());
        st.enter("resize", false);
        st.enter("vi", true);
        assert_eq!(map.resolve(&mut st, &logical("h"), performs), Outcome::Swallow);
        assert_eq!(mode_names(&st), ["resize", "vi"]);
        st.exit_all();

        st.enter("nav", true);
        st.enter("resize", false);
        assert_eq!(map.resolve(&mut st, &logical("h"), performs), run_in("pane.split.right", &st.modes[1]));
        assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Blocked);
        let owner = assert_run(map.resolve(&mut st, &logical("j"), performs), "pane.split.down");
        assert_eq!(owner, Some(st.modes[0].id));
        st.finish_binding(owner);
        assert_eq!(mode_names(&st), ["resize"]);
    }

    #[test]
    fn reload_drops_unknown_modes_and_pending_keys_but_keeps_known_entries() {
        let (map, mut st) = (mode_map(), KeyState::default());
        st.enter("vi", false);
        st.enter("nav", true);
        let retained = st.modes.clone();
        st.enter("resize", true);
        assert_eq!(
            map.resolve(&mut st, &logical("g"), performs),
            Outcome::Wait { mode: Some(st.modes.last().unwrap().id) }
        );

        let new_map = ServerKeymap::parse(&json!({"modes": [{"name": "vi"}, {"name": "nav"}]}));
        st.reload(&new_map);
        assert_eq!(st.modes, retained);
        assert!(st.pending.is_empty());
    }

    #[test]
    fn a_modes_single_key_block_applies_to_fallback_after_a_failed_sequence() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["ctrl+b", "c"], "action": "client.tab.new"},
                {"keys": ["ctrl+b", "ctrl+shift+q"], "action": "pane.unknown"},
                {"keys": ["ctrl+d", "ctrl+shift+q"], "action": "pane.zoom"},
                {"keys": ["ctrl+shift+q"], "action": "client.tab.next"},
            ],
            "modes": [{"name": "nav", "blocked": [["ctrl+shift+[KeyJ]"]]}, {"name": "resize"}],
        }));
        let last = press("ctrl+shift+q", Some("key_j"));
        let mut st = KeyState::default();
        assert_eq!(map.resolve(&mut st, &last, performs), run("client.tab.next"));
        st.enter("nav", false);
        st.enter("resize", false);
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut st, &last, performs), Outcome::Blocked);
        assert!(st.pending.is_empty());
        assert_eq!(map.resolve(&mut st, &logical("ctrl+d"), performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut st, &last, performs), run("pane.zoom"));
    }

    #[test]
    fn a_blocked_sequence_does_not_block_a_separate_single_key() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [{"keys": ["ctrl+b"], "action": "client.tab.next"}],
            "modes": [{"name": "nav", "blocked": [["ctrl+b", "c"]]}],
        }));
        let mut st = KeyState::default();
        st.enter("nav", false);
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), run("client.tab.next"));
    }

    #[test]
    fn a_modes_bindings_and_blocks_apply_to_both_candidates() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["ctrl+[KeyA]"], "action": "pane.zoom"},
                {"keys": ["ctrl+a"], "action": "client.tab.next", "mode": "nav"},
                {"keys": ["ctrl+q", "c"], "action": "client.tab.new"},
                {"keys": ["ctrl+q", "d"], "action": "client.tab.new"},
            ],
            "modes": [{"name": "nav", "blocked": [["ctrl+[KeyB]", "c"]]}],
        }));
        let a = press("ctrl+a", Some("key_a"));
        let b = press("ctrl+q", Some("key_b"));
        let mut st = KeyState::default();
        assert_eq!(map.resolve(&mut st, &a, performs), run("pane.zoom"));
        st.enter("nav", false);
        assert_eq!(map.resolve(&mut st, &a, performs), run_in("client.tab.next", &st.modes[0]));
        assert_eq!(map.resolve(&mut st, &b, performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut st, &logical("c"), performs), Outcome::Blocked);
        assert!(st.pending.is_empty());
        assert_eq!(map.resolve(&mut st, &b, performs), Outcome::Wait { mode: None });
        assert_eq!(map.resolve(&mut st, &logical("d"), performs), run("client.tab.new"));
    }

    fn next(map: &ServerKeymap, st: &KeyState) -> Vec<(String, String, bool)> {
        map.next_keys(st, performs).iter().map(|n| (n.key.hint(), n.binding.action.clone(), n.more)).collect()
    }

    fn owned(rows: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
        rows.iter().map(|(k, a, more)| ((*k).to_owned(), (*a).to_owned(), *more)).collect()
    }

    #[test]
    fn key_hints_list_what_can_follow_the_keys_typed() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["ctrl+b", "c"], "action": "client.tab.new"},
                {"keys": ["ctrl+b", "shift+/"], "action": "client.key_hints.show"},
                {"keys": ["ctrl+b", "c"], "action": "pane.zoom"},
                {"keys": ["ctrl+b", "u"], "action": "pane.unknown"},
                {"keys": ["ctrl+b", "g", "g"], "action": "client.scroll.top"},
                {"keys": ["ctrl+b", "g", "e"], "action": "client.scroll.bottom"},
                {"keys": ["ctrl+a", "x"], "action": "pane.zoom"},
            ],
        }));
        let mut st = KeyState::default();
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        // The first binding for a key wins, as when the key is pressed, and
        // one this client can't perform is skipped.
        assert_eq!(
            next(&map, &st),
            owned(&[
                ("C", "client.tab.new", false),
                ("Shift+/", "client.key_hints.show", false),
                ("G", "client.scroll.top", true),
            ]),
        );
        assert_eq!(map.resolve(&mut st, &logical("g"), performs), Outcome::Wait { mode: None });
        assert_eq!(next(&map, &st), owned(&[("G", "client.scroll.top", false), ("E", "client.scroll.bottom", false)]));
    }

    #[test]
    fn key_hints_follow_the_modes_in_effect() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["h"], "action": "pane.split.right", "mode": "resize"},
                {"keys": ["x"], "action": "client.tab.next"},
                {"keys": ["h"], "action": "client.tab.previous"},
                {"keys": ["n"], "action": "client.tab.new"},
                {"keys": ["j"], "action": "pane.zoom", "mode": "vi"},
            ],
            "modes": [{"name": "resize", "blocked": [["x"]]}, {"name": "vi", "exclusive": true}],
        }));
        let mut st = KeyState::default();
        st.enter("resize", false);
        // The mode's own key hides the global one; a blocked key is not listed.
        assert_eq!(next(&map, &st), owned(&[("H", "pane.split.right", false), ("N", "client.tab.new", false)]));
        st.enter("vi", false);
        assert_eq!(next(&map, &st), owned(&[("J", "pane.zoom", false)]));
    }
}
