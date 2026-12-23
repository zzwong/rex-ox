//! Close a session explicitly, or when this window removes its last tab.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::channel::oneshot;
use gpui_kit::{prelude::*, *};
use rex_core::{control, session, session::close::UndoHold};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    attachments::{Socket, Transaction},
    onboarding::{FinishedWalkthrough, is_onboarding},
    raised_robot::{FIGURE_HEIGHT, layers, raised_robot},
    settings::LastTabClosing,
    sidebar::SessionTabsState,
    theme::{Theme, alpha, color},
    workspace::{CloseTicket, Command, Msg, SurfaceTarget, Workspace, close_history::CloseBatch},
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

    pub(crate) fn discard_exit_in(&mut self, tab: rex_core::view::Window<'_>) {
        self.exited.take_if(|block| tab.blocks().any(|pane| pane.id() == Some(block.as_str())));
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
    pub(crate) async fn still_empty_at(&self, session: &str, revision: u64) -> bool {
        self.call("session.view", json!({"session_id": session}))
            .await
            .is_ok_and(|v| empty_revision(&session::unwrap_view(v), session) == Some(revision))
    }

    async fn cleanup_inventory(&self, session: &str, block: Option<&str>, destroy: bool) -> bool {
        // Another client may hold panes for Undo Close that the inventory doesn't show.
        if destroy && !self.no_other_client(session).await {
            return false;
        }
        self.call("session.list_blocks", json!({"session_id": session}))
            .await
            .is_ok_and(|list| block.map_or_else(|| no_live_blocks(&list), |id| only_block(&list, id)))
    }

    async fn only_close_targets(&self, session: &str, tab: &str, pane: Option<&str>) -> bool {
        // Ending the session would also close detached programs, which aren't in the view.
        self.call("session.list_blocks", json!({"session_id": session})).await.is_ok_and(|list| {
            match (pane, list.get("blocks")) {
                (Some(id), _) => only_block(&list, id),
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

impl Transaction<'_> {
    pub(crate) async fn close_walkthrough(
        &self,
        FinishedWalkthrough { session, block }: FinishedWalkthrough,
        landed: &str,
    ) {
        let socket = &self.socket;
        if self.has_hold(&session)
            || !socket.list_sessions().await.is_ok_and(|(list, _)| list.iter().any(|s| s.id == landed))
            || !socket.cleanup_inventory(&session, Some(&block), true).await
        {
            return;
        }
        // No qualified Rex API can check and destroy atomically, so read the layout last.
        let payload = json!({"session_id": session});
        let Ok(view) = socket.call("session.view", payload.clone()).await.map(session::unwrap_view) else { return };
        let pane = json!({"session_id": session, "block_id": block});
        if view["revision"].is_u64()
            && sole_target_tab(&view, "block.close", &pane).is_some()
            && session::blocks(&view).next().is_some_and(is_onboarding)
        {
            let _ = socket.call("session.destroy", payload).await;
        }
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

    pub(crate) fn allowed(&self) -> bool {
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
    /// The program the window was opened for left with the tab.
    after_move: bool,
}

impl EmptyCleanup {
    pub(crate) fn new(revision: u64, replies: mpsc::UnboundedSender<Msg>, permit: ImplicitEnd) -> Self {
        Self { revision, replies, permit, closes_window: false, may_destroy: true, after_move: false }
    }

    pub(crate) fn after_move(mut self, after_move: bool) -> Self {
        self.after_move = after_move;
        self
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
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
        if !socket.cleanup_inventory(session, None, destroy).await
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
            let after_move = self.after_move;
            let _ = self.replies.send(Msg::SessionEnding { connection, session: session.to_owned(), after_move });
            socket.request("session.destroy", payload)
        });
        if let Some(answer) = answer
            && let Err(e) = answer.await
        {
            let _ =
                self.replies.send(Msg::Status(failure_notice("session.destroy", &e, control::is_outcome_unknown(&e))));
            let _ = self.replies.send(Msg::SessionKept { connection, session: session.to_owned() });
        }
    }
}

pub(crate) fn needs_session_confirmation(tabs: Option<usize>) -> bool {
    // A session with no tabs, or whose tabs haven't been read yet, can hold
    // panes that closing discards for good.
    matches!(tabs, None | Some(0))
}

fn prompt_label(text: &str) -> String {
    let cleaned = crate::activity::clean_title_text(text).unwrap_or_else(|| "untitled".to_owned());
    let mut chars = cleaned.chars();
    let mut short: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

fn inventory_ids(list: &Value) -> Option<Vec<String>> {
    let blocks = match list.get("blocks")? {
        Value::Null => return Some(Vec::new()),
        Value::Array(blocks) => blocks,
        _ => return None,
    };
    let mut ids =
        blocks.iter().map(|block| block["block_id"].as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()?;
    ids.sort();
    if ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return None;
    }
    Some(ids)
}

fn only_block(list: &Value, id: &str) -> bool {
    list["blocks"].as_array().is_some_and(
        |blocks| matches!(blocks.as_slice(), [block] if !id.is_empty() && block["block_id"].as_str() == Some(id)),
    )
}

fn no_live_blocks(list: &Value) -> bool {
    matches!(list.get("blocks"), Some(Value::Null)) || list["blocks"].as_array().is_some_and(Vec::is_empty)
}

fn empty_revision(view: &Value, session: &str) -> Option<u64> {
    // Rex leaves `windows` out of a view with no tabs, and indexing reads a missing key as null.
    let empty = view["windows"].is_null() || view["windows"].as_array().is_some_and(Vec::is_empty);
    if view["session_id"].as_str() == Some(session) && empty { view["revision"].as_u64() } else { None }
}

pub(crate) enum EmptyAfter {
    Shown(u64),
    /// This window moved the last tab away.
    Moved(u64),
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

    fn address(&self) -> (&'static str, &'static str) {
        if self.pane.is_some() { ("block.close", "block_id") } else { ("session.close_window", "window_id") }
    }

    pub(crate) fn kind(&self) -> BulkKind {
        if self.pane.is_some() { BulkKind::Panes } else { BulkKind::Tabs }
    }
}

pub(crate) enum CloseKeeper {
    Standalone { keep: CloseOthers, session: String },
    Batch(Arc<CloseBatch>),
}

impl CloseKeeper {
    fn kept(&self) -> &CloseOthers {
        match self {
            Self::Standalone { keep, .. } => keep,
            Self::Batch(batch) => batch.keep(),
        }
    }

    fn session(&self) -> &str {
        match self {
            Self::Standalone { session, .. } => session,
            Self::Batch(batch) => batch.session(),
        }
    }
}

impl From<(CloseOthers, &str)> for CloseKeeper {
    fn from((keep, session): (CloseOthers, &str)) -> Self {
        Self::Standalone { keep, session: session.to_owned() }
    }
}

impl From<Arc<CloseBatch>> for CloseKeeper {
    fn from(batch: Arc<CloseBatch>) -> Self {
        Self::Batch(batch)
    }
}

// Only a single tiled shell is eligible. In particular, a detached pane is
// missing from the layout and a last-tab close can end the whole session.
fn shell_target<'a>(method: &str, payload: &Value, view: &'a Value, inventory: &Value) -> Option<&'a str> {
    const SHELL: &str = "com.superlogical.terminal.shell";
    let session = payload["session_id"].as_str()?;
    if view["session_id"].as_str()? != session || view["revision"].as_u64().is_none() {
        return None;
    }
    let windows = view["windows"].as_array()?;
    let mut found = None;
    let mut placed = std::collections::HashMap::new();
    let blocks = inventory["blocks"].as_array()?;
    for item in blocks {
        let id = item["block_id"].as_str()?;
        if id.is_empty() || item["placement"] != "placed" || placed.insert(id, item).is_some() {
            return None;
        }
    }
    for window in windows {
        let tab = window["window_id"].as_str()?;
        for layer in window["layers"].as_array()? {
            for block in layer["blocks"].as_array()? {
                let id = block["block_id"].as_str()?;
                let item = placed.remove(id)?;
                if item["window_id"] != tab || item["flavor"].as_str()? != block["flavor"].as_str()? {
                    return None;
                }
                let selected = match method {
                    "block.close" => id == payload["block_id"].as_str()?,
                    "session.close_window" => tab == payload["window_id"].as_str()?,
                    _ => return None,
                };
                if selected {
                    if found.is_some() || layer["kind"] != "tiled" || block["flavor"] != SHELL {
                        return None;
                    }
                    found = Some(id);
                }
            }
        }
    }
    if placed.is_empty() { found } else { None }
}

fn login_shell_pid(process: &Value, status: &Value) -> Option<u64> {
    if !status["records"].as_array()?.is_empty()
        || process.get("ancestors").is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
    {
        return None;
    }
    let child = &process["child"];
    let name = child["name"].as_str()?;
    let pid = child["pid"].as_u64()?;
    if pid == 0 || !matches!(name, "bash" | "zsh" | "fish" | "sh" | "dash" | "ksh") {
        return None;
    }
    for task in [child, &process["foreground"]] {
        if task["pid"] != pid
            || task["name"] != name
            || task["argv0"].as_str()?.strip_prefix('-')? != name
            || task["path"].as_str()?.rsplit_once('/')?.1 != name
        {
            return None;
        }
    }
    Some(pid)
}

async fn idle_shell(
    socket: &Socket,
    method: &str,
    payload: &Value,
    view: &Value,
    inventory: &Value,
) -> Option<(String, u64)> {
    let id = shell_target(method, payload, view, inventory)?;
    let read = |method: &str| {
        socket.call(
            "block.method",
            json!({
                "session_id": payload["session_id"], "block_id": id, "method": method, "args": {}
            }),
        )
    };
    let (status, process) = tokio::join!(read("program_status"), read("process"));
    Some((id.to_owned(), login_shell_pid(&process.ok()?, &status.ok()?)?))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BulkKind {
    Tabs,
    Panes,
}

impl BulkKind {
    pub(crate) fn noun(self, count: usize) -> &'static str {
        match (self, count) {
            (Self::Tabs, 1) => "tab",
            (Self::Tabs, _) => "tabs",
            (Self::Panes, 1) => "pane",
            (Self::Panes, _) => "panes",
        }
    }
}

pub(crate) struct UndoableClose {
    idle: Option<(String, u64)>,
    method: &'static str,
    payload: Value,
    connection: u64,
    empty_confirmed: bool,
    implicit_end: ImplicitEnd,
    presenter: Option<CloseTicket>,
    presenter_tab: Option<String>,
    surface: Option<SurfaceTarget>,
    keep: Option<CloseKeeper>,
    hold: UndoHold,
    confirmed_revision: Option<u64>,
    confirmed_inventory: Option<Option<Vec<String>>>,
    required_layer: Option<String>,
    group: Option<(Arc<AtomicBool>, bool)>,
}

pub(crate) struct CloseRun {
    pub outcome_unknown: bool,
    pub completed: bool,
}

struct CloseFailure {
    error: anyhow::Error,
    outcome_unknown: bool,
    refused: bool,
}

impl From<anyhow::Error> for CloseFailure {
    fn from(error: anyhow::Error) -> Self {
        // A failed preflight cannot have sent the close, even if the preflight itself went unanswered.
        Self { error, outcome_unknown: false, refused: false }
    }
}

impl CloseFailure {
    fn from_close(error: anyhow::Error) -> Self {
        Self { outcome_unknown: control::is_outcome_unknown(&error), error, refused: false }
    }

    /// This app decided not to send the close, and `message` is the whole notice.
    fn refused(message: impl Into<String>) -> Self {
        Self { error: anyhow::Error::msg(message.into()), outcome_unknown: false, refused: true }
    }
}

fn failure_notice(method: &str, error: &anyhow::Error, outcome_unknown: bool) -> String {
    let target = match method {
        "session.destroy" => "session",
        "session.close_window" => "tab",
        _ => "pane",
    };
    if outcome_unknown {
        format!("Rex couldn’t confirm the close. Check whether the {target} is still open.")
    } else if control::is_not_submitted(error) || control::is_reply_lost(error) {
        // These errors name the API method, which can be a check made before the close.
        format!("Couldn’t close the {target}: The Rex connection changed")
    } else {
        format!("Couldn’t close the {target}: {error:#}")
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
            confirmed_revision: None,
            confirmed_inventory: None,
            idle: None,
            required_layer: None,
            group: None,
        }
    }

    fn in_group(mut self, gate: Arc<AtomicBool>, first: bool) -> Self {
        self.group = Some((gate, first));
        self
    }

    pub(crate) fn batch(&self) -> Option<&Arc<CloseBatch>> {
        match &self.keep {
            Some(CloseKeeper::Batch(batch)) => Some(batch),
            _ => None,
        }
    }

    pub(crate) fn in_layer(mut self, layer: &str) -> Self {
        self.required_layer = Some(layer.to_owned());
        self
    }

    fn layer_target_present(&self, view: &Value) -> bool {
        let Some(layer) = &self.required_layer else { return true };
        let block = self.payload["block_id"].as_str();
        block.is_some()
            && session::windows(view).flat_map(|tab| tab["layers"].as_array().into_iter().flatten()).any(|entry| {
                entry["layer_id"].as_str() == Some(layer)
                    && entry["blocks"]
                        .as_array()
                        .is_some_and(|blocks| blocks.iter().any(|item| item["block_id"].as_str() == block))
            })
    }

    pub(crate) fn needs_optional_prompt(&self) -> bool {
        !self.empty_confirmed
    }

    pub(crate) fn close_others_kind(&self) -> Option<BulkKind> {
        match self.keep.as_ref()? {
            CloseKeeper::Standalone { keep, .. } => Some(keep.kind()),
            CloseKeeper::Batch(batch) => Some(batch.kind()),
        }
    }

    fn retry_command(&self) -> &'static str {
        match (self.close_others_kind(), self.method) {
            (Some(BulkKind::Tabs), _) => "Choose Close Other Tabs again.",
            (Some(BulkKind::Panes), _) => "Choose Close Other Panes again.",
            (_, "session.destroy") => "Choose Close Session again.",
            (_, "session.close_window") => "Choose Close Tab again.",
            (_, "block.close") => "Choose Close Pane again.",
            _ => "Try again.",
        }
    }

    pub(crate) fn prompt_address(&self) -> (&str, u64) {
        (self.payload["session_id"].as_str().unwrap_or_default(), self.connection)
    }

    pub(crate) fn confirmed_at(mut self, revision: u64, inventory: Option<&Value>) -> Self {
        self.confirmed_revision = Some(revision);
        if self.method == "session.destroy" {
            self.confirmed_inventory = Some(inventory.and_then(inventory_ids));
        }
        self
    }

    fn target_label(&self, ws: &Workspace, view: &Value) -> String {
        let session = self.payload["session_id"].as_str().unwrap_or_default();
        let session_name = prompt_label(&ws.session_name(session));
        match self.method {
            "session.destroy" => format!("Close session “{session_name}”?"),
            "session.close_window" => {
                let id = self.payload["window_id"].as_str();
                let tab = session::windows(view).enumerate().find(|(_, tab)| tab["window_id"].as_str() == id);
                let name = tab
                    .map(|(index, tab)| {
                        if session == ws.shown_id() {
                            ws.window_name(tab, index)
                        } else if !session::has_default_label(tab) {
                            tab["label"]
                                .as_str()
                                .and_then(crate::activity::clean_title_text)
                                .unwrap_or_else(|| format!("Tab {}", index + 1))
                        } else {
                            format!("Tab {}", index + 1)
                        }
                    })
                    .unwrap_or_else(|| "tab".to_owned());
                format!("Close “{}” in “{session_name}”?", prompt_label(&name))
            }
            "block.close" => {
                let id = self.payload["block_id"].as_str().unwrap_or_default();
                let name = ws.block_presentation(id).title;
                format!("Close “{}” in “{session_name}”?", prompt_label(&name))
            }
            _ => "Close?".to_owned(),
        }
    }

    pub(crate) fn cancelled(&self, ws: &mut Workspace, cx: &mut Context<Workspace>) {
        if let Some(ticket) = self.presenter {
            ws.presented_close_settled(ticket, cx);
        }
        if self.method == "session.destroy" {
            ws.ending.remove(self.payload["session_id"].as_str().unwrap_or_default());
        }
    }

    fn prompt_summary(&self, view: &Value, inventory: Option<&Value>) -> Option<(u64, String)> {
        let session = self.payload["session_id"].as_str()?;
        let snapshot = rex_core::view::SessionView::of(view);
        if snapshot.session_id() != Some(session) {
            return None;
        }
        let revision = view["revision"].as_u64()?;
        let detail = match self.method {
            "session.destroy" => match inventory.and_then(inventory_ids) {
                Some(ids) => {
                    let items = if ids.len() == 1 { "item" } else { "items" };
                    format!("This will close {} {items}, including any panes and their programs.", ids.len())
                }
                None => "Rex could not determine how many items will close.".to_owned(),
            },
            "session.close_window" => {
                let tab = snapshot.window(self.payload["window_id"].as_str()?)?;
                let count = tab.raw()["layers"].as_array().and_then(|layers| {
                    layers.iter().try_fold(0, |count, layer| {
                        let blocks = layer["blocks"].as_array()?;
                        blocks.iter().all(|block| block["block_id"].as_str().is_some()).then_some(count + blocks.len())
                    })
                });
                match count {
                    Some(1) => "This will end 1 pane and its programs.".to_owned(),
                    Some(count) => format!("This will end {count} panes and their programs."),
                    None => "Rex could not determine how many panes will close.".to_owned(),
                }
            }
            "block.close" => {
                let id = self.payload["block_id"].as_str()?;
                let found =
                    inventory.and_then(inventory_ids).is_some_and(|blocks| blocks.iter().any(|block| block == id));
                if !found && snapshot.window_of(id).is_none() {
                    return None;
                }
                "This will end 1 pane and its programs.".to_owned()
            }
            _ => return None,
        };
        Some((revision, format!("{detail} Programs can change before the close.")))
    }

    pub(crate) fn with_extended_undo(mut self) -> Self {
        self.hold = UndoHold::Extended;
        self
    }

    #[cfg(test)]
    pub(crate) fn test_request(&self) -> (&'static str, &Value) {
        (self.method, &self.payload)
    }

    #[cfg(test)]
    pub(crate) fn test_hold(&self) -> UndoHold {
        self.hold
    }

    pub(crate) fn other(
        keep: impl Into<CloseKeeper>,
        target: &str,
        connection: u64,
        implicit_end: ImplicitEnd,
    ) -> Self {
        let keep = keep.into();
        let (method, field) = keep.kept().address();
        let payload = json!({"session_id": keep.session(), (field): target});
        Self { keep: Some(keep), ..Self::new(method, payload, connection, implicit_end) }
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

    pub(crate) async fn run_close(
        self,
        replies: &mpsc::UnboundedSender<Msg>,
        attachments: &crate::attachments::Attachments,
    ) -> CloseRun {
        let (method, connection, presenter) = (self.method, self.connection, self.presenter);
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
                CloseRun { outcome_unknown: false, completed: submitted }
            }
            Err(CloseFailure { error, outcome_unknown, refused }) => {
                if let Some(ticket) = presenter.filter(|_| !outcome_unknown) {
                    let _ = replies.send(Msg::PresentedCloseSettled(ticket));
                }
                let notice = if refused { error.to_string() } else { failure_notice(method, &error, outcome_unknown) };
                let _ = replies.send(Msg::Status(notice));
                if method == "session.destroy" {
                    let _ = replies.send(Msg::SessionKept { connection, session });
                }
                CloseRun { outcome_unknown, completed: false }
            }
        }
    }

    async fn request(
        mut self,
        attachments: &crate::attachments::Attachments,
        session: &str,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> Result<bool, CloseFailure> {
        if let Some((gate, first)) = &self.group {
            if !*first && !gate.load(Ordering::SeqCst) {
                return Ok(false);
            }
            gate.store(false, Ordering::SeqCst);
        }
        let mut attach = attachments.begin(self.connection).await?;
        self.payload = attach.socket.undoable_with_hold(self.payload, self.hold)?;
        let view = attach.attach_without_ownership(session).await?;
        if self.confirmed_revision.is_some_and(|revision| view["revision"].as_u64() != Some(revision)) {
            attach.release_idle(session).await;
            return Err(CloseFailure::refused(format!("The session changed. {}", self.retry_command())));
        }
        if !self.layer_target_present(&view) {
            attach.release_idle(session).await;
            return Ok(false);
        }
        if let Some(keep) = self.keep.as_ref().map(CloseKeeper::kept) {
            // The queue can wait behind another mutation. Check both IDs in Rex's view, not its focus.
            let view = rex_core::view::SessionView::of(&view);
            let (_, field) = keep.address();
            let targets = (view.session_id() == Some(session)).then(|| keep.targets(view)).flatten();
            let Some(targets) = targets else {
                attach.release_idle(session).await;
                return Err(CloseFailure::refused("The tab or pane to keep is no longer in place."));
            };
            if !self.payload[field].as_str().is_some_and(|id| targets.contains(&id)) {
                attach.release_idle(session).await;
                if let Some((gate, _)) = &self.group {
                    gate.store(true, Ordering::SeqCst);
                }
                return Ok(false);
            }
            attach.close(self.method, session, self.payload).await.map_err(CloseFailure::from_close)?;
            if let Some((gate, _)) = &self.group {
                gate.store(true, Ordering::SeqCst);
            }
            return Ok(true);
        }
        if self.method == "session.destroy" {
            if let Some(expected) = &self.confirmed_inventory {
                let current = attach.socket.call("session.list_blocks", json!({"session_id": session})).await.ok();
                if expected.is_none() || current.as_ref().and_then(inventory_ids).as_ref() != expected.as_ref() {
                    attach.release_idle(session).await;
                    return Err(CloseFailure::refused(
                        "The session’s panes changed or couldn’t be checked. Choose Close Session again.",
                    ));
                }
            }
            if let Some(tab) = &self.presenter_tab {
                let view = rex_core::view::SessionView::of(&view);
                if view.session_id() != Some(session) || view.window(tab).is_none() {
                    attach.release_idle(session).await;
                    return Err(CloseFailure::refused("The tab window's tab is no longer in the session."));
                }
            }
            // An earlier close on this queue may have emptied the session.
            if !self.empty_confirmed && session::windows(&view).next().is_none() {
                attach.release_idle(session).await;
                return Err(CloseFailure::refused(
                    "The session has no tabs. Choose Close Session again to confirm discarding any held panes.",
                ));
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
        if let Some(expected) = &self.idle {
            // Input or another client may have changed the target while this close waited in the queue.
            let current = async {
                let inventory = attach.socket.call("session.list_blocks", json!({"session_id": session})).await.ok()?;
                let shell = idle_shell(&attach.socket, self.method, &self.payload, &view, &inventory).await?;
                let latest = session::unwrap_view(
                    attach.socket.call("session.view", json!({"session_id": session})).await.ok()?,
                );
                (latest["session_id"] == session && latest["revision"] == view["revision"]).then_some(shell)
            }
            .await;
            if current.as_ref() != Some(expected) {
                attach.release_idle(session).await;
                return Err(CloseFailure::refused(format!(
                    "Work changed or couldn’t be checked. {}",
                    self.retry_command()
                )));
            }
        }
        let connection = self.connection;
        let socket = attach.socket.clone();
        let notices = replies.clone();
        let session_id = session.to_owned();
        let implicit_end = self.implicit_end.clone();
        let lease = crate::attachments::close_lease(&self.payload);
        let submit = move || {
            if let Some(payload) = destroy_payload
                && let Some(answer) = implicit_end.submit(|| {
                    let _ = notices.send(Msg::SessionEnding { connection, session: session_id, after_move: false });
                    socket.request_close("session.destroy", payload)
                })
            {
                return ("session.destroy", answer);
            }
            (self.method, socket.request_close(self.method, self.payload))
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
        if let Some((gate, _)) = &self.group {
            gate.store(true, Ordering::SeqCst);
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

/// A press this soon after the question opens, or stops applying, was meant for what was there before.
const QUICK_ANSWER: Duration = Duration::from_millis(300);

pub(crate) struct ClosePrompt {
    title: SharedString,
    detail: SharedString,
    focus: FocusHandle,
    theme: Theme,
    /// How long presses do nothing once the question shows. Escape and Tab always work.
    wait: Duration,
    ready: Option<Instant>,
    /// The question no longer applies. It takes no answer and keeps the keys until it goes.
    expired: bool,
}

impl ClosePrompt {
    fn answer(&self, answer: usize, cx: &mut Context<Self>) {
        if !self.expired {
            cx.emit(PromptResponse(answer));
        }
    }

    fn expire(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.expired = true;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(QUICK_ANSWER).await;
            // Until a frame shows it gone, the question still looks like the place a key goes.
            cx.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(PromptResponse(0)));
            });
        })
        .detach();
    }
}

impl EventEmitter<PromptResponse> for ClosePrompt {}

impl Focusable for ClosePrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ClosePrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::settings_window::kit::{self, ButtonStyle};
        let ready = *self.ready.get_or_insert_with(|| {
            // A click can still reach the page before this one and take the focus back.
            window.focus(&self.focus, cx);
            cx.background_executor().now() + self.wait
        });
        let early = move |cx: &App| cx.background_executor().now() < ready;
        let button = |id: &'static str, label, style, answer| {
            kit::dialog_button(
                id,
                label,
                style,
                true,
                &self.theme,
                cx.listener(move |prompt, _, _, cx| prompt.answer(answer, cx)),
            )
            .map_element(|element| crate::bounds::watching(element, id).debug_selector(move || id.to_owned()))
        };
        div().size_full().occlude().bg(opaque_grey(0.0, 0.6)).flex().items_center().justify_center().px(px(16.0)).child(
            div()
                .id("close-policy-dialog")
                .role(Role::Dialog)
                .aria_label(self.title.clone())
                .aria_description(self.detail.clone())
                .track_focus(&self.focus)
                .capture_any_mouse_down(move |_, _, cx| {
                    if early(cx) {
                        cx.stop_propagation();
                    }
                })
                .capture_key_down(cx.listener(move |prompt, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        prompt.answer(0, cx);
                        cx.stop_propagation();
                    } else {
                        crate::a11y::dialog_tab(ev, &prompt.focus, window, cx);
                        // A key held since before the question was ready must not press its button.
                        if early(cx) || ev.is_held {
                            cx.stop_propagation();
                        }
                    }
                }))
                .w_full()
                .max_w(px(440.0))
                .rounded_lg()
                .bg(color(self.theme.bg))
                .text_color(color(self.theme.text))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                .child(div().text_sm().child(self.detail.clone()))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(button("keep-running", "Keep Running", ButtonStyle::Neutral, 0))
                        .child(button("confirm-close-policy", "Close", ButtonStyle::Primary, 1)),
                ),
        )
    }
}

impl Workspace {
    pub(crate) fn begin_close_policy_prompt(&mut self, closes: Vec<UndoableClose>, cx: &mut Context<Self>) {
        let Some(first) = closes.first() else {
            self.close_policy_pending = false;
            return;
        };
        let (session, connection) = first.prompt_address();
        let session = session.to_owned();
        let Some(attachments) = self.attachments.clone().filter(|_| self.current_control(connection)) else {
            self.close_policy_pending = false;
            for close in closes {
                close.cancelled(self, cx);
            }
            return;
        };
        let check = (closes.len() == 1
            && self.settings.close_policy == crate::settings::ClosePolicy::Busy
            && first.close_others_kind().is_none())
        .then(|| (first.method, first.payload.clone()));
        let worker = self.rt.spawn(async move {
            let Ok(mut tx) = attachments.begin(connection).await else { return (None, None, None) };
            let view = tx.attach_without_ownership(&session).await.ok();
            let inventory = tx.socket.call("session.list_blocks", json!({"session_id": session})).await.ok();
            let idle = match (check, &view, &inventory) {
                (Some((method, payload)), Some(view), Some(inventory)) => {
                    idle_shell(&tx.socket, method, &payload, view, inventory).await
                }
                _ => None,
            };
            tx.release_idle(&session).await;
            (view, inventory, idle)
        });
        let owner = self.surface.window_handle;
        cx.spawn(async move |this, cx| {
            let Ok((view, inventory, idle)) = worker.await else {
                let _ = this.update(cx, |ws, cx| {
                    ws.close_policy_pending = false;
                    for close in closes {
                        close.cancelled(ws, cx);
                    }
                    ws.toast("Could not check the close. Try again.", true);
                    cx.notify();
                });
                return;
            };
            let mut closes = closes;
            let Some((revision, detail)) = view
                .as_ref()
                .filter(|v| closes.iter().all(|close| close.layer_target_present(v)))
                .and_then(|v| closes.first()?.prompt_summary(v, inventory.as_ref()))
            else {
                let _ = this.update(cx, |ws, cx| {
                    ws.close_policy_pending = false;
                    for close in closes {
                        close.cancelled(ws, cx);
                    }
                    ws.toast("Could not confirm what would close. Try again.", true);
                    cx.notify();
                });
                return;
            };
            let detail = if let Some(kind) = closes.first().and_then(UndoableClose::close_others_kind) {
                format!(
                    "This will close {} {} and their programs. Programs can change before the close.",
                    closes.len(),
                    kind.noun(closes.len())
                )
            } else if closes.len() > 1 {
                format!(
                    "This will end {} panes and their programs. Programs can change before the close.",
                    closes.len()
                )
            } else {
                detail
            };
            let Ok(Some(answer)) = owner.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    let (_, connection) = closes[0].prompt_address();
                    if !ws.current_control(connection) || ws.quick_dialog_open(window) {
                        return None;
                    }
                    if idle.is_some() && ws.settings.close_policy == crate::settings::ClosePolicy::Busy {
                        closes[0].idle = idle;
                        return Some(None);
                    }
                    let title = if let Some(kind) = closes[0].close_others_kind() {
                        let session = closes[0].prompt_address().0;
                        let name = prompt_label(&ws.session_name(session));
                        match (kind, closes.len()) {
                            (BulkKind::Tabs, 1) => format!("Close the other tab in “{name}”?"),
                            (BulkKind::Tabs, count) => format!("Close the {count} other tabs in “{name}”?"),
                            (BulkKind::Panes, 1) => format!("Close the other pane in “{name}”?"),
                            (BulkKind::Panes, count) => format!("Close the {count} other panes in “{name}”?"),
                        }
                    } else if closes.len() > 1 {
                        let session = closes[0].prompt_address().0;
                        format!("Close floating panes in “{}”?", prompt_label(&ws.session_name(session)))
                    } else {
                        closes[0].target_label(ws, view.as_ref().unwrap())
                    };
                    Some(Some(ws.show_close_prompt(title, detail, Duration::ZERO, window, cx)))
                })
                .ok()
                .flatten()
            }) else {
                let _ = this.update(cx, |ws, cx| {
                    ws.close_policy_pending = false;
                    for close in closes {
                        close.cancelled(ws, cx);
                    }
                });
                return;
            };
            let accepted = match answer {
                Some(answer) => answer.await == Ok(1),
                None => true,
            };
            let seen = Some((revision, inventory));
            let _ = this.update(cx, |ws, cx| ws.settle_close_prompt(closes, accepted, seen, cx));
        })
        .detach();
    }

    /// Asks whatever **Closing work** says: the window can't tell what still runs in a session with no tabs.
    fn ask_to_close_empty(&mut self, session: &str, connection: u64, cx: &mut Context<Self>) {
        if self.close_policy_pending {
            return;
        }
        self.close_policy_pending = true;
        let mut close = UndoableClose::session(json!({"session_id": session}), connection, true);
        close.confirmed_revision = self.seen_empty_at(session);
        let title = close.target_label(self, &Value::Null);
        let detail = match close.confirmed_revision {
            Some(_) => "It has no tabs, but anything still running in it will stop.",
            None => "Anything still running in it will stop.",
        };
        // The palette and the menu give the focus back first, and the prompt returns it there.
        let (this, owner) = (cx.weak_entity(), self.surface.window_handle);
        cx.defer(move |cx| {
            let answer = owner.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    let clear = ws.current_control(connection) && !ws.quick_dialog_open(window);
                    clear.then(|| ws.show_close_prompt(title, detail.to_owned(), QUICK_ANSWER, window, cx))
                })
            });
            let answer = answer.ok().and_then(Result::ok).flatten();
            cx.spawn(async move |cx| {
                let accepted = match answer {
                    Some(answer) => answer.await == Ok(1),
                    None => false,
                };
                let _ = this.update(cx, |ws, cx| ws.settle_close_prompt(vec![close], accepted, None, cx));
            })
            .detach();
        });
    }

    /// For a question about a host the window has left.
    pub(crate) fn expire_close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.close_prompt.take() {
            let _ = prompt.update(cx, |prompt, cx| prompt.expire(window, cx));
        }
    }

    fn show_close_prompt(
        &mut self,
        title: String,
        detail: String,
        wait: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<usize> {
        let prompt = cx.new(|cx| ClosePrompt {
            title: title.clone().into(),
            detail: detail.clone().into(),
            focus: cx.focus_handle(),
            theme: self.theme.clone(),
            wait,
            ready: None,
            expired: false,
        });
        self.close_prompt = Some(prompt.downgrade());
        cx.set_prompt_builder(move |_, _, _, _, handle, window, cx| handle.with_view(prompt.clone(), window, cx));
        window.activate_window();
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &["Keep Running", "Close"], cx);
        cx.reset_prompt_builder();
        answer
    }

    /// `seen` is the revision and inventory the question was about, when the first close doesn't hold them yet.
    fn settle_close_prompt(
        &mut self,
        mut closes: Vec<UndoableClose>,
        accepted: bool,
        seen: Option<(u64, Option<Value>)>,
        cx: &mut Context<Self>,
    ) {
        self.close_policy_pending = false;
        let (_, connection) = closes[0].prompt_address();
        if accepted && self.current_control(connection) {
            let gate = Arc::new(AtomicBool::new(false));
            let mut first = closes.remove(0).in_group(gate.clone(), true);
            if let Some((revision, inventory)) = seen {
                first = first.confirmed_at(revision, inventory.as_ref());
            }
            let ending = (first.method == "session.destroy").then(|| first.prompt_address().0.to_owned());
            let ticket = first.presenter;
            if self.enqueue_close(first) {
                if let Some(session) = ending {
                    self.ending.insert(session);
                }
                for close in closes {
                    self.enqueue_close(close.in_group(gate.clone(), false));
                }
            } else {
                if let Some(ticket) = ticket {
                    self.presented_close_settled(ticket, cx);
                }
                for close in closes {
                    close.cancelled(self, cx);
                }
                self.toast("Could not queue the close.", true);
            }
        } else {
            for close in closes {
                close.cancelled(self, cx);
            }
        }
        cx.notify();
    }
}

impl Workspace {
    pub(crate) fn close_others_command(&mut self, panes: bool) {
        let Some((keep, targets)) = self.close_others_targets(panes) else { return };
        let Some(connection) = self.close_connection() else { return };
        let session = self.shown_id().to_owned();
        self.queue_close_others(keep, targets, &session, connection);
    }

    pub(crate) fn close_others_targets(&mut self, panes: bool) -> Option<(CloseOthers, Vec<String>)> {
        let tab = self.stage_tab()?;
        let pane = panes.then(|| tab.focused_block_id().map(str::to_owned)).flatten();
        if panes && pane.is_none() {
            return None;
        }
        let keep = CloseOthers { tab: tab.id()?.to_owned(), pane };
        let targets: Vec<String> = keep.targets(self.snapshot())?.into_iter().map(str::to_owned).collect();
        if targets.is_empty() {
            self.toast(if panes { "No other panes" } else { "No other tabs" }, false);
            return None;
        }
        Some((keep, targets))
    }

    pub(crate) fn queue_close_others(
        &mut self,
        keep: CloseOthers,
        targets: Vec<String>,
        session: &str,
        connection: u64,
    ) -> bool {
        self.queue_bulk_close(keep, targets, session, connection)
    }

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

    /// The revision at which this window last saw `session` with no tabs.
    fn seen_empty_at(&self, session: &str) -> Option<u64> {
        if session == self.shown_id() {
            return empty_revision(self.snapshot().raw(), session);
        }
        match self.sidebar_state.tabs_of(session)? {
            SessionTabsState::Loaded { revision, tabs, .. } if tabs.is_empty() => Some(*revision),
            _ => None,
        }
    }

    /// Closes `session` and everything in it. The shown session hands the
    /// window over as it does when anything else closes it.
    pub(crate) fn close_session(&mut self, session: &str, cx: &mut Context<Self>) {
        if self.is_quick_terminal() {
            return;
        }
        let Some(connection) = self.close_connection() else { return };
        if self.ending.contains(session) {
            return;
        }
        if self.needs_session_close_confirmation(session) {
            self.ask_to_close_empty(session, connection, cx);
            return;
        }
        if !self.settings.close_policy.checks_work() {
            self.ending.insert(session.to_owned());
        }
        let payload = json!({"session_id": session});
        if !self.queue_close(UndoableClose::session(payload, connection, false)) {
            self.ending.remove(session);
        }
    }

    #[cfg(test)]
    pub(crate) fn accept_empty_close(&mut self, session: &str, cx: &mut Context<Self>) {
        let connection = self.close_connection().unwrap();
        let close = UndoableClose::session(json!({"session_id": session}), connection, true);
        self.settle_close_prompt(vec![close], true, None, cx);
    }

    pub(crate) fn close_session_from_presenter(&mut self, session: String, tab: String, connection: u64) {
        if self.ending.contains(&session) {
            return;
        }
        if !self.settings.close_policy.checks_work() {
            self.ending.insert(session.clone());
        }
        let mut close = UndoableClose::session(json!({"session_id": session}), connection, false);
        close.presenter_tab = Some(tab);
        if !self.queue_close(close) {
            self.ending.remove(&session);
        }
    }

    /// A newer empty view can be the result of a transfer rather than this
    /// close. Keep the session if the revisions differ or if it's the only one.
    pub(crate) fn close_if_emptied(&mut self, session: String, after: EmptyAfter) {
        if !self.implicit_end.allowed() {
            return;
        }
        let (Some(connection), Some(attachments)) = (self.close_connection(), self.attachments.clone()) else { return };
        let (revision, after_move) = match after {
            EmptyAfter::Shown(revision) => (revision, false),
            EmptyAfter::Moved(revision) => (revision, true),
        };
        // Close session keeps the host's last session, though a window
        // opened for its program still closes, unless the program moved away.
        let closes_window = !after_move && self.closes_with(&session);
        if !closes_window && !self.sessions.entries.iter().any(|entry| entry.id != session) {
            return;
        }
        let cleanup = EmptyCleanup::new(revision, self.msg_tx.clone(), self.implicit_end.clone())
            .closing_window(closes_window)
            .after_move(after_move);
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
        const HEADING: f32 = 28.0;
        const BUTTON: f32 = 30.0;
        const GAP: f32 = 14.0;
        const BUTTONS_GAP: f32 = 18.0;
        // The figure sits above the middle, where the eye takes it as centered.
        const LIFT: f32 = 30.0;
        const ROOM: f32 = 12.0 + FIGURE_HEIGHT + GAP + HEADING + BUTTONS_GAP + BUTTON + LIFT;

        let on_accent = theme.on_accent();
        let hover_bg = alpha(theme.text, if theme.dark { 0.12 } else { 0.10 });
        let button = |id: &'static str, label: &'static str| {
            crate::bounds::watching(
                div()
                    .id(id)
                    .debug_selector(|| id.into())
                    .role(Role::Button)
                    .aria_label(label)
                    .flex_none()
                    .h(px(BUTTON))
                    .px(px(14.0))
                    .rounded(px(7.0))
                    .text_size(px(12.5))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .child(label),
                id,
            )
        };
        let title = SharedString::from(format!("Nothing open in {}", self.session_label()));
        let heading = div()
            .id("empty-session-title")
            .debug_selector(|| "empty-session-title".into())
            .role(Role::Heading)
            .aria_label(title.clone())
            .flex_none()
            .max_w_full()
            .px(px(24.0))
            .truncate()
            .line_height(px(HEADING))
            .text_size(px(19.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(theme.text))
            .child(title);
        let buttons = self.allows_quick_command(&Command::NewTab).then(|| {
            div()
                .flex_none()
                .mt(px(BUTTONS_GAP))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    button("empty-session-new-tab", "New Tab")
                        .bg(color(theme.accent))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(on_accent)
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|ws, _, _, cx| ws.command(Command::NewTab, cx)))
                        .children(self.keys.hint(&Command::NewTab).map(|hint| {
                            crate::keycaps::keycaps(&hint, on_accent).debug_selector(|| "empty-session-shortcut".into())
                        })),
                )
                .child(
                    button("empty-session-close", "Close Session")
                        .bg(alpha(theme.text, if theme.dark { 0.08 } else { 0.06 }))
                        .border_1()
                        .border_color(alpha(theme.faint, 0.25))
                        .text_color(color(theme.text))
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.command_in(Command::CloseSession, window, cx);
                            cx.notify();
                        })),
                )
        });
        let figure = layers(theme.chrome, theme.text, theme.faint, self.high_contrast);
        let column = move |area: Size<Pixels>, window: &mut Window, cx: &mut App| {
            let roomy = area.height >= px(ROOM);
            div()
                .id("empty-session")
                .size_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .when(roomy, |d| {
                    let figure = raised_robot(figure, window, cx);
                    d.pb(px(LIFT)).child(figure.debug_selector(|| "empty-session-figure".into()).mb(px(GAP)))
                })
                .child(heading)
                .children(buttons)
        };
        container_query(column).flex_1().min_w_0().into_any_element()
    }
}

#[cfg(test)]
mod tests;
