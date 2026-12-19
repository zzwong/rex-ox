//! Remote Control: other clients, the CLI and `init.lua` scripts asking
//! this window to perform one of its actions with `client.perform`. The
//! server passes a request's `session_id` and `block_id` on unchecked, so
//! they are checked here against what the window shows.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::{
    actions::{ClientActions, validate_theme_import_path},
    commands::{Run, Scope},
    workspace::Command,
};

pub const OFF: &str = "Remote Control is off in this window. Turn it on in Settings > General > Client Info.";

/// What the window shows, which a request's `session_id` and `block_id`
/// must name.
pub struct Shown<'a> {
    pub session_id: &'a str,
    pub blocks: &'a [String],
    /// The tab that holds each block in the shown session.
    pub block_tabs: &'a HashMap<&'a str, &'a str>,
    pub focused: Option<&'a str>,
    /// Every session on the server, once the window has the list.
    pub sessions: Option<&'a [String]>,
    /// The tabs of each session whose view the window has read, shown or not.
    pub tabs: &'a HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// `block` targets a pane instead of following focus. Send Key keeps
    /// every explicit target, even when it is already focused.
    Command {
        command: Command,
        block: Option<String>,
    },
    Mode {
        action: &'static str,
        args: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    NotSupported,
    Refused,
    Internal,
}

impl Code {
    fn as_str(self) -> &'static str {
        match self {
            Self::NotSupported => "not_supported",
            Self::Refused => "refused",
            Self::Internal => "internal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: Code,
    pub message: String,
}

impl Refusal {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

fn refused(message: impl Into<String>) -> Refusal {
    Refusal::new(Code::Refused, message)
}

fn check_scope(scope: Scope, name: &str) -> Result<(), Refusal> {
    match scope {
        Scope::App | Scope::Session | Scope::Pane | Scope::Focused => Ok(()),
        Scope::LocalOnly => Err(refused(format!("{name} must be invoked in the window."))),
        Scope::Refused(reason) => Err(refused(reason)),
        Scope::KeyOnly => Err(Refusal::new(Code::NotSupported, format!("{name} only runs from a key."))),
        Scope::Unclassified => Err(Refusal::new(Code::NotSupported, format!("{name} has no Remote Control policy."))),
    }
}

pub(crate) fn unknown_action(name: &str) -> Refusal {
    Refusal::new(Code::NotSupported, format!("This window has no action named “{name}”."))
}

/// Decides what a `client_perform_requested` payload asks for, or why this
/// window won't do it.
pub fn check(payload: &Value, shown: &Shown, actions: &ClientActions, enabled: bool) -> Result<Plan, Refusal> {
    if !enabled {
        return Err(refused(OFF));
    }
    let asked = payload["action"].as_str().unwrap_or_default();
    let Some((entry, name)) = actions.entry(asked).and_then(|e| Some((e, e.name?))) else {
        return Err(unknown_action(asked));
    };
    check_scope(entry.scope, name)?;

    let args = match payload.get("args") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => return Err(refused(format!("{name} takes its arguments as a JSON object."))),
    };
    // Fallback Fonts advertises the Mac's string argument but still takes the
    // array this branch used before the schema changed.
    let allow_string_list = entry.name == Some(crate::setting_actions::FALLBACK_FONTS);
    // Setting actions decide what omission means; validate explicit arguments
    // against the schema as usual, including the stepped-number alternatives.
    if !matches!(entry.run, Run::Setting) || args.is_some_and(|map| !map.is_empty()) {
        fits(actions.args_schema(entry).as_ref(), args.unwrap_or(&Map::new()), allow_string_list)
            .map_err(|why| refused(format!("{name} {why}.")))?;
    }
    if matches!(entry.run, Run::ImportTheme)
        && let Some(path) = args.and_then(|a| a.get("path")).and_then(Value::as_str)
    {
        validate_theme_import_path(path).map_err(|why| refused(format!("{name} {why}.")))?;
    }
    let args = args.map(|a| Value::Object(a.clone()));

    // What the request names is checked only where the action acts on it:
    // an agent's CLI request can carry its own pane, wherever that is.
    let block = match entry.scope {
        Scope::App => None,
        Scope::LocalOnly | Scope::Refused(_) | Scope::KeyOnly | Scope::Unclassified => unreachable!("refused above"),
        Scope::Session => {
            same_session(payload, shown)?;
            None
        }
        Scope::Pane | Scope::Focused => {
            same_session(payload, shown)?;
            shown_block(payload, shown)?
        }
    };
    let other = block.as_ref().is_some_and(|b| shown.focused != Some(b.as_str()));
    if other && entry.scope == Scope::Focused {
        return Err(refused(format!("{name} only works on the focused pane.")));
    }
    // An explicitly aimed key keeps its target while it waits behind a write.
    let mut aimed = block.filter(|_| other || matches!(entry.run, Run::SendKey));

    match &entry.run {
        Run::Setting => {
            let Some(decl) = crate::setting_actions::find(name) else {
                return Err(Refusal::new(Code::Internal, format!("{name} has no setting.")));
            };
            let value = decl.arguments(args.as_ref()).map_err(|why| refused(format!("{name} {why}.")))?;
            if value.is_none() && decl.needs_value() {
                let arguments = if decl.has_steps() {
                    "“value”, “increase”, “decrease” or “reset”"
                } else {
                    "“value”"
                };
                return Err(refused(format!("{name} needs {arguments}.")));
            }
            Ok(Plan::Command { command: Command::Setting(name, value), block: aimed })
        }
        Run::Command(_)
        | Run::Direction
        | Run::ResizePane
        | Run::SendKey
        | Run::SelectSession
        | Run::FoldSession(_)
        | Run::CopyMode(_)
        | Run::Host(_)
        | Run::MuteTab
        | Run::TabUnread
        | Run::GoToTab
        | Run::ScrollLines
        | Run::ScrollPages
        | Run::MoveIntoCurrentTab
        | Run::TabWindow { .. }
        | Run::ChangeTheme
        | Run::ImportTheme
        | Run::SwitchAppearance => {
            let Some(command) = actions.command(name, args.as_ref()) else {
                if matches!(entry.run, Run::SendKey) {
                    return Err(refused(format!("{name} needs “key” to be a single valid key chord.")));
                }
                return Err(Refusal::new(Code::Internal, format!("{name} has no command for those arguments.")));
            };
            match &command {
                Command::MuteTab { window, .. }
                | Command::ShowTabWindow(window)
                | Command::RestoreTabWindow(window) => {
                    check_attention_target(shown, window.as_ref(), None)?;
                }
                Command::ShowPaneWindow => {
                    // Like a session-scoped tab action, validate its address within the
                    // authorized session. Never fall back to a window-local menu target.
                    aimed = shown_block(payload, shown)?.or_else(|| shown.focused.map(str::to_owned));
                }
                Command::TabUnread { window, block, .. } => {
                    check_attention_target(shown, window.as_ref(), block.as_ref())?;
                }
                _ => {}
            }
            if let Command::MoveIntoCurrentTab(window) = &command
                && shown.tabs.get(shown.session_id).is_some_and(|tabs| !tabs.iter().any(|t| t == window))
            {
                return Err(refused(format!("There is no tab {window} in the session this window shows.")));
            }
            if let Command::SelectSession(id, _) | Command::FoldSession(_, id) = &command
                && shown.sessions.is_some_and(|all| !all.contains(id))
            {
                return Err(refused(format!("There is no session {id} on this server.")));
            }
            if let Command::SelectSession(id, Some(window)) = &command
                && shown.tabs.get(id).is_some_and(|tabs| !tabs.contains(window))
            {
                return Err(refused(format!("There is no tab {window} in session {id}.")));
            }
            Ok(Plan::Command { command, block: aimed })
        }
        Run::EnterMode | Run::Mode => Ok(Plan::Mode { action: name, args }),
        Run::Forward | Run::OpenUrl => Err(Refusal::new(Code::NotSupported, format!("{name} has no command."))),
    }
}

fn check_attention_target(shown: &Shown, window: Option<&String>, block: Option<&String>) -> Result<(), Refusal> {
    if let Some(window) = window
        && !shown.tabs.get(shown.session_id).is_some_and(|tabs| tabs.contains(window))
    {
        return Err(refused(format!("There is no tab {window} in the session this window shows.")));
    }
    if let Some(block) = block {
        if !shown.blocks.contains(block) {
            return Err(refused(format!("Block \"{block}\" isn't in this window's session.")));
        }
        if let Some(window) = window
            && shown.block_tabs.get(block.as_str()).copied() != Some(window.as_str())
        {
            return Err(refused(format!("Block \"{block}\" isn't in tab {window}.")));
        }
    }
    Ok(())
}

/// The session a `session.select` request names a tab of, when this window
/// can't yet say the tab is there: it hasn't read the session's tabs, or what
/// it read lacks that tab, which may be newer than the read.
pub fn tab_to_read<'a>(payload: &'a Value, shown: &Shown) -> Option<&'a str> {
    let args = payload.get("args")?;
    let session = args["session_id"].as_str()?;
    let window = args["window_id"].as_str()?;
    (payload["action"] == "session.select"
        && session != shown.session_id
        && shown.tabs.get(session).is_none_or(|tabs| !tabs.iter().any(|t| t == window))
        && shown.sessions.is_none_or(|all| all.iter().any(|s| s == session)))
    .then_some(session)
}

/// A request's `session_id`, when it has one, must be the shown session.
fn same_session(payload: &Value, shown: &Shown) -> Result<(), Refusal> {
    match payload.get("session_id") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) if s.is_empty() || s == shown.session_id => Ok(()),
        Some(other) => Err(refused(format!("This window doesn't show session {other}."))),
    }
}

/// A request's `block_id`, when it has one, which must be in the view.
fn shown_block(payload: &Value, shown: &Shown) -> Result<Option<String>, Refusal> {
    match payload.get("block_id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(b)) if b.is_empty() => Ok(None),
        Some(Value::String(b)) if shown.blocks.contains(b) => Ok(Some(b.clone())),
        Some(other) => Err(refused(format!("Block {other} isn't in this window's session."))),
    }
}

/// Whether every item in a list argument is a string the schema accepts.
fn fits_items(key: &str, items: &[Value], item: &Value) -> Result<(), String> {
    for entry in items {
        let Some(text) = entry.as_str() else {
            return Err(format!("needs every “{key}” item as a string"));
        };
        let least = item["minLength"].as_u64().unwrap_or(1);
        if text.is_empty() || (text.chars().count() as u64) < least {
            return Err(format!("needs every “{key}” item non-empty"));
        }
    }
    Ok(())
}

/// Whether `args` matches `schema`, which is one of the object schemas
/// `ClientActions::args_schema` declares. `None` takes no arguments.
fn fits(schema: Option<&Value>, args: &Map<String, Value>, allow_string_list: bool) -> Result<(), String> {
    let Some(schema) = schema else {
        return match args.keys().next() {
            Some(_) => Err("takes no arguments".to_owned()),
            None => Ok(()),
        };
    };
    let properties = &schema["properties"];
    if let Some(key) = args.keys().find(|k| properties.get(k.as_str()).is_none()) {
        return Err(format!("has no argument “{key}”"));
    }
    if schema["minProperties"].as_u64().is_some_and(|least| (args.len() as u64) < least) {
        return Err("needs at least one argument".to_owned());
    }
    for key in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !args.contains_key(key) {
            return Err(format!("needs “{key}”"));
        }
    }
    for (key, value) in args {
        let property = &properties[key.as_str()];
        if let Some(branches) = property["oneOf"].as_array() {
            if branches.iter().any(|branch| property_accepts(branch, value)) {
                continue;
            }
            return Err(format!("needs “{key}” to match its schema"));
        }
        if property["type"] == "boolean" {
            if !value.is_boolean() {
                return Err(format!("needs “{key}” as true or false"));
            }
            continue;
        }
        if property["type"] == "integer" || property["type"] == "number" {
            if !property_accepts(property, value) {
                let kind = if property["type"] == "integer" { "a whole number" } else { "a number" };
                if let Some(l) = property["exclusiveMinimum"].as_f64() {
                    return Err(format!("needs “{key}” as {kind} greater than {l}"));
                }
                let (least, most) = (property["minimum"].as_f64(), property["maximum"].as_f64());
                return Err(match (least, most) {
                    (Some(l), Some(m)) => format!("needs “{key}” as {kind} from {l} to {m}"),
                    (Some(l), None) => format!("needs “{key}” as {kind} from {l}"),
                    _ => format!("needs “{key}” as {kind}"),
                });
            }
            continue;
        }
        if property["type"] == "array" {
            let Some(items) = value.as_array() else {
                return Err(format!("needs “{key}” as a list"));
            };
            fits_items(key, items, &property["items"])?;
            continue;
        }
        if allow_string_list && let Some(items) = value.as_array() {
            fits_items(key, items, property)?;
            continue;
        }
        let Some(text) = value.as_str() else { return Err(format!("needs “{key}” as a string")) };
        if let Some(allowed) = property["enum"].as_array()
            && !allowed.iter().any(|a| a == text)
        {
            let allowed: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
            return Err(format!("needs “{key}” to be one of {}", allowed.join(", ")));
        }
        if property["minLength"].as_u64().is_some_and(|n| (text.chars().count() as u64) < n) {
            return Err(format!("needs a non-empty “{key}”"));
        }
    }
    Ok(())
}

/// Whether a property (or a branch of its `oneOf`) accepts `value`, without
/// the per-key error text the main check gives.
fn property_accepts(property: &Value, value: &Value) -> bool {
    match property["type"].as_str() {
        Some("boolean") => value.is_boolean(),
        Some("integer") | Some("number") => {
            let whole = property["type"] == "integer";
            let (least, most) = (property["minimum"].as_f64(), property["maximum"].as_f64());
            let n = if whole { value.as_i64().map(|n| n as f64) } else { value.as_f64() };
            n.is_some_and(|n| {
                least.is_none_or(|l| n >= l)
                    && most.is_none_or(|m| n <= m)
                    && property["exclusiveMinimum"].as_f64().is_none_or(|l| n > l)
            })
        }
        Some("string") => {
            let Some(text) = value.as_str() else { return false };
            if let Some(allowed) = property["enum"].as_array()
                && !allowed.iter().any(|a| a == text)
            {
                return false;
            }
            property["minLength"].as_u64().is_none_or(|n| (text.chars().count() as u64) >= n)
        }
        _ => false,
    }
}

/// The `client.reply` that answers request `call_id`.
pub fn reply(call_id: &str, outcome: Result<(), &Refusal>) -> Value {
    match outcome {
        // The command has been dispatched; what it asks of the server may
        // still be under way, and a failure there shows in the window.
        Ok(()) => json!({"call_id": call_id, "result": null}),
        Err(r) => json!({"call_id": call_id, "error": {"code": r.code.as_str(), "message": r.message}}),
    }
}

#[cfg(test)]
mod tests;
