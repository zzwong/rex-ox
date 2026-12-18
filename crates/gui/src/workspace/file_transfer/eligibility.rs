use rex_core::{fs_transfer::MIN_REVISION, session, tunnel};
use serde_json::Value;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    Disconnected,
    RequiresRevision,
    NoCreator,
    CreatorDown,
    NoSession,
    NoPane,
    LocalPane,
}

impl Unavailable {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Disconnected => "Not connected to Rex",
            Self::RequiresRevision => "Requires Rex API r23 or later",
            Self::NoCreator => "This Rex server doesn't offer file copying",
            Self::CreatorDown => "File copying isn't available on this Rex server right now.",
            Self::NoSession => "No session is attached",
            Self::NoPane => "Needs a terminal pane",
            Self::LocalPane => "Needs a remote terminal pane",
        }
    }

    /// The reason in the few words a menu row has room for at its far end.
    pub(crate) fn brief(self) -> &'static str {
        match self {
            Self::Disconnected => "Not connected",
            Self::RequiresRevision => "Needs API r23",
            Self::NoCreator => "Not on this server",
            Self::CreatorDown => "Not available right now",
            Self::NoSession => "No session",
            Self::NoPane => "Not a terminal",
            Self::LocalPane => "Local pane",
        }
    }
}

/// The server's answer about the fs block, once asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreatorState {
    Offered,
    Missing,
    Unavailable,
}

/// What decides whether a transfer can start from a pane.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts {
    /// The revision the live control connection negotiated, if there is one.
    pub revision: Option<u64>,
    /// What the server said about the fs block, once it has been asked.
    pub creator: Option<CreatorState>,
    /// The window shows a session it is attached to, and isn't leaving it.
    pub attached: bool,
    /// The pane is a terminal of that session.
    pub terminal: bool,
    /// The pane is not on This Computer's server.
    pub remote: bool,
}

pub(crate) fn availability(f: Facts) -> Result<(), Unavailable> {
    let revision = f.revision.ok_or(Unavailable::Disconnected)?;
    if revision < MIN_REVISION {
        return Err(Unavailable::RequiresRevision);
    }
    match f.creator {
        Some(CreatorState::Missing) => return Err(Unavailable::NoCreator),
        Some(CreatorState::Unavailable) => return Err(Unavailable::CreatorDown),
        Some(CreatorState::Offered) | None => {}
    }
    if !f.attached {
        return Err(Unavailable::NoSession);
    }
    if !f.terminal {
        return Err(Unavailable::NoPane);
    }
    Ok(())
}

pub(super) fn folder_drop_availability(f: Facts) -> Result<(), Unavailable> {
    availability(f)?;
    if !f.remote {
        return Err(Unavailable::LocalPane);
    }
    Ok(())
}

impl Workspace {
    /// Why the palette and pane menu cannot offer a transfer from `block`.
    pub(crate) fn transfer_unavailable(&self, block: Option<&str>) -> Option<Unavailable> {
        let terminal =
            block.and_then(|b| self.snapshot().block(b)).and_then(|b| b.creator()) == Some("com.superlogical.terminal");
        availability(self.transfer_facts(terminal)).err()
    }

    pub(super) fn transfer_facts(&self, terminal: bool) -> Facts {
        let connection = self.accepted_epoch();
        Facts {
            revision: self.current_control_revision(),
            creator: self.file_transfer.creator.filter(|(asked, _)| *asked == connection).map(|(_, state)| state),
            attached: !self.shown_id().is_empty() && !self.is_switching() && self.switches.host.is_none(),
            terminal,
            remote: !server::same_server(self.endpoint(), &self.local_server),
        }
    }

    /// Asks the server whether it offers the fs block, once per connection,
    /// so the palette's rows and the pane's menu can say when it doesn't.
    /// The answer comes from the window's shared creator list.
    pub(crate) fn probe_transfer_support(&mut self, cx: &mut Context<Self>) {
        let connection = self.accepted_epoch();
        if self.current_control_revision().is_none_or(|r| r < MIN_REVISION)
            || self.installed_control().is_none_or(|_| !self.current_control(connection))
            || self.file_transfer.creator.is_some_and(|(asked, _)| asked == connection)
        {
            return;
        }
        if self.creators.applied_list(connection).is_some() {
            self.apply_creator_list(connection, cx);
            return;
        }
        if self.file_transfer.probing == Some(connection) {
            return;
        }
        self.file_transfer.probing = Some(connection);
        self.ensure_creator_list();
    }

    /// Notes the connection the window is using and re-reads a creator list
    /// it held before a reconnect.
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

    /// Requests the shared creator list when the current connection has no
    /// fresh one.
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
        fetch: rex_core::refresh::CreatorFetch,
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

    fn clear_creator_probe(&mut self, connection: u64) {
        if self.file_transfer.probing == Some(connection) {
            self.file_transfer.probing = None;
        }
    }

    pub(crate) fn apply_creator_list(&mut self, connection: u64, cx: &mut Context<Self>) {
        let Some(list) = self.creators.applied_list(connection).cloned() else { return };
        let creator = if tunnel::lists_flavor(&list, fs_transfer::FLAVOR) {
            CreatorState::Offered
        } else if tunnel::lists_flavor_unavailable(&list, fs_transfer::FLAVOR) {
            CreatorState::Unavailable
        } else {
            CreatorState::Missing
        };
        self.file_transfer.creator = Some((connection, creator));
        self.clear_creator_probe(connection);
        let (shell, incarnation) = (tunnel::lists_flavor(&list, session::SHELL_FLAVOR), self.incarnation());
        if let Some(cache) = &mut self.pane_drop_methods
            && cache.matches(incarnation, connection)
        {
            cache.set_shell(shell);
        }
        self.redraw_entered_stage(cx);
    }

    pub(crate) fn launch_creator_fetch(&mut self, fetch: rex_core::refresh::CreatorFetch) {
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
            let _ = tx.send(super::super::Msg::Creators {
                client,
                incarnation,
                connection: fetch.connection,
                fetch,
                seq,
                value,
            });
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

#[cfg(test)]
mod tests;
