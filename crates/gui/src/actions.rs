//! rex-gui's actions under the names the Rex Mac app gives them, so a key
//! binding in `init.lua` written for the Mac runs the same thing here. The
//! server checks bindings against the names a client declares.

use std::{collections::HashMap, path::Path};

use serde_json::{Value, json};

mod copy_mode;
pub use copy_mode::CopyAction;

use crate::{
    commands::{Entry, Run, entries},
    keybind,
    settings::ShortcutEntry,
    workspace::Command,
};

/// The modes actions, which the client performs on its own mode stack.
pub const MODE_ENTER: &str = "client.mode.enter";
pub const MODE_EXIT: &str = "client.mode.exit";
pub const MODE_EXIT_ALL: &str = "client.mode.exit_all";
/// A key bound to a Lua function: send it to `client.key` for the script.
pub const KEY_FORWARD: &str = "client.key.forward";

const RESIZE_DIRECTIONS: [&str; 4] = ["left", "right", "up", "down"];

/// The most pages `client.scroll.pages` scrolls at once, either way. It
/// keeps the count's thousandths of a page within `i32`.
const MAX_SCROLL_PAGES: f64 = 1000.0;

/// Every action name this client performs itself, and its command.
#[derive(Clone, Debug, Default)]
pub struct ClientActions {
    entries: &'static [Entry],
    by_name: HashMap<&'static str, usize>,
}

impl ClientActions {
    pub fn new() -> Self {
        Self::from_entries(entries())
    }

    fn from_entries(entries: &'static [Entry]) -> Self {
        let by_name = entries.iter().enumerate().filter_map(|(i, e)| Some((e.name?, i))).collect();
        Self { entries, by_name }
    }

    pub fn entry(&self, name: &str) -> Option<&'static Entry> {
        self.by_name.get(name).map(|&i| &self.entries[i])
    }

    /// The command an action runs, with the arguments a binding gave it.
    pub fn command(&self, name: &str, args: Option<&Value>) -> Option<Command> {
        let entry = self.entry(name)?;
        match &entry.run {
            Run::Command(cmd) => Some(cmd.clone()),
            Run::Direction => {
                let args = args?;
                let dir = args["direction"].as_str()?;
                let command = self.entry(&format!("{name}.{dir}"))?.command()?;
                if name == "pane.focus"
                    && let Some(wrap) = args.get("wrap")
                    && !wrap.as_bool()?
                    && let Command::Focus(dir) = command
                {
                    return Some(Command::FocusNoWrap(dir));
                }
                Some(command)
            }
            Run::ResizePane => {
                let args = args?.as_object()?;
                if args.keys().any(|key| !matches!(key.as_str(), "direction" | "amount")) {
                    return None;
                }
                let dir = args.get("direction")?.as_str()?;
                let dir = RESIZE_DIRECTIONS.into_iter().find(|&d| d == dir)?;
                let amount = match args.get("amount") {
                    None => 5.0,
                    Some(amount) => amount.as_f64().filter(|&n| n > 0.0)?,
                };
                Some(Command::ResizePane(dir, amount))
            }
            Run::SendKey => {
                let args = args?.as_object()?;
                if args.len() != 1 {
                    return None;
                }
                let chord = crate::server_keymap::parse_key(args.get("key")?.as_str()?)?;
                crate::keys::from_chord(&chord).map(Command::SendKey)
            }
            Run::SelectSession => {
                let id = args.and_then(|a| a["session_id"].as_str()).filter(|id| !id.is_empty())?;
                let tab = args.and_then(|a| a["window_id"].as_str()).map(str::to_owned);
                Some(Command::SelectSession(id.to_owned(), tab))
            }
            Run::FoldSession(verb) => match args.and_then(|a| a.get("session_id")) {
                None => entry.command(),
                Some(id) => {
                    id.as_str().filter(|id| !id.is_empty()).map(|id| Command::FoldSession(*verb, id.to_owned()))
                }
            },
            Run::CopyMode(action) => action.command(args?),
            Run::Host(verb) => match args.and_then(|a| a.get("host")) {
                None => Some(Command::Host(*verb, None)),
                Some(h) => {
                    h.as_str().filter(|h| !h.trim().is_empty()).map(|h| Command::Host(*verb, Some(h.to_owned())))
                }
            },
            Run::MuteTab | Run::TabUnread => {
                let Some(args) = args.filter(|a| !a.is_null()) else { return entry.command() };
                let args = args.as_object()?;
                if args.is_empty() {
                    return entry.command();
                }
                let is_mute = matches!(entry.run, Run::MuteTab);
                let mut window = None;
                let mut block = None;
                let mut value = None;
                let id = |arg: &Value| arg.as_str().filter(|id| !id.is_empty()).map(str::to_owned);
                for (key, arg) in args {
                    match key.as_str() {
                        "window_id" => window = Some(id(arg)?),
                        "block_id" if !is_mute => block = Some(id(arg)?),
                        "muted" if is_mute => value = Some(arg.as_bool()?),
                        "unread" if !is_mute => value = Some(arg.as_bool()?),
                        _ => return None,
                    }
                }
                Some(if is_mute {
                    Command::MuteTab { window, muted: value }
                } else {
                    Command::TabUnread { window, block, unread: value }
                })
            }
            Run::GoToTab => match args.and_then(|a| a["index"].as_i64())? {
                -1 => Some(Command::GoToLastTab),
                n if n >= 1 => usize::try_from(n).ok().map(Command::GoToTabNumber),
                _ => None,
            },
            Run::ScrollLines => {
                let count = scroll_count(args)?.as_i64()?;
                i32::try_from(count).ok().map(Command::ScrollLines)
            }
            Run::ScrollPages => {
                let pages = scroll_count(args)?.as_f64().filter(|n| n.abs() <= MAX_SCROLL_PAGES)?;
                let thousandths = (pages * 1000.0).round() as i32;
                // A count too small for a thousandth still asks to scroll.
                Some(Command::ScrollPages(if thousandths == 0 && pages != 0.0 {
                    pages.signum() as i32
                } else {
                    thousandths
                }))
            }
            Run::MoveIntoCurrentTab => {
                let window = args.and_then(|a| a["window_id"].as_str()).filter(|w| !w.is_empty())?;
                Some(Command::MoveIntoCurrentTab(window.to_owned()))
            }
            Run::TabWindow { restore } => {
                let tab = match optional_string(args, "window_id")? {
                    Some("") => return None,
                    id => id.map(str::to_owned),
                };
                Some(if *restore { Command::RestoreTabWindow(tab) } else { Command::ShowTabWindow(tab) })
            }
            Run::ChangeTheme => match optional_string(args, "name")? {
                None => entry.command(),
                Some(name) => Some(Command::ApplyNamedTheme(name.to_owned())),
            },
            Run::ImportTheme => match optional_string(args, "path")? {
                None => entry.command(),
                Some(path) if validate_theme_import_path(path).is_ok() => {
                    Some(Command::ConfirmThemeImport(path.to_owned()))
                }
                Some(_) => None,
            },
            Run::SwitchAppearance => match optional_string(args, "mode")? {
                None | Some("toggle") => entry.command(),
                Some("light") => Some(Command::Appearance(Some(false))),
                Some("dark") => Some(Command::Appearance(Some(true))),
                Some(_) => None,
            },
            Run::Setting => {
                let decl = crate::setting_actions::find(name)?;
                let value = decl.arguments(args).ok()?;
                Some(Command::Setting(decl.name, value))
            }
            Run::EnterMode | Run::Mode | Run::Forward | Run::OpenUrl => None,
        }
    }

    /// The JSON Schema of an action's arguments, as `client.keymap`
    /// declares it. `None` for an action that takes none.
    pub fn args_schema(&self, entry: &Entry) -> Option<Value> {
        let name = entry.name?;
        match entry.run {
            Run::Direction => {
                let prefix = format!("{name}.");
                let dirs: Vec<&str> = self
                    .entries
                    .iter()
                    .filter_map(|e| e.name?.strip_prefix(prefix.as_str()))
                    .filter(|d| !d.contains('.'))
                    .collect();
                let mut schema = object_schema("direction", json!({"type": "string", "enum": dirs}));
                if name == "pane.focus" {
                    schema["properties"]["wrap"] = json!({"type": "boolean"});
                }
                Some(schema)
            }
            Run::ResizePane => {
                let mut schema = object_schema("direction", json!({"type": "string", "enum": RESIZE_DIRECTIONS}));
                schema["properties"]["amount"] = json!({"type": "number", "exclusiveMinimum": 0});
                Some(schema)
            }
            Run::SendKey => Some(object_schema("key", json!({"type": "string", "minLength": 1}))),
            Run::EnterMode => {
                let mut schema = object_schema("name", json!({"type": "string", "minLength": 1}));
                schema["properties"]["once"] = json!({"type": "boolean"});
                Some(schema)
            }
            Run::SelectSession => {
                let mut schema = object_schema("session_id", json!({"type": "string", "minLength": 1}));
                schema["properties"]["window_id"] = json!({"type": "string", "minLength": 1});
                Some(schema)
            }
            Run::FoldSession(_) => {
                let mut schema = object_schema("session_id", json!({"type": "string", "minLength": 1}));
                schema.as_object_mut()?.remove("required");
                Some(schema)
            }
            Run::CopyMode(action) => Some(action.schema()),
            Run::Host(_) => {
                let mut schema = object_schema("host", json!({"type": "string", "minLength": 1}));
                schema.as_object_mut()?.remove("required");
                Some(schema)
            }
            Run::MuteTab => Some(json!({
                "type": "object",
                "properties": {"window_id": {"type": "string", "minLength": 1}, "muted": {"type": "boolean"}},
                "additionalProperties": false,
            })),
            Run::TabUnread => Some(json!({
                "type": "object",
                "properties": {
                    "window_id": {"type": "string", "minLength": 1},
                    "block_id": {"type": "string", "minLength": 1},
                    "unread": {"type": "boolean"},
                },
                "additionalProperties": false,
            })),
            Run::GoToTab => Some(object_schema(
                "index",
                json!({"oneOf": [
                    {"type": "integer", "minimum": 1},
                    {"type": "integer", "minimum": -1, "maximum": -1}
                ]}),
            )),
            Run::ScrollLines => Some(object_schema(
                "count",
                json!({
                    "type": "integer", "minimum": i32::MIN, "maximum": i32::MAX,
                    "description": "How many rows to scroll. Negative scrolls back through the scrollback.",
                }),
            )),
            Run::ScrollPages => Some(object_schema(
                "count",
                json!({
                    "type": "number", "minimum": -MAX_SCROLL_PAGES, "maximum": MAX_SCROLL_PAGES,
                    "description": "How many pages to scroll, where 0.5 is half a page. Negative scrolls back through the scrollback.",
                }),
            )),
            Run::MoveIntoCurrentTab => Some(object_schema("window_id", json!({"type": "string", "minLength": 1}))),
            Run::TabWindow { .. } => {
                Some(optional_object_schema("window_id", json!({"type": "string", "minLength": 1})))
            }
            Run::ChangeTheme => Some(optional_object_schema("name", json!({"type": "string"}))),
            Run::ImportTheme => Some(optional_object_schema("path", json!({"type": "string"}))),
            Run::SwitchAppearance => {
                Some(optional_object_schema("mode", json!({"type": "string", "enum": ["light", "dark", "toggle"]})))
            }
            Run::Setting => crate::setting_actions::find(name).map(crate::setting_actions::Decl::schema),
            // `rex open` refuses arguments the declaration doesn't list, so a
            // sign-in link's `forward` has to be declared to reach the window.
            Run::OpenUrl => Some(json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "forward": {
                        "type": "object",
                        "properties": {
                            "port": {"type": "integer", "minimum": 1, "maximum": 65535},
                            "host": {"type": "string"},
                            "address": {"type": "string"},
                            "pid": {"type": "integer"},
                        },
                        "required": ["port"],
                        "additionalProperties": false,
                    },
                },
                "required": ["url"],
                "additionalProperties": false,
            })),
            Run::Command(_) | Run::Mode | Run::Forward => None,
        }
    }

    /// The name a Settings > Shortcuts entry binds under.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn name_for_shortcut(&self, id: &str) -> Option<String> {
        self.entries.iter().find(|e| e.shortcut == Some(id)).and_then(|e| e.name).map(str::to_owned)
    }

    /// The `actions` list `client.keymap` checks bindings against.
    pub fn declared(&self) -> Vec<Value> {
        self.entries
            .iter()
            .filter_map(|e| {
                let mut action = json!({"name": e.name?, "kind": "client", "title": e.declared_title()});
                if let Some(schema) = self.args_schema(e) {
                    action["args"] = schema;
                }
                if e.repeats {
                    action["repeats"] = json!(true);
                }
                if let Some(keywords) = e.keywords {
                    action["keywords"] = json!(keywords);
                }
                if let Some(category) = e.category {
                    action["category"] = json!(category);
                }
                Some(action)
            })
            .collect()
    }

    pub fn performs(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    pub fn repeats(&self, name: &str) -> bool {
        self.entry(name).is_some_and(|entry| entry.repeats)
    }
}

pub fn validate_theme_import_path(path: &str) -> Result<(), &'static str> {
    if !Path::new(path).is_absolute() {
        return Err("needs an absolute path for “path”");
    }
    // The single-line field strips tabs and line breaks. Never ask the user
    // to confirm a path that the field cannot show as supplied.
    if path.chars().any(char::is_control) {
        return Err("needs “path” without control characters");
    }
    Ok(())
}

/// Distinguish an omitted argument from a value of the wrong type.
fn optional_string<'a>(args: Option<&'a Value>, key: &str) -> Option<Option<&'a str>> {
    match args {
        None | Some(Value::Null) => Some(None),
        Some(args) => match args.as_object()?.get(key) {
            None => Some(None),
            Some(value) => Some(Some(value.as_str()?)),
        },
    }
}

fn optional_object_schema(key: &str, property: Value) -> Value {
    json!({"type": "object", "properties": {key: property}, "additionalProperties": false})
}

/// The `count` of a scroll action's arguments, which take nothing else.
fn scroll_count(args: Option<&Value>) -> Option<&Value> {
    let args = args?.as_object()?;
    if args.len() != 1 {
        return None;
    }
    args.get("count")
}

/// An object with one required property and nothing else.
fn object_schema(key: &str, property: Value) -> Value {
    json!({
        "type": "object",
        "properties": {key: property},
        "required": [key],
        "additionalProperties": false,
    })
}

/// The `client.keymap` request: the built-in shortcuts as the `default`
/// layer and the ones changed in Settings as the `settings` layer above
/// the configuration file.
pub fn keymap_request(actions: &ClientActions, entries: &[ShortcutEntry]) -> Value {
    let spell = |keys: &str| keybind::Chord::parse(keys).map(|c| c.server_spelling());
    let spelled = |keys: &[&str]| keys.iter().filter_map(|k| spell(k)).collect::<Vec<_>>();
    let mut defaults = Vec::new();
    let mut overrides = Vec::new();
    let mut removals = Vec::new();
    let binding = |key: &str, (name, args): &(&str, Option<Value>)| {
        let mut binding = json!({"keys": [key], "action": name});
        if let Some(args) = args {
            binding["args"] = args.clone();
        }
        binding
    };
    for e in entries {
        // A row's ID can name the value its action's argument takes, which
        // the binding declares.
        let Some(action) = crate::commands::shortcut_action(&e.id) else { continue };
        let built_in = spelled(e.default_keys);
        for key in &built_in {
            defaults.push(binding(key, &action));
        }
        let Some(custom) = &e.custom_keys else { continue };
        // A key the action keeps keeps its default binding, so only the ones
        // it dropped are removed.
        let kept = custom.iter().filter_map(|k| spell(k)).collect::<Vec<_>>();
        for key in built_in.iter().filter(|k| !kept.contains(k)) {
            removals.push(binding(key, &action));
        }
        for key in kept {
            overrides.push(binding(&key, &action));
        }
    }
    // Each of these carries its tab's number, which a Settings shortcut
    // can't, so they're declared here rather than in Settings > Shortcuts.
    json!({
        "actions": actions.declared(),
        // Every server action, to tell a block's actions from another
        // client's that this one can't perform.
        "server_actions": "all",
        "defaults": [{"name": "default", "bindings": defaults}],
        "overrides": [{"name": "settings", "bindings": overrides, "removals": removals}],
    })
}

#[cfg(test)]
mod argument_tests;
#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod registry_tests;
#[cfg(test)]
mod tests;
