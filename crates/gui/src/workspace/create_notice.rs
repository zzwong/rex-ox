use rex_core::{
    control,
    session::{
        self,
        create::{Create, CreateSession, NewBlock, NewLayer, NewSplit, NewWindow, unconfirmed_create_method},
    },
};

use super::{Link, Toast, Workspace};

#[cfg(test)]
mod tests;

pub(super) fn block_create_unconfirmed(error: &anyhow::Error) -> bool {
    unconfirmed_create_method(error) == Some(NewBlock::METHOD)
}

// A lost link create can leave an unused detached block behind. It does
// nothing on its own, and retrying makes a fresh one.
const LINK: &str = "Rex didn't confirm the link, so it didn't open. You can try again.";

pub(crate) enum CreatedThing {
    Session,
    Tab,
    Pane,
    PortForward,
    LinkBlock,
}

impl CreatedThing {
    pub(super) fn for_method(method: &str) -> Option<Self> {
        match method {
            CreateSession::METHOD => Some(Self::Session),
            NewWindow::METHOD => Some(Self::Tab),
            NewSplit::METHOD | NewLayer::METHOD => Some(Self::Pane),
            _ => None,
        }
    }

    pub(crate) fn unconfirmed(self, error: &anyhow::Error) -> String {
        let (thing, place) = match self {
            Self::Session => ("session", "the sidebar"),
            Self::Tab => ("tab", "the sidebar"),
            Self::Pane => ("pane", "the tab"),
            Self::LinkBlock => return LINK.into(),
            Self::PortForward => return "Port forward not started. Rex didn't confirm it, so nothing is listening on this computer. You can try again.".into(),
        };
        let prefix = if control::is_outcome_unknown(error) && !control::is_unanswered(error) {
            format!("The connection dropped before Rex confirmed the new {thing}.")
        } else {
            format!("Rex did not confirm the new {thing}.")
        };
        format!("{prefix} It may have been created, so check {place} before trying again.")
    }
}

impl Workspace {
    pub(crate) fn notice_unconfirmed_create(&mut self, control_id: u64, text: String) {
        if control_id != self.incarnation() || self.installed_control().is_none() {
            return;
        }
        self.pending_create_notices.push(text);
        // A reconnecting workspace may be offline longer than a toast lives.
        // A permanently closed connection will not deliver Back at all.
        if self.current_control(self.accepted_epoch()) || matches!(self.status(), Link::Failed(_)) {
            self.show_pending_create_notices();
        }
    }

    pub(super) fn notice_unconfirmed_create_now(&mut self, control_id: u64, text: String) {
        // A remote host can keep reconnecting without ever delivering Back or Gone.
        if control_id == self.incarnation() && self.installed_control().is_some() {
            self.toast_unconfirmed_create(text);
        }
    }

    pub(super) fn show_pending_create_notices(&mut self) {
        if !self.pending_create_notices.is_empty() {
            let text = std::mem::take(&mut self.pending_create_notices).join("\n");
            self.toast_unconfirmed_create(text);
        }
    }

    pub(super) fn toast_unconfirmed_create(&mut self, text: String) {
        self.toast = Some(Toast { wrap: true, ..Toast::message(text, true) });
    }

    pub(super) fn notice_session_create_unconfirmed(&mut self, control_id: u64, text: String) {
        if rex_core::server::is_local(self.endpoint()) {
            self.notice_unconfirmed_create(control_id, text);
        } else {
            self.notice_unconfirmed_create_now(control_id, text);
        }
    }
}

pub(crate) fn shell_creation_error(method: &str, has_command: bool, error: anyhow::Error) -> anyhow::Error {
    if session::create::is_create_unconfirmed(&error) {
        anyhow::anyhow!("{method}: Could not confirm creation of the terminal (outcome unknown)")
    } else if has_command && control::creation_refusal_message(&error).is_none() {
        // Untyped errors can include the rejected arguments in their message.
        anyhow::anyhow!("{method}: Could not create the terminal")
    } else {
        error.context(method.to_owned())
    }
}

/// Keep server text at the display boundary, not in the printable error chain.
pub(crate) fn creation_error_toast(error: &anyhow::Error) -> String {
    control::creation_refusal_message(error)
        .filter(|message| !message.trim().is_empty())
        .map_or_else(|| format!("{error:#}"), str::to_owned)
}
