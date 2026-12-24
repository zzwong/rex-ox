use gpui_kit::{Context, Window};
use rex_core::{block_actions, control};
use serde_json::{Value, json};

use super::{Command, Msg, SwitchIntent, Workspace, link_consent};
use crate::{commands::Scope, keybind::KeyPress};

pub(crate) enum ActionOrigin<'a> {
    Key(Option<&'a KeyPress>),
    Palette,
}

impl Workspace {
    /// Runs an action a key or the palette named: this client's own, a mode
    /// change, the pane's own, or the server's, through `client.action`.
    pub(crate) fn run_action(
        &mut self,
        action: &str,
        args: Option<Value>,
        origin: ActionOrigin<'_>,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.command(action, args.as_ref()).is_some_and(|cmd| self.server_chose_the_ssh_agent(&cmd, &origin))
        {
            self.toast("Change SSH Agent from the palette or Settings.", true);
            cx.notify();
            return;
        }
        let held_address = action == "pane.send_key" && is_held && self.addressed_key_held();
        if !self.main_stage_requires_address() && !held_address {
            return self.run_action_ordinary(action, args, origin, is_held, window, cx);
        }
        self.run_presenter_action(action, args, origin, is_held, window, cx);
    }

    /// Whether a request picks the agent socket that signs every SSH connection this client makes,
    /// and the user did not pick it in Settings > Shortcuts. The server echoes that settings layer
    /// back in `client.keymap`, so a user's binding and the server's own read alike there; only the
    /// local settings tell them apart. A server's key binding or palette entry may open the picker,
    /// but not choose a value.
    fn server_chose_the_ssh_agent(&self, cmd: &Command, origin: &ActionOrigin<'_>) -> bool {
        if !chooses_ssh_agent(cmd) {
            return false;
        }
        match origin {
            ActionOrigin::Key(Some(press)) => {
                let local = crate::keybind::Keymap::new(&self.settings.shortcuts);
                super::keyboard::shortcut_for_press(press, &local).as_ref() != Some(cmd)
            }
            ActionOrigin::Key(None) | ActionOrigin::Palette => true,
        }
    }

    fn run_action_ordinary(
        &mut self,
        action: &str,
        args: Option<Value>,
        origin: ActionOrigin<'_>,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut cmd) = self.actions.command(action, args.as_ref()) {
            if is_held && let Command::SendKey(key) = &mut cmd {
                key.action = "repeat";
            }
            let intent = match (&cmd, &origin) {
                (Command::Paste, ActionOrigin::Key(press)) => self.paste_key_intent(*press),
                (Command::Paste, ActionOrigin::Palette) => SwitchIntent::Automatic,
                _ => SwitchIntent::Chosen,
            };
            match origin {
                ActionOrigin::Key(_) => self.command_from_key(cmd, intent, window, cx),
                ActionOrigin::Palette => self.command_from_action(cmd, intent, window, cx),
            }
        } else if !self.mode_action(action, args.as_ref()) {
            let block = self.target_block();
            if block.as_deref().is_some_and(|block| self.run_block_action(block, action, args.as_ref(), &origin)) {
                cx.notify();
                return;
            }
            let origin = match origin {
                ActionOrigin::Key(_) => "key",
                ActionOrigin::Palette => "palette",
            };
            let mut payload = json!({"action": action, "origin": origin, "session_id": self.shown_id()});
            if let Some(block) = block {
                payload["block_id"] = json!(block);
            }
            if let Some(args) = args {
                payload["args"] = args;
            }
            self.call_ordered("client.action", payload);
        }
        cx.notify();
    }

    fn run_presenter_action(
        &mut self,
        action: &str,
        args: Option<Value>,
        origin: ActionOrigin<'_>,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cmd) = self.actions.command(action, args.as_ref()) {
            let cmd = match (cmd, &origin) {
                (Command::SendKey(mut key), ActionOrigin::Key(_)) => {
                    if is_held {
                        key.action = "repeat";
                    }
                    // The binding emits a synthetic key but repeats with the actual key that invoked it.
                    let physical = super::terminal_keys::down_code()
                        .map(|code| rex_core::input::PhysicalKey { code, pair_release: false });
                    self.send_key_with_prefix(key, &[], physical, cx);
                    self.redraw_entered_stage(cx);
                    return;
                }
                (cmd, _) => cmd,
            };
            let intent = match (&cmd, &origin) {
                (Command::Paste, ActionOrigin::Key(press)) => self.paste_key_intent(*press),
                (Command::Paste, ActionOrigin::Palette) => SwitchIntent::Automatic,
                _ => SwitchIntent::Chosen,
            };
            match origin {
                ActionOrigin::Key(_) => self.command_from_key(cmd, intent, window, cx),
                ActionOrigin::Palette => self.command_from_action(cmd, intent, window, cx),
            }
        } else if !self.mode_action(action, args.as_ref()) {
            // Scripts can run focus-relative server commands even when given a pane address.
            if self.main_window_input_pending() || !self.server_focus_matches_main() {
                return;
            }
            let Some(block) = self.target_block() else { return };
            let target = if self.is_quick_terminal() {
                let Some(target) = self.quick_pane_target(&block) else { return };
                Some(target)
            } else {
                if !self.surface_presents(super::presenters::Presenter::Main, &block) {
                    return;
                }
                None
            };
            if self.run_block_action(&block, action, args.as_ref(), &origin) {
                self.redraw_entered_stage(cx);
                return;
            }
            let origin = match origin {
                ActionOrigin::Key(_) => "key",
                ActionOrigin::Palette => "palette",
            };
            let mut payload =
                json!({"action": action, "origin": origin, "session_id": self.shown_id(), "block_id": block});
            if let Some(args) = args {
                payload["args"] = args;
            }
            self.queue_script_action(payload, target);
        }
        self.redraw_entered_stage(cx);
    }

    /// Runs an action of the pane's type. `client.action` would hold back keys for a text field it opens.
    fn run_block_action(&self, block: &str, action: &str, args: Option<&Value>, origin: &ActionOrigin<'_>) -> bool {
        // Rex refuses arguments for a published action, and says so through `client.action`.
        if args.is_some() {
            return false;
        }
        let Some((connection, ctl)) = self.forward_connection().zip(self.installed_control()) else { return false };
        let view = self.snapshot();
        let Some(creator) = view.block(block).and_then(|b| b.creator()) else { return false };
        let find = match origin {
            ActionOrigin::Key(_) => block_actions::for_key,
            ActionOrigin::Palette => block_actions::published,
        };
        let Some(found) = self.creators.applied_list(connection).and_then(|list| find(list, creator, action)) else {
            return false;
        };
        let mut payload = json!({"session_id": self.shown_id(), "block_id": block, "method": found.method});
        if let Some(args) = found.args {
            payload["args"] = args;
        }
        // The ordered queue would hold later commands until the field closes.
        let (answer, tx) = (ctl.request_on_connection(connection, "block.method", payload), self.msg_tx.clone());
        self.rt.spawn(async move {
            if let Err(error) = answer.await
                && let Some(text) = block_action_refusal(found.title.as_deref(), &error)
            {
                let _ = tx.send(Msg::Status(text));
            }
        });
        true
    }

    /// Enters or leaves a keymap mode. False for any other action.
    pub(super) fn mode_action(&mut self, action: &str, args: Option<&Value>) -> bool {
        use crate::actions::{MODE_ENTER, MODE_EXIT, MODE_EXIT_ALL};
        match action {
            MODE_ENTER => {
                if let Some(args) = args
                    && let Some(name) = args["name"].as_str()
                    && let Some(once) = args.get("once").map_or(Some(false), Value::as_bool)
                {
                    self.key_state.enter(name, once);
                }
            }
            MODE_EXIT => self.key_state.exit(),
            MODE_EXIT_ALL => self.key_state.exit_all(),
            _ => return false,
        }
        // The card's rows came from the modes just replaced.
        self.key_hints = None;
        true
    }

    /// Performs what a script's action handed back. Names this client
    /// doesn't know are skipped, as the API asks.
    pub(super) fn client_actions(&mut self, list: Vec<Value>, cx: &mut Context<Self>) {
        let mut commands = Vec::new();
        for action in list {
            let Some((name, args)) = script_action(&self.actions, &action) else { continue };
            if let Some(cmd) = self.actions.command(name, args) {
                commands.push(cmd);
            } else {
                self.mode_action(name, args);
            }
        }
        let Some(handle) = self.surface.window_handle.downcast::<Workspace>().filter(|_| !commands.is_empty()) else {
            return;
        };
        let origin = cx.entity_id();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |ws, window, cx| {
                if cx.entity_id() == origin {
                    for command in commands {
                        ws.command_from_action(command, SwitchIntent::Automatic, window, cx);
                    }
                }
            });
        });
    }

    /// Arguments from a keymap or a server action need their own consent,
    /// unlike the text the user just submitted in the palette or Settings.
    pub(super) fn command_from_action(
        &mut self,
        cmd: Command,
        intent: SwitchIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An implicit choice needs the same consent as an explicit one.
        let cmd = match cmd {
            Command::Setting(name @ crate::setting_actions::CUSTOM_SCHEMES_ACTION, None) => {
                let committed = match crate::settings::Settings::read_committed() {
                    Ok(settings) => settings,
                    Err(err) => {
                        self.toast(format!("Reading settings: {err}"), true);
                        cx.notify();
                        return;
                    }
                };
                let next = crate::setting_actions::find(name).and_then(|decl| decl.next_choice(&committed));
                Command::Setting(name, next)
            }
            _ => cmd,
        };
        if !self.confirm_startup_command(&cmd, window, cx) && !self.confirm_link_policy(&cmd, window, cx) {
            self.command_in_with_intent(cmd, intent, window, cx);
        }
    }
}

/// What to say when Rex refuses a block action. A field can stay open past the deadline, so no answer isn't a refusal.
fn block_action_refusal(title: Option<&str>, error: &anyhow::Error) -> Option<String> {
    if control::is_outcome_unknown(error) {
        return None;
    }
    let reason = match control::rpc_error(error) {
        // Rex can repeat the code at the start of its message.
        Some((code, message)) => {
            message.strip_prefix(code).and_then(|rest| rest.strip_prefix(": ")).unwrap_or(message).to_owned()
        }
        None => format!("{error:#}"),
    };
    Some(title.map_or_else(|| reason.clone(), |title| format!("{title}: {reason}")))
}

/// Whether a command picks the agent socket that signs every SSH connection
/// this client makes.
fn chooses_ssh_agent(cmd: &Command) -> bool {
    use crate::setting_actions::{SSH_AGENT, SSH_AGENT_SOCKET};
    matches!(cmd, Command::Setting(SSH_AGENT | SSH_AGENT_SOCKET, Some(_)))
}

fn script_action<'a>(
    actions: &crate::actions::ClientActions,
    action: &'a Value,
) -> Option<(&'a str, Option<&'a Value>)> {
    let name = action["action"].as_str()?;
    if actions.entry(name).is_some_and(|entry| entry.scope == Scope::LocalOnly) || !link_consent::script_may_run(name) {
        return None;
    }
    Some((name, action.get("args").filter(|v| !v.is_null())))
}

#[cfg(test)]
mod tests;
