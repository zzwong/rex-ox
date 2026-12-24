//! Direct calls of a pane's own actions. They must not hold back the text typed after them.

use std::time::Duration;

use rex_core::{
    block_actions::{self, BlockAction},
    control::{self, RpcKind},
};
use serde_json::{Value, json};
use tokio::{
    sync::oneshot::{self, error::TryRecvError},
    time::timeout,
};

use super::super::{Msg, SurfaceKey, SurfaceTarget, Workspace, directional_hold::KEYS_NOT_SENT};

/// How long a call holds back the next one. A method that opens a text field doesn't answer until the field closes.
const HOLDS_NEXT: Duration = Duration::from_millis(250);

pub(in crate::workspace) const TIMED_OUT: &str = "Rex ran out of time. Check for changes before trying again.";

/// The newest call. Rex can run two `block.method` requests out of order, so each call waits for the one before it.
#[derive(Default)]
pub(in crate::workspace) struct BlockCalls(Option<LastCall>);

struct LastCall {
    link: (u64, u64),
    released: oneshot::Receiver<()>,
}

impl BlockCalls {
    /// Returns what this call waits for, if anything, and what releases the next one.
    fn join(&mut self, link: (u64, u64)) -> (Option<oneshot::Receiver<()>>, oneshot::Sender<()>) {
        let (release, released) = oneshot::channel();
        // A call on an earlier connection holds nothing back.
        let last = self.0.replace(LastCall { link, released }).filter(|last| last.link == link);
        let before = last
            .and_then(|mut last| matches!(last.released.try_recv(), Err(TryRecvError::Empty)).then_some(last.released));
        (before, release)
    }
}

/// An action to run on a pane, as the user asked for it.
pub(super) struct ActionCall {
    pub action: String,
    pub block: String,
    pub from_key: bool,
    /// The address to check again before sending from the Quick Terminal.
    pub target: Option<SurfaceTarget>,
}

impl ActionCall {
    pub fn client_action(&self, session: &str) -> Value {
        let origin = if self.from_key { "key" } else { "palette" };
        json!({"action": self.action, "origin": origin, "session_id": session, "block_id": self.block})
    }
}

impl Workspace {
    /// Runs an action of the pane's type through `block.method`. False leaves it to `client.action`.
    pub(super) fn call_block_action(&mut self, call: ActionCall) -> bool {
        let Some(connection) = self.forward_connection() else { return false };
        let Some(found) = self.find_block_action(&call) else { return false };
        if !self.admits_block_call(&call) {
            return true;
        }
        let link = (self.incarnation(), connection);
        let (before, release) = self.block_calls.join(link);
        let session = self.shown_id().to_owned();
        let Some(before) = before else {
            self.submit_block_call(connection, &session, &call, found, release);
            return true;
        };
        let messages = self.msg_tx.clone();
        self.rt.spawn(async move {
            let _ = before.await;
            let _ = messages.send(Msg::SubmitSurface(Box::new(move |ws| {
                if (ws.incarnation(), ws.forward_connection()) != (link.0, Some(connection))
                    || !ws.admits_block_call(&call)
                {
                    return;
                }
                match ws.find_block_action(&call) {
                    Some(found) => ws.submit_block_call(connection, &session, &call, found, release),
                    None => ws.queue_script_action(call.client_action(&session), call.target),
                }
            })));
        });
        true
    }

    fn find_block_action(&self, call: &ActionCall) -> Option<BlockAction> {
        let list = self.creators.fresh_list(self.forward_connection()?)?;
        let creator = self.snapshot().block(&call.block)?.creator()?;
        let find = if call.from_key { block_actions::for_key } else { block_actions::published };
        find(list, creator, &call.action)
    }

    fn admits_block_call(&mut self, call: &ActionCall) -> bool {
        match &call.target {
            Some(target) => target.admits_binding(self, None),
            None => !self.refuse_below_directional_floor(SurfaceKey::Main, KEYS_NOT_SENT),
        }
    }

    fn submit_block_call(
        &self,
        connection: u64,
        session: &str,
        call: &ActionCall,
        found: BlockAction,
        release: oneshot::Sender<()>,
    ) {
        let Some(ctl) = self.installed_control() else { return };
        let mut payload = json!({"session_id": session, "block_id": call.block, "method": found.method});
        if let Some(args) = found.args {
            payload["args"] = args;
        }
        let (answer, messages) = (ctl.request_on_connection(connection, "block.method", payload), self.msg_tx.clone());
        self.rt.spawn(async move {
            tokio::pin!(answer);
            let early = timeout(HOLDS_NEXT, &mut answer).await;
            drop(release);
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
    Some(title.map_or_else(|| reason.clone(), |title| format!("{title}: {reason}")))
}

#[cfg(test)]
mod tests;
