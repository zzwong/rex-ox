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
mod tests {
    use super::*;
    use crate::commands::Fold;

    /// The settings' actions, which `setting_actions` declares and tests.
    fn is_setting(action: &Value) -> bool {
        action["name"].as_str().is_some_and(|n| crate::setting_actions::find(n).is_some())
    }

    #[::core::prelude::v1::test]
    fn every_declared_name_resolves() {
        let actions = ClientActions::new();
        for e in entries() {
            let Some(name) = e.name else { continue };
            match &e.run {
                Run::Command(cmd) => assert_eq!(actions.command(name, None).as_ref(), Some(cmd), "{name}"),
                Run::ChangeTheme | Run::ImportTheme | Run::SwitchAppearance => {
                    assert_eq!(actions.command(name, None), e.command(), "{name}");
                }
                Run::Direction
                | Run::ResizePane
                | Run::SendKey
                | Run::EnterMode
                | Run::SelectSession
                | Run::FoldSession(_)
                | Run::Mode
                | Run::Forward
                | Run::OpenUrl
                | Run::CopyMode(..)
                | Run::Host(_)
                | Run::MuteTab
                | Run::TabUnread
                | Run::GoToTab
                | Run::ScrollLines
                | Run::ScrollPages
                | Run::MoveIntoCurrentTab
                | Run::TabWindow { .. }
                | Run::Setting => assert!(actions.performs(name), "{name}"),
            }
        }
        assert_eq!(actions.command("client.palette.toggle", None), Some(Command::OpenPalette));
    }

    #[::core::prelude::v1::test]
    fn character_spacing_schema_and_dispatch_keep_text_and_legacy_numbers_distinct() {
        use crate::settings::{CharacterSpacingUnit::*, Settings};
        const SPACING: &str = "client.setting.terminal.advanced_fonts.character_spacing";
        const PX: &str = "client.setting.terminal.advanced_fonts.character_spacing_px";
        let actions = ClientActions::new();
        let schema = |name| actions.args_schema(actions.entry(name).unwrap()).unwrap();
        let advertised = schema(SPACING);
        let percent = json!({"type": "integer", "minimum": -50, "maximum": 100});
        assert_eq!(advertised["properties"]["value"]["oneOf"], json!([percent, {"type":"string", "minLength":1}]));
        assert_eq!(schema(PX)["properties"]["value"], json!({"type": "integer", "minimum": -5, "maximum": 20}));
        for args in [None, Some(json!({}))] {
            assert_eq!(actions.command(SPACING, args.as_ref()), Some(Command::Setting(SPACING, None)));
        }

        let fixture = |unit| Settings {
            character_spacing_pct: 15,
            character_spacing_px: 4,
            character_spacing_unit: unit,
            ..Settings::default()
        };
        for (name, input, current, unit, pct, px) in [
            (SPACING, json!(" -5 px "), Percent, Pixels, 15, -5),
            (SPACING, json!("+20px"), Percent, Pixels, 15, 20),
            (SPACING, json!("+100%"), Pixels, Percent, 100, 4),
            (SPACING, json!("-50 %"), Pixels, Percent, -50, 4),
            (SPACING, json!("+3"), Pixels, Pixels, 15, 3),
            (SPACING, json!("+3"), Percent, Percent, 3, 4),
            (SPACING, json!("21"), Percent, Percent, 21, 4),
            (SPACING, json!(100), Pixels, Percent, 100, 4),
            (SPACING, json!(-50), Pixels, Percent, -50, 4),
            (PX, json!(20), Percent, Pixels, 15, 20),
            (PX, json!(-5), Percent, Pixels, 15, -5),
        ] {
            let args = json!({"value": input});
            let Some(Command::Setting(decl, Some(value))) = actions.command(name, Some(&args)) else {
                panic!("{name} didn't dispatch {args}");
            };
            let mut settings = fixture(current);
            crate::setting_actions::find(decl).unwrap().apply(&mut settings, Some(&value)).unwrap();
            assert_eq!(
                (settings.character_spacing_unit, settings.character_spacing_pct, settings.character_spacing_px),
                (unit, pct, px),
                "{args}"
            );
        }

        for (name, input) in [
            (SPACING, json!("")),
            (SPACING, json!("  ")),
            (SPACING, json!("2 em")),
            (SPACING, json!("+-2px")),
            (SPACING, json!("2 px%")),
            (SPACING, json!("2.5 px")),
            (SPACING, json!("2.0%")),
            (SPACING, json!("1e0")),
            (SPACING, json!("NaN")),
            (SPACING, json!("-inf px")),
            (SPACING, json!("-6px")),
            (SPACING, json!("21px")),
            (SPACING, json!("-51%")),
            (SPACING, json!("101%")),
            (SPACING, json!("101")),
            (SPACING, json!(-51)),
            (SPACING, json!(101)),
            (SPACING, json!(2.5)),
            (SPACING, json!(2.0)),
            (SPACING, json!(true)),
            (SPACING, Value::Null),
            (SPACING, json!({})),
            (PX, json!("2 px")),
            (PX, json!("2")),
            (PX, json!(2.0)),
            (PX, json!(-6)),
            (PX, json!(21)),
        ] {
            assert!(actions.command(name, Some(&json!({"value": input}))).is_none(), "{name} accepted {input}");
            let mut settings = fixture(Pixels);
            assert!(crate::setting_actions::find(name).unwrap().apply(&mut settings, Some(&input)).is_err());
            assert_eq!(settings, fixture(Pixels), "{name} changed settings for {input}");
        }

        // Only application knows the current unit and can refuse this bare value.
        let Some(Command::Setting(_, Some(value))) = actions.command(SPACING, Some(&json!({"value": "21"}))) else {
            panic!("bare text must reach application");
        };
        let mut settings = fixture(Pixels);
        assert!(crate::setting_actions::find(SPACING).unwrap().apply(&mut settings, Some(&value)).is_err());
        assert_eq!(settings, fixture(Pixels));
    }

    #[::core::prelude::v1::test]
    fn names_and_shortcut_ids_are_unique() {
        let mut names: Vec<&str> = entries().iter().filter_map(|e| e.name).collect();
        let mut ids: Vec<&str> = entries().iter().filter_map(|e| e.shortcut).collect();
        let (n, m) = (names.len(), ids.len());
        names.sort_unstable();
        names.dedup();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!((names.len(), ids.len()), (n, m));
    }

    #[::core::prelude::v1::test]
    fn shortcut_ids_match_settings_one_to_one() {
        let mut ours: Vec<&str> = entries()
            .iter()
            .filter_map(|e| e.shortcut)
            .filter(|id| !crate::setting_actions::find(id).is_some_and(|d| d.requires_text_argument()))
            .collect();
        // A row that names a value for an argument (`client.tab.goto=2`)
        // belongs to the action's own ID, which is the one place it's listed.
        let defaults = crate::settings::default_shortcuts();
        let mut settings: Vec<&str> = defaults.iter().map(|e| e.id.as_str()).filter(|id| !id.contains('=')).collect();
        ours.sort_unstable();
        settings.sort_unstable();
        assert_eq!(ours, settings);
        // A row either runs something on its own or needs an argument, which
        // Settings shows as a note or a list of values rather than a key.
        for e in entries().iter().filter(|e| e.shortcut.is_some()) {
            assert!(
                e.command().is_some()
                    || matches!(
                        e.run,
                        Run::Direction
                            | Run::ResizePane
                            | Run::EnterMode
                            | Run::SelectSession
                            | Run::GoToTab
                            | Run::MoveIntoCurrentTab
                    ),
                "{:?} runs no command and takes no argument",
                e.shortcut
            );
        }
    }

    /// A title is only shown: an action keeps its name and command when
    /// its row is renamed.
    #[::core::prelude::v1::test]
    fn renaming_a_row_keeps_its_name() {
        let mut renamed = entries().to_vec();
        for e in &mut renamed {
            e.title = format!("Renamed {}", e.title);
            e.declared_title = None;
        }
        let actions = ClientActions::from_entries(Vec::leak(renamed));
        assert_eq!(actions.command("pane.split.right", None), Some(Command::SplitRight));
        assert_eq!(actions.name_for_shortcut("pane.split_right").as_deref(), Some("pane.split.right"));
        let declared = actions.declared();
        let split = declared.iter().find(|a| a["name"] == "pane.split.right").unwrap();
        assert_eq!(split["title"], "Renamed Split Pane Right");
    }

    #[::core::prelude::v1::test]
    fn directions_pick_the_named_action() {
        let actions = ClientActions::new();
        let right = json!({"direction": "right"});
        assert_eq!(actions.command("pane.split", Some(&right)), actions.command("pane.split.right", None));
        assert_eq!(actions.command("pane.split", None), None);
        assert_eq!(actions.command("dev_layout", None), None);
    }

    #[::core::prelude::v1::test]
    fn pane_focus_wraps_unless_explicitly_disabled() {
        let actions = ClientActions::new();
        for (args, command) in [
            (json!({"direction": "left"}), Some(Command::Focus("left"))),
            (json!({"direction": "left", "wrap": true}), Some(Command::Focus("left"))),
            (json!({"direction": "left", "wrap": false}), Some(Command::FocusNoWrap("left"))),
            (json!({"direction": "left", "wrap": "no"}), None),
            (json!({"direction": "left", "wrap": null}), None),
            (json!({"wrap": false}), None),
        ] {
            assert_eq!(actions.command("pane.focus", Some(&args)), command, "{args}");
        }
    }

    #[::core::prelude::v1::test]
    fn pane_resize_bindings_require_a_direction_and_take_a_positive_amount() {
        let actions = ClientActions::new();
        for (args, command) in [
            (json!({"direction": "left"}), Some(Command::ResizePane("left", 5.0))),
            (json!({"direction": "right", "amount": 2.5}), Some(Command::ResizePane("right", 2.5))),
            (json!({"direction": "left", "amount": 0}), None),
            (json!({"direction": "left", "amount": -1}), None),
            (json!({"direction": "left", "amount": "5"}), None),
            (json!({"direction": "left", "amount": null}), None),
            (json!({"direction": "auto"}), None),
            (json!({"direction": "left", "wrap": false}), None),
            (json!({"amount": 5}), None),
        ] {
            assert_eq!(actions.command("pane.resize", Some(&args)), command, "{args}");
        }
    }

    #[::core::prelude::v1::test]
    fn pane_send_key_bindings_require_one_key() {
        use rex_core::keys::RexKey;

        let actions = ClientActions::new();
        let send = |args: Option<&Value>| actions.command("pane.send_key", args);
        assert_eq!(
            send(Some(&json!({"key": "ctrl+u"}))),
            Some(Command::SendKey(RexKey { ctrl: true, ..RexKey::typed('u') }))
        );
        assert_eq!(send(None), None);
        for args in [json!({}), json!({"key": 5}), json!({"key": "ctrl+b>c"})] {
            assert_eq!(send(Some(&args)), None, "{args}");
        }
    }

    #[::core::prelude::v1::test]
    fn session_folds_take_an_optional_non_empty_session_id() {
        let actions = ClientActions::new();
        for (name, verb, default) in [
            ("session.collapse", Fold::Collapse, Command::CollapseSession),
            ("session.expand", Fold::Expand, Command::ExpandSession),
            ("session.collapse_others", Fold::CollapseOthers, Command::CollapseOtherSessions),
        ] {
            assert_eq!(actions.command(name, None), Some(default.clone()), "{name}");
            assert_eq!(actions.command(name, Some(&json!({}))), Some(default), "{name}");
            assert_eq!(
                actions.command(name, Some(&json!({"session_id": "s2"}))),
                Some(Command::FoldSession(verb, "s2".to_owned())),
                "{name}"
            );
            for bad in [json!(""), json!(3), json!({})] {
                assert_eq!(actions.command(name, Some(&json!({"session_id": bad}))), None, "{name}: {bad}");
            }
        }
    }

    #[::core::prelude::v1::test]
    fn shortcuts_bind_under_mac_names() {
        let actions = ClientActions::new();
        assert_eq!(actions.name_for_shortcut("app.palette").as_deref(), Some("client.palette.toggle"));
        assert_eq!(actions.name_for_shortcut("tab.new").as_deref(), Some("client.tab.new"));
        assert_eq!(actions.name_for_shortcut("app.leader").as_deref(), Some("app.leader"));
    }

    #[::core::prelude::v1::test]
    fn pane_resize_has_no_default_shortcut() {
        let defaults = crate::settings::default_shortcuts();
        assert!(defaults.iter().find(|e| e.id == "pane.resize").unwrap().default_keys.is_empty());
    }

    #[::core::prelude::v1::test]
    fn the_request_layers_defaults_under_settings() {
        let actions = ClientActions::new();
        let mut entries = crate::settings::default_shortcuts();
        let split = entries.iter_mut().find(|e| e.id == "pane.split_right").unwrap();
        split.custom_keys = Some(vec!["Ctrl+Alt+D".to_owned()]);
        let req = keymap_request(&actions, &entries);
        let defaults = &req["defaults"][0]["bindings"];
        assert!(
            defaults
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["action"] == "client.palette.toggle" && b["keys"] == json!(["ctrl+shift+p"]))
        );
        let settings = &req["overrides"][0];
        assert_eq!(settings["bindings"], json!([{"keys": ["ctrl+alt+d"], "action": "pane.split.right"}]));
        assert_eq!(settings["removals"], json!([{"keys": ["ctrl+shift+d"], "action": "pane.split.right"}]));
    }

    #[::core::prelude::v1::test]
    fn declared_actions_include_search_metadata_only_where_known() {
        let declared = ClientActions::new().declared();
        let action = |name: &str| declared.iter().find(|action| action["name"] == name).unwrap();
        assert_eq!(
            *action("client.debug.copy"),
            json!({
                "name": "client.debug.copy",
                "kind": "client",
                "title": "Copy Debug Info",
                "category": "App",
                "keywords": "debug debugging info report copy clipboard diagnostics troubleshoot support bug commit build environment",
            })
        );
        assert_eq!(
            *action("client.setting.interface.toolbar.layout"),
            json!({
                "name": "client.setting.interface.toolbar.layout",
                "kind": "client",
                "title": "Toolbar Layout",
                "category": "Settings",
                "keywords": "tab style placement horizontal vertical tabs sidebar position above left right side setting preference",
                "args": {"type": "object", "properties": {"value": {"type": "string", "enum": ["above", "left", "right", "below"]}}, "additionalProperties": false},
            })
        );
        let linux_only = action("app.leader");
        assert!(linux_only.get("keywords").is_none());
        assert!(linux_only.get("category").is_none());
    }

    #[::core::prelude::v1::test]
    fn quick_terminal_declares_search_metadata_and_dispatches_locally() {
        let name = crate::commands::QUICK_TERMINAL_ACTION;
        let actions = ClientActions::new();
        let declared = actions.declared();
        let action = declared.iter().find(|action| action["name"] == name).unwrap();
        assert_eq!(
            *action,
            json!({
                "name": name,
                "kind": "client",
                "title": "Toggle Quick Terminal",
                "category": "App",
                "keywords": "quick terminal quake dropdown drop down hotkey window global summon toggle_quick_terminal",
            })
        );
        assert_eq!(actions.command(name, None), Some(Command::ToggleQuickTerminal));
        assert_eq!(actions.name_for_shortcut(name).as_deref(), Some(name));
        assert_eq!(actions.entry(name).unwrap().scope, crate::commands::Scope::LocalOnly);

        let defaults = crate::settings::default_shortcuts();
        let request = keymap_request(&actions, &defaults);
        for layer in request["defaults"].as_array().unwrap() {
            assert!(layer["bindings"].as_array().unwrap().iter().all(|binding| binding["action"] != name));
        }
        let mut shortcuts = defaults;
        shortcuts.iter_mut().find(|shortcut| shortcut.id == name).unwrap().custom_keys =
            Some(vec!["Ctrl+Alt+F12".to_owned()]);
        let request = keymap_request(&actions, &shortcuts);
        assert_eq!(request["overrides"][0]["bindings"], json!([{"keys": ["ctrl+alt+f12"], "action": name}]));
    }

    #[::core::prelude::v1::test]
    fn declared_repeat_actions_match_the_mac_catalog() {
        let actions = ClientActions::new();
        let declared: Vec<_> = actions
            .declared()
            .into_iter()
            .filter(|action| action["repeats"] == true)
            .map(|action| action["name"].as_str().unwrap().to_owned())
            .collect();
        let expected = [
            "session.next",
            "session.previous",
            "client.tab.next",
            "client.tab.previous",
            "client.tab.move",
            "client.tab.move.backward",
            "client.tab.move.forward",
            "client.tab.move_to_previous_session",
            "client.tab.move_to_next_session",
            "pane.focus",
            "pane.focus.left",
            "pane.focus.right",
            "pane.focus.up",
            "pane.focus.down",
            "pane.focus_next",
            "pane.focus_previous",
            "client.navigate.back",
            "client.navigate.forward",
            "pane.move",
            "pane.move.left",
            "pane.move.right",
            "pane.move.up",
            "pane.move.down",
            "pane.resize",
            "pane.send_key",
            "pane.copy_mode.move",
            "pane.copy_mode.search_again",
            "pane.copy_mode.find_again",
            "client.key.forward",
            "client.prompt.previous",
            "client.prompt.next",
            "client.scroll.page_up",
            "client.scroll.page_down",
            "client.scroll.lines",
            "client.scroll.pages",
            "client.find.next",
            "client.find.previous",
            "client.font.increase",
            "client.font.decrease",
            "client.list.next",
            "client.list.previous",
        ];
        let mut declared = declared;
        declared.sort();
        let mut expected: Vec<_> = expected.into_iter().map(str::to_owned).collect();
        expected.sort();
        assert_eq!(declared, expected);
        assert!(actions.repeats("client.tab.next"));
        assert!(!actions.repeats("client.tab.new"));
        for action in actions.declared().iter().filter(|action| action["repeats"].is_null()) {
            assert!(action.get("repeats").is_none(), "{}", action["name"]);
        }
    }

    /// What `client.keymap` is told this client performs, by name and
    /// title. Bindings in `init.lua` and other clients rely on these names.
    /// Order isn't compared: the server keeps the list for `client.inspect`
    /// and `client.perform`, and nothing reads its order.
    #[::core::prelude::v1::test]
    fn declared_actions_are_unchanged() {
        let expected: &[(&str, &str)] = &[
            ("client.notice.dismiss", "Dismiss Notice"),
            ("pane.view_activity", "View Activity…"),
            ("session.switch", "Change Session…"),
            ("session.rename", "Rename Session"),
            ("client.tab.rename", "Rename Tab"),
            ("session.new", "New Session"),
            ("client.tab.new", "New Tab"),
            ("pane.go_to_directory", "Go to Directory…"),
            ("client.tab.close", "Close Tab"),
            ("session.previous", "Previous Session"),
            ("session.next", "Next Session"),
            ("session.refresh", "Refresh Sessions"),
            ("session.close", "Close Session"),
            ("session.undo_close", "Undo Close"),
            ("client.tab.close_others", "Close Other Tabs"),
            ("client.tab.next", "Show Next Tab"),
            ("client.tab.previous", "Show Previous Tab"),
            ("client.tab.move.backward", "Move Tab Backward"),
            ("client.tab.move.forward", "Move Tab Forward"),
            ("session.move.up", "Move Session Up"),
            ("session.move.down", "Move Session Down"),
            ("client.tab.move_to_new_window", "Move Tab to New Window"),
            ("client.tab.move_to_previous_session", "Move Tab to Previous Session"),
            ("client.tab.move_to_next_session", "Move Tab to Next Session"),
            ("client.tab.float", "Float Tab"),
            ("client.tab.mute", "Mute Tab"),
            ("client.tab.unread", "Mark as Unread"),
            ("client.navigate.back", "Navigate Back"),
            ("client.navigate.forward", "Navigate Forward"),
            ("pane.split.left", "Split Pane Left"),
            ("pane.split.right", "Split Pane Right"),
            ("pane.split.up", "Split Pane Up"),
            ("pane.split.down", "Split Pane Down"),
            ("pane.split.auto", "Split Pane Best Fit"),
            ("pane.focus.left", "Focus Pane Left"),
            ("pane.focus.right", "Focus Pane Right"),
            ("pane.focus.up", "Focus Pane Up"),
            ("pane.focus.down", "Focus Pane Down"),
            ("pane.focus_next", "Focus Next Pane"),
            ("pane.focus_previous", "Focus Previous Pane"),
            ("pane.move.left", "Move Pane Left"),
            ("pane.move.right", "Move Pane Right"),
            ("pane.move.up", "Move Pane Up"),
            ("pane.move.down", "Move Pane Down"),
            ("pane.float", "Float Pane"),
            ("pane.new_floating", "New Floating Pane"),
            ("pane.minimize_floating", "Minimize Floating Window"),
            ("pane.minimize_all_floating", "Minimize Floating Windows"),
            ("pane.zoom", "Zoom Pane"),
            ("pane.close", "Close Pane"),
            ("pane.close_others", "Close Other Panes"),
            ("pane.balance", "Balance Splits"),
            ("pane.move_to_tab", "Move Pane to Tab…"),
            ("pane.move_to_new_tab", "Move Pane to New Tab"),
            ("pane.go_to", "Go to Anything…"),
            ("pane.insert_path", "Insert Path…"),
            ("pane.insert_file", "Insert File…"),
            ("pane.upload", "Upload to Pane Folder…"),
            ("pane.download", "Download from Pane…"),
            ("client.host.forward_port", "Forward Port…"),
            ("pane.rename", "Rename Pane"),
            ("pane.paste", "Paste into Pane"),
            ("pane.copy", "Copy from Pane"),
            ("pane.select_all", "Select All in Pane"),
            ("client.prompt.previous", "Jump to Previous Prompt"),
            ("client.prompt.next", "Jump to Next Prompt"),
            ("client.scroll.page_up", "Scroll Page Up"),
            ("client.scroll.page_down", "Scroll Page Down"),
            ("client.scroll.top", "Scroll to Top"),
            ("client.scroll.bottom", "Scroll to Bottom"),
            ("client.scroll.lines", "Scroll by Lines"),
            ("client.scroll.pages", "Scroll by Pages"),
            ("client.find.open", "Find…"),
            ("client.font.increase", "Increase Font Size"),
            ("client.font.decrease", "Decrease Font Size"),
            ("client.font.reset", "Reset Font Size"),
            ("client.sidebar.toggle", "Toggle Sidebar"),
            ("client.settings", "Settings…"),
            ("client.shortcuts.edit", "Change Shortcut…"),
            ("client.diagnostics", "Rex Diagnostics"),
            ("client.agents.setup", "Install Rex for Agents"),
            ("client.onboarding", "Open Onboarding Session…"),
            ("client.version.copy", "Copy Version Info"),
            ("client.debug.copy", "Copy Debug Info"),
            ("client.config.copy_path", "Copy Config File Path"),
            ("client.pair_device", "Pair Device with QR Code…"),
            ("client.host.add", "Add Remote Host…"),
            ("client.theme.change", "Change Theme…"),
            ("client.sidebar.activity.toggle", "Toggle Activity"),
            ("client.sidebar.activity.by_session", "Show Activity by Session"),
            ("client.sidebar.activity.by_priority", "Show Activity by Priority"),
            ("client.pane_header.reveal", "Reveal Pane Header"),
            ("client.toolbar.reveal", "Reveal Toolbar"),
            ("session.collapse", "Collapse Session"),
            ("session.expand", "Expand Session"),
            ("session.collapse_others", "Collapse Other Sessions"),
            ("client.sidebar.filter.focus", "Focus Tab Filter"),
            ("client.toolbar.tabs.focus", "Focus Toolbar Tabs"),
            ("client.visibility.toggle", "Toggle Visibility"),
            ("client.window.new", "New Window"),
            ("client.window.close", "Close Window"),
            ("client.window.fullscreen.toggle", "Toggle Full Screen"),
            ("client.palette.toggle", "Command Palette…"),
            ("pane.copy_mode.enter", "Enter Copy Mode"),
            ("app.leader", "Leader Key"),
            ("client.mode.enter", "Enter Mode"),
            ("client.mode.exit", "Exit Mode"),
            ("client.mode.exit_all", "Exit All Modes"),
            ("client.list.next", "Highlight Next List Row"),
            ("client.list.previous", "Highlight Previous List Row"),
            ("client.key_hints.show", "Show Key Hints"),
            ("client.key.forward", "Send Key to Server"),
            ("client.url.open", "Open URL or File"),
            ("pane.copy_id", "Copy Block ID"),
            ("pane.show_program_resume", "Show Program Resume"),
            ("pane.split", "Split Pane"),
            ("pane.focus", "Focus Pane"),
            ("pane.move", "Move Pane"),
            ("pane.resize", "Resize Pane"),
            ("session.select", "Go to Session"),
            ("pane.copy_mode.exit", "Exit Copy Mode"),
            ("pane.copy_mode.move", "Move Copy Mode Cursor"),
            ("pane.copy_mode.select", "Select in Copy Mode"),
            ("pane.copy_mode.swap_ends", "Swap Copy Mode Selection Ends"),
            ("pane.copy_mode.yank", "Yank Copy Mode Selection"),
            ("pane.copy_mode.copy_to_line_end", "Yank to End of Line in Copy Mode"),
            ("pane.copy_mode.search", "Search in Copy Mode"),
            ("pane.copy_mode.search_again", "Repeat Copy Mode Search"),
            ("pane.copy_mode.find", "Find Character in Copy Mode"),
            ("pane.copy_mode.find_again", "Repeat Copy Mode Character Find"),
            ("pane.copy_mode.count", "Type Copy Mode Count"),
            ("session.new.on_host", "New Session on Host…"),
            ("client.host.switch", "Switch Host"),
            ("client.host.remove", "Remove Host…"),
            ("client.host.disconnect", "Disconnect Host…"),
            ("client.host.connect", "Connect Host…"),
            ("client.tab.goto", "Go to Tab"),
            ("client.tab.move_into_current", "Move into Current Tab"),
            ("client.tab.move", "Move Tab"),
            ("client.find.next", "Find Next"),
            ("client.find.previous", "Find Previous"),
            ("client.tab_style.toggle", "Toggle Toolbar Layout"),
            ("client.theme.import", "Import Theme File"),
            ("client.theme.migrate_ghostty", "Migrate theme from Ghostty config"),
            ("client.appearance.switch_mode", "Switch Appearance Mode"),
            ("client.server.restart", "Restart Server…"),
            ("client.config.reload", "Reload Config"),
            ("client.close", "Close"),
            ("client.about", "About Rex"),
            ("client.update.install", "Install Update and Relaunch"),
            ("client.update.accept_when_idle", "Relaunch when Idle"),
            ("client.help", "Rex Help"),
            ("client.quit", "Quit Rex"),
            ("pane.send_key", "Send Key"),
            ("client.tab.show_in_own_window", "Show Tab in Its Own Window"),
            ("client.tab.restore_to_this_window", "Restore to This Window"),
            (crate::commands::SHOW_PANE_WINDOW_ACTION, crate::commands::SHOW_PANE_WINDOW),
            (crate::commands::QUICK_TERMINAL_ACTION, "Toggle Quick Terminal"),
        ];
        let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
        for name in ["client.notice.dismiss", "pane.view_activity"] {
            let action = req["actions"].as_array().unwrap().iter().find(|a| a["name"] == name).unwrap();
            assert!(action.get("args").is_none(), "{action}");
        }
        let mut got: Vec<(&str, &str)> = req["actions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| !is_setting(a))
            .map(|a| {
                assert_eq!(a["kind"], "client", "{a}");
                let keys: Vec<&String> = a.as_object().unwrap().keys().collect();
                assert!(
                    keys.iter().all(|k| {
                        ["name", "kind", "title", "args", "keywords", "category", "repeats"].contains(&k.as_str())
                    }),
                    "{a}"
                );
                (a["name"].as_str().unwrap(), a["title"].as_str().unwrap())
            })
            .collect();
        let mut expected = expected.to_vec();
        for &(id, old_title, new_title) in crate::commands::LINUX_TITLE_OVERRIDES {
            let entry = expected.iter_mut().find(|(name, _)| *name == id).unwrap();
            assert_eq!(entry.1, old_title, "{id}");
            entry.1 = new_title;
        }
        got.sort_unstable();
        expected.sort_unstable();
        assert_eq!(got, expected);
    }

    #[::core::prelude::v1::test]
    fn tab_window_actions_are_public() {
        let actions = ClientActions::new();
        assert!(actions.performs("client.tab.show_in_own_window"));
        assert!(actions.performs("client.tab.restore_to_this_window"));
    }

    #[::core::prelude::v1::test]
    fn declared_names_run_the_same_commands() {
        use crate::{activity::Grouping, copymode::Act, host_picker::HostVerb};
        let actions = ClientActions::new();
        let cases: &[(&str, Option<Command>)] = &[
            ("client.notice.dismiss", Some(Command::DismissNotice)),
            ("pane.view_activity", Some(Command::ViewActivity)),
            ("session.switch", Some(Command::OpenSessions)),
            ("session.rename", Some(Command::RenameSession)),
            ("client.tab.rename", Some(Command::RenameTab)),
            ("session.new", Some(Command::NewSession)),
            ("client.tab.new", Some(Command::NewTab)),
            ("pane.go_to_directory", Some(Command::GoToDirectory)),
            ("client.tab.close", Some(Command::CloseCurrentTab)),
            ("session.previous", Some(Command::CycleSession(false))),
            ("session.next", Some(Command::CycleSession(true))),
            ("session.refresh", Some(Command::RefreshSessions)),
            ("session.close", Some(Command::CloseSession)),
            ("session.undo_close", Some(Command::UndoClose)),
            ("client.tab.close_others", Some(Command::CloseOtherTabs)),
            ("client.tab.next", Some(Command::NextTab)),
            ("client.tab.previous", Some(Command::PrevTab)),
            ("client.tab.move.backward", Some(Command::MoveTab(false))),
            ("client.tab.move.forward", Some(Command::MoveTab(true))),
            ("session.move.up", Some(Command::MoveSession(false))),
            ("session.move.down", Some(Command::MoveSession(true))),
            ("client.tab.move_to_new_window", Some(Command::MoveTabToNewWindow)),
            ("client.tab.move_to_previous_session", Some(Command::MoveTabToSession(false))),
            ("client.tab.move_to_next_session", Some(Command::MoveTabToSession(true))),
            ("client.tab.float", Some(Command::FloatTab(None))),
            ("client.tab.mute", Some(Command::ToggleMuteTab(None))),
            ("client.tab.unread", Some(Command::MarkTabUnread(None))),
            ("client.navigate.back", Some(Command::NavigateBack)),
            ("client.navigate.forward", Some(Command::NavigateForward)),
            ("pane.split.left", Some(Command::SplitLeft)),
            ("pane.split.right", Some(Command::SplitRight)),
            ("pane.split.up", Some(Command::SplitUp)),
            ("pane.split.down", Some(Command::SplitDown)),
            ("pane.split.auto", Some(Command::SplitBestFit)),
            ("pane.focus.left", Some(Command::Focus("left"))),
            ("pane.focus.right", Some(Command::Focus("right"))),
            ("pane.focus.up", Some(Command::Focus("up"))),
            ("pane.focus.down", Some(Command::Focus("down"))),
            ("pane.focus_next", Some(Command::CyclePane(true))),
            ("pane.focus_previous", Some(Command::CyclePane(false))),
            ("pane.move.left", Some(Command::MovePane("left"))),
            ("pane.move.right", Some(Command::MovePane("right"))),
            ("pane.move.up", Some(Command::MovePane("up"))),
            ("pane.move.down", Some(Command::MovePane("down"))),
            ("pane.float", Some(Command::FloatPane)),
            ("pane.new_floating", Some(Command::NewFloat)),
            ("pane.minimize_floating", Some(Command::MinimizePane)),
            ("pane.minimize_all_floating", Some(Command::MinimizeFloats)),
            ("pane.zoom", Some(Command::Zoom)),
            ("pane.close", Some(Command::ClosePane)),
            ("pane.close_others", Some(Command::CloseOtherPanes)),
            ("pane.balance", Some(Command::BalanceSplits)),
            ("pane.move_to_tab", Some(Command::MovePaneToTab)),
            ("pane.go_to", Some(Command::OpenAnything)),
            ("pane.insert_path", Some(Command::InsertPath)),
            ("pane.insert_file", Some(Command::InsertFile)),
            ("pane.upload", Some(Command::UploadToPane)),
            ("pane.download", Some(Command::DownloadFromPane)),
            ("client.host.forward_port", Some(Command::ForwardPort)),
            ("pane.move_to_new_tab", Some(Command::MovePaneToNewTab)),
            ("client.shortcuts.edit", Some(Command::EditShortcuts)),
            ("client.config.copy_path", Some(Command::CopyConfigPath)),
            ("client.pair_device", Some(Command::PairDevice)),
            ("client.window.fullscreen.toggle", Some(Command::ToggleFullScreen)),
            ("pane.rename", Some(Command::RenamePane)),
            ("pane.paste", Some(Command::Paste)),
            ("pane.copy", Some(Command::Copy)),
            ("pane.select_all", Some(Command::SelectAll)),
            ("client.prompt.previous", Some(Command::PromptJump(true))),
            ("client.prompt.next", Some(Command::PromptJump(false))),
            ("client.scroll.page_up", Some(Command::ScrollPage(true))),
            ("client.scroll.page_down", Some(Command::ScrollPage(false))),
            ("client.scroll.top", Some(Command::ScrollEdge(true))),
            ("client.scroll.bottom", Some(Command::ScrollEdge(false))),
            ("client.scroll.lines", None),
            ("client.scroll.pages", None),
            ("client.find.open", Some(Command::Find)),
            ("client.font.increase", Some(Command::TextSize(Some(1.0)))),
            ("client.font.decrease", Some(Command::TextSize(Some(-1.0)))),
            ("client.font.reset", Some(Command::TextSize(None))),
            ("client.sidebar.toggle", Some(Command::ToggleSidebar)),
            ("client.settings", Some(Command::OpenSettings)),
            ("client.diagnostics", Some(Command::Diagnostics)),
            ("client.agents.setup", Some(Command::InstallAgents)),
            ("client.onboarding", Some(Command::Onboarding)),
            ("client.version.copy", Some(Command::CopyVersionInfo)),
            ("client.debug.copy", Some(Command::CopyDebugInfo)),
            ("client.host.add", Some(Command::AddRemoteHost)),
            ("client.theme.change", Some(Command::ChooseTheme)),
            ("client.theme.migrate_ghostty", Some(Command::MigrateGhosttyTheme)),
            ("client.sidebar.activity.toggle", Some(Command::ShowActivity)),
            ("client.sidebar.activity.by_session", Some(Command::ActivityBy(Grouping::Session))),
            ("client.sidebar.activity.by_priority", Some(Command::ActivityBy(Grouping::Priority))),
            ("client.pane_header.reveal", Some(Command::RevealHeader)),
            ("client.toolbar.reveal", Some(Command::RevealToolbar)),
            ("session.collapse", Some(Command::CollapseSession)),
            ("session.expand", Some(Command::ExpandSession)),
            ("session.collapse_others", Some(Command::CollapseOtherSessions)),
            ("client.sidebar.filter.focus", Some(Command::FocusTabFilter)),
            ("client.toolbar.tabs.focus", Some(Command::FocusToolbarTabs)),
            ("client.visibility.toggle", Some(Command::ToggleVisibility)),
            ("client.window.new", Some(Command::NewWindow)),
            ("client.window.close", Some(Command::CloseWindow)),
            ("client.palette.toggle", Some(Command::OpenPalette)),
            ("pane.copy_mode.enter", Some(Command::CopyMode)),
            ("app.leader", Some(Command::Leader)),
            ("client.mode.enter", None),
            ("client.mode.exit", None),
            ("client.mode.exit_all", None),
            ("client.list.next", Some(Command::HighlightListRow(true))),
            ("client.list.previous", Some(Command::HighlightListRow(false))),
            ("client.key_hints.show", Some(Command::ShowKeyHints)),
            ("client.key.forward", None),
            ("client.url.open", None),
            ("pane.copy_id", Some(Command::CopyPaneId)),
            ("pane.show_program_resume", Some(Command::ShowProgramResume)),
            ("pane.split", None),
            ("pane.focus", None),
            ("pane.move", None),
            ("pane.resize", None),
            ("session.select", None),
            ("pane.copy_mode.exit", Some(Command::InCopyMode(Act::Exit, None))),
            ("pane.copy_mode.move", None),
            ("pane.copy_mode.select", None),
            ("pane.copy_mode.swap_ends", Some(Command::InCopyMode(Act::SwapEnds, None))),
            ("pane.copy_mode.yank", Some(Command::InCopyMode(Act::Yank, None))),
            ("pane.copy_mode.copy_to_line_end", Some(Command::InCopyMode(Act::YankToLineEnd, None))),
            ("pane.copy_mode.search", None),
            ("pane.copy_mode.search_again", None),
            ("pane.copy_mode.find", None),
            ("pane.copy_mode.find_again", None),
            ("pane.copy_mode.count", None),
            ("session.new.on_host", Some(Command::Host(HostVerb::NewSession, None))),
            ("client.host.switch", Some(Command::Host(HostVerb::Switch, None))),
            ("client.host.remove", Some(Command::Host(HostVerb::Remove, None))),
            ("client.host.disconnect", Some(Command::Host(HostVerb::Disconnect, None))),
            ("client.host.connect", Some(Command::Host(HostVerb::Connect, None))),
            ("client.tab.goto", None),
            ("client.tab.move", None),
            ("client.find.next", Some(Command::FindNext(true))),
            ("client.find.previous", Some(Command::FindNext(false))),
            ("client.tab_style.toggle", Some(Command::ToggleToolbarLayout)),
            ("client.theme.import", Some(Command::ImportTheme)),
            ("client.appearance.switch_mode", Some(Command::SwitchAppearance)),
            ("client.server.restart", Some(Command::RestartServer)),
            ("client.config.reload", Some(Command::ReloadConfig)),
            ("client.close", Some(Command::Close)),
            ("client.about", Some(Command::About)),
            ("client.update.install", Some(Command::InstallAndRelaunch)),
            ("client.update.accept_when_idle", Some(Command::RelaunchWhenIdle)),
            ("client.help", Some(Command::Help)),
            ("client.quit", Some(Command::Quit)),
            ("pane.send_key", None),
            ("client.tab.show_in_own_window", Some(Command::ShowTabWindow(None))),
            ("client.tab.restore_to_this_window", Some(Command::RestoreTabWindow(None))),
            (crate::commands::SHOW_PANE_WINDOW_ACTION, Some(Command::ShowPaneWindow)),
            (crate::commands::QUICK_TERMINAL_ACTION, Some(Command::ToggleQuickTerminal)),
        ];
        for (name, cmd) in cases {
            assert_eq!(actions.command(name, None).as_ref(), cmd.as_ref(), "{name}");
            assert!(actions.performs(name), "{name}");
        }
        let directions: &[(&str, &str, Option<Command>)] = &[
            ("pane.split", "left", Some(Command::SplitLeft)),
            ("pane.split", "right", Some(Command::SplitRight)),
            ("pane.split", "up", Some(Command::SplitUp)),
            ("pane.split", "down", Some(Command::SplitDown)),
            ("pane.split", "auto", Some(Command::SplitBestFit)),
            ("pane.split", "diagonal", None),
            ("pane.focus", "left", Some(Command::Focus("left"))),
            ("pane.focus", "right", Some(Command::Focus("right"))),
            ("pane.focus", "up", Some(Command::Focus("up"))),
            ("pane.focus", "down", Some(Command::Focus("down"))),
            ("pane.focus", "auto", None),
            ("pane.focus", "diagonal", None),
            ("pane.move", "left", Some(Command::MovePane("left"))),
            ("pane.move", "right", Some(Command::MovePane("right"))),
            ("pane.move", "up", Some(Command::MovePane("up"))),
            ("pane.move", "down", Some(Command::MovePane("down"))),
            ("pane.move", "auto", None),
            ("pane.move", "diagonal", None),
            ("pane.resize", "left", Some(Command::ResizePane("left", 5.0))),
            ("pane.resize", "right", Some(Command::ResizePane("right", 5.0))),
            ("pane.resize", "up", Some(Command::ResizePane("up", 5.0))),
            ("pane.resize", "down", Some(Command::ResizePane("down", 5.0))),
            ("client.tab.move", "backward", Some(Command::MoveTab(false))),
            ("client.tab.move", "forward", Some(Command::MoveTab(true))),
            ("client.tab.move", "left", None),
        ];
        for (name, dir, cmd) in directions {
            let args = json!({"direction": dir});
            assert_eq!(actions.command(name, Some(&args)).as_ref(), cmd.as_ref(), "{name} {dir}");
        }
        let performs: &[(&str, bool)] = &[
            ("pane.split", true),
            ("pane.focus", true),
            ("pane.move", true),
            ("client.mode.enter", true),
            ("pane.insert_file", true),
            ("client.host.forward_port", true),
            ("pane.move_to_new_tab", true),
            ("client.window.fullscreen.toggle", true),
            ("client.key.forward", true),
            ("client.url.open", true),
            ("dev_layout", false),
            ("app.go_back", false),
        ];
        for (name, yes) in performs {
            assert_eq!(actions.performs(name), *yes, "{name}");
        }
    }

    #[::core::prelude::v1::test]
    fn shortcuts_keep_their_names() {
        let actions = ClientActions::new();
        let expected: &[(&str, Option<&str>)] = &[
            ("client.notice.dismiss", Some("client.notice.dismiss")),
            ("pane.view_activity", Some("pane.view_activity")),
            ("app.palette", Some("client.palette.toggle")),
            ("app.sessions", Some("session.switch")),
            ("app.anything", Some("pane.go_to")),
            ("app.themes", Some("client.theme.change")),
            ("app.settings", Some("client.settings")),
            ("app.quit", Some("client.quit")),
            ("app.window_new", Some("client.window.new")),
            ("app.window_close", Some("client.window.close")),
            ("app.fullscreen", Some("client.window.fullscreen.toggle")),
            ("app.sidebar", Some("client.sidebar.toggle")),
            ("app.activity", Some("client.sidebar.activity.toggle")),
            ("client.sidebar.filter.focus", Some("client.sidebar.filter.focus")),
            ("client.toolbar.tabs.focus", Some("client.toolbar.tabs.focus")),
            ("app.leader", Some("app.leader")),
            ("app.navigate_back", Some("client.navigate.back")),
            ("app.navigate_forward", Some("client.navigate.forward")),
            ("session.new", Some("session.new")),
            ("session.rename", Some("session.rename")),
            ("session.undo_close", Some("session.undo_close")),
            ("session.refresh", Some("session.refresh")),
            ("session.collapse", Some("session.collapse")),
            ("session.expand", Some("session.expand")),
            ("session.collapse_others", Some("session.collapse_others")),
            ("session.move.up", Some("session.move.up")),
            ("session.move.down", Some("session.move.down")),
            ("session.go_to_directory", Some("pane.go_to_directory")),
            ("session.new_on_host", Some("session.new.on_host")),
            ("tab.new", Some("client.tab.new")),
            ("tab.close", Some("client.tab.close")),
            ("tab.next", Some("client.tab.next")),
            ("tab.prev", Some("client.tab.previous")),
            ("tab.rename", Some("client.tab.rename")),
            ("tab.unread", Some("client.tab.unread")),
            ("pane.split_left", Some("pane.split.left")),
            ("pane.split_right", Some("pane.split.right")),
            ("pane.split_up", Some("pane.split.up")),
            ("pane.split_down", Some("pane.split.down")),
            ("pane.split_auto", Some("pane.split.auto")),
            ("pane.close", Some("pane.close")),
            ("pane.zoom", Some("pane.zoom")),
            ("pane.float", Some("pane.float")),
            ("pane.minimize_floating", Some("pane.minimize_floating")),
            ("pane.focus_left", Some("pane.focus.left")),
            ("pane.focus_right", Some("pane.focus.right")),
            ("pane.focus_up", Some("pane.focus.up")),
            ("pane.focus_down", Some("pane.focus.down")),
            ("pane.focus_previous", Some("pane.focus_previous")),
            ("pane.focus_next", Some("pane.focus_next")),
            ("pane.prompt_prev", Some("client.prompt.previous")),
            ("pane.prompt_next", Some("client.prompt.next")),
            ("pane.insert_path", Some("pane.insert_path")),
            ("find.open", Some("client.find.open")),
            ("find.next", Some("client.find.next")),
            ("find.previous", Some("client.find.previous")),
            ("view.zoom_in", Some("client.font.increase")),
            ("view.zoom_out", Some("client.font.decrease")),
            ("view.zoom_reset", Some("client.font.reset")),
            ("view.toolbar_layout", Some("client.tab_style.toggle")),
            ("view.copy", Some("pane.copy")),
            ("view.paste", Some("pane.paste")),
            ("view.copy_mode", Some("pane.copy_mode.enter")),
            ("view.select_all", Some("pane.select_all")),
            // The rows the page gained when it listed every action, by the
            // names `client.keymap` knows them.
            ("app.close", Some("client.close")),
            ("client.diagnostics", Some("client.diagnostics")),
            ("client.onboarding", Some("client.onboarding")),
            ("client.version.copy", Some("client.version.copy")),
            ("client.debug.copy", Some("client.debug.copy")),
            ("client.pair_device", Some("client.pair_device")),
            ("client.shortcuts.edit", Some("client.shortcuts.edit")),
            ("client.agents.setup", Some("client.agents.setup")),
            ("client.about", Some("client.about")),
            ("client.update.install", Some("client.update.install")),
            ("client.update.accept_when_idle", Some("client.update.accept_when_idle")),
            ("client.help", Some("client.help")),
            ("session.select", Some("session.select")),
            ("session.next", Some("session.next")),
            ("session.previous", Some("session.previous")),
            ("session.close", Some("session.close")),
            ("client.host.switch", Some("client.host.switch")),
            ("client.host.add", Some("client.host.add")),
            ("client.host.remove", Some("client.host.remove")),
            ("client.host.disconnect", Some("client.host.disconnect")),
            ("client.host.connect", Some("client.host.connect")),
            ("client.host.forward_port", Some("client.host.forward_port")),
            ("client.tab.close_others", Some("client.tab.close_others")),
            ("client.tab.goto", Some("client.tab.goto")),
            ("client.tab.move", Some("client.tab.move")),
            ("client.tab.move.backward", Some("client.tab.move.backward")),
            ("client.tab.move.forward", Some("client.tab.move.forward")),
            ("client.tab.move_to_new_window", Some("client.tab.move_to_new_window")),
            ("client.tab.move_to_previous_session", Some("client.tab.move_to_previous_session")),
            ("client.tab.move_to_next_session", Some("client.tab.move_to_next_session")),
            ("client.tab.float", Some("client.tab.float")),
            ("client.tab.mute", Some("client.tab.mute")),
            ("client.tab.move_into_current", Some("client.tab.move_into_current")),
            ("pane.split", Some("pane.split")),
            ("pane.focus", Some("pane.focus")),
            ("pane.move", Some("pane.move")),
            ("pane.move.left", Some("pane.move.left")),
            ("pane.move.right", Some("pane.move.right")),
            ("pane.move.up", Some("pane.move.up")),
            ("pane.move.down", Some("pane.move.down")),
            ("pane.resize", Some("pane.resize")),
            ("pane.new_floating", Some("pane.new_floating")),
            ("pane.minimize_all_floating", Some("pane.minimize_all_floating")),
            ("pane.close_others", Some("pane.close_others")),
            ("pane.balance", Some("pane.balance")),
            ("pane.move_to_new_tab", Some("pane.move_to_new_tab")),
            ("pane.move_to_tab", Some("pane.move_to_tab")),
            ("pane.insert_file", Some("pane.insert_file")),
            ("pane.upload", Some("pane.upload")),
            ("pane.download", Some("pane.download")),
            ("pane.copy_id", Some("pane.copy_id")),
            ("pane.show_program_resume", Some("pane.show_program_resume")),
            ("pane.rename", Some("pane.rename")),
            ("pane.clear_terminal", None),
            ("pane.reset_terminal", None),
            ("client.scroll.page_up", Some("client.scroll.page_up")),
            ("client.scroll.page_down", Some("client.scroll.page_down")),
            ("client.scroll.top", Some("client.scroll.top")),
            ("client.scroll.bottom", Some("client.scroll.bottom")),
            ("client.mode.enter", Some("client.mode.enter")),
            ("client.mode.exit", Some("client.mode.exit")),
            ("client.mode.exit_all", Some("client.mode.exit_all")),
            ("client.sidebar.activity.by_session", Some("client.sidebar.activity.by_session")),
            ("client.sidebar.activity.by_priority", Some("client.sidebar.activity.by_priority")),
            ("client.toolbar.reveal", Some("client.toolbar.reveal")),
            ("client.pane_header.reveal", Some("client.pane_header.reveal")),
            ("client.theme.import", Some("client.theme.import")),
            ("client.theme.migrate_ghostty", Some("client.theme.migrate_ghostty")),
            ("client.appearance.switch_mode", Some("client.appearance.switch_mode")),
            ("view.more_opaque", None),
            ("view.more_translucent", None),
            ("client.config.copy_path", Some("client.config.copy_path")),
            ("client.server.restart", Some("client.server.restart")),
            ("client.config.reload", Some("client.config.reload")),
            ("client.tab.show_in_own_window", Some("client.tab.show_in_own_window")),
            ("client.tab.restore_to_this_window", Some("client.tab.restore_to_this_window")),
            (crate::commands::SHOW_PANE_WINDOW_ACTION, Some(crate::commands::SHOW_PANE_WINDOW_ACTION)),
            (crate::commands::QUICK_TERMINAL_ACTION, Some(crate::commands::QUICK_TERMINAL_ACTION)),
        ];
        let defaults = crate::settings::default_shortcuts();
        let got: Vec<(&str, Option<String>)> = defaults
            .iter()
            .filter(|e| !e.id.contains('='))
            // Every setting action names itself, and `setting_actions`' tests
            // hold its rows to that; this list is the actions this client
            // performs rather than the settings it changes.
            .filter(|e| !crate::commands::by_shortcut(&e.id).is_some_and(|row| matches!(row.run, Run::Setting)))
            .map(|e| (e.id.as_str(), actions.name_for_shortcut(&e.id)))
            .collect();
        let mut got: Vec<(&str, Option<&str>)> = got.iter().map(|(id, n)| (*id, n.as_deref())).collect();
        // By ID: the page's order is its own.
        got.sort_by_key(|(id, _)| *id);
        let mut expected = expected.to_vec();
        expected.sort_by_key(|(id, _)| *id);
        assert_eq!(got, expected);
    }

    /// The arguments other clients and the CLI type their requests
    /// against, which the server checks before asking this client.
    #[::core::prelude::v1::test]
    fn arguments_are_declared_as_json_schemas() {
        let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
        let args: Vec<(&str, &Value)> = req["actions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a.get("args").is_some() && !is_setting(a))
            .map(|a| (a["name"].as_str().unwrap(), &a["args"]))
            .collect();
        let direction = |dirs: &[&str]| {
            json!({
                "type": "object",
                "properties": {"direction": {"type": "string", "enum": dirs}},
                "required": ["direction"],
                "additionalProperties": false,
            })
        };
        let mut focus = direction(&["left", "right", "up", "down"]);
        focus["properties"]["wrap"] = json!({"type": "boolean"});
        let mut resize = direction(&["left", "right", "up", "down"]);
        resize["properties"]["amount"] = json!({"type": "number", "exclusiveMinimum": 0});
        let select = json!({
            "type": "object",
            "properties": {
                "session_id": {"type": "string", "minLength": 1},
                "window_id": {"type": "string", "minLength": 1},
            },
            "required": ["session_id"],
            "additionalProperties": false,
        });
        let fold = json!({
            "type": "object",
            "properties": {"session_id": {"type": "string", "minLength": 1}},
            "additionalProperties": false,
        });
        let mode = json!({
            "type": "object",
            "properties": {"name": {"type": "string", "minLength": 1}, "once": {"type": "boolean"}},
            "required": ["name"],
            "additionalProperties": false,
        });
        let enums = |arg, values: &[&str]| object_schema(arg, json!({"type": "string", "enum": values}));
        let motion_names: Vec<_> = COPY_MOTIONS.iter().map(|&(to, _, _)| to).collect();
        let mut move_copy = enums("to", &motion_names);
        move_copy["properties"]["count"] = json!({
            "type": "integer", "minimum": 1,
            "description": "How many times to repeat the motion. The default is the count typed before it, or 1.",
        });
        let search_copy = direction(&["forward", "backward"]);
        let repeat_copy = direction(&["same", "opposite"]);
        let mut find_copy = search_copy.clone();
        find_copy["properties"]["till"] = json!({
            "type": "boolean",
            "description": "Whether to stop one character short of the match. The default is false.",
        });
        let count_copy = object_schema(
            "digit",
            json!({
                "type": "integer", "minimum": 0, "maximum": 9,
                "description": "The digit to add to the count, from 0 through 9.",
            }),
        );
        let host = json!({
            "type": "object",
            "properties": {"host": {"type": "string", "minLength": 1}},
            "additionalProperties": false,
        });
        let tab = json!({
            "type": "object",
            "properties": {"index": {"oneOf": [
                {"type": "integer", "minimum": 1},
                {"type": "integer", "minimum": -1, "maximum": -1}
            ]}},
            "required": ["index"],
            "additionalProperties": false,
        });
        let window = json!({
            "type": "object",
            "properties": {"window_id": {"type": "string", "minLength": 1}},
            "required": ["window_id"],
            "additionalProperties": false,
        });
        let mute = json!({
            "type": "object",
            "properties": {"window_id": {"type": "string", "minLength": 1}, "muted": {"type": "boolean"}},
            "additionalProperties": false,
        });
        let scroll_lines = json!({
            "type": "object",
            "properties": {"count": {
                "type": "integer", "minimum": -2_147_483_648_i64, "maximum": 2_147_483_647,
                "description": "How many rows to scroll. Negative scrolls back through the scrollback.",
            }},
            "required": ["count"],
            "additionalProperties": false,
        });
        let scroll_pages = json!({
            "type": "object",
            "properties": {"count": {
                "type": "number", "minimum": -1000.0, "maximum": 1000.0,
                "description": "How many pages to scroll, where 0.5 is half a page. Negative scrolls back through the scrollback.",
            }},
            "required": ["count"],
            "additionalProperties": false,
        });
        let unread = json!({
            "type": "object",
            "properties": {
                "window_id": {"type": "string", "minLength": 1},
                "block_id": {"type": "string", "minLength": 1},
                "unread": {"type": "boolean"},
            },
            "additionalProperties": false,
        });
        assert_eq!(
            args,
            [
                ("client.host.switch", &host),
                ("client.host.connect", &host),
                ("client.host.disconnect", &host),
                ("client.host.remove", &host),
                ("session.new.on_host", &host),
                ("client.tab.mute", &mute),
                ("client.tab.unread", &unread),
                ("session.collapse", &fold),
                ("session.expand", &fold),
                ("session.collapse_others", &fold),
                ("client.scroll.lines", &scroll_lines),
                ("client.scroll.pages", &scroll_pages),
                ("client.mode.enter", &mode),
                (
                    "client.theme.change",
                    &json!({
                        "type": "object", "properties": {"name": {"type": "string"}},
                        "additionalProperties": false,
                    })
                ),
                (
                    "client.theme.import",
                    &json!({
                        "type": "object", "properties": {"path": {"type": "string"}},
                        "additionalProperties": false,
                    })
                ),
                (
                    "client.appearance.switch_mode",
                    &json!({
                        "type": "object", "properties": {"mode": {"type": "string", "enum": ["light", "dark", "toggle"]}},
                        "additionalProperties": false,
                    })
                ),
                ("pane.split", &direction(&["left", "right", "up", "down", "auto"])),
                ("pane.focus", &focus),
                ("pane.move", &direction(&["left", "right", "up", "down"])),
                ("pane.resize", &resize),
                ("session.select", &select),
                ("client.tab.goto", &tab),
                ("client.tab.move_into_current", &window),
                ("client.tab.move", &direction(&["backward", "forward"])),
                (
                    "client.url.open",
                    &json!({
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
                                "required": ["port"], "additionalProperties": false,
                            },
                        },
                        "required": ["url"], "additionalProperties": false,
                    })
                ),
                ("pane.copy_mode.move", &move_copy),
                ("pane.copy_mode.select", &enums("mode", &["char", "line", "block"])),
                ("pane.copy_mode.search", &search_copy),
                ("pane.copy_mode.search_again", &repeat_copy),
                ("pane.copy_mode.find", &find_copy),
                ("pane.copy_mode.find_again", &repeat_copy),
                ("pane.copy_mode.count", &count_copy),
                (
                    "pane.send_key",
                    &json!({
                        "type": "object", "properties": {"key": {"type": "string", "minLength": 1}},
                        "required": ["key"], "additionalProperties": false,
                    })
                ),
                (
                    "client.tab.show_in_own_window",
                    &json!({"type": "object", "properties": {"window_id": {"type": "string", "minLength": 1}}, "additionalProperties": false})
                ),
                (
                    "client.tab.restore_to_this_window",
                    &json!({"type": "object", "properties": {"window_id": {"type": "string", "minLength": 1}}, "additionalProperties": false})
                ),
            ]
        );
    }

    // Captured Mac values in schema order, alongside the shipped Linux names.
    const COPY_MOTIONS: [(&str, &str, crate::copymode::Motion); 26] = {
        use crate::copymode::Motion::*;
        [
            ("left", "left", Left),
            ("right", "right", Right),
            ("up", "up", Up),
            ("down", "down", Down),
            ("word_forward", "next_word", WordForward),
            ("word_backward", "previous_word", WordBackward),
            ("word_end", "next_word_end", WordEnd),
            ("big_word_forward", "next_big_word", BigWordForward),
            ("big_word_backward", "previous_big_word", BigWordBackward),
            ("big_word_end", "next_big_word_end", BigWordEnd),
            ("line_start", "start_of_line", LineStart),
            ("line_first_non_blank", "first_non_blank", FirstNonBlank),
            ("line_end", "end_of_line", LineEnd),
            ("screen_top", "top_of_screen", ScreenTop),
            ("screen_middle", "middle_of_screen", ScreenMiddle),
            ("screen_bottom", "bottom_of_screen", ScreenBottom),
            ("half_page_up", "half_page_up", HalfPageUp),
            ("half_page_down", "half_page_down", HalfPageDown),
            ("page_up", "page_up", PageUp),
            ("page_down", "page_down", PageDown),
            ("scroll_up", "scroll_up", ScrollUp),
            ("scroll_down", "scroll_down", ScrollDown),
            ("history_top", "top", Top),
            ("history_bottom", "bottom", Bottom),
            ("paragraph_backward", "previous_paragraph", ParagraphBackward),
            ("paragraph_forward", "next_paragraph", ParagraphForward),
        ]
    };

    #[::core::prelude::v1::test]
    fn copy_mode_actions_decode_mac_and_legacy_arguments() {
        use rex_core::copy_motion::FindChar;

        use crate::copymode::{Act, Motion, Shape};
        let actions = ClientActions::new();
        let run = |name, args| actions.command(&format!("pane.copy_mode.{name}"), Some(&args));
        let expect = |name, args: Value, act| {
            assert_eq!(run(name, args.clone()), Some(Command::InCopyMode(act, None)), "{name} {args}");
        };
        for (to, motion, expected) in COPY_MOTIONS {
            expect("move", json!({"to": to}), Act::Move(expected));
            expect("move", json!({"motion": motion}), Act::Move(expected));
        }
        assert_eq!(
            run("move", json!({"to": "word_forward", "count": 2})),
            Some(Command::InCopyMode(Act::Move(Motion::WordForward), Some(2)))
        );
        for (mode, old, shape) in
            [("char", "character", Shape::Chars), ("line", "line", Shape::Lines), ("block", "block", Shape::Block)]
        {
            expect("select", json!({"mode": mode}), Act::Select(shape));
            expect("select", json!({"shape": old}), Act::Select(shape));
        }
        for (direction, back, old_till) in [("forward", false, "till_forward"), ("backward", true, "till_backward")] {
            expect("search", json!({"direction": direction}), Act::Search { back });
            expect("find", json!({"direction": direction}), Act::Find(FindChar { back, till: false }));
            for till in [false, true] {
                expect("find", json!({"direction": direction, "till": till}), Act::Find(FindChar { back, till }));
            }
            expect("find", json!({"direction": old_till}), Act::Find(FindChar { back, till: true }));
        }
        for (direction, reverse) in [("same", false), ("opposite", true), ("reverse", true)] {
            expect("search_again", json!({"direction": direction}), Act::SearchAgain { reverse });
            expect("find_again", json!({"direction": direction}), Act::FindAgain { reverse });
        }
        for digit in 0..=9 {
            expect("count", json!({"digit": digit}), Act::Count(digit));
            expect("count", json!({"digit": digit.to_string()}), Act::Count(digit));
        }
    }

    #[::core::prelude::v1::test]
    fn copy_mode_actions_do_not_guess_missing_or_invalid_arguments() {
        let actions = ClientActions::new();
        for name in ["move", "select", "search", "search_again", "find", "find_again", "count"] {
            assert_eq!(actions.command(&format!("pane.copy_mode.{name}"), Some(&json!({}))), None, "{name}");
        }
        for (name, args) in [
            ("move", json!({"to": "sideways"})),
            ("move", json!({"to": "next_word"})),
            ("move", json!({"to": false, "motion": "left"})),
            ("move", json!({"to": "down", "count": 0})),
            ("move", json!({"to": "down", "count": "2"})),
            ("select", json!({"mode": "character"})),
            ("find", json!({"direction": "forward", "till": "yes"})),
            ("count", json!({"digit": 10})),
            ("count", json!({"digit": -1})),
            ("count", json!({"digit": 1.5})),
            ("count", json!({"digit": "07"})),
        ] {
            assert_eq!(actions.command(&format!("pane.copy_mode.{name}"), Some(&args)), None, "{name} {args}");
        }
    }

    #[::core::prelude::v1::test]
    fn scroll_actions_take_a_count() {
        let actions = ClientActions::new();
        for (name, args, expected) in [
            ("client.scroll.lines", json!({"count": -1}), Some(Command::ScrollLines(-1))),
            ("client.scroll.lines", json!({"count": 3}), Some(Command::ScrollLines(3))),
            ("client.scroll.lines", json!({"count": 0}), Some(Command::ScrollLines(0))),
            ("client.scroll.lines", json!({"count": i32::MIN}), Some(Command::ScrollLines(i32::MIN))),
            ("client.scroll.lines", json!({"count": i64::from(i32::MAX) + 1}), None),
            ("client.scroll.lines", json!({"count": 1.5}), None),
            ("client.scroll.lines", json!({"count": 2.0}), None),
            ("client.scroll.lines", json!({"count": "3"}), None),
            ("client.scroll.lines", json!({"count": 1, "rows": 1}), None),
            ("client.scroll.lines", json!({}), None),
            ("client.scroll.pages", json!({"count": -0.5}), Some(Command::ScrollPages(-500))),
            ("client.scroll.pages", json!({"count": 1}), Some(Command::ScrollPages(1000))),
            ("client.scroll.pages", json!({"count": 0.0004}), Some(Command::ScrollPages(1))),
            ("client.scroll.pages", json!({"count": -0.0004}), Some(Command::ScrollPages(-1))),
            ("client.scroll.pages", json!({"count": 0}), Some(Command::ScrollPages(0))),
            ("client.scroll.pages", json!({"count": -1000}), Some(Command::ScrollPages(-1_000_000))),
            ("client.scroll.pages", json!({"count": 1000.5}), None),
            ("client.scroll.pages", json!({"count": "0.5"}), None),
            ("client.scroll.pages", json!({"count": 1, "lines": 1}), None),
            ("client.scroll.pages", json!({}), None),
        ] {
            assert_eq!(actions.command(name, Some(&args)), expected, "{name} {args}");
        }
        assert_eq!(actions.command("client.scroll.lines", None), None);
        assert!(actions.repeats("client.scroll.lines") && actions.repeats("client.scroll.pages"));
    }

    #[::core::prelude::v1::test]
    fn go_to_tab_takes_a_positive_index_or_last_tab() {
        let actions = ClientActions::new();
        for (args, expected) in [
            (json!({"index": -1}), Some(Command::GoToLastTab)),
            (json!({"index": 1}), Some(Command::GoToTabNumber(1))),
            (json!({"index": 9}), Some(Command::GoToTabNumber(9))),
            (json!({"index": 0}), None),
            (json!({"index": -2}), None),
            (json!({"index": 1.5}), None),
            (json!({"index": "3"}), None),
            (json!({}), None),
        ] {
            assert_eq!(actions.command("client.tab.goto", Some(&args)), expected, "{args}");
        }
    }

    /// A host action asks which host unless a binding names one.
    #[::core::prelude::v1::test]
    fn host_actions_take_a_host_and_move_into_current_takes_a_window() {
        use crate::host_picker::HostVerb;
        let actions = ClientActions::new();
        let run = |name: &str, args: Value| actions.command(name, Some(&args));
        let lab = || Some("Lab".to_owned());
        let cases: &[(&str, Value, Option<Command>)] = &[
            ("client.host.switch", json!({}), Some(Command::Host(HostVerb::Switch, None))),
            ("client.host.switch", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Switch, lab()))),
            ("session.new.on_host", json!({"host": "Lab"}), Some(Command::Host(HostVerb::NewSession, lab()))),
            ("client.host.connect", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Connect, lab()))),
            ("client.host.disconnect", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Disconnect, lab()))),
            ("client.host.remove", json!({"host": "Lab"}), Some(Command::Host(HostVerb::Remove, lab()))),
            ("client.host.remove", json!({"host": " "}), None),
            ("client.host.remove", json!({"host": 3}), None),
            (
                "client.tab.move_into_current",
                json!({"window_id": "tab-two"}),
                Some(Command::MoveIntoCurrentTab("tab-two".to_owned())),
            ),
            ("client.tab.move_into_current", json!({"window_id": ""}), None),
            ("client.tab.move_into_current", json!({}), None),
        ];
        for (name, args, cmd) in cases {
            assert_eq!(run(name, args.clone()).as_ref(), cmd.as_ref(), "{name} {args}");
        }
    }

    #[::core::prelude::v1::test]
    fn tab_attention_actions_take_optional_targets_and_states() {
        let actions = ClientActions::new();
        let mute = "client.tab.mute";
        let unread = "client.tab.unread";
        for args in [None, Some(json!({}))] {
            assert_eq!(actions.command(mute, args.as_ref()), Some(Command::ToggleMuteTab(None)));
            assert_eq!(actions.command(unread, args.as_ref()), Some(Command::MarkTabUnread(None)));
        }
        let cases = [
            (mute, json!({"muted": false}), Some(Command::MuteTab { window: None, muted: Some(false) })),
            (mute, json!({"window_id": "w2"}), Some(Command::MuteTab { window: Some("w2".into()), muted: None })),
            (
                unread,
                json!({"block_id": "b3", "unread": true}),
                Some(Command::TabUnread { window: None, block: Some("b3".into()), unread: Some(true) }),
            ),
            (mute, json!({"muted": "yes"}), None),
            (mute, json!({"window_id": ""}), None),
            (mute, json!({"block_id": "b3"}), None),
            (unread, json!({"block_id": ""}), None),
            (unread, json!({"unread": null}), None),
        ];
        for (name, args, expected) in cases {
            assert_eq!(actions.command(name, Some(&args)), expected, "{name} {args}");
        }
    }

    #[::core::prelude::v1::test]
    fn theme_and_appearance_actions_take_optional_strings() {
        let actions = ClientActions::new();
        let change = "client.theme.change";
        let import = "client.theme.import";
        let appearance = "client.appearance.switch_mode";
        for (name, key, default) in [
            (change, "name", Command::ChooseTheme),
            (import, "path", Command::ImportTheme),
            (appearance, "mode", Command::SwitchAppearance),
        ] {
            assert_eq!(actions.command(name, Some(&json!({}))), Some(default), "{name}");
            for bad in [json!(3), Value::Null] {
                assert_eq!(actions.command(name, Some(&json!({key: bad}))), None, "{name}: {bad}");
            }
            assert_eq!(actions.command(name, Some(&json!(["dark"]))), None, "{name}");
        }
        let cases = [
            (change, json!({"name": "paper"}), Some(Command::ApplyNamedTheme("paper".to_owned()))),
            (import, json!({"path": "/themes/Paper"}), Some(Command::ConfirmThemeImport("/themes/Paper".to_owned()))),
            (import, json!({"path": "themes/Paper"}), None),
            (import, json!({"path": "/themes/Pap\ner"}), None),
            (appearance, json!({"mode": "light"}), Some(Command::Appearance(Some(false)))),
            (appearance, json!({"mode": "dark"}), Some(Command::Appearance(Some(true)))),
            (appearance, json!({"mode": "toggle"}), Some(Command::SwitchAppearance)),
            (appearance, json!({"mode": "sepia"}), None),
        ];
        for (name, args, cmd) in cases {
            assert_eq!(actions.command(name, Some(&args)), cmd, "{name}: {args}");
        }
    }

    /// A binding or script names a setting with the value to give it, or
    /// with none to do what its palette row does.
    #[::core::prelude::v1::test]
    fn settings_take_a_value_or_none() {
        let actions = ClientActions::new();
        let run = |name: &str, args: Option<Value>| actions.command(name, args.as_ref());
        let style = "client.setting.terminal.cursor.style";
        assert_eq!(run(style, None), Some(Command::Setting(style, None)));
        assert_eq!(run(style, Some(json!({}))), Some(Command::Setting(style, None)));
        assert_eq!(run(style, Some(json!({"value": "bar"}))), Some(Command::Setting(style, Some(json!("bar")))));
        assert_eq!(run(style, Some(json!({"value": "beam"}))), None);
        let declared = actions.declared();
        let decl = declared.iter().find(|a| a["name"] == style).unwrap();
        assert_eq!(decl["title"], "Cursor Style");
        assert_eq!(decl["args"]["properties"]["value"]["enum"], json!(["block", "bar", "underline"]));
        let trail = declared.iter().find(|a| a["name"] == "client.setting.terminal.cursor.shaders").unwrap();
        assert_eq!(trail["title"], "Cursor Shaders");
    }

    #[::core::prelude::v1::test]
    fn undo_close_keeps_new_tab_on_its_own_key() {
        let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
        let bindings = req["defaults"][0]["bindings"].as_array().unwrap();
        for (chord, action) in [
            ("ctrl+shift+t", "client.tab.new"),
            ("ctrl+alt+shift+t", "session.undo_close"),
            ("shift+super+t", "session.undo_close"),
        ] {
            let on_key: Vec<&Value> = bindings.iter().filter(|b| b["keys"] == json!([chord])).collect();
            assert_eq!(on_key, [&json!({"keys": [chord], "action": action})]);
        }
    }

    #[::core::prelude::v1::test]
    fn a_value_binding_declares_its_argument() {
        let actions = ClientActions::new();
        let mut entries = crate::settings::default_shortcuts();
        entries.iter_mut().find(|e| e.id == "client.tab.goto=2").unwrap().custom_keys = Some(vec!["Alt+2".to_owned()]);
        let req = keymap_request(&actions, &entries);
        let bindings = req["defaults"][0]["bindings"].as_array().unwrap();
        let on_key = |key: &str| bindings.iter().find(|b| b["keys"] == json!([key])).cloned().unwrap_or_default();
        assert_eq!(on_key("ctrl+shift+2")["args"], json!({"index": 2}));
        assert_eq!(on_key("ctrl+shift+3")["args"], json!({"index": 3}));
        let overrides = req["overrides"][0]["bindings"].as_array().unwrap();
        assert_eq!(overrides, &vec![json!({"keys": ["alt+2"], "action": "client.tab.goto", "args": {"index": 2}})]);
        let removals = req["overrides"][0]["removals"].as_array().unwrap();
        assert_eq!(
            removals,
            &vec![json!({"keys": ["ctrl+shift+2"], "action": "client.tab.goto", "args": {"index": 2}})]
        );
    }

    /// The Mac's cmd+1 to 9 are ctrl+shift+1 to 9 here, declared with the
    /// tab each shows, so `init.lua` can move or remove them, and listed one
    /// per value under Go to Tab so they can be recorded here too.
    #[::core::prelude::v1::test]
    fn the_tab_keys_are_declared_as_go_to_tab() {
        let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
        let tabs: Vec<&Value> = req["defaults"][0]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["action"] == "client.tab.goto")
            .collect();
        assert_eq!(tabs.len(), 9);
        assert_eq!(tabs[0], &json!({"keys": ["ctrl+shift+1"], "action": "client.tab.goto", "args": {"index": 1}}));
        assert_eq!(tabs[8], &json!({"keys": ["ctrl+shift+9"], "action": "client.tab.goto", "args": {"index": 9}}));
        let actions = ClientActions::new();
        for (i, b) in tabs.iter().enumerate() {
            let keys = b["keys"][0].as_str().unwrap();
            assert_eq!(keybind::Chord::parse(keys).map(|c| c.server_spelling()).as_deref(), Some(keys));
            assert_eq!(actions.command("client.tab.goto", Some(&b["args"])), Some(Command::GoToTabNumber(i + 1)));
        }
    }
}
