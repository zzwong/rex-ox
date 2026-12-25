use rex_core::{fs_transfer::MIN_REVISION, tunnel};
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

    pub(in crate::workspace) fn clear_creator_probe(&mut self, connection: u64) {
        if self.file_transfer.probing == Some(connection) {
            self.file_transfer.probing = None;
        }
    }

    pub(in crate::workspace) fn note_transfer_creator(&mut self, connection: u64, list: &Value) {
        let creator = if tunnel::lists_flavor(list, fs_transfer::FLAVOR) {
            CreatorState::Offered
        } else if tunnel::lists_flavor_unavailable(list, fs_transfer::FLAVOR) {
            CreatorState::Unavailable
        } else {
            CreatorState::Missing
        };
        self.file_transfer.creator = Some((connection, creator));
        self.clear_creator_probe(connection);
    }
}

#[cfg(test)]
mod tests;
