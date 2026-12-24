//! The window's shared `block_creator.list`, which several features read.

use gpui_kit::Context;
use rex_core::{refresh::CreatorFetch, session, tunnel};
use serde_json::{Value, json};

use super::{Msg, Workspace};

impl Workspace {
    /// Records the window's connection and re-reads a list it held before a reconnect.
    pub(crate) fn observe_creators(&mut self) {
        let (connection, revision) = (self.accepted_epoch(), self.current_control_revision());
        let Some(revision) = revision else { return };
        if !self.current_control(connection) || self.installed_control().is_none() {
            return;
        }
        if let Some(fetch) = self.creators.observe_connection(connection, revision) {
            self.launch_creator_fetch(fetch);
        }
    }

    /// Requests the shared creator list when the current connection has no fresh one.
    pub(crate) fn ensure_creator_list(&mut self) {
        let (connection, revision) = (self.accepted_epoch(), self.current_control_revision());
        let Some(revision) = revision else { return };
        if !self.current_control(connection) || self.installed_control().is_none() {
            return;
        }
        if let Some(fetch) = self.creators.ensure_fetch(connection, revision) {
            self.launch_creator_fetch(fetch);
        }
    }

    pub(crate) fn on_creators_reply(
        &mut self,
        connection: u64,
        fetch: CreatorFetch,
        seq: Option<u64>,
        value: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        if !self.current_control(connection) && fetch.connection == connection {
            // A reply after the connection stopped being current cannot apply.
            self.creators.abandon(fetch);
            self.clear_creator_probe(fetch.connection);
            return;
        }
        let failed = value.is_none();
        let finished = self.creators.finish(fetch, seq, value.ok_or(()));
        if finished.applied {
            self.apply_creator_list(fetch.connection, cx);
        } else if failed {
            self.clear_creator_probe(fetch.connection);
        }
        if let Some(follow_up) = finished.follow_up {
            self.launch_creator_fetch(follow_up);
        }
    }

    pub(crate) fn apply_creator_list(&mut self, connection: u64, cx: &mut Context<Self>) {
        let Some(list) = self.creators.applied_list(connection).cloned() else { return };
        self.note_transfer_creator(connection, &list);
        let (shell, incarnation) = (tunnel::lists_flavor(&list, session::SHELL_FLAVOR), self.incarnation());
        if let Some(cache) = &mut self.pane_drop_methods
            && cache.matches(incarnation, connection)
        {
            cache.set_shell(shell);
        }
        self.redraw_entered_stage(cx);
    }

    pub(crate) fn launch_creator_fetch(&mut self, fetch: CreatorFetch) {
        let Some(ctl) = self.installed_control().cloned() else {
            self.creators.abandon(fetch);
            self.clear_creator_probe(fetch.connection);
            return;
        };
        let (client, incarnation, tx) = (ctl.client_id.clone(), self.incarnation(), self.msg_tx.clone());
        self.rt.spawn(async move {
            let (value, seq) = match ctl.call_seq_on_connection(fetch.connection, "block_creator.list", json!({})).await
            {
                Ok((value, seq)) => (Some(value), Some(seq)),
                Err(_) => (None, None),
            };
            let _ = tx.send(Msg::Creators { client, incarnation, connection: fetch.connection, fetch, seq, value });
        });
    }

    pub(crate) fn on_block_creators_changed(&mut self, seq: u64, ev: &Value, connection: u64) {
        let Some(revision) = self.current_control_revision() else { return };
        let Some(generation) = ev["payload"]["generation"].as_u64() else { return };
        if let Some(fetch) = self.creators.note_block_creators_changed(connection, revision, generation, Some(seq)) {
            self.launch_creator_fetch(fetch);
        }
    }

    pub(crate) fn on_creator_changed(&mut self, seq: u64, connection: u64) {
        let Some(revision) = self.current_control_revision() else { return };
        if let Some(fetch) = self.creators.note_creator_changed(connection, revision, Some(seq)) {
            self.launch_creator_fetch(fetch);
        }
    }
}
