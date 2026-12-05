//! What the window shows and the last direct evidence for that attachment.
//! Neither the picture nor its admission floor grants a lease or selects a destination.

use rex_core::{
    session,
    view::{Announced, SessionView},
};
use serde_json::Value;
use tokio::sync::watch;

use crate::sidebar::SidebarState;

pub(super) struct Displayed {
    session_id: String,
    attachment_connection: u64,
    view: Value,
    revision: u64,
    view_revisions: Announced,
    paste_view: watch::Sender<u64>,
}

impl Default for Displayed {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            attachment_connection: 0,
            view: Value::Null,
            revision: 0,
            view_revisions: Announced::default(),
            paste_view: watch::Sender::new(0),
        }
    }
}

/// Bootstrap proves the attachment before starting probes, but shows it only after them.
#[must_use]
pub(super) struct BootstrapDisplay(String);

/// Progress is rebound before the switch publishes the shown ID.
#[must_use]
pub(super) struct SwitchDisplay(String);

/// The outgoing sidebar refresh sees the new ID before direct evidence is published.
#[must_use]
pub(super) struct ShownSwitch(());

/// Admission and installation happen on the same GUI turn, with effects on either side.
pub(super) struct AdmittedView(Value);

impl AdmittedView {
    pub(super) fn snapshot(&self) -> SessionView<'_> {
        SessionView::of(&self.0)
    }
}

impl Displayed {
    pub(super) fn shown_id(&self) -> &str {
        &self.session_id
    }

    pub(super) fn last_direct_epoch(&self) -> u64 {
        self.attachment_connection
    }

    pub(super) fn snapshot(&self) -> SessionView<'_> {
        SessionView::of(&self.view)
    }

    pub(super) fn view_floor(&self) -> u64 {
        self.revision
    }

    pub(super) fn announcements(&self) -> &Announced {
        &self.view_revisions
    }

    pub(super) fn view_progress(&self) -> watch::Receiver<u64> {
        self.paste_view.subscribe()
    }

    pub(super) fn begin_bootstrap(&mut self, session: String, connection: u64) -> BootstrapDisplay {
        self.attachment_connection = connection;
        BootstrapDisplay(session)
    }

    pub(super) fn finish_bootstrap(&mut self, landing: BootstrapDisplay, prepare_view: impl FnOnce()) {
        self.session_id = landing.0;
        prepare_view();
        self.paste_view = watch::Sender::new(0);
        self.revision = 0;
    }

    pub(super) fn on_accepted_back(&mut self, continuous: bool) {
        self.paste_view = watch::Sender::new(if continuous { self.revision } else { 0 });
    }

    pub(super) fn reset_fresh_client_admission(&mut self) {
        self.revision = 0;
        self.view_revisions = Announced::default();
    }

    /// Record direct evidence already matched to the shown session and current control.
    pub(super) fn confirm_direct(&mut self, connection: u64) {
        self.attachment_connection = connection;
    }

    pub(super) fn announce(&mut self, session: &str, revision: u64) {
        self.view_revisions.note(session, revision);
    }

    pub(super) fn forget_announcements(&mut self, session: &str) {
        self.view_revisions.forget(session);
    }

    pub(super) fn begin_switch(&mut self, destination: String) -> SwitchDisplay {
        if self.session_id != destination {
            self.paste_view = watch::Sender::new(0);
        }
        SwitchDisplay(destination)
    }

    pub(super) fn show_switch(&mut self, landing: SwitchDisplay) -> ShownSwitch {
        self.session_id = landing.0;
        ShownSwitch(())
    }

    pub(super) fn confirm_switch(&mut self, _: ShownSwitch, connection: u64) {
        self.attachment_connection = connection;
    }

    pub(super) fn reset_switch_admission(&mut self) {
        self.revision = 0;
    }

    pub(super) fn admit(&self, incoming: Value, sidebar: &SidebarState) -> Option<AdmittedView> {
        let incoming = session::unwrap_view(incoming);
        let view = SessionView::of(&incoming);
        (view.supersedes(self.shown_id(), self.view_floor())
            && !sidebar.older_than_tab_transfer(self.shown_id(), view.revision()))
        .then_some(AdmittedView(incoming))
    }

    pub(super) fn install(&mut self, admitted: AdmittedView, before_snapshot: impl FnOnce(&str)) {
        self.revision = admitted.snapshot().revision();
        self.paste_view.send_replace(self.revision);
        before_snapshot(self.shown_id());
        self.view = admitted.0;
    }
}

#[cfg(test)]
mod tests;
