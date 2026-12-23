//! What the window shows and the last direct evidence for that attachment.
//! Neither the picture nor its admission floor grants a lease or selects a destination.
//! Back and switch landings carry proof between their steps so the root can order its effects
//! without resetting view admission on its own.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use rex_core::{
    session,
    view::{Announced, SessionView, refresh},
};
use serde_json::Value;
use tokio::sync::watch;

use super::{
    appearance::ThemeDelivery,
    control_state::{AcceptedBack, ControlState},
};
use crate::{
    attachments::{ShownCheck, ShownLease},
    sidebar::SidebarState,
};

pub(super) const REFRESH_NOTICE_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefreshPaint {
    Current,
    Waiting(Instant),
    Ready(Instant),
}

// A new view can arrive before the previous scene reaches the window.
pub(super) enum PaintedFocus {
    Visible(Option<String>),
    Local(Option<String>),
    Peer,
    Submitted { block: Option<String>, frame: Rc<()> },
}

impl PaintedFocus {
    pub(super) fn is_visible(&self, focus: Option<&str>) -> bool {
        matches!(self, Self::Visible(block) if block.as_deref() == focus)
    }

    pub(super) fn change(&mut self, arriving: Option<&str>, local: bool) -> bool {
        match self {
            Self::Visible(None) => return false,
            Self::Visible(block) | Self::Local(block) | Self::Submitted { block, .. }
                if block.as_deref() == arriving =>
            {
                return false;
            }
            _ if local => *self = Self::Local(arriving.map(str::to_owned)),
            _ => *self = Self::Peer,
        }
        true
    }

    pub(super) fn submit(&mut self, focus: Option<String>) -> Option<Rc<()>> {
        let needs_frame = match self {
            Self::Visible(_) => false,
            Self::Local(block) => *block != focus,
            Self::Submitted { block, .. } if *block == focus => return None,
            Self::Peer | Self::Submitted { .. } => true,
        };
        if !needs_frame {
            *self = Self::Visible(focus);
            return None;
        }
        let frame = Rc::new(());
        *self = Self::Submitted { block: focus, frame: frame.clone() };
        Some(frame)
    }

    pub(super) fn finish(&mut self, submitted: Rc<()>) -> bool {
        if let Self::Submitted { block, frame } = self
            && Rc::ptr_eq(frame, &submitted)
        {
            *self = Self::Visible(block.take());
            return true;
        }
        false
    }
}

pub(super) struct Displayed {
    session_id: String,
    attachment_connection: u64,
    view: Value,
    revision: u64,
    view_revisions: Announced,
    refresh: refresh::Refresh,
    paint: RefreshPaint,
    painted_focus: PaintedFocus,
    drawn_revision: u64,
    painted_revision: Option<u64>,
    paste_view: watch::Sender<u64>,
    destroyed: bool,
    restore: RestoreAttach,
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
            refresh: Default::default(),
            paint: RefreshPaint::Current,
            painted_focus: PaintedFocus::Visible(None),
            drawn_revision: 0,
            painted_revision: None,
            paste_view: watch::Sender::new(0),
            destroyed: false,
            restore: RestoreAttach::Idle,
            shown_at: 0,
            probing: None,
        }
    }
}

/// Bootstrap proves the attachment before starting probes, but shows it only after them.
#[must_use]
pub(super) struct BootstrapDisplay(String);

/// A landing clears destruction and rebinds view progress before the shown ID changes.
#[must_use]
pub(super) struct SwitchDisplay(String);

impl SwitchDisplay {
    pub(super) fn destination(&self) -> &str {
        &self.0
    }
}

/// The outgoing sidebar refresh sees the new ID before direct evidence is published.
#[must_use]
pub(super) struct ShownSwitch(());

/// The first incoming view needs a fresh floor, after the outgoing UI has been retired.
#[must_use]
pub(super) struct ConfirmedSwitch(());

/// The progress watch is rebound before fresh-client UI cleanup resets admission.
#[must_use]
pub(super) struct FreshDisplayBack(());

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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecoveryRejected {
    Superseded,
    Unavailable,
}

/// An inventory row can offer the restored ID once, but cannot authorize an attach reply.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RestoreAttach {
    Idle,
    Switch(u64),
    Recovery(u64),
    // Only a new Undo or selection can authorize another restoration.
    Cancelled,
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

    pub(super) fn begin_refresh(&mut self) -> Option<refresh::Read> {
        let read = self.refresh.begin(&self.session_id, &self.view_revisions)?;
        let since = match self.paint {
            RefreshPaint::Current => Instant::now(),
            RefreshPaint::Waiting(since) | RefreshPaint::Ready(since) => since,
        };
        self.paint = RefreshPaint::Waiting(since);
        Some(read)
    }

    pub(super) fn finish_refresh(&mut self, reply: refresh::Reply) -> refresh::Outcome {
        self.refresh.finish(reply, &self.session_id, &self.view_revisions)
    }

    pub(super) fn awaiting_view_paint(&self) -> bool {
        self.paint != RefreshPaint::Current
    }

    pub(super) fn fence_changed_focus(&mut self, arriving: Option<&str>, local: bool) -> bool {
        if !self.painted_focus.change(arriving, local) || self.awaiting_view_paint() {
            return false;
        }
        self.paint = RefreshPaint::Ready(Instant::now());
        true
    }

    pub(super) fn focus_is_painted(&self, focus: Option<&str>) -> bool {
        !self.awaiting_view_paint() && self.painted_focus.is_visible(focus)
    }

    pub(super) fn fence_first_focus_paint(&mut self) {
        self.painted_focus = PaintedFocus::Peer;
        if self.paint == RefreshPaint::Current {
            self.paint = RefreshPaint::Ready(Instant::now());
        }
    }

    pub(super) fn painted(&mut self, focus: Option<String>) -> Option<Rc<()>> {
        self.drawn_revision = self.revision;
        let frame = self.painted_focus.submit(focus);
        self.finish_paint();
        frame
    }

    pub(super) fn finish_focus_frame(&mut self, submitted: Rc<()>) {
        if self.painted_focus.finish(submitted) {
            self.finish_paint();
        }
    }

    pub(super) fn painted_at(&self, revision: u64) -> bool {
        self.painted_revision.is_some_and(|painted| painted >= revision)
    }

    fn finish_paint(&mut self) {
        if matches!(self.painted_focus, PaintedFocus::Visible(_)) {
            self.painted_revision = Some(self.drawn_revision);
            if matches!(self.paint, RefreshPaint::Ready(_)) {
                self.paint = RefreshPaint::Current;
            }
        }
    }

    pub(super) fn refreshing_painted_focus(&self) -> Option<&str> {
        let (RefreshPaint::Waiting(since) | RefreshPaint::Ready(since)) = self.paint else { return None };
        let PaintedFocus::Visible(block) = &self.painted_focus else { return None };
        if self.refresh.stalled() || since.elapsed() >= REFRESH_NOTICE_DELAY {
            return None;
        }
        block.as_deref()
    }

    pub(super) fn retry_stalled_refresh(&mut self) -> bool {
        self.refresh.retry_stalled()
    }

    pub(super) fn refresh_stalled(&self) -> bool {
        self.refresh.stalled()
    }

    pub(super) fn view_progress(&self) -> watch::Receiver<u64> {
        self.paste_view.subscribe()
    }

    pub(super) fn begin_bootstrap(&mut self, session: String, connection: u64) -> BootstrapDisplay {
        self.attachment_connection = connection;
        self.destroyed = false;
        self.restore = RestoreAttach::Idle;
        BootstrapDisplay(session)
    }

    pub(super) fn finish_bootstrap(&mut self, landing: BootstrapDisplay, prepare_view: impl FnOnce()) {
        self.refresh = Default::default();
        self.paint = RefreshPaint::Current;
        self.painted_focus = PaintedFocus::Visible(None);
        self.painted_revision = None;
        self.session_id = landing.0;
        prepare_view();
        self.paste_view = watch::Sender::new(0);
        self.revision = 0;
    }

    pub(super) fn begin_back(&mut self, back: AcceptedBack) -> Option<FreshDisplayBack> {
        self.refresh = Default::default();
        self.painted_focus = PaintedFocus::Visible(None);
        self.painted_revision = None;
        let continuous = back.continuous();
        self.paste_view = watch::Sender::new(if continuous { self.revision } else { 0 });
        (!continuous).then_some(FreshDisplayBack(()))
    }

    pub(super) fn finish_fresh_back(&mut self, _: FreshDisplayBack) {
        self.revision = 0;
        self.view_revisions = Announced::default();
    }

    /// A successful direct check confirms the attachment even if view admission later rejects
    /// its snapshot. A returned check calls for another theme send, even if unanswered.
    pub(super) fn confirm_theme_check(
        &mut self,
        control: &ControlState,
        delivery: &mut ThemeDelivery,
        check: ShownCheck,
    ) -> Option<ShownCheck> {
        let (connection, session) = check.target();
        if !control.is_current(connection)
            || self.shown_id() != session
            || self.destroyed
            || !delivery.checked(check.succeeded())
        {
            return None;
        }
        if check.succeeded() {
            self.attachment_connection = connection;
        }
        Some(check)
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
        self.refresh = Default::default();
        self.destroyed = true;
        if self.restore != RestoreAttach::Idle {
            self.restore = RestoreAttach::Cancelled;
        }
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

    pub(super) fn begin_same_id_attach(&mut self, session: &str, connection: u64) {
        if self.shown_id() == session {
            self.probing = None;
            if self.destroyed {
                self.restore = RestoreAttach::Switch(connection);
            }
        }
    }

    pub(super) fn restore_on_back(&mut self, connection: u64) -> (bool, bool) {
        let restoring = self.destroyed && matches!(self.restore, RestoreAttach::Switch(_) | RestoreAttach::Recovery(_));
        let cancelled = self.restore == RestoreAttach::Cancelled;
        if restoring {
            // Recovery gets the one restored-session attach on this connection.
            self.restore = RestoreAttach::Recovery(connection);
        }
        (restoring, cancelled)
    }

    pub(super) fn blocks_inventory_restore(&self, connection: u64) -> bool {
        self.restore == RestoreAttach::Cancelled
            || matches!(self.restore, RestoreAttach::Switch(c) | RestoreAttach::Recovery(c) if c == connection)
    }

    pub(super) fn blocks_tab_pick(&self) -> bool {
        self.destroyed || self.restore != RestoreAttach::Idle
    }

    /// The root matches control and shown ID. Only current direct proof can revive a destroyed display.
    pub(super) fn recover_current(
        &mut self,
        connection: u64,
        restoring: bool,
        lease: ShownLease,
        view_ok: bool,
    ) -> Result<RecoveredDisplay, RecoveryRejected> {
        if restoring && self.restore != RestoreAttach::Recovery(connection) {
            return Err(RecoveryRejected::Superseded);
        }
        let attached = lease == ShownLease::Confirmed;
        if self.destroyed {
            if !(restoring && attached && view_ok) {
                return Err(RecoveryRejected::Unavailable);
            }
            self.destroyed = false;
            self.restore = RestoreAttach::Idle;
            self.probing = None;
            self.attachment_connection = connection;
            return Ok(RecoveredDisplay::Restored);
        }
        if attached {
            self.attachment_connection = connection;
            Ok(RecoveredDisplay::Attached)
        } else {
            Ok(RecoveredDisplay::Unconfirmed)
        }
    }

    /// A switch to the same ID needs an attach started after the latest destruction.
    pub(super) fn allows_switch(&self, destination: &str, connection: u64) -> bool {
        destination != self.shown_id() || !self.destroyed || self.restore == RestoreAttach::Switch(connection)
    }

    pub(super) fn begin_switch(&mut self, destination: String, connection: u64) -> Option<SwitchDisplay> {
        if !self.allows_switch(&destination, connection) {
            return None;
        }
        self.destroyed = false;
        self.restore = RestoreAttach::Idle;
        if self.session_id != destination {
            self.paste_view = watch::Sender::new(0);
        }
        Some(SwitchDisplay(destination))
    }

    pub(super) fn show_switch(&mut self, landing: SwitchDisplay) -> ShownSwitch {
        self.refresh = Default::default();
        self.paint = RefreshPaint::Current;
        self.painted_focus = PaintedFocus::Visible(None);
        self.painted_revision = None;
        self.session_id = landing.0;
        ShownSwitch(())
    }

    pub(super) fn confirm_switch(&mut self, _: ShownSwitch, connection: u64) -> ConfirmedSwitch {
        self.attachment_connection = connection;
        ConfirmedSwitch(())
    }

    pub(super) fn finish_switch(&mut self, _: ConfirmedSwitch) {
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
        if !self.view_revisions.newer_than(&self.session_id, self.revision) {
            self.refresh = Default::default();
            if let RefreshPaint::Waiting(since) = self.paint {
                self.paint = RefreshPaint::Ready(since);
            }
        }
        self.paste_view.send_replace(self.revision);
        before_snapshot(self.shown_id());
        self.view = admitted.0;
    }
}

#[cfg(test)]
mod tests;
