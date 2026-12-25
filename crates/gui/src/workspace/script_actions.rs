use gpui_kit::{Context, Window};
use serde_json::{Value, json};

use super::{Command, SwitchIntent, Workspace, link_consent};
use crate::{commands::Scope, keybind::KeyPress};

pub(super) mod block_calls;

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
            let mut block = self.target_block();
            let origin = match origin {
                ActionOrigin::Key(_) => {
                    let typing = self.typing_pane().map(str::to_owned);
                    // A focus reply can precede both the new view and the submission of keys waiting for it.
                    if self.undo_guards_input()
                        || self.session_input_paused()
                        || (typing.is_none() && self.pending_pane_focus().is_some())
                        || self.focus_key_waiting()
                    {
                        return self.reject_refreshing_input(cx);
                    }
                    let settled = typing.is_some();
                    block = typing.or(block);
                    // Only `client.action` checks a binding's own arguments against the action.
                    if args.is_none()
                        && let Some(pane) = &block
                    {
                        let taken = if settled {
                            self.run_block_action(action, pane, is_held, cx)
                        } else {
                            (!self.has_current_attachment() || self.displayed.awaiting_view_paint())
                                && self.refuse_block_action(action, pane, cx)
                        };
                        if taken {
                            return cx.notify();
                        }
                    }
                    "key"
                }
                ActionOrigin::Palette => "palette",
            };
            let mut payload = json!({"action": action, "origin": origin, "session_id": self.shown_id()});
            if let Some(block) = block {
                payload["block_id"] = json!(block);
            }
            if let Some(args) = args {
                payload["args"] = args;
            }
            self.queue_script_action(payload, None, is_held);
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
            let origin = match origin {
                ActionOrigin::Key(_) => {
                    if args.is_none() && self.run_block_action(action, &block, is_held, cx) {
                        return self.redraw_entered_stage(cx);
                    }
                    "key"
                }
                ActionOrigin::Palette => "palette",
            };
            let target = if self.is_quick_terminal() {
                let Some(target) = self.quick_pane_target(&block) else { return };
                Some(target)
            } else {
                if !self.surface_presents(super::presenters::Presenter::Main, &block) {
                    return;
                }
                None
            };
            let mut payload =
                json!({"action": action, "origin": origin, "session_id": self.shown_id(), "block_id": block});
            if let Some(args) = args {
                payload["args"] = args;
            }
            self.queue_script_action(payload, target, is_held);
        }
        self.redraw_entered_stage(cx);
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
