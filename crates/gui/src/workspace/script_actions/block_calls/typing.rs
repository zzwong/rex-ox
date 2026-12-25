//! A pane action can open its editor on either side of the action reply.

use std::time::Instant;

use rex_core::{
    input::{DeferredPaneKey, KeyHold, PhysicalKey},
    keys::RexKey,
    prompt::Prompt,
};

use super::{Arc, BlockCall, Value, Workspace};

pub(super) struct Pending {
    connection: u64,
    session: String,
    block: String,
    action: String,
    ticket: Arc<()>,
    submitted: Instant,
    waiting: Option<(BlockCall, Option<Value>)>,
    keys: Vec<(RexKey, DeferredPaneKey)>,
}

impl Pending {
    pub(super) fn repeats(&self, action: &str, block: &str) -> bool {
        self.action == action && self.block == block
    }

    fn owns(&self, connection: u64, session: &str, block: &str) -> bool {
        self.connection == connection && self.session == session && self.block == block
    }
}

impl Workspace {
    pub(super) fn queue_pane_action(&mut self, call: BlockCall, args: Option<&Value>) {
        let target = &call.target;
        let busy = self.block_calls.typing.iter().any(|p| p.owns(target.connection, &target.session, &target.block));
        self.block_calls.typing.push_back(Pending {
            connection: target.connection,
            session: target.session.clone(),
            block: target.block.clone(),
            action: call.action.clone(),
            ticket: Arc::new(()),
            submitted: Instant::now(),
            waiting: Some((call, args.cloned())),
            keys: Vec::new(),
        });
        if !busy {
            self.start_pane_action(self.block_calls.typing.len() - 1);
        }
    }

    fn start_pane_action(&mut self, index: usize) {
        let pending = &mut self.block_calls.typing[index];
        let Some((call, args)) = pending.waiting.take() else { return };
        pending.submitted = Instant::now();
        let ticket = pending.ticket.clone();
        self.submit_named_action(call, args.as_ref(), Some(ticket));
    }

    pub(in crate::workspace) fn hold_action_key(
        &mut self,
        block: &str,
        key: &RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) -> Option<Option<KeyHold>> {
        if self.block_calls.typing.is_empty() || !prefix.is_empty() {
            return None;
        }
        let input = self.input.as_ref()?;
        let connection = self.accepted_epoch();
        let session = self.shown_id();
        let index = self.block_calls.typing.iter().rposition(|p| p.owns(connection, session, block))?;
        let physical = physical.map(|mut p| {
            p.pair_release &= key.action == "press" && self.reports_key_releases(block);
            p
        });
        let (reserved, hold) = input.defer_pane_key(connection, session, block, key.to_json(), prefix, physical);
        self.block_calls.typing[index].keys.push((key.clone(), reserved));
        self.note_pane_key();
        Some(hold)
    }

    pub(in crate::workspace) fn take_action_keys(
        &mut self,
        connection: u64,
        prompt: &Prompt,
        received: Instant,
    ) -> Option<(Vec<RexKey>, Arc<()>)> {
        let pane = prompt.pane.as_ref()?;
        let action = prompt.action.as_deref()?;
        let pending = self.block_calls.typing.iter_mut().find(|p| {
            p.waiting.is_none()
                && p.submitted <= received
                && p.owns(connection, &pane.session, &pane.block)
                && p.action == action
        })?;
        let ends = |key: &RexKey| matches!(key.key.as_str(), "escape" | "enter" | "numpad_enter");
        // A held Enter or Esc belongs to the editor through its last repeat.
        let mut closed = false;
        let count = pending
            .keys
            .iter()
            .position(|(key, _)| {
                if closed {
                    return key.action != "repeat" || !ends(key);
                }
                closed = ends(key) && key.action == "press";
                false
            })
            .unwrap_or(pending.keys.len());
        let edits = pending
            .keys
            .drain(..count)
            .map(|(key, _)| key)
            .filter(|key| !ends(key) || key.action != "repeat")
            .collect();
        Some((edits, pending.ticket.clone()))
    }

    pub(in crate::workspace) fn finish_pane_action(&mut self, ticket: &Arc<()>) {
        let Some(index) = self.block_calls.typing.iter().position(|p| Arc::ptr_eq(ticket, &p.ticket)) else { return };
        let pending = self.block_calls.typing.remove(index).unwrap();
        for (_, reserved) in pending.keys {
            reserved.send();
        }
        if let Some(next) =
            self.block_calls.typing.iter().position(|p| p.owns(pending.connection, &pending.session, &pending.block))
        {
            self.start_pane_action(next);
        }
    }

    pub(in crate::workspace) fn discard_action_keys(&mut self) {
        if let Some(pending) = self.block_calls.typing.iter().find(|p| !p.keys.is_empty()) {
            if let Some(input) = &self.input {
                input.note_waiting_discarded(pending.connection);
            }
            self.toast(rex_core::input::CONNECTION_LOST, true);
        }
        self.block_calls.typing.clear();
    }
}
