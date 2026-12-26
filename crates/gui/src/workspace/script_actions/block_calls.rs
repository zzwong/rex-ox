//! Actions of a pane's own type, in key order: by name where typing can follow at once, and as direct calls elsewhere.

use std::{collections::VecDeque, time::Duration};

use gpui_kit::{Context, Window};
use rex_core::{
    block_actions::{self, BlockAction},
    control::{self, RpcKind},
};
use serde_json::{Value, json};
use tokio::{
    task::JoinHandle,
    time::{Instant, timeout_at},
};

use super::super::{
    Msg, SurfaceTarget, Workspace, directional_hold::KEYS_NOT_SENT, presenters::Presenter, switching::REFRESHING_INPUT,
};

/// How long a call holds back the next one. A method that opens a text field doesn't answer until the field closes.
const HOLDS_NEXT: Duration = Duration::from_millis(250);

/// Each waiting call can add `HOLDS_NEXT`, so eight finish within about two seconds of the last key.
const MAX_WAITING: usize = 8;

/// From this revision Rex answers `client.action` once a text field is open, so typing reaches the field.
const ANSWERS_AT_FIELD: u64 = 70;

pub(in crate::workspace) const TIMED_OUT: &str = "Rex ran out of time. Check for changes before trying again.";

/// The connection's direct calls in key order. Rex can run two `block.method` requests out of order, so one runs at a time.
#[derive(Default)]
pub(in crate::workspace) struct BlockCalls {
    /// The incarnation and connection of the call that holds back the rest.
    running: Option<(u64, u64)>,
    waiting: VecDeque<BlockCall>,
    /// The action and pane of the last `client.action`, and the task that waits for its answer.
    named: Option<(String, String, JoinHandle<()>)>,
}

impl BlockCalls {
    fn repeats(&self, action: &str, block: &str) -> bool {
        self.waiting.iter().any(|call| call.action == action && call.target.block == block)
            || self.named.as_ref().is_some_and(|(last, pane, answer)| {
                (last.as_str(), pane.as_str()) == (action, block) && !answer.is_finished()
            })
    }
}

/// A call as the key chose it: later changes can drop it but never redirect it.
struct BlockCall {
    target: SurfaceTarget,
    action: String,
    found: BlockAction,
}

impl Workspace {
    // A prefix belongs to the window. Only the final press chooses a pane; repeats cannot choose again.
    pub(in crate::workspace) fn run_pane_shortcut(
        &mut self,
        action: &str,
        args: Option<&Value>,
        held: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !held {
            self.surface.repeat_block = None;
        }
        let surface = self.entered_presenter();
        let focused = self.surface.focus.is_focused(window)
            || (surface == Presenter::Main && self.activity_sidebar && self.activity_focus.is_focused(window));
        let pane = match surface {
            Presenter::Main
                if self.main_window_input_pending() || self.undo_guards_input() || self.focus_key_waiting() =>
            {
                None
            }
            Presenter::Main => self.typing_pane(),
            Presenter::Window(token) if self.reject_unpainted_presenter_input(token, cx) => return false,
            Presenter::Window(token) => self.presenter_input_block(token),
        }
        .map(str::to_owned);
        if held && self.surface.repeat_block != pane {
            self.surface.repeat_block = None;
            return false;
        }
        let Some(block) = pane.filter(|_| {
            focused && self.has_current_attachment() && !self.directional_hold_pending(self.surface.key, cx)
        }) else {
            self.shortcut_notice(REFRESHING_INPUT);
            return false;
        };
        if !self.run_block_action(action, args, &block, held, cx) {
            self.shortcut_notice(if self.fresh_creator_list().is_none() {
                REFRESHING_INPUT
            } else if surface == Presenter::Main {
                "That command isn’t available in this pane."
            } else if self.is_layer_stage() {
                "That command isn’t available in the pane window."
            } else {
                "That command isn’t available in the tab window."
            });
        }
        self.surface.repeat_block.is_some()
    }

    fn shortcut_notice(&mut self, notice: &'static str) {
        match self.entered_presenter() {
            Presenter::Main => self.toast_wrapped(notice, true),
            Presenter::Window(_) => self.surface.pane_window_notice = Some(notice),
        }
    }

    /// Takes a key bound to an action of the pane's own type. False leaves it to `client.action`.
    pub(super) fn run_block_action(
        &mut self,
        action: &str,
        args: Option<&Value>,
        block: &str,
        held: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_current_attachment() {
            return args.is_none() && self.refuse_block_action(action, block, cx);
        }
        let direct = self.client_action_holds_typing(block);
        let Some(creator) = self.own_creator(action, block) else { return false };
        let Some(list) = self.fresh_creator_list() else { return false };
        let Some(found) = block_actions::for_key(list, creator, action) else { return false };
        let surface = self.entered_presenter();
        let Some(target) = self.presented_block_target(surface, block) else { return false };
        if !self.admits_block_call(&target) {
            return true;
        }
        // Only `client.action` checks a binding's own arguments against the action.
        if direct && let Some(args) = args {
            if surface == Presenter::Main {
                let payload =
                    json!({"action":action,"origin":"key","session_id":target.session,"block_id":block,"args":args});
                self.queue_script_action(payload, target.quick_tab.is_some().then_some(target), held);
                self.surface.repeat_block = Some(block.into());
            } else {
                self.shortcut_notice(
                    self.remote_browser_hint(block, action)
                        .unwrap_or("Use the main window for this shortcut with arguments."),
                );
            }
            return true;
        }
        // Neither call can open these fields across hosts. Sending a default key could run a different binding.
        if direct
            && found.args.is_none()
            && let Some(notice) = self.remote_browser_hint(block, action)
        {
            self.shortcut_notice(notice);
            return true;
        }
        if held && self.block_calls.repeats(action, block) {
            return true;
        }
        let call = BlockCall { target, action: action.to_owned(), found };
        if !direct {
            // A direct call on another host must not let typing pass this local action.
            self.note_server_action_key();
            self.submit_named_action(call, args);
        } else if surface == Presenter::Main
            && self.block_calls.running.is_some()
            && self.pending_pane_focus().is_some()
        {
            // Typing after the click would reach the pane before this call opened its field.
            self.reject_refreshing_input(cx);
            return true;
        } else if self.block_calls.waiting.len() < MAX_WAITING {
            self.note_server_action_key();
            self.block_calls.waiting.push_back(call);
            self.submit_block_calls();
        } else {
            return true;
        }
        self.surface.repeat_block = Some(block.to_owned());
        true
    }

    /// Refuses an action of the pane's own type that could hold back typing or reach an unseen pane. False when Rex's list lacks it.
    pub(super) fn refuse_block_action(&mut self, action: &str, block: &str, cx: &mut Context<Self>) -> bool {
        if !self.client_action_holds_typing(block) && !self.displayed.focus_is_unseen() {
            return false;
        }
        let Some(creator) = self.own_creator(action, block) else { return false };
        if self.fresh_creator_list().is_some_and(|list| block_actions::for_key(list, creator, action).is_none()) {
            return false;
        }
        self.reject_refreshing_input(cx);
        true
    }

    /// Whether this connection, and not only an earlier one of the same client, is attached to the session.
    pub(super) fn has_current_attachment(&self) -> bool {
        self.forward_connection() == Some(self.last_direct_epoch())
    }

    /// Whether typing waits until a `client.action` on this pane ends. Without a current connection nobody knows.
    fn client_action_holds_typing(&self, block: &str) -> bool {
        // For a pane that another host runs, Rex still answers only when the action ends.
        self.current_control_revision() < Some(ANSWERS_AT_FIELD)
            || self.snapshot().block(block).is_some_and(|pane| pane.host().is_some())
    }

    fn remote_browser_hint(&self, block: &str, action: &str) -> Option<&'static str> {
        let pane = self.snapshot().block(block)?;
        if pane.host().is_none() || pane.flavor() != Some(crate::block_view::FILE_BROWSER) {
            return None;
        }
        match action {
            "com.superlogical.fs.rename" => {
                Some("Rename on another host: use the file browser’s rename key (default: r).")
            }
            "com.superlogical.fs.filter" => {
                Some("Filter This Folder on another host: use the file browser’s filter key (default: /).")
            }
            _ => None,
        }
    }

    fn own_creator(&self, action: &str, block: &str) -> Option<&str> {
        let creator = self.snapshot().block(block)?.creator()?;
        action.strip_prefix(creator)?.starts_with('.').then_some(creator)
    }

    fn fresh_creator_list(&self) -> Option<&Value> {
        self.creators.fresh_list(self.forward_connection()?)
    }

    /// Shows why Rex refused a `client.action`, in the words of a direct call if a block type owns the action.
    pub(in crate::workspace) fn show_refused_action(&mut self, action: &str, error: &anyhow::Error) {
        let owned = self.fresh_creator_list().and_then(|list| {
            let creators = list["creators"].as_array()?;
            creators.iter().find_map(|row| block_actions::for_key(list, row["name"].as_str()?, action))
        });
        let text = owned.and_then(|found| refusal(found.title.as_deref(), error));
        self.toast(text.unwrap_or_else(|| format!("{error:#}")), true);
    }

    fn admits_block_call(&mut self, target: &SurfaceTarget) -> bool {
        if target.quick_tab.is_some() {
            return target.admits_binding(self, None);
        }
        target.is_current(self) && !self.refuse_below_directional_floor(target.surface_key(), KEYS_NOT_SENT)
    }

    fn submit_block_calls(&mut self) {
        while self.block_calls.running.is_none()
            && let Some(call) = self.block_calls.waiting.pop_front()
        {
            if self.admits_block_call(&call.target) {
                self.submit_block_call(call);
            }
        }
    }

    fn submit_named_action(&mut self, BlockCall { target, action, found }: BlockCall, args: Option<&Value>) {
        let Some(ctl) = self.installed_control() else { return };
        let mut payload =
            json!({"session_id": target.session, "block_id": target.block, "action": action, "origin": "key"});
        if let Some(args) = args {
            payload["args"] = args.clone();
        }
        let messages = self.msg_tx.clone();
        let answer = ctl.request_on_connection(target.connection, "client.action", payload);
        let answer = self.rt.spawn(async move {
            if let Err(error) = answer.await
                && let Some(text) = refusal(found.title.as_deref(), &error)
            {
                let _ = messages.send(Msg::Status(text));
            }
        });
        self.block_calls.named = Some((action, target.block, answer));
    }

    fn submit_block_call(&mut self, BlockCall { target, found, .. }: BlockCall) {
        let Some(ctl) = self.installed_control() else { return };
        let messages = self.msg_tx.clone();
        let mut payload = json!({"session_id": target.session, "block_id": target.block, "method": found.method});
        if let Some(args) = found.args {
            payload["args"] = args;
        }
        let answer = ctl.request_on_connection(target.connection, "block.method", payload);
        let held_until = Instant::now() + HOLDS_NEXT;
        let link = (self.incarnation(), target.connection);
        self.block_calls.running = Some(link);
        self.rt.spawn(async move {
            tokio::pin!(answer);
            let early = timeout_at(held_until, &mut answer).await;
            let _ = messages.send(Msg::SubmitSurface(Box::new(move |ws| {
                // A call on an earlier connection holds nothing back.
                if ws.block_calls.running.take_if(|running| *running == link).is_some() {
                    ws.submit_block_calls();
                }
            })));
            let result = match early {
                Ok(result) => result,
                Err(_) => answer.await,
            };
            if let Err(error) = result
                && let Some(text) = refusal(found.title.as_deref(), &error)
            {
                let _ = messages.send(Msg::Status(text));
            }
        });
    }
}

/// What to say when Rex refuses a block action. A field can stay open past the deadline, so no answer isn't a refusal.
fn refusal(title: Option<&str>, error: &anyhow::Error) -> Option<String> {
    if control::is_outcome_unknown(error) {
        return None;
    }
    if control::rpc_error_kind(error) == Some(RpcKind::TimedOut) {
        return Some(TIMED_OUT.to_owned());
    }
    let reason = match control::rpc_error(error) {
        // Rex can repeat the code at the start of its message.
        Some((code, message)) => {
            message.strip_prefix(code).and_then(|rest| rest.strip_prefix(": ")).unwrap_or(message).to_owned()
        }
        None => format!("{error:#}"),
    };
    match title {
        // Some reasons already begin with the title.
        Some(title) if !reason.starts_with(title) => Some(format!("{title}: {reason}")),
        _ => Some(reason),
    }
}

#[cfg(test)]
mod tests;
