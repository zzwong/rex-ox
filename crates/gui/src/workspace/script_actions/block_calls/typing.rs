//! A pane action can open its editor on either side of the action reply.

use std::time::Instant;

use rex_core::{
    input::{DeferredPaneKey, PhysicalKey},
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
    ) -> bool {
        if self.block_calls.typing.is_empty() || !prefix.is_empty() {
            return false;
        }
        let Some(input) = &self.input else { return false };
        let connection = self.accepted_epoch();
        let session = self.shown_id();
        let Some(index) = self.block_calls.typing.iter().rposition(|p| p.owns(connection, session, block)) else {
            return false;
        };
        let physical = physical.map(|mut p| {
            p.pair_release &= key.action == "press" && self.reports_key_releases(block);
            p
        });
        let (reserved, hold) = input.defer_pane_key(connection, session, block, key.to_json(), prefix, physical);
        if let Some((hold, physical)) = hold.zip(physical) {
            self.hold_terminal_key(physical.code, key.clone(), hold);
        }
        self.block_calls.typing[index].keys.push((key.clone(), reserved));
        self.note_pane_key();
        true
    }

    pub(super) fn finish_pane_action(&mut self, ticket: &Arc<()>) {
        if let Some(index) = self.block_calls.typing.iter().position(|p| Arc::ptr_eq(ticket, &p.ticket)) {
            self.resolve_action_keys(index, false);
        }
    }

    pub(in crate::workspace) fn take_action_keys(
        &mut self,
        connection: u64,
        prompt: &Prompt,
        received: Instant,
    ) -> Option<Vec<RexKey>> {
        let pane = prompt.pane.as_ref()?;
        let action = prompt.action.as_deref()?;
        let index = self.block_calls.typing.iter().position(|p| {
            p.waiting.is_none()
                && p.submitted <= received
                && p.owns(connection, &pane.session, &pane.block)
                && p.action == action
        })?;
        Some(self.resolve_action_keys(index, true))
    }

    fn resolve_action_keys(&mut self, index: usize, mut editing: bool) -> Vec<RexKey> {
        let pending = self.block_calls.typing.remove(index).unwrap();
        let mut edits = Vec::new();
        for (key, reserved) in pending.keys {
            if editing {
                if matches!(key.key.as_str(), "escape" | "enter" | "numpad_enter") {
                    if key.action == "repeat" {
                        continue;
                    }
                    editing = false;
                }
                edits.push(key);
            } else {
                reserved.send();
            }
        }
        if let Some(next) =
            self.block_calls.typing.iter().position(|p| p.owns(pending.connection, &pending.session, &pending.block))
        {
            self.start_pane_action(next);
        }
        edits
    }

    pub(in crate::workspace) fn discard_action_keys(&mut self) {
        for pending in self.block_calls.typing.drain(..) {
            if !pending.keys.is_empty()
                && let Some(input) = &self.input
            {
                input.note_waiting_discarded(pending.connection);
            }
        }
    }
}
