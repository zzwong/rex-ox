use rex_core::{fs_transfer::MIN_REVISION, tunnel};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    Disconnected,
    RequiresRevision,
    NoCreator,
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
            Self::NoSession => "No session",
            Self::NoPane => "Not a terminal",
            Self::LocalPane => "Local pane",
        }
    }
}

/// What decides whether a transfer can start from a pane.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts {
    /// The revision the live control connection negotiated, if there is one.
    pub revision: Option<u64>,
    /// Whether the server lists the fs block, once it has been asked.
    pub creator: Option<bool>,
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
    if f.creator == Some(false) {
        return Err(Unavailable::NoCreator);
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
            creator: self.file_transfer.creator.filter(|(asked, _)| *asked == connection).map(|(_, offered)| offered),
            attached: !self.shown_id().is_empty() && !self.is_switching() && self.switches.host.is_none(),
            terminal,
            remote: !server::same_server(self.endpoint(), &self.local_server),
        }
    }

    /// Asks the server whether it offers the fs block, once per connection,
    /// so the palette's rows and the pane's menu can say when it doesn't.
    pub(crate) fn probe_transfer_support(&mut self, cx: &mut Context<Self>) {
        let connection = self.accepted_epoch();
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(connection)) else { return };
        if self.current_control_revision().is_none_or(|r| r < MIN_REVISION)
            || self.file_transfer.creator.is_some_and(|(asked, _)| asked == connection)
            || self.file_transfer.probing == Some(connection)
        {
            return;
        }
        self.file_transfer.probing = Some(connection);
        let task = self.rt.spawn(async move {
            let creators = ctl.call_on_connection(connection, "block_creator.list", json!({})).await.ok()?;
            Some(tunnel::lists_flavor(&creators, fs_transfer::FLAVOR))
        });
        cx.spawn(async move |this, cx| {
            let offered = task.await.ok().flatten();
            let _ = this.update(cx, |ws, cx| {
                if ws.file_transfer.probing == Some(connection) {
                    ws.file_transfer.probing = None;
                }
                if let Some(offered) = offered {
                    ws.file_transfer.creator = Some((connection, offered));
                    ws.redraw_entered_stage(cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
