//! The keymap the Rex server resolves for this client from its built-in
//! shortcuts, the account's `init.lua` and the shortcuts changed in
//! Settings, and what each key press does with it: run an action, send the
//! key to a script, wait for the rest of a key sequence, or nothing.
//!
//! The server keeps no state between keys. Which modes are active and which
//! keys of a sequence came before are this client's to track, in
//! [`KeyState`].

use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

use crate::{
    commands::shortcut_action,
    keybind::{Chord, KeyPress, command, effective_chords},
    keys::BlockStroke,
    settings::ShortcutEntry,
};

mod block_key;
use block_key::BlockKey;

pub(crate) fn block_global_chord(spelling: &str) -> Option<Chord> {
    BlockKey::parse(spelling)?.global_chord()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BlockBinding {
    pub spelling: String,
    pub action: String,
    pub title: Option<String>,
    pub source: Option<String>,
    key: BlockKey,
}

fn block_source(source: &str) -> Option<String> {
    let (path, line) = source.rsplit_once(':')?;
    let line = line.parse::<u64>().ok()?;
    let file = path.rsplit(['/', '\\']).next()?;
    (file.ends_with(".lua") && !file.chars().any(char::is_control)).then(|| format!("{file}:{line}"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub keys: Vec<Chord>,
    pub action: String,
    pub args: Option<Value>,
    pub mode: Option<String>,
    pub source: BindingSource,
    /// Rex has no name for the command: `action` is its shortcut ID, and the window runs it.
    pub local: bool,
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
    block_keys: BTreeMap<String, Vec<BlockBinding>>,
    pub modes: Vec<Mode>,
    pub actions: Vec<ScriptAction>,
    /// Actions and methods of block creators, such as
    /// `com.superlogical.terminal.reset`, which the server runs.
    pub block_actions: HashSet<String>,
    repeating_actions: HashSet<String>,
    /// Problems in `init.lua`, ready to show.
    pub problems: Vec<String>,
    /// Hash of the server's part of the keymap, independent of config generation.
    pub hash: String,
    /// Server process that produced this keymap; with `hash`, identifies it across restarts.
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
        let declared = list("actions");
        let titles: BTreeMap<_, _> =
            declared.iter().filter_map(|a| Some((a["name"].as_str()?, a["title"].as_str()?))).collect();
        let mut block_keys = BTreeMap::<String, Vec<BlockBinding>>::new();
        let bindings = list("bindings")
            .iter()
            .filter_map(|b| {
                if !b["block_type"].is_null() {
                    let creator = b["block_type"].as_str()?.to_owned();
                    let [key] = b["keys"].as_array()?.as_slice() else { return None };
                    if !creator.is_empty() && b["mode"].is_null() {
                        let spelling = key.as_str()?;
                        let action = b["action"].as_str()?;
                        let row = BlockBinding {
                            key: BlockKey::parse(spelling)?,
                            spelling: spelling.into(),
                            action: action.into(),
                            title: titles.get(action).map(|title| (*title).to_owned()),
                            source: b["source"].as_str().and_then(block_source),
                        };
                        block_keys.entry(creator).or_default().push(row);
                    }
                    return None;
                }
                Some(Binding {
                    keys: parse_keys(&b["keys"])?,
                    action: b["action"].as_str()?.to_owned(),
                    args: b.get("args").filter(|a| !a.is_null()).cloned(),
                    mode: b["mode"].as_str().map(str::to_owned),
                    source: BindingSource::parse(&b["source"]),
                    local: false,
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
            block_keys,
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
    /// Puts the keys of the commands Rex has no name for where it would rank them: recorded keys first, defaults last.
    pub fn set_local(&mut self, shortcuts: &[ShortcutEntry]) {
        self.bindings.retain(|b| !b.local);
        let (recorded, defaults): (Vec<_>, Vec<_>) = shortcuts
            .iter()
            .filter(|e| shortcut_action(&e.id).is_none() && command(&e.id).is_some())
            .flat_map(|e| effective_chords(e).into_iter().map(move |key| (key, e)))
            // Rex lists the last binding of a layer first.
            .rev()
            .map(|(key, e)| Binding {
                keys: vec![key],
                action: e.id.clone(),
                args: None,
                mode: None,
                source: if e.custom_keys.is_some() { BindingSource::Settings } else { BindingSource::Default },
                local: true,
            })
            .partition(|b| b.source == BindingSource::Settings);
        self.bindings.splice(..0, recorded);
        self.bindings.extend(defaults);
    }

    /// Whether this keymap is the one with `hash`, and `instance_id` when known.
    pub fn identifies(&self, hash: &str, instance_id: Option<&str>) -> bool {
        self.hash == hash && instance_id.is_none_or(|id| self.instance_id == id)
    }

    pub(crate) fn available(&self, binding: &Binding, performs: &impl Fn(&str) -> bool) -> bool {
        binding.local
            || !binding.action.contains('.')
            || self.block_actions.contains(&binding.action)
            || performs(&binding.action)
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

    pub(crate) fn block_bindings(&self) -> impl Iterator<Item = (&str, &BlockBinding)> {
        self.block_keys.iter().flat_map(|(creator, rows)| rows.iter().map(move |row| (creator.as_str(), row)))
    }

    pub(crate) fn has_block_bindings(&self) -> bool {
        !self.block_keys.is_empty()
    }

    pub(crate) fn matches_block(&self, creator: &str, stroke: impl FnOnce() -> Option<BlockStroke>) -> bool {
        self.block_keys
            .get(creator)
            .and_then(|rows| Some((rows, stroke()?)))
            .is_some_and(|(rows, stroke)| rows.iter().any(|binding| binding.key.matches(&stroke)))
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
        self.resolve_with_scope(state, press, false, performs)
    }

    pub(crate) fn resolve_with_scope(
        &self,
        state: &mut KeyState,
        press: &KeyPress,
        scoped: bool,
        performs: impl Fn(&str) -> bool,
    ) -> Outcome {
        let outcome = self.resolve_press(state, press, scoped, performs);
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
            Some(outcome @ (Outcome::Forward { .. } | Outcome::Pass | Outcome::Blocked | Outcome::Scoped)) => {
                outcome.clone()
            }
            _ => Outcome::Swallow,
        }
    }

    fn resolve_press(
        &self,
        state: &mut KeyState,
        press: &KeyPress,
        scoped: bool,
        performs: impl Fn(&str) -> bool,
    ) -> Outcome {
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
            // Scoped keys precede global bindings but are never part of a mode or sequence.
            if entry.is_none() && len == 1 && scoped {
                return Outcome::Scoped;
            }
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
                } else if b.local {
                    Outcome::Pass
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
        if last_blocked {
            Outcome::Blocked
        } else if len > 1 && scoped {
            Outcome::Scoped
        } else {
            Outcome::Pass
        }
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
    /// The focused block decides what to do with the key, ahead of app shortcuts.
    Scoped,
    /// Nothing Rex can run is bound: the window's own shortcuts decide what the key does.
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
mod block_tests;
#[cfg(test)]
mod tests;
