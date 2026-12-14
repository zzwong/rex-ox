//! Close a session explicitly, or when this window removes its last tab.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use rex_core::{control, session, session::close::UndoHold};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    attachments::Socket,
    settings::LastTabClosing,
    theme::{Theme, alpha, color},
    workspace::{CloseTicket, Command, Msg, SurfaceTarget, Workspace},
};

#[cfg(test)]
mod close_tab_tests;

pub(crate) fn retire_closed_workspace_presenters(workspace: WeakEntity<Workspace>, cx: &mut App) {
    // Only a completed close gets here, including one that waited for transfer cleanup.
    // Don't remove more windows while GPUI is dispatching the owner's close observers.
    cx.defer(move |cx| {
        let _ = workspace.update(cx, |ws, cx| ws.retire_presenters(cx));
    });
}

/// How long after the last key typed into a pane its program ending counts
/// as the typist's doing, as `exit` or Ctrl+D in a shell does.
const TYPED_WAIT: Duration = Duration::from_secs(5);

/// Evidence that this window emptied the shown session. Revisions are only
/// comparable within that session, so this is reset when switching away.
#[derive(Debug, Default)]
pub struct Ends {
    /// The pane whose program ended, if its end can be the user's.
    exited: Option<String>,
    typed: Option<(String, Instant)>,
    checked: Option<u64>,
    /// The block a window was opened to run, whose exit is the end the
    /// user asked for, typed or not.
    launched: Option<String>,
}

impl Ends {
    pub fn launched(&mut self, block: &str) {
        self.launched = Some(block.to_owned());
    }

    pub fn child_exited(&mut self, block: &str) {
        if self.typed.as_ref().is_some_and(|(b, _)| b == block) || self.launched.as_deref() == Some(block) {
            self.exited = Some(block.to_owned());
        }
    }

    pub fn typed(&mut self, block: &str, now: Instant) {
        self.exited = None;
        match &mut self.typed {
            Some((b, at)) if b == block => *at = now,
            typed => *typed = Some((block.to_owned(), now)),
        }
    }

    /// A fresh read can skip revisions. An exit can only explain an adjacent
    /// transition from the one tab containing just that block to no tabs.
    fn exited_here(&self, previous: &Value, session: &str, revision: u64, now: Instant) -> bool {
        let Some(block) = self.exited.as_deref() else { return false };
        let typed =
            self.typed.as_ref().is_some_and(|(b, at)| b == block && now.saturating_duration_since(*at) < TYPED_WAIT);
        let mut windows = session::windows(previous);
        let Some(window) = windows.next() else { return false };
        let mut blocks = session::window_blocks(window);
        (typed || self.launched.as_deref() == Some(block))
            && previous["session_id"].as_str() == Some(session)
            && previous["revision"].as_u64().and_then(|r| r.checked_add(1)) == Some(revision)
            && window["window_id"].is_string()
            && windows.next().is_none()
            && blocks.next().is_some_and(|b| b["block_id"].as_str() == Some(block))
            && blocks.next().is_none()
    }

    /// Only check an empty revision once, even if cleanup cannot proceed.
    pub fn cleanup_revision(
        &mut self,
        permit: &ImplicitEnd,
        session: &str,
        view: &Value,
        previous: &Value,
        now: Instant,
    ) -> Option<u64> {
        if !permit.allowed() {
            return None;
        }
        let revision = empty_revision(view, session)?;
        if self.checked == Some(revision) || !self.exited_here(previous, session, revision, now) {
            return None;
        }
        self.checked = Some(revision);
        Some(revision)
    }
}

/// The tab whose removal would empty this session. A pane close must not
/// take a sibling pane, even if both belong to the only tab.
fn sole_target_tab<'a>(view: &'a Value, method: &str, payload: &Value) -> Option<&'a str> {
    if view["session_id"].as_str()? != payload["session_id"].as_str()? {
        return None;
    }
    let [tab] = view["windows"].as_array()?.as_slice() else { return None };
    let id = tab["window_id"].as_str()?;
    match method {
        "session.close_window" if payload["window_id"].as_str()? == id => Some(id),
        "block.close" => {
            let mut panes = session::window_blocks(tab);
            (panes.next()?["block_id"].as_str()? == payload["block_id"].as_str()? && panes.next().is_none())
                .then_some(id)
        }
        _ => None,
    }
}

impl Socket {
    async fn still_empty_at(&self, session: &str, revision: u64) -> bool {
        self.call("session.view", json!({"session_id": session}))
            .await
            .is_ok_and(|v| empty_revision(&session::unwrap_view(v), session) == Some(revision))
    }

    async fn only_close_targets(&self, session: &str, tab: &str, pane: Option<&str>) -> bool {
        // Ending the session would also close detached programs, which aren't in the view.
        self.call("session.list_blocks", json!({"session_id": session})).await.is_ok_and(|list| {
            match (pane, list.get("blocks")) {
                (Some(id), Some(Value::Array(blocks))) => {
                    matches!(blocks.as_slice(), [block] if block["block_id"].as_str() == Some(id))
                }
                (None, Some(Value::Null)) => true,
                (None, Some(Value::Array(blocks))) => blocks.iter().all(|b| b["window_id"].as_str() == Some(tab)),
                _ => false,
            }
        })
    }

    pub(crate) async fn has_other_session(&self, session: &str) -> bool {
        self.other_session(session).await == Some(true)
    }

    /// `None` when the list can't be read, which is not the same as no other.
    pub(crate) async fn other_session(&self, session: &str) -> Option<bool> {
        let list = self.call("session.list", json!({})).await.ok()?;
        let entries = list["sessions"].as_array()?;
        Some(entries.iter().filter_map(|s| s["session_id"].as_str()).any(|id| id != session))
    }
}

/// Switching to Keep session revokes permission already given to queued work.
/// Switching back grants it only to new work.
#[derive(Clone)]
pub(crate) struct ImplicitEnd(Arc<Mutex<bool>>);

impl ImplicitEnd {
    pub(crate) fn new(setting: LastTabClosing) -> Self {
        Self(Arc::new(Mutex::new(setting == LastTabClosing::CloseSession)))
    }

    pub(crate) fn update(&mut self, setting: LastTabClosing) {
        if setting == LastTabClosing::KeepSession {
            *self.0.lock().unwrap() = false;
        } else if !self.allowed() {
            *self = Self::new(setting);
        }
    }

    fn allowed(&self) -> bool {
        *self.0.lock().unwrap()
    }

    fn submit<T>(&self, send: impl FnOnce() -> T) -> Option<T> {
        // Keep revocation and enqueueing ordered without holding the lock for a reply.
        let allowed = self.0.lock().unwrap();
        allowed.then(send)
    }
}

/// A locally attributed empty view, not a standing instruction to destroy
/// this session the next time it happens to be empty.
pub(crate) struct EmptyCleanup {
    revision: u64,
    replies: mpsc::UnboundedSender<Msg>,
    permit: ImplicitEnd,
    /// The window was opened for this session's program and ends with it,
    /// even where Close session keeps the host's last session.
    closes_window: bool,
    /// Cleared when the session was the host's last as its program ended,
    /// so a session made later is no reason to end this one.
    may_destroy: bool,
}

impl EmptyCleanup {
    pub(crate) fn new(revision: u64, replies: mpsc::UnboundedSender<Msg>, permit: ImplicitEnd) -> Self {
        Self { revision, replies, permit, closes_window: false, may_destroy: true }
    }

    pub(crate) fn closing_window(mut self, closes_window: bool) -> Self {
        self.closes_window = closes_window;
        self
    }

    pub(crate) fn closes_window(&self) -> bool {
        self.closes_window
    }

    pub(crate) fn keeping_session(mut self) -> Self {
        self.may_destroy = false;
        self
    }

    pub(crate) async fn run(self, socket: &Socket, session: &str, connection: u64) {
        let payload = json!({"session_id": session});
        if !self.permit.allowed() {
            return;
        }
        let Some(other) = socket.other_session(session).await else { return };
        let destroy = other && self.may_destroy;
        if !destroy && !self.closes_window {
            return;
        }
        // A detached program has no tab and doesn't advance the view
        // revision. A plain destroy would permanently kill it, too.
        if !socket.call("session.list_blocks", payload.clone()).await.is_ok_and(|v| no_live_blocks(&v))
            || !socket.still_empty_at(session, self.revision).await
        {
            return;
        }
        if !destroy {
            let session = session.to_owned();
            self.permit.submit(|| {
                let _ = self.replies.send(Msg::LaunchSessionKept { connection, session, revision: self.revision });
            });
            return;
        }
        // No qualified Rex API revision offers an atomic check-and-end.
        // A new tab or detached pane can appear between the last read and destroy.
        let answer = self.permit.submit(|| {
            let _ = self.replies.send(Msg::SessionEnding { connection, session: session.to_owned() });
            socket.request("session.destroy", payload)
        });
        if let Some(answer) = answer
            && let Err(e) = answer.await
        {
            let _ = self.replies.send(Msg::Status(format!("session.destroy: {e:#}")));
            let _ = self.replies.send(Msg::SessionKept { connection, session: session.to_owned() });
        }
    }
}

pub(crate) fn needs_session_confirmation(tabs: Option<usize>) -> bool {
    // A session with no tabs, or whose tabs haven't been read yet, can hold
    // panes that closing discards for good.
    matches!(tabs, None | Some(0))
}

/// What the palette asks before closing the session.
pub fn close_question(label: &str, tabs: Option<usize>) -> Option<String> {
    needs_session_confirmation(tabs).then(|| format!("Close “{label}” and discard any held panes?"))
}

fn no_live_blocks(list: &Value) -> bool {
    matches!(list.get("blocks"), Some(Value::Null)) || list["blocks"].as_array().is_some_and(Vec::is_empty)
}

fn empty_revision(view: &Value, session: &str) -> Option<u64> {
    // The wire view may represent no windows as null rather than an empty array.
    let empty = view["windows"].is_null() || view["windows"].as_array().is_some_and(Vec::is_empty);
    if view["session_id"].as_str() == Some(session) && empty { view["revision"].as_u64() } else { None }
}

pub(crate) enum EmptyAfter {
    Shown(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CloseOthers {
    pub tab: String,
    pub pane: Option<String>,
}

impl CloseOthers {
    pub(crate) fn targets<'v>(&self, view: rex_core::view::SessionView<'v>) -> Option<Vec<&'v str>> {
        let tab = view.window(&self.tab)?;
        match &self.pane {
            None => Some(view.windows().filter_map(|w| w.id()).filter(|id| *id != self.tab).collect()),
            Some(pane) if tab.blocks().any(|block| block.id() == Some(pane)) => {
                Some(tab.blocks().filter_map(|block| block.id()).filter(|id| *id != pane).collect())
            }
            Some(_) => None,
        }
    }

    pub(crate) fn address(&self) -> (&'static str, &'static str) {
        if self.pane.is_some() { ("block.close", "block_id") } else { ("session.close_window", "window_id") }
    }
}

pub(crate) struct UndoableClose {
    method: &'static str,
    payload: Value,
    connection: u64,
    empty_confirmed: bool,
    implicit_end: ImplicitEnd,
    presenter: Option<CloseTicket>,
    presenter_tab: Option<String>,
    surface: Option<SurfaceTarget>,
    keep: Option<CloseOthers>,
    hold: UndoHold,
}

struct CloseFailure {
    error: anyhow::Error,
    outcome_unknown: bool,
}

impl From<anyhow::Error> for CloseFailure {
    fn from(error: anyhow::Error) -> Self {
        // A failed preflight cannot have sent the close, even if the preflight itself went unanswered.
        Self { error, outcome_unknown: false }
    }
}

impl CloseFailure {
    fn from_close(error: anyhow::Error) -> Self {
        Self { outcome_unknown: control::is_outcome_unknown(&error), error }
    }
}

impl UndoableClose {
    pub(crate) fn new(method: &'static str, payload: Value, connection: u64, implicit_end: ImplicitEnd) -> Self {
        Self {
            method,
            payload,
            connection,
            empty_confirmed: false,
            implicit_end,
            presenter: None,
            presenter_tab: None,
            surface: None,
            keep: None,
            hold: UndoHold::Standard,
        }
    }

    pub(crate) fn with_extended_undo(mut self) -> Self {
        self.hold = UndoHold::Extended;
        self
    }

    pub(crate) fn other(
        keep: CloseOthers,
        session: &str,
        target: &str,
        connection: u64,
        implicit_end: ImplicitEnd,
    ) -> Self {
        let (method, field) = keep.address();
        Self {
            keep: Some(keep),
            ..Self::new(method, json!({"session_id": session, (field): target}), connection, implicit_end)
        }
    }

    pub(crate) fn for_presenter(mut self, ticket: CloseTicket) -> Self {
        self.presenter = Some(ticket);
        self
    }

    pub(crate) fn pane_address(&self) -> Option<(&str, &str, u64)> {
        (self.method == "block.close").then_some((
            self.payload["session_id"].as_str()?,
            self.payload["block_id"].as_str()?,
            self.connection,
        ))
    }

    pub(crate) fn for_surface(mut self, target: SurfaceTarget) -> Self {
        self.surface = Some(target);
        self
    }

    fn session(payload: Value, connection: u64, confirmed: bool) -> Self {
        Self {
            empty_confirmed: confirmed,
            ..Self::new("session.destroy", payload, connection, ImplicitEnd::new(LastTabClosing::KeepSession))
        }
    }

    pub(crate) fn may_change_stage_focus(&self, ws: &Workspace) -> bool {
        if self.presenter.is_some() || self.payload["session_id"] != ws.shown_id() {
            return false;
        }
        match self.method {
            "block.close" => self.payload["block_id"]
                .as_str()
                .is_some_and(|block| ws.snapshot().window_of(block).and_then(|tab| tab.id()) == ws.main_tab_id()),
            "session.close_window" => self.payload["window_id"].as_str() == ws.main_tab_id(),
            "session.destroy" => true,
            _ => false,
        }
    }

    pub(crate) async fn run(
        self,
        replies: &mpsc::UnboundedSender<Msg>,
        attachments: &crate::attachments::Attachments,
    ) -> bool {
        let (method, connection, presenter) = (self.method, self.connection, self.presenter);
        let presenter_notice = presenter.is_some() || self.presenter_tab.is_some();
        let session = self.payload["session_id"].as_str().unwrap().to_owned();
        match self.request(attachments, &session, replies).await {
            Ok(submitted) => {
                if let Some(ticket) = presenter {
                    if !submitted {
                        let _ = replies.send(Msg::PresentedCloseSettled(ticket));
                    } else if method == "block.close" {
                        let _ = replies.send(Msg::PresentedPaneClosed(ticket));
                    }
                }
                false
            }
            Err(CloseFailure { error, outcome_unknown }) => {
                if let Some(ticket) = presenter.filter(|_| !outcome_unknown) {
                    let _ = replies.send(Msg::PresentedCloseSettled(ticket));
                }
                let notice = if presenter_notice {
                    "Rex couldn’t confirm the close. Check whether the tab or pane is still open.".to_owned()
                } else {
                    format!("{method}: {error:#}")
                };
                let _ = replies.send(Msg::Status(notice));
                if method == "session.destroy" {
                    let _ = replies.send(Msg::SessionKept { connection, session });
                }
                outcome_unknown
            }
        }
    }

    async fn request(
        mut self,
        attachments: &crate::attachments::Attachments,
        session: &str,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> Result<bool, CloseFailure> {
        let mut attach = attachments.begin(self.connection).await?;
        self.payload = attach.socket.undoable_with_hold(self.payload, self.hold)?;
        let view = attach.attach_without_ownership(session).await?;
        if let Some(keep) = &self.keep {
            // The queue can wait behind another mutation. Check both IDs in Rex's view, not its focus.
            let view = rex_core::view::SessionView::of(&view);
            let (_, field) = keep.address();
            let targets = (view.session_id() == Some(session)).then(|| keep.targets(view)).flatten();
            let Some(targets) = targets else {
                attach.release_idle(session).await;
                return Err(anyhow::anyhow!("The tab or pane to keep is no longer in place.").into());
            };
            if !self.payload[field].as_str().is_some_and(|id| targets.contains(&id)) {
                attach.release_idle(session).await;
                return Ok(false);
            }
            return attach
                .close(self.method, session, self.payload)
                .await
                .map(|_| true)
                .map_err(CloseFailure::from_close);
        }
        if self.method == "session.destroy" {
            if let Some(tab) = &self.presenter_tab {
                let view = rex_core::view::SessionView::of(&view);
                if view.session_id() != Some(session) || view.window(tab).is_none() {
                    attach.release_idle(session).await;
                    return Err(anyhow::anyhow!("The tab window's tab is no longer in the session.").into());
                }
            }
            // An earlier close on this queue may have emptied the session.
            if !self.empty_confirmed && session::windows(&view).next().is_none() {
                attach.release_idle(session).await;
                return Err(anyhow::anyhow!(
                    "The session has no tabs. Choose Close Session again to confirm discarding any held panes."
                )
                .into());
            }
            return attach
                .close(self.method, session, self.payload)
                .await
                .map(|_| true)
                .map_err(CloseFailure::from_close);
        }
        let end_session = self.implicit_end.allowed();
        let target = end_session.then(|| sole_target_tab(&view, self.method, &self.payload)).flatten();
        let fresh = if let Some(tab) = target
            && attach.socket.has_other_session(session).await
            && attach.socket.only_close_targets(session, tab, self.payload["block_id"].as_str()).await
        {
            attach.socket.call("session.view", json!({"session_id": session})).await.ok().map(session::unwrap_view)
        } else {
            None
        };
        let fresh = fresh.filter(|fresh| {
            rex_core::view::SessionView::of(fresh)
                .supersedes(session, rex_core::view::SessionView::of(&view).revision())
                && matches!(fresh.get("windows"), Some(Value::Array(_) | Value::Null))
        });
        // A close earlier in the queue may already have removed this tab.
        if !self.target_present(rex_core::view::SessionView::of(fresh.as_ref().unwrap_or(&view))) {
            attach.release_idle(session).await;
            return Ok(false);
        }
        // No qualified Rex API revision offers an atomic check-and-end.
        // Keep the final read next to submission to limit the remaining race.
        let before = view["revision"].as_u64();
        let may_clean_up = end_session && target.is_none();
        let destroy = target.zip(fresh.as_ref()).is_some_and(|(tab, fresh)| {
            sole_target_tab(fresh, self.method, &self.payload) == Some(tab)
                && before.is_some_and(|r| fresh["revision"].as_u64() == Some(r))
        });
        let destroy_payload = if destroy {
            Some(attach.socket.undoable_with_hold(json!({"session_id": session}), self.hold)?)
        } else {
            None
        };
        let connection = self.connection;
        let socket = attach.socket.clone();
        let notices = replies.clone();
        let session_id = session.to_owned();
        let implicit_end = self.implicit_end.clone();
        let lease = crate::attachments::close_lease(&self.payload);
        let submit = move || {
            if let Some(payload) = destroy_payload
                && let Some(answer) = implicit_end.submit(|| {
                    let _ = notices.send(Msg::SessionEnding { connection, session: session_id });
                    socket.request("session.destroy", payload)
                })
            {
                return ("session.destroy", answer);
            }
            (self.method, socket.request(self.method, self.payload))
        };
        let answer = if let Some(origin) = self.surface {
            let current = fresh.unwrap_or(view);
            origin
                .submit(replies, move |ws, target| {
                    target.matches_close_view(ws, rex_core::view::SessionView::of(&current)).then(submit)
                })
                .await
        } else {
            Some(submit())
        };
        let Some((method, answer)) = answer else {
            attach.release_idle(session).await;
            return Ok(false);
        };
        let result = attach.finish_close(method, session, lease, answer.await).await;
        if method == "session.destroy" && result.is_err() {
            let _ = replies.send(Msg::SessionKept { connection, session: session.to_owned() });
        }
        let reply = result.map_err(CloseFailure::from_close)?;
        // A last-tab or last-pane close that did not pass the guard must not
        // turn into a deferred destroy. For other closes, a peer may have
        // removed the other tab after our preflight; use only our close's revision.
        if may_clean_up
            && self.implicit_end.allowed()
            && let Some(revision) = reply["revision"].as_u64()
            && let Some(before) = before
            && revision > before.saturating_add(1)
            && attach.socket.still_empty_at(session, revision).await
        {
            attach.cleanup_after_hold(session, EmptyCleanup::new(revision, replies.clone(), self.implicit_end)).await;
        }
        Ok(true)
    }

    fn target_present(&self, view: rex_core::view::SessionView<'_>) -> bool {
        match self.method {
            "session.close_window" => self.payload["window_id"].as_str().and_then(|id| view.window(id)).is_some(),
            // A detached pane is still live but no longer appears in the view.
            _ => true,
        }
    }
}

impl Workspace {
    pub(crate) fn needs_session_close_confirmation(&self, session: &str) -> bool {
        needs_session_confirmation(self.session_tab_count(session))
    }

    /// How many tabs `session` has, as far as this window knows.
    pub fn session_tab_count(&self, session: &str) -> Option<usize> {
        if session == self.shown_id() {
            Some(self.snapshot().windows().count())
        } else {
            self.sidebar_state.tab_count(session)
        }
    }

    /// Closes `session` and everything in it. The shown session hands the
    /// window over as it does when anything else closes it.
    pub fn close_session(&mut self, session: &str, confirmed: bool) {
        if self.is_quick_terminal() {
            return;
        }
        let Some(connection) = self.close_connection() else { return };
        if !self.ending.insert(session.to_owned()) {
            return;
        }
        let payload = json!({"session_id": session});
        if !self.queue_close(UndoableClose::session(payload, connection, confirmed)) {
            self.ending.remove(session);
        }
    }

    pub(crate) fn close_session_from_presenter(&mut self, session: String, tab: String, connection: u64) {
        if self.ending.insert(session.clone()) {
            let mut close = UndoableClose::session(json!({"session_id": session}), connection, false);
            close.presenter_tab = Some(tab);
            if !self.queue_close(close) {
                self.ending.remove(&session);
            }
        }
    }

    /// A newer empty view can be the result of a transfer rather than this
    /// close. Keep the session if the revisions differ or if it's the only one.
    pub(crate) fn close_if_emptied(&mut self, session: String, EmptyAfter::Shown(revision): EmptyAfter) {
        if !self.implicit_end.allowed() {
            return;
        }
        let (Some(connection), Some(attachments)) = (self.close_connection(), self.attachments.clone()) else { return };
        // Close session keeps the host's last session, though a window
        // opened for its program still closes.
        let closes_window = self.closes_with(&session);
        if !closes_window && !self.sessions.entries.iter().any(|entry| entry.id != session) {
            return;
        }
        let cleanup =
            EmptyCleanup::new(revision, self.msg_tx.clone(), self.implicit_end.clone()).closing_window(closes_window);
        self.rt.spawn(async move {
            if let Ok(mut tx) = attachments.begin(connection).await {
                tx.cleanup_after_hold(&session, cleanup).await;
            }
        });
    }

    /// Makes a tab in `session` and shows it there.
    pub fn new_tab_in(&mut self, session: String, cx: &mut Context<Self>) {
        if !self.allows_quick_command(&Command::NewTab) {
            return;
        }
        if session == self.shown_id() {
            self.command(Command::NewTab, cx);
            return;
        }
        let navigation = self.choose_switch_target();
        let connected = self.installed_control().cloned().and_then(|ctl| {
            let connection = ctl.connection();
            self.current_control(connection).then_some((ctl, connection))
        });
        let Some((ctl, connection)) = connected else {
            self.toast(format!("Not connected to {}", self.current_host_name()), true);
            cx.notify();
            return;
        };
        let (tx, control_id) = (self.msg_tx.clone(), self.incarnation());
        let argv = self.startup_argv(self.endpoint());
        self.rt.spawn(async move {
            let result = session::new_tab_in(&ctl, connection, &session, argv.as_deref()).await.map_err(|e| {
                use session::create::{Create, NewWindow};
                if session::create::is_create_unconfirmed(&e) {
                    e
                } else {
                    crate::workspace::shell_creation_error(NewWindow::METHOD, argv.is_some(), e)
                }
            });
            let _ = tx.send(Msg::NewTabIn { control_id, connection, navigation, session, result });
        });
    }

    /// The shown session has no tabs and nothing here is about to close or
    /// leave it.
    pub fn shows_empty_session(&self) -> bool {
        !self.is_switching()
            && !self.shown_id().is_empty()
            && self.snapshot().session_id() == Some(self.shown_id())
            && self.snapshot().windows().next().is_none()
            && !self.ending.contains(self.shown_id())
    }

    /// The stage of a session with no tabs: it says so, and offers a tab or
    /// the session's end.
    pub fn empty_stage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let on_accent = theme.on_accent();
        let hover_bg = alpha(theme.text, if theme.dark { 0.12 } else { 0.10 });
        let button = |id: &'static str| {
            crate::bounds::watching(
                div()
                    .id(id)
                    .h(px(30.0))
                    .px(px(14.0))
                    .rounded(px(7.0))
                    .text_size(px(12.5))
                    .flex()
                    .items_center()
                    .cursor_pointer(),
                id,
            )
        };
        div()
            .id("empty-session")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(color(theme.muted))
                    .child(format!("“{}” has no tabs", self.session_label())),
            )
            .children(self.allows_quick_command(&Command::NewTab).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        button("empty-session-new-tab")
                            .bg(color(theme.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(on_accent)
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::NewTab, cx)))
                            .child("New Tab"),
                    )
                    .child(
                        button("empty-session-close")
                            .bg(alpha(theme.text, if theme.dark { 0.08 } else { 0.06 }))
                            .border_1()
                            .border_color(alpha(theme.faint, 0.25))
                            .text_color(color(theme.text))
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.command_in(Command::CloseSession, window, cx);
                                cx.notify();
                            }))
                            .child("Close Session"),
                    )
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(revision: u64, windows: Vec<Value>) -> Value {
        json!({"session_id": "work", "revision": revision, "windows": windows})
    }

    fn tab(id: &str, panes: &[&str]) -> Value {
        let blocks: Vec<_> = panes.iter().map(|id| json!({"block_id": id})).collect();
        json!({"window_id": id, "layers": [{"blocks": blocks}]})
    }

    #[::core::prelude::v1::test]
    fn only_an_adjacent_exit_of_the_sole_block_can_explain_an_empty_view() {
        let now = Instant::now();
        let permit = ImplicitEnd::new(LastTabClosing::CloseSession);
        let keep = ImplicitEnd::new(LastTabClosing::KeepSession);
        let single = view(10, vec![tab("tab-a", &["pane-a"])]);
        let empty = view(11, vec![]);
        let mut ends = Ends::default();
        ends.typed("pane-a", now);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None, "a transfer isn't an exit");
        ends.child_exited("pane-b");
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None);
        ends.child_exited("pane-a");

        let two_tabs = view(9, vec![tab("tab-a", &["pane-a"]), tab("tab-b", &["pane-b"])]);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &two_tabs, now), None, "exit and transfer coalesced");
        let jumped = view(12, vec![]);
        assert_eq!(ends.cleanup_revision(&permit, "work", &jumped, &single, now), None, "a revision gap is ambiguous");
        let two_panes = view(10, vec![tab("tab-a", &["pane-a", "pane-b"])]);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &two_panes, now), None);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now + TYPED_WAIT), None);
        assert_eq!(ends.cleanup_revision(&keep, "work", &empty, &single, now), None);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), Some(11));
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None, "matched once");
    }

    #[::core::prelude::v1::test]
    fn the_launched_command_ending_counts_without_typing() {
        let now = Instant::now();
        let permit = ImplicitEnd::new(LastTabClosing::CloseSession);
        let keep = ImplicitEnd::new(LastTabClosing::KeepSession);
        let single = view(10, vec![tab("tab-a", &["pane-a"])]);
        let empty = view(11, vec![]);
        let mut ends = Ends::default();
        ends.launched("pane-a");
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None, "a transfer isn't an exit");
        ends.child_exited("pane-a");
        assert_eq!(ends.cleanup_revision(&keep, "work", &empty, &single, now), None);
        let two_panes = view(10, vec![tab("tab-a", &["pane-a", "pane-b"])]);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &two_panes, now), None);
        assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now + 10 * TYPED_WAIT), Some(11));
    }

    #[::core::prelude::v1::test]
    fn another_panes_exit_is_not_credited_to_the_launched_pane() {
        let now = Instant::now();
        let permit = ImplicitEnd::new(LastTabClosing::CloseSession);
        let mut ends = Ends::default();
        ends.launched("pane-a");
        ends.typed("pane-b", now);
        ends.child_exited("pane-b");
        // pane-b is gone; moving the still-running pane-a away empties the session.
        let single = view(12, vec![tab("tab-a", &["pane-a"])]);
        assert_eq!(ends.cleanup_revision(&permit, "work", &view(13, vec![]), &single, now), None);
        ends.child_exited("pane-a");
        assert_eq!(ends.cleanup_revision(&permit, "work", &view(13, vec![]), &single, now), Some(13));
    }

    #[::core::prelude::v1::test]
    fn close_session_only_asks_when_the_session_may_be_empty() {
        for tabs in [Some(0), None] {
            assert_eq!(close_question("work", tabs).as_deref(), Some("Close “work” and discard any held panes?"));
        }
        assert_eq!(close_question("work", Some(1)), None);
        assert_eq!(close_question("work", Some(3)), None);
    }

    #[::core::prelude::v1::test]
    fn permanent_cleanup_requires_an_empty_block_inventory_as_well_as_the_same_empty_view() {
        assert!(no_live_blocks(&json!({"blocks":[]})));
        assert!(no_live_blocks(&json!({"blocks":null})));
        assert!(!no_live_blocks(&json!({})));
        assert!(!no_live_blocks(&json!({"blocks":[{"block_id":"helper","placement":"detached"}]})));
        assert_eq!(empty_revision(&view(2, vec![tab("restored", &["pane"])]), "work"), None);
        assert_ne!(empty_revision(&view(3, vec![]), "work"), Some(2));
    }

    #[::core::prelude::v1::test]
    fn session_close_can_only_stand_in_for_the_exact_last_target() {
        let pane = json!({"session_id":"work", "block_id":"left"});
        let window = json!({"session_id":"work", "window_id":"a"});
        let sole = view(1, vec![tab("a", &["left"])]);
        let split = view(2, vec![tab("a", &["left", "right"])]);
        let peer = view(2, vec![tab("a", &["left"]), tab("b", &["right"])]);
        let replaced = view(2, vec![tab("b", &["left"])]);
        assert_eq!(sole_target_tab(&sole, "block.close", &pane), Some("a"));
        assert_eq!(sole_target_tab(&split, "block.close", &pane), None);
        assert_eq!(sole_target_tab(&split, "session.close_window", &window), Some("a"));
        assert_eq!(sole_target_tab(&peer, "session.close_window", &window), None);
        assert_eq!(sole_target_tab(&replaced, "session.close_window", &window), None);
        assert_ne!(sole_target_tab(&replaced, "block.close", &pane), sole_target_tab(&sole, "block.close", &pane));
    }

    #[::core::prelude::v1::test]
    fn queued_closes_preserve_the_original_target_and_connection() {
        for (method, key) in [("block.close", "block_id"), ("session.close_window", "window_id")] {
            let close = UndoableClose::new(
                method,
                json!({"session_id": "work", (key): "target"}),
                4,
                ImplicitEnd::new(LastTabClosing::KeepSession),
            );
            assert_eq!(close.method, method);
            assert_eq!(close.connection, 4);
            assert_eq!(close.payload, json!({"session_id": "work", (key): "target"}));
        }
        let session = UndoableClose::session(json!({"session_id": "work"}), 4, true);
        assert_eq!(session.method, "session.destroy");
        assert_eq!(session.connection, 4);
        assert!(session.empty_confirmed);
        assert_eq!(session.payload, json!({"session_id": "work"}));
    }
}
