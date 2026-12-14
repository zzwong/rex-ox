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
mod tests {
    use super::*;
    use crate::commands::Fold;

    fn shown_and_check(payload: Value) -> Result<Plan, Refusal> {
        let blocks = ["b1".to_owned(), "b2".to_owned()];
        let sessions = ["s1".to_owned(), "s2".to_owned()];
        let tabs = HashMap::from([
            ("s1".to_owned(), vec!["w1".to_owned(), "w2".to_owned()]),
            ("s2".to_owned(), vec!["w3".to_owned(), "w4".to_owned()]),
        ]);
        let shown = Shown {
            session_id: "s1",
            blocks: &blocks,
            block_tabs: &HashMap::from([("b1", "w1"), ("b2", "w2")]),
            focused: Some("b1"),
            sessions: Some(&sessions),
            tabs: &tabs,
        };
        check(&payload, &shown, &ClientActions::new(), true)
    }

    fn run(command: Command, block: Option<&str>) -> Result<Plan, Refusal> {
        Ok(Plan::Command { command, block: block.map(str::to_owned) })
    }

    fn refusal(code: Code, message: &str) -> Result<Plan, Refusal> {
        Err(Refusal::new(code, message))
    }

    #[::core::prelude::v1::test]
    fn off_refuses_everything_and_says_where_to_turn_it_on() {
        let blocks = [];
        let shown = Shown {
            session_id: "s1",
            blocks: &blocks,
            block_tabs: &HashMap::new(),
            focused: None,
            sessions: None,
            tabs: &HashMap::new(),
        };
        let actions = ClientActions::new();
        for action in ["client.tab.new", "no.such.action"] {
            let got = check(&json!({"call_id": "1", "action": action}), &shown, &actions, false);
            assert_eq!(got, refusal(Code::Refused, OFF));
        }
    }

    #[::core::prelude::v1::test]
    fn unknown_names_and_key_forwarding_are_not_supported() {
        assert_eq!(
            shown_and_check(json!({"action": "pane.sideways"})),
            refusal(Code::NotSupported, "This window has no action named “pane.sideways”.")
        );
        assert_eq!(shown_and_check(json!({})), refusal(Code::NotSupported, "This window has no action named “”."));
        assert_eq!(
            shown_and_check(json!({"action": "client.key.forward"})),
            refusal(Code::NotSupported, "client.key.forward only runs from a key.")
        );
    }

    #[::core::prelude::v1::test]
    fn unclassified_actions_fail_closed() {
        assert_eq!(
            check_scope(Scope::default(), "fixture.action"),
            Err(Refusal::new(Code::NotSupported, "fixture.action has no Remote Control policy."))
        );
    }

    #[::core::prelude::v1::test]
    fn raw_open_action_cannot_run_as_an_ordinary_remote_action() {
        assert_eq!(
            shown_and_check(json!({"action": rex_core::open_request::ACTION})),
            refusal(Code::Refused, "Open URLs and files from the server's Rex CLI.")
        );
    }

    #[::core::prelude::v1::test]
    fn restart_is_local_only_even_with_remote_control_on() {
        for payload in [
            json!({"action": "client.server.restart"}),
            json!({"action": "client.server.restart", "args": {"confirmed": true}}),
        ] {
            let Err(why) = shown_and_check(payload) else { panic!("Restart Server escaped the local-only scope") };
            assert_eq!(why, Refusal::new(Code::Refused, "client.server.restart must be invoked in the window."));
        }
    }

    #[::core::prelude::v1::test]
    fn relaunch_when_idle_refuses_even_a_targeted_request() {
        let action = "client.update.accept_when_idle";
        assert_eq!(
            shown_and_check(json!({"action":action, "session_id":"s1", "args":[true]})),
            refusal(Code::Refused, "client.update.accept_when_idle must be invoked in the window.")
        );
    }

    #[::core::prelude::v1::test]
    fn install_and_relaunch_refuses_even_a_targeted_request() {
        let action = "client.update.install";
        assert_eq!(
            shown_and_check(json!({"action":action, "session_id":"s1", "args":[true]})),
            refusal(Code::Refused, "client.update.install must be invoked in the window.")
        );
    }

    #[::core::prelude::v1::test]
    fn quick_terminal_is_local_only_before_target_and_argument_validation() {
        let action = crate::commands::QUICK_TERMINAL_ACTION;
        assert_eq!(ClientActions::new().entry(action).unwrap().scope, Scope::LocalOnly);
        for payload in [
            json!({"action": action}),
            json!({"action": action, "session_id": "s1", "block_id": "b1"}),
            json!({"action": action, "session_id": "other", "block_id": "stale"}),
            json!({"action": action, "args": {"confirmed": true}}),
            json!({"action": action, "args": [true]}),
        ] {
            assert_eq!(
                shown_and_check(payload),
                refusal(Code::Refused, "client.quick_terminal.toggle must be invoked in the window.")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn showing_a_pane_in_a_window_resolves_only_within_the_shown_session() {
        let action = crate::commands::SHOW_PANE_WINDOW_ACTION;
        assert_eq!(ClientActions::new().entry(action).unwrap().scope, Scope::Session);
        for block in [None, Some("b1"), Some("b2")] {
            assert_eq!(
                shown_and_check(json!({"action": action, "session_id": "s1", "block_id": block})),
                run(Command::ShowPaneWindow, Some(block.unwrap_or("b1")))
            );
        }
        assert_eq!(
            shown_and_check(json!({"action": action, "session_id": "s2", "block_id": "b1"})),
            refusal(Code::Refused, "This window doesn't show session \"s2\".")
        );
        assert_eq!(
            shown_and_check(json!({"action": action, "session_id": "s1", "block_id": "stale"})),
            refusal(Code::Refused, "Block \"stale\" isn't in this window's session.")
        );
    }

    /// A transfer reads or writes this machine's files, so only the window
    /// starts one, whatever a request names or carries.
    #[::core::prelude::v1::test]
    fn transfers_are_local_only_even_with_remote_control_on() {
        for action in ["pane.upload", "pane.download"] {
            for payload in [
                json!({"action": action}),
                json!({"action": action, "session_id": "s1", "block_id": "b1"}),
                json!({"action": action, "args": {"paths": ["/etc/passwd"], "confirmed": true}}),
            ] {
                let Err(why) = shown_and_check(payload) else { panic!("{action} escaped the local-only scope") };
                assert_eq!(why, Refusal::new(Code::Refused, format!("{action} must be invoked in the window.")));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn agent_setup_is_local_only_before_argument_validation() {
        for payload in [
            json!({"action": "client.agents.setup"}),
            json!({"action": "client.agents.setup", "args": {"session_naming": true}}),
            json!({"action": "client.agents.setup", "args": [true]}),
        ] {
            assert_eq!(
                shown_and_check(payload),
                refusal(Code::Refused, "client.agents.setup must be invoked in the window.")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn copy_mode_perform_checks_the_canonical_schema_before_decoding() {
        use crate::copymode::{Act, Motion};
        assert_eq!(
            shown_and_check(json!({"action": "pane.copy_mode.move", "args": {"to": "down", "count": 50_000}})),
            run(Command::InCopyMode(Act::Move(Motion::Down), Some(50_000)), None)
        );
        assert_eq!(
            shown_and_check(json!({"action": "pane.copy_mode.count", "args": {"digit": 7}})),
            run(Command::InCopyMode(Act::Count(7), None), None)
        );
        assert_eq!(
            shown_and_check(json!({"action": "pane.copy_mode.move", "args": {"to": "down", "count": u64::MAX}})),
            refusal(Code::Refused, "pane.copy_mode.move needs “count” as a whole number from 1.")
        );
        for (verb, args, argument) in [
            ("move", json!({}), "to"),
            ("move", json!({"to": "sideways"}), "to"),
            ("move", json!({"to": "down", "count": 0}), "count"),
            ("move", json!({"motion": "next_word"}), "motion"),
            ("move", json!({"to": "next_word"}), "to"),
            ("select", json!({"shape": "character"}), "shape"),
            ("search_again", json!({"direction": "reverse"}), "direction"),
            ("find", json!({"direction": "till_backward"}), "direction"),
            ("find", json!({"direction": "forward", "till": "yes"}), "till"),
            ("find_again", json!({"direction": "reverse"}), "direction"),
            ("count", json!({"digit": 10}), "digit"),
            ("count", json!({"digit": -1}), "digit"),
            ("count", json!({"digit": 1.5}), "digit"),
            ("count", json!({"digit": "7"}), "digit"),
        ] {
            let action = format!("pane.copy_mode.{verb}");
            let err = shown_and_check(json!({"action": action, "args": args})).unwrap_err();
            assert_eq!(err.code, Code::Refused);
            assert!(err.message.contains(&format!("“{argument}”")), "{action} {args}: {}", err.message);
        }
    }

    #[::core::prelude::v1::test]
    fn an_action_without_arguments_takes_none() {
        assert_eq!(shown_and_check(json!({"action": "client.tab.new"})), run(Command::NewTab, None));
        assert_eq!(shown_and_check(json!({"action": "client.tab.new", "args": null})), run(Command::NewTab, None));
        assert_eq!(shown_and_check(json!({"action": "client.tab.new", "args": {}})), run(Command::NewTab, None));
        assert_eq!(
            shown_and_check(json!({"action": "client.tab.new", "args": {"index": 2}})),
            refusal(Code::Refused, "client.tab.new takes no arguments.")
        );
        assert_eq!(
            shown_and_check(json!({"action": "client.tab.new", "args": [2]})),
            refusal(Code::Refused, "client.tab.new takes its arguments as a JSON object.")
        );
    }

    #[::core::prelude::v1::test]
    fn entering_a_mode_accepts_an_optional_boolean_once() {
        let action = crate::actions::MODE_ENTER;
        for args in [json!({"name": "resize"}), json!({"name": "resize", "once": true})] {
            assert_eq!(
                shown_and_check(json!({"action": action, "args": args})),
                Ok(Plan::Mode { action, args: Some(args) })
            );
        }
        assert_eq!(
            shown_and_check(json!({"action": action, "args": {"name": "resize", "once": "yes"}})),
            refusal(Code::Refused, "client.mode.enter needs “once” as true or false.")
        );
    }

    #[::core::prelude::v1::test]
    fn notice_and_activity_actions_take_no_arguments() {
        for (name, command) in
            [("client.notice.dismiss", Command::DismissNotice), ("pane.view_activity", Command::ViewActivity)]
        {
            assert_eq!(shown_and_check(json!({"action": name})), run(command, None));
            assert_eq!(
                shown_and_check(json!({"action": name, "args": {"x": 1}})),
                refusal(Code::Refused, &format!("{name} takes no arguments."))
            );
        }
    }

    #[::core::prelude::v1::test]
    fn program_resume_requires_an_explicit_workspace_action() {
        assert_eq!(
            shown_and_check(json!({"action": "pane.show_program_resume", "block_id": "b1"})),
            refusal(Code::Refused, "Open Program Resume from the workspace to look up arguments.")
        );
    }

    #[::core::prelude::v1::test]
    fn startup_command_cannot_be_changed_through_remote_control() {
        let action = crate::setting_actions::STARTUP_COMMAND_ACTION;
        for args in [Value::Null, json!({"value": "echo 'private argument'"}), json!({"value": ""})] {
            assert_eq!(
                shown_and_check(json!({"action": action, "args": args})),
                refusal(Code::Refused, "Change Startup Command from the workspace or Settings.")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn links_that_open_apps_cannot_be_changed_through_remote_control() {
        let action = crate::setting_actions::CUSTOM_SCHEMES_ACTION;
        for args in [Value::Null, json!({"value": "always_open"}), json!({"value": "never_open"}), json!({})] {
            assert_eq!(
                shown_and_check(json!({"action": action, "args": args})),
                refusal(Code::Refused, "Change Links That Open Apps from the workspace or Settings.")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn directions_follow_the_schema() {
        let split = |args: Value| shown_and_check(json!({"action": "pane.split", "args": args}));
        assert_eq!(split(json!({"direction": "right"})), run(Command::SplitRight, None));
        assert_eq!(split(json!({"direction": "auto"})), run(Command::SplitBestFit, None));
        assert_eq!(
            split(json!({"direction": "sideways"})),
            refusal(Code::Refused, "pane.split needs “direction” to be one of left, right, up, down, auto.")
        );
        assert_eq!(split(json!({})), refusal(Code::Refused, "pane.split needs “direction”."));
        assert_eq!(split(json!({"direction": 1})), refusal(Code::Refused, "pane.split needs “direction” as a string."));
        assert_eq!(
            split(json!({"direction": "right", "ratio": 0.5})),
            refusal(Code::Refused, "pane.split has no argument “ratio”.")
        );
        assert_eq!(
            shown_and_check(json!({"action": "pane.focus", "args": {"direction": "auto"}})),
            refusal(Code::Refused, "pane.focus needs “direction” to be one of left, right, up, down.")
        );
        assert_eq!(
            shown_and_check(json!({"action": "pane.split"})),
            refusal(Code::Refused, "pane.split needs “direction”.")
        );
    }

    #[::core::prelude::v1::test]
    fn pane_focus_accepts_a_boolean_wrap() {
        let focus =
            |wrap: Value| shown_and_check(json!({"action": "pane.focus", "args": {"direction": "left", "wrap": wrap}}));
        assert_eq!(focus(json!(false)), run(Command::FocusNoWrap("left"), None));
        assert_eq!(focus(json!("no")), refusal(Code::Refused, "pane.focus needs “wrap” as true or false."));
    }

    #[::core::prelude::v1::test]
    fn pane_resize_requires_a_direction_and_takes_a_positive_amount() {
        let resize = |args: Value| shown_and_check(json!({"action": "pane.resize", "args": args}));
        assert_eq!(resize(json!({"direction": "left"})), run(Command::ResizePane("left", 5.0), None));
        assert_eq!(resize(json!({"direction": "left", "amount": 2.5})), run(Command::ResizePane("left", 2.5), None));
        assert_eq!(resize(json!({})), refusal(Code::Refused, "pane.resize needs “direction”."));
        assert_eq!(
            resize(json!({"direction": "auto"})),
            refusal(Code::Refused, "pane.resize needs “direction” to be one of left, right, up, down.")
        );
        for amount in [json!(0), json!(-1), json!("5")] {
            assert_eq!(
                resize(json!({"direction": "left", "amount": amount})),
                refusal(Code::Refused, "pane.resize needs “amount” as a number greater than 0.")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn theme_and_appearance_actions_ignore_the_session_and_block() {
        let (session_id, block_id) = FOREIGN;
        let change = "client.theme.change";
        let import = "client.theme.import";
        let appearance = "client.appearance.switch_mode";
        let ask = |action: &str, args: Value| {
            shown_and_check(json!({"action": action, "session_id": session_id, "block_id": block_id, "args": args}))
        };
        for (action, default) in
            [(change, Command::ChooseTheme), (import, Command::ImportTheme), (appearance, Command::SwitchAppearance)]
        {
            assert_eq!(foreign(action, session_id, block_id), run(default.clone(), None));
            assert_eq!(ask(action, json!({})), run(default, None));
        }
        assert_eq!(ask(change, json!({"name": "paper"})), run(Command::ApplyNamedTheme("paper".to_owned()), None));
        assert_eq!(
            ask(import, json!({"path": "/themes/Paper"})),
            run(Command::ConfirmThemeImport("/themes/Paper".to_owned()), None)
        );
        for (mode, command) in [
            ("light", Command::Appearance(Some(false))),
            ("dark", Command::Appearance(Some(true))),
            ("toggle", Command::SwitchAppearance),
        ] {
            assert_eq!(ask(appearance, json!({"mode": mode})), run(command, None));
        }
    }

    #[::core::prelude::v1::test]
    fn invalid_theme_and_appearance_arguments_are_refused() {
        for (action, args, why) in [
            ("client.theme.change", json!({"name": 3}), "needs “name” as a string"),
            ("client.theme.import", json!({"path": false}), "needs “path” as a string"),
            ("client.theme.import", json!({"path": "themes/Paper"}), "needs an absolute path for “path”"),
            ("client.theme.import", json!({"path": "/themes/Pap\ter"}), "needs “path” without control characters"),
            ("client.theme.import", json!({"path": "/themes/Paper", "confirmed": true}), "has no argument “confirmed”"),
            ("client.appearance.switch_mode", json!({"mode": 3}), "needs “mode” as a string"),
            (
                "client.appearance.switch_mode",
                json!({"mode": "sepia"}),
                "needs “mode” to be one of light, dark, toggle",
            ),
        ] {
            assert_eq!(
                shown_and_check(json!({"action": action, "args": args})),
                refusal(Code::Refused, &format!("{action} {why}."))
            );
        }
    }

    #[::core::prelude::v1::test]
    fn pane_resize_only_works_on_the_focused_pane() {
        let resize = |block_id| {
            shown_and_check(json!({"action": "pane.resize", "block_id": block_id, "args": {"direction": "left"}}))
        };
        assert_eq!(resize("b1"), run(Command::ResizePane("left", 5.0), None));
        assert_eq!(resize("b2"), refusal(Code::Refused, "pane.resize only works on the focused pane."));
    }

    #[::core::prelude::v1::test]
    fn pane_send_key_requires_a_string_and_only_works_on_the_focused_pane() {
        use rex_core::keys::RexKey;

        let send = |block_id, args: Value| {
            shown_and_check(json!({"action": "pane.send_key", "block_id": block_id, "args": args}))
        };
        assert_eq!(send("b1", json!({})), refusal(Code::Refused, "pane.send_key needs “key”."));
        assert_eq!(send("b1", json!({"key": 5})), refusal(Code::Refused, "pane.send_key needs “key” as a string."));
        for key in ["foo", "ctrl+b>c"] {
            assert_eq!(
                send("b1", json!({"key": key})),
                refusal(Code::Refused, "pane.send_key needs “key” to be a single valid key chord.")
            );
        }
        let ctrl_u = Command::SendKey(RexKey { ctrl: true, ..RexKey::typed('u') });
        assert_eq!(
            shown_and_check(json!({"action": "pane.send_key", "args": {"key": "ctrl+u"}})),
            run(ctrl_u.clone(), None)
        );
        assert_eq!(send("b1", json!({"key": "ctrl+u"})), run(ctrl_u, Some("b1")));
        assert_eq!(
            send("b2", json!({"key": "ctrl+u"})),
            refusal(Code::Refused, "pane.send_key only works on the focused pane.")
        );
    }

    #[::core::prelude::v1::test]
    fn exclusive_minimum_also_applies_to_schema_alternatives() {
        let schema = json!({"properties": {"amount": {"oneOf": [
            {"type": "number", "exclusiveMinimum": 0}, {"type": "boolean"},
        ]}}});
        let validate = |amount| fits(Some(&schema), &Map::from_iter([("amount".to_owned(), amount)]), false);
        assert_eq!(validate(json!(0)), Err("needs “amount” to match its schema".to_owned()));
        assert_eq!(validate(json!(2.5)), Ok(()));
    }

    #[::core::prelude::v1::test]
    fn list_arguments_are_a_string_or_an_array_of_nonempty_strings() {
        let fallback = |args: Value| {
            shown_and_check(json!({
                "action": crate::setting_actions::FALLBACK_FONTS,
                "args": args,
            }))
        };
        assert_eq!(
            fallback(json!({"value": "Liberation Mono, Noto Sans Symbols 2"})),
            run(
                Command::Setting(
                    crate::setting_actions::FALLBACK_FONTS,
                    Some(json!("Liberation Mono, Noto Sans Symbols 2")),
                ),
                None,
            )
        );
        assert_eq!(
            fallback(json!({"value": ["Liberation Mono", "Noto Sans Symbols 2"]})),
            run(
                Command::Setting(
                    crate::setting_actions::FALLBACK_FONTS,
                    Some(json!(["Liberation Mono", "Noto Sans Symbols 2"])),
                ),
                None,
            )
        );
        assert_eq!(
            fallback(json!({"value": ["Liberation Mono", 2]})),
            refusal(
                Code::Refused,
                "client.setting.terminal.advanced_fonts.fallback_fonts needs every “value” item as a string."
            )
        );
        assert_eq!(
            fallback(json!({"value": ["Liberation Mono", ""]})),
            refusal(
                Code::Refused,
                "client.setting.terminal.advanced_fonts.fallback_fonts needs every “value” item non-empty."
            )
        );
    }

    #[::core::prelude::v1::test]
    fn every_declared_direction_runs_a_command() {
        let actions = ClientActions::new();
        for name in ["pane.split", "pane.focus", "pane.move"] {
            let schema = actions.args_schema(actions.entry(name).unwrap()).unwrap();
            for dir in schema["properties"]["direction"]["enum"].as_array().unwrap() {
                assert!(actions.command(name, Some(&json!({"direction": dir}))).is_some(), "{name} {dir}");
            }
        }
    }

    #[::core::prelude::v1::test]
    fn modes_take_their_name() {
        let enter = json!({"name": "resize"});
        assert_eq!(
            shown_and_check(json!({"action": "client.mode.enter", "args": enter})),
            Ok(Plan::Mode { action: "client.mode.enter", args: Some(enter) })
        );
        assert_eq!(
            shown_and_check(json!({"action": "client.mode.enter", "args": {"name": ""}})),
            refusal(Code::Refused, "client.mode.enter needs a non-empty “name”.")
        );
        assert_eq!(
            shown_and_check(json!({"action": "client.mode.exit"})),
            Ok(Plan::Mode { action: "client.mode.exit", args: None })
        );
    }

    #[::core::prelude::v1::test]
    fn entering_a_mode_requires_a_name_but_not_a_matching_session_or_block() {
        let (session_id, block_id) = FOREIGN;
        let args = json!({"name": "resize"});
        assert_eq!(
            shown_and_check(
                json!({"action": "client.mode.enter", "session_id": session_id, "block_id": block_id, "args": args})
            ),
            Ok(Plan::Mode { action: "client.mode.enter", args: Some(args) })
        );
        assert_eq!(
            shown_and_check(json!({"action": "client.mode.enter"})),
            refusal(Code::Refused, "client.mode.enter needs “name”.")
        );
    }

    #[::core::prelude::v1::test]
    fn a_session_or_block_must_be_one_this_window_shows() {
        assert_eq!(
            shown_and_check(json!({"action": "client.tab.new", "session_id": "s1"})),
            run(Command::NewTab, None)
        );
        assert_eq!(
            shown_and_check(json!({"action": "client.tab.new", "session_id": "s2"})),
            refusal(Code::Refused, "This window doesn't show session \"s2\".")
        );
        assert_eq!(
            shown_and_check(json!({"action": "pane.close", "block_id": "b9"})),
            refusal(Code::Refused, "Block \"b9\" isn't in this window's session.")
        );
        assert_eq!(
            shown_and_check(json!({"action": "pane.close", "session_id": "s1", "block_id": "b2"})),
            run(Command::ClosePane, Some("b2"))
        );
        // The focused pane is what every command acts on anyway.
        assert_eq!(
            shown_and_check(json!({"action": "pane.focus_next", "block_id": "b1"})),
            run(Command::CyclePane(true), None)
        );
    }

    #[::core::prelude::v1::test]
    fn a_command_that_acts_on_the_focused_pane_refuses_another() {
        for action in ["pane.focus_next", "pane.paste", "client.find.open"] {
            assert_eq!(
                shown_and_check(json!({"action": action, "block_id": "b2"})),
                refusal(Code::Refused, &format!("{action} only works on the focused pane.")),
            );
        }
        for (action, command) in [
            ("pane.split.auto", Command::SplitBestFit),
            ("client.prompt.previous", Command::PromptJump(true)),
            ("pane.move.left", Command::MovePane("left")),
            ("pane.copy_id", Command::CopyPaneId),
            ("client.scroll.page_up", Command::ScrollPage(true)),
            ("client.scroll.top", Command::ScrollEdge(true)),
            ("client.scroll.bottom", Command::ScrollEdge(false)),
        ] {
            assert_eq!(
                shown_and_check(json!({"action": action, "block_id": "b2", "args": {}})),
                run(command, Some("b2"))
            );
        }
        for (action, count, command) in [
            ("client.scroll.lines", json!(-3), Command::ScrollLines(-3)),
            ("client.scroll.pages", json!(-0.5), Command::ScrollPages(-500)),
        ] {
            assert_eq!(
                shown_and_check(json!({"action": action, "block_id": "b2", "args": {"count": count}})),
                run(command, Some("b2"))
            );
        }
    }

    #[::core::prelude::v1::test]
    fn scroll_counts_are_refused_by_name() {
        let scroll = |action: &str, args: Value| shown_and_check(json!({"action": action, "args": args}));
        let whole = "needs “count” as a whole number from -2147483648 to 2147483647";
        for (action, args, why) in [
            ("client.scroll.lines", json!({}), "needs “count”"),
            ("client.scroll.lines", json!({"count": "3"}), whole),
            ("client.scroll.lines", json!({"count": 1.5}), whole),
            ("client.scroll.lines", json!({"count": 3_000_000_000_i64}), whole),
            ("client.scroll.lines", json!({"count": 1, "rows": 1}), "has no argument “rows”"),
            ("client.scroll.pages", json!({}), "needs “count”"),
            ("client.scroll.pages", json!({"count": "half"}), "needs “count” as a number from -1000 to 1000"),
            ("client.scroll.pages", json!({"count": -1000.5}), "needs “count” as a number from -1000 to 1000"),
        ] {
            assert_eq!(scroll(action, args), refusal(Code::Refused, &format!("{action} {why}.")));
        }
    }

    /// A request from an agent's CLI can name the agent's own pane, in a
    /// session this window may not show.
    const FOREIGN: (&str, &str) = ("s9", "b9");

    fn foreign(action: &str, session: &str, block: &str) -> Result<Plan, Refusal> {
        shown_and_check(json!({"action": action, "session_id": session, "block_id": block}))
    }

    #[::core::prelude::v1::test]
    fn desktop_visibility_cannot_be_invoked_or_registered_remotely() {
        assert_eq!(
            foreign(crate::commands::VISIBILITY_ACTION, "s1", "b2"),
            refusal(Code::Refused, "client.visibility.toggle must be invoked in the window.")
        );
        assert!(foreign("client.visibility.register", "s1", "b2").is_err());
    }

    #[::core::prelude::v1::test]
    fn an_app_action_ignores_the_session_and_block() {
        let (s, b) = FOREIGN;
        assert_eq!(foreign("client.sidebar.toggle", s, b), run(Command::ToggleSidebar, None));
        assert_eq!(foreign("session.undo_close", s, b), run(Command::UndoClose, None));
        assert_eq!(foreign("client.mode.exit", s, b), Ok(Plan::Mode { action: "client.mode.exit", args: None }));
        assert_eq!(foreign("client.sidebar.toggle", "s1", "b2"), run(Command::ToggleSidebar, None));
    }

    #[::core::prelude::v1::test]
    fn a_session_action_needs_the_shown_session_and_ignores_the_block() {
        let (s, b) = FOREIGN;
        assert_eq!(foreign("client.tab.new", "s1", b), run(Command::NewTab, None));
        assert_eq!(foreign("client.tab.new", "s1", "b2"), run(Command::NewTab, None));
        assert_eq!(foreign("client.tab.new", s, b), refusal(Code::Refused, "This window doesn't show session \"s9\"."));
    }

    #[::core::prelude::v1::test]
    fn move_tab_to_new_window_acts_on_the_shown_sessions_active_tab() {
        let action = "client.tab.move_to_new_window";
        assert_eq!(foreign(action, "s1", "b9"), run(Command::MoveTabToNewWindow, None));
        assert_eq!(foreign(action, "s2", "b9"), refusal(Code::Refused, "This window doesn't show session \"s2\"."));
        assert_eq!(
            shown_and_check(json!({"action": action, "args": {"window_id": "w2"}})),
            refusal(Code::Refused, "client.tab.move_to_new_window takes no arguments.")
        );
    }

    #[::core::prelude::v1::test]
    fn move_tab_to_an_adjacent_session_acts_on_the_shown_sessions_active_tab() {
        for (action, forward) in
            [("client.tab.move_to_previous_session", false), ("client.tab.move_to_next_session", true)]
        {
            assert_eq!(foreign(action, "s1", "b9"), run(Command::MoveTabToSession(forward), None));
            assert_eq!(foreign(action, "s2", "b9"), refusal(Code::Refused, "This window doesn't show session \"s2\"."));
            assert_eq!(
                shown_and_check(json!({"action": action, "args": {"window_id": "w2"}})),
                refusal(Code::Refused, &format!("{action} takes no arguments."))
            );
        }
    }

    #[::core::prelude::v1::test]
    fn float_tab_only_acts_on_the_shown_sessions_active_tab() {
        let action = "client.tab.float";
        assert_eq!(ClientActions::new().entry(action).unwrap().scope, Scope::Session);
        assert_eq!(foreign(action, "s1", "b9"), run(Command::FloatTab(None), None));
        assert_eq!(foreign(action, "s2", "b9"), refusal(Code::Refused, "This window doesn't show session \"s2\"."));
        assert_eq!(
            shown_and_check(json!({"action": action, "args": {"window_id": "w2"}})),
            refusal(Code::Refused, "client.tab.float takes no arguments.")
        );
    }

    #[::core::prelude::v1::test]
    fn tab_window_actions_are_scoped_to_the_shown_session() {
        use crate::commands::{RESTORE_TAB_WINDOW_ACTION, SHOW_TAB_WINDOW_ACTION};
        for (action, command) in [
            (SHOW_TAB_WINDOW_ACTION, Command::ShowTabWindow(Some("w2".into()))),
            (RESTORE_TAB_WINDOW_ACTION, Command::RestoreTabWindow(Some("w2".into()))),
        ] {
            assert_eq!(ClientActions::new().entry(action).unwrap().scope, Scope::Session);
            assert_eq!(
                shown_and_check(json!({"action":action,"session_id":"s1","block_id":"b9","args":{"window_id":"w2"}})),
                run(command, None)
            );
            assert!(foreign(action, "s2", "b9").is_err());
            assert!(shown_and_check(json!({"action":action,"args":{"window_id":"w3"}})).is_err());
            assert!(shown_and_check(json!({"action":action,"args":{"window_id":""}})).is_err());
        }
    }

    #[::core::prelude::v1::test]
    fn a_pane_action_runs_on_the_pane_it_names() {
        let (s, b) = FOREIGN;
        assert_eq!(foreign("pane.close", "s1", "b2"), run(Command::ClosePane, Some("b2")));
        assert_eq!(foreign("pane.close", "s1", "b1"), run(Command::ClosePane, None));
        assert_eq!(
            foreign("pane.close", "s1", b),
            refusal(Code::Refused, "Block \"b9\" isn't in this window's session.")
        );
        assert_eq!(foreign("pane.close", s, "b2"), refusal(Code::Refused, "This window doesn't show session \"s9\"."));
    }

    #[::core::prelude::v1::test]
    fn a_focused_only_action_refuses_any_other_pane() {
        let (s, b) = FOREIGN;
        assert_eq!(foreign("pane.paste", "s1", "b1"), run(Command::Paste, None));
        assert_eq!(
            foreign("pane.paste", "s1", "b2"),
            refusal(Code::Refused, "pane.paste only works on the focused pane.")
        );
        assert_eq!(
            foreign("pane.paste", "s1", b),
            refusal(Code::Refused, "Block \"b9\" isn't in this window's session.")
        );
        assert_eq!(foreign("pane.paste", s, "b1"), refusal(Code::Refused, "This window doesn't show session \"s9\"."));
    }

    #[::core::prelude::v1::test]
    fn revealing_a_header_reveals_the_pane_named() {
        assert_eq!(foreign("client.pane_header.reveal", "s1", "b2"), run(Command::RevealHeader, Some("b2")));
        assert_eq!(foreign("client.pane_header.reveal", "s1", "b1"), run(Command::RevealHeader, None));
    }

    /// These read the focused pane or the shown session whatever a request
    /// names, so naming another would act on something it didn't name.
    #[::core::prelude::v1::test]
    fn actions_that_ignore_a_named_target_refuse_one() {
        for name in ["pane.focus_next", "pane.focus_previous", "pane.close_others"] {
            assert_eq!(
                foreign(name, "s1", "b2"),
                refusal(Code::Refused, &format!("{name} only works on the focused pane.")),
            );
        }
        for name in ["session.collapse", "session.expand", "session.collapse_others"] {
            assert_eq!(foreign(name, "s2", "b1"), refusal(Code::Refused, "This window doesn't show session \"s2\"."));
        }
    }

    #[::core::prelude::v1::test]
    fn session_fold_arguments_name_the_target_not_the_envelope() {
        for (action, verb) in [
            ("session.collapse", Fold::Collapse),
            ("session.expand", Fold::Expand),
            ("session.collapse_others", Fold::CollapseOthers),
        ] {
            let ask = |args: Value| shown_and_check(json!({"action": action, "args": args}));
            let args = json!({"session_id": "s2"});
            let expected = run(Command::FoldSession(verb, "s2".to_owned()), None);
            assert_eq!(ask(args.clone()), expected, "{action}");
            assert_eq!(shown_and_check(json!({"action": action, "session_id": "s1", "args": args})), expected);
            assert_eq!(
                shown_and_check(json!({"action": action, "session_id": "s2", "args": args})),
                refusal(Code::Refused, "This window doesn't show session \"s2\".")
            );
            assert_eq!(
                ask(json!({"session_id": "s7"})),
                refusal(Code::Refused, "There is no session s7 on this server.")
            );
            assert_eq!(
                ask(json!({"session_id": 3})),
                refusal(Code::Refused, &format!("{action} needs “session_id” as a string."))
            );
            assert_eq!(
                ask(json!({"session_id": "s2", "extra": true})),
                refusal(Code::Refused, &format!("{action} has no argument “extra”."))
            );
        }
    }

    #[::core::prelude::v1::test]
    fn selecting_a_session_shows_one_the_server_has() {
        let (s, b) = FOREIGN;
        let select = |id: &str| {
            shown_and_check(
                json!({"action": "session.select", "args": {"session_id": id}, "session_id": s, "block_id": b}),
            )
        };
        assert_eq!(select("s2"), run(Command::SelectSession("s2".to_owned(), None), None));
        assert_eq!(select("s7"), refusal(Code::Refused, "There is no session s7 on this server."));
        assert_eq!(
            shown_and_check(json!({"action": "session.select"})),
            refusal(Code::Refused, "session.select needs “session_id”.")
        );
        // Before the window has the list, the switch itself reports a session that's gone.
        let shown = Shown {
            session_id: "s1",
            blocks: &[],
            block_tabs: &HashMap::new(),
            focused: None,
            sessions: None,
            tabs: &HashMap::new(),
        };
        let got = check(
            &json!({"action": "session.select", "args": {"session_id": "s7"}}),
            &shown,
            &ClientActions::new(),
            true,
        );
        assert_eq!(got, run(Command::SelectSession("s7".to_owned(), None), None));
    }

    #[::core::prelude::v1::test]
    fn selecting_a_session_can_name_one_of_its_tabs() {
        let select = |session: &str, window: Value| {
            shown_and_check(json!({"action": "session.select", "args": {"session_id": session, "window_id": window}}))
        };
        assert_eq!(
            select("s2", json!("w4")),
            run(Command::SelectSession("s2".to_owned(), Some("w4".to_owned())), None)
        );
        assert_eq!(
            select("s1", json!("w2")),
            run(Command::SelectSession("s1".to_owned(), Some("w2".to_owned())), None)
        );
        assert_eq!(select("s2", json!("w9")), refusal(Code::Refused, "There is no tab w9 in session s2."));
        // A tab of another session is not a tab of this one.
        assert_eq!(select("s2", json!("w1")), refusal(Code::Refused, "There is no tab w1 in session s2."));
        assert_eq!(select("s2", json!("")), refusal(Code::Refused, "session.select needs a non-empty “window_id”."));
        assert_eq!(select("s2", json!(4)), refusal(Code::Refused, "session.select needs “window_id” as a string."));
    }

    #[::core::prelude::v1::test]
    fn a_tab_the_window_cannot_vouch_for_is_found_out_by_reading_the_session() {
        let blocks = [];
        let tabs = HashMap::from([("s1".to_owned(), vec!["w1".to_owned()])]);
        let sessions = ["s1".to_owned(), "s2".to_owned()];
        let shown = Shown {
            session_id: "s1",
            blocks: &blocks,
            block_tabs: &HashMap::new(),
            focused: None,
            sessions: Some(&sessions),
            tabs: &tabs,
        };
        let ask = |session: &str, window: Option<&str>| {
            let mut args = json!({"session_id": session});
            if let Some(w) = window {
                args["window_id"] = json!(w);
            }
            json!({"action": "session.select", "args": args})
        };
        assert_eq!(tab_to_read(&ask("s2", Some("w3")), &shown), Some("s2"));
        assert_eq!(tab_to_read(&ask("s2", None), &shown), None);
        // A session the server doesn't have is refused without a read.
        assert_eq!(tab_to_read(&ask("s7", Some("w3")), &shown), None);
        assert_eq!(tab_to_read(&ask("s1", Some("w1")), &shown), None);
        // The shown session's own tabs are current.
        assert_eq!(tab_to_read(&ask("s1", Some("w9")), &shown), None);
        assert_eq!(tab_to_read(&json!({"action": "client.tab.new"}), &shown), None);
        // Unread, the session's tabs can't refuse anything yet.
        let got = check(&ask("s2", Some("w9")), &shown, &ClientActions::new(), true);
        assert_eq!(got, run(Command::SelectSession("s2".to_owned(), Some("w9".to_owned())), None));
    }

    #[::core::prelude::v1::test]
    fn a_tab_missing_from_the_cached_tabs_is_read_for_once() {
        let blocks = [];
        let sessions = ["s1".to_owned(), "s2".to_owned()];
        let ask = json!({"action": "session.select", "args": {"session_id": "s2", "window_id": "w5"}});
        let outcome = |s2_tabs: &[&str]| {
            let tabs = HashMap::from([
                ("s1".to_owned(), vec!["w1".to_owned()]),
                ("s2".to_owned(), s2_tabs.iter().map(|t| (*t).to_owned()).collect()),
            ]);
            let shown = Shown {
                session_id: "s1",
                blocks: &blocks,
                block_tabs: &HashMap::new(),
                focused: None,
                sessions: Some(&sessions),
                tabs: &tabs,
            };
            (tab_to_read(&ask, &shown).map(str::to_owned), check(&ask, &shown, &ClientActions::new(), true))
        };
        // The cache predates the tab, so the window reads the session.
        let (read, _) = outcome(&["w3", "w4"]);
        assert_eq!(read.as_deref(), Some("s2"));
        // After that read, a tab still missing is refused.
        let (_, refused) = outcome(&["w3", "w4"]);
        assert_eq!(refused, refusal(Code::Refused, "There is no tab w5 in session s2."));
        // Once the read has it, the tab is neither read for nor refused.
        let (read, plan) = outcome(&["w3", "w5"]);
        assert_eq!(read, None);
        assert_eq!(plan, run(Command::SelectSession("s2".to_owned(), Some("w5".to_owned())), None));
    }

    #[::core::prelude::v1::test]
    fn tab_attention_arguments_only_target_the_shown_session() {
        let mute = |args: Value| shown_and_check(json!({"action": "client.tab.mute", "args": args}));
        let unread = |args: Value| {
            shown_and_check(json!({"action": "client.tab.unread", "session_id": "s1", "block_id": "b9", "args": args}))
        };
        assert_eq!(
            mute(json!({"window_id": "w2", "muted": true})),
            run(Command::MuteTab { window: Some("w2".into()), muted: Some(true) }, None)
        );
        assert_eq!(
            unread(json!({"block_id": "b2"})),
            run(Command::TabUnread { window: None, block: Some("b2".into()), unread: None }, None)
        );
        assert_eq!(
            unread(json!({"window_id": "w2", "block_id": "b2", "unread": false})),
            run(Command::TabUnread { window: Some("w2".into()), block: Some("b2".into()), unread: Some(false) }, None)
        );
        for window in ["w3", "w9"] {
            let why = format!("There is no tab {window} in the session this window shows.");
            assert_eq!(mute(json!({"window_id": window})), refusal(Code::Refused, &why));
            assert_eq!(unread(json!({"window_id": window})), refusal(Code::Refused, &why));
        }
        assert_eq!(
            unread(json!({"block_id": "b9"})),
            refusal(Code::Refused, "Block \"b9\" isn't in this window's session.")
        );
        assert_eq!(
            unread(json!({"window_id": "w1", "block_id": "b2"})),
            refusal(Code::Refused, "Block \"b2\" isn't in tab w1.")
        );
        assert_eq!(
            mute(json!({"muted": "yes"})),
            refusal(Code::Refused, "client.tab.mute needs “muted” as true or false.")
        );
        assert_eq!(
            unread(json!({"block_id": "b2", "extra": true})),
            refusal(Code::Refused, "client.tab.unread has no argument “extra”.")
        );
        assert_eq!(
            shown_and_check(json!({"action": "client.tab.mute", "session_id": "s2", "args": {"muted": true}})),
            refusal(Code::Refused, "This window doesn't show session \"s2\".")
        );
    }

    #[::core::prelude::v1::test]
    fn go_to_tab_takes_a_positive_index_or_last_tab() {
        let goto = |args: Value| shown_and_check(json!({"action": "client.tab.goto", "args": args}));
        assert_eq!(goto(json!({"index": 2})), run(Command::GoToTabNumber(2), None));
        assert_eq!(goto(json!({"index": -1})), run(Command::GoToLastTab, None));
        for bad in [json!({"index": 0}), json!({"index": -2}), json!({"index": 1.5}), json!({"index": "2"})] {
            let outcome = goto(bad.clone());
            assert!(matches!(outcome, Err(Refusal { code: Code::Refused, .. })), "{bad}: {outcome:?}");
        }
        assert_eq!(goto(json!({})), refusal(Code::Refused, "client.tab.goto needs “index”."));
        assert_eq!(
            shown_and_check(json!({"action": "client.tab.goto", "args": {"index": 1}, "session_id": "s9"})),
            refusal(Code::Refused, "This window doesn't show session \"s9\".")
        );
    }

    #[::core::prelude::v1::test]
    fn remote_settings_do_not_open_pickers_for_missing_arguments() {
        let scheme = "client.setting.interface.appearance.scheme";
        assert_eq!(shown_and_check(json!({"action": scheme})), run(Command::Setting(scheme, None), None));
        for name in ["client.setting.terminal.typography.font", "client.setting.terminal.typography.size"] {
            for args in [Value::Null, json!({})] {
                let Err(why) = shown_and_check(json!({"action": name, "args": args})) else {
                    panic!("{name} accepted omitted arguments");
                };
                assert_eq!(why.code, Code::Refused);
                assert!(why.message.contains("“value”"), "{}", why.message);
            }
        }
    }

    #[::core::prelude::v1::test]
    fn remote_control_cannot_choose_the_ssh_agent() {
        for (name, args) in [
            (crate::setting_actions::SSH_AGENT_SOCKET, json!({"value": "/var/tmp/example.sock"})),
            (crate::setting_actions::SSH_AGENT, json!({"value": "system"})),
            (crate::setting_actions::SSH_AGENT, Value::Null),
        ] {
            let outcome = shown_and_check(json!({"action": name, "args": args}));
            assert!(matches!(outcome, Err(Refusal { code: Code::Refused, .. })), "{name}: {outcome:?}");
        }
    }

    /// A setting's action takes an explicit value from any session the
    /// request names.
    #[::core::prelude::v1::test]
    fn a_setting_takes_a_value_of_its_own_type() {
        let set = |name: &'static str, args: Value| {
            shown_and_check(json!({"action": name, "args": args, "session_id": "s9", "block_id": "b9"}))
        };
        let cmd = |name: &'static str, v: Option<Value>| run(Command::Setting(name, v), None);
        let (force, size, headers) = (
            "client.setting.terminal.cursor.force",
            "client.setting.terminal.typography.size",
            "client.setting.interface.panes.headers",
        );
        assert_eq!(set(force, json!({})), cmd(force, None));
        assert_eq!(set(force, json!({"value": true})), cmd(force, Some(json!(true))));
        assert_eq!(
            set(force, json!({"value": "on"})),
            refusal(Code::Refused, &format!("{force} needs “value” as true or false."))
        );
        assert_eq!(set(size, json!({"value": 15.5})), cmd(size, Some(json!(15.5))));
        // The Mac's schema leaves the range to the setting, which moves an
        // out-of-range value to the nearest end.
        assert_eq!(set(size, json!({"value": 65})), cmd(size, Some(json!(65))));
        assert_eq!(set(headers, json!({"value": "hidden"})), cmd(headers, Some(json!("hidden"))));
        assert_eq!(set(headers, json!({"value": "on_hover"})), cmd(headers, Some(json!("hover"))));
        assert_eq!(
            set(headers, json!({"value": "never"})),
            refusal(
                Code::Refused,
                &format!("{headers} needs “value” to be one of always_show, on_hover, hidden, always, hover.")
            )
        );

        // Sidebar Text Size takes both explicit point sizes and the System choice.
        let sidebar = "client.setting.interface.window.sidebar_text_size";
        assert_eq!(set(sidebar, json!({"value": 14})), cmd(sidebar, Some(json!(14))));
        for key in ["system", "small", "medium", "large"] {
            assert_eq!(set(sidebar, json!({"value": key})), cmd(sidebar, Some(json!(key))));
        }
        assert_eq!(
            set(sidebar, json!({"value": true})),
            refusal(Code::Refused, &format!("{sidebar} needs “value” to match its schema."))
        );

        // A stepped setting takes one of the four shapes, nothing else.
        assert_eq!(set(size, json!({"increase": 2})), cmd(size, Some(json!({"increase": 2}))));
        assert_eq!(set(size, json!({"decrease": 1})), cmd(size, Some(json!({"decrease": 1}))));
        assert_eq!(set(size, json!({"reset": true})), cmd(size, Some(json!({"reset": true}))));
        for (args, why) in [
            (json!({}), "needs “value”, “increase”, “decrease” or “reset”"),
            (json!({"increase": 2, "value": 16}), "takes exactly one of “value”, “increase”, “decrease” or “reset”"),
            (json!({"increase": 0}), "needs “increase” as a whole number of steps from 1"),
            (json!({"reset": "yes"}), "needs “reset” as true or false"),
        ] {
            assert_eq!(set(size, args.clone()), refusal(Code::Refused, &format!("{size} {why}.")), "{args}");
        }

        // A status action takes the Mac's per-status arguments, or none to
        // toggle it.
        let status = "client.setting.notifications.activity.status_working";
        assert_eq!(set(status, json!({})), cmd(status, None));
        assert_eq!(set(status, json!({"value": false})), cmd(status, Some(json!({"value": false}))));
        assert_eq!(
            set(status, json!({"sound_name": "loading"})),
            refusal(Code::Refused, &format!("{status} plays no Loading sound on Linux."))
        );
        assert_eq!(
            set(status, json!({"badge": true})),
            refusal(Code::Refused, &format!("{status} has no argument “badge”."))
        );
    }

    #[::core::prelude::v1::test]
    fn a_host_action_asks_unless_the_request_names_a_host() {
        use crate::host_picker::HostVerb;
        let (s, b) = FOREIGN;
        assert_eq!(foreign("client.host.disconnect", s, b), run(Command::Host(HostVerb::Disconnect, None), None));
        assert_eq!(
            shown_and_check(json!({"action": "client.host.disconnect", "args": {"host": "Lab"}})),
            run(Command::Host(HostVerb::Disconnect, Some("Lab".to_owned())), None)
        );
        assert_eq!(
            shown_and_check(json!({"action": "session.new.on_host", "args": {"host": ""}})),
            refusal(Code::Refused, "session.new.on_host needs a non-empty “host”.")
        );
    }

    #[::core::prelude::v1::test]
    fn replies_carry_a_result_or_an_error() {
        assert_eq!(reply("7", Ok(())), json!({"call_id": "7", "result": null}));
        for (code, name) in
            [(Code::NotSupported, "not_supported"), (Code::Refused, "refused"), (Code::Internal, "internal")]
        {
            assert_eq!(
                reply("7", Err(&Refusal::new(code, "why"))),
                json!({"call_id": "7", "error": {"code": name, "message": "why"}})
            );
        }
    }
}
