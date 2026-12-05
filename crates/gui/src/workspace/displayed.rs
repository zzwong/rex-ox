//! What the window shows and the last direct evidence for that attachment.
//! Neither the picture nor its admission floor grants a lease or selects a destination.

use rex_core::{
    session,
    view::{Announced, SessionView},
};
use serde_json::Value;
use tokio::sync::watch;

use crate::{attachments::ShownLease, sidebar::SidebarState};

pub(super) struct Displayed {
    session_id: String,
    attachment_connection: u64,
    view: Value,
    revision: u64,
    view_revisions: Announced,
    paste_view: watch::Sender<u64>,
    destroyed: bool,
    // Inventory may omit the row by the time a probe confirms destruction.
    shown_at: usize,
    // The reply is also scoped to the accepted control; the root checks that socket.
    probing: Option<String>,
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
            destroyed: false,
            shown_at: 0,
            probing: None,
        }
    }
}

/// Bootstrap proves the attachment before starting probes, but shows it only after them.
#[must_use]
pub(super) struct BootstrapDisplay(String);

/// A landing clears destruction before the root retires outgoing input and view progress.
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

pub(super) enum ShownInventory {
    Missing,
    Listed,
    ListedAfterDestroy,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecoveredDisplay {
    Unconfirmed,
    Attached,
    Restored,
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
        self.destroyed = false;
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

    pub(super) fn was_destroyed(&self) -> bool {
        self.destroyed
    }

    pub(super) fn mark_destroyed(&mut self, session: &str) -> bool {
        if self.shown_id() != session {
            return false;
        }
        self.destroyed = true;
        true
    }

    pub(super) fn observe_inventory(&mut self, sessions: &session::SessionList) -> ShownInventory {
        let Some(at) = sessions.position(self.shown_id()) else { return ShownInventory::Missing };
        self.shown_at = at;
        if self.destroyed && sessions.is_loaded() {
            self.probing = None;
            ShownInventory::ListedAfterDestroy
        } else {
            ShownInventory::Listed
        }
    }

    pub(super) fn successor<'a>(&self, sessions: &'a session::SessionList) -> Option<&'a str> {
        sessions.successor(self.shown_at).map(|entry| entry.id.as_str())
    }

    pub(super) fn begin_missing_probe(&mut self, sessions: &session::SessionList, switching: bool) -> Option<String> {
        if !sessions.lost(self.shown_id(), switching) || self.probing.as_deref() == Some(self.shown_id()) {
            return None;
        }
        let session = self.shown_id().to_owned();
        self.probing = Some(session.clone());
        Some(session)
    }

    /// A matching reply retires its probe, but can only disprove an attachment still shown.
    /// `Some` requests a handover; its flag tells the root whether to retire old UI interactions.
    pub(super) fn resolve_missing_probe(
        &mut self,
        session: &str,
        current: bool,
        gone: bool,
        switching: bool,
    ) -> Option<bool> {
        if !current || self.probing.as_deref() != Some(session) {
            return None;
        }
        self.probing = None;
        if !gone || switching || session != self.shown_id() {
            return None;
        }
        Some(!std::mem::replace(&mut self.destroyed, true))
    }

    pub(super) fn retire_probe_on_back(&mut self) {
        self.probing = None;
    }

    pub(super) fn begin_same_id_attach(&mut self, session: &str) -> bool {
        if self.shown_id() != session {
            return false;
        }
        self.probing = None;
        self.destroyed
    }

    /// The root has already matched the recovery reply to control, shown ID and switch state.
    /// A successful read alone cannot revive a destroyed display; a live display can still paint it.
    pub(super) fn recover_current(
        &mut self,
        connection: u64,
        restoring: bool,
        lease: ShownLease,
        view_ok: bool,
    ) -> Option<RecoveredDisplay> {
        let attached = lease == ShownLease::Confirmed;
        if self.destroyed {
            if !(restoring && attached && view_ok) {
                return None;
            }
            self.destroyed = false;
            self.probing = None;
            self.confirm_direct(connection);
            return Some(RecoveredDisplay::Restored);
        }
        if attached {
            self.confirm_direct(connection);
            Some(RecoveredDisplay::Attached)
        } else {
            Some(RecoveredDisplay::Unconfirmed)
        }
    }

    pub(super) fn begin_switch(&mut self, destination: String) -> SwitchDisplay {
        self.destroyed = false;
        SwitchDisplay(destination)
    }

    pub(super) fn rebind_switch_progress(&mut self, landing: &SwitchDisplay) {
        if self.session_id != landing.0 {
            self.paste_view = watch::Sender::new(0);
        }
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
