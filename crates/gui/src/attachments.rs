//! A window's direct attachments. Watching all sessions does not keep pane
//! or tab undo history alive; detaching from their session frees it.

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::Duration,
};

use rex_core::control::{self, Control};
use rex_core::session::AttachOutcome;
use serde_json::{Value, json};
use tokio::{
    sync::{Mutex, MutexGuard},
    time::{Instant, sleep_until},
};

use crate::closing::EmptyCleanup;

mod undo;
pub(crate) use undo::{UndoBlock, UndoConsent};

// preview.25 restores at 59.5 s and refuses at 60.5 s. Count from the
// reply, with a margin before freeing the session.
const EXPIRY_MARGIN: Duration = Duration::from_secs(1);
const HOLD_FOR: Duration = Duration::from_secs(60).saturating_add(EXPIRY_MARGIN);

pub(crate) fn close_lease(payload: &Value) -> Duration {
    // Use the argument selected for this connection. Older servers always
    // get a boolean, even when the client requested a longer hold.
    match payload["undoable_for_secs"].as_u64() {
        Some(seconds) => Duration::from_secs(seconds) + EXPIRY_MARGIN,
        None => HOLD_FOR,
    }
}

#[derive(Clone)]
pub(crate) struct Attachments(Arc<Gate>);

struct Gate {
    control: Control,
    leases: Mutex<Leases>,
    // Restart checks run on the UI thread and can't wait for an attachment RPC.
    // Undo belongs to the client even when session.destroy removed its lease.
    undo: std::sync::Mutex<undo::History>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShownLease {
    Confirmed,
    NeedsAttach,
    // A view read is safe here but does not prove that a direct attach took effect.
    Unanswered,
}

impl ShownLease {
    pub(crate) fn observe_attached_clients(&mut self, client: &str, list: &Value) {
        if *self == Self::Unanswered
            && list["clients"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["client_id"].as_str() == Some(client)))
        {
            *self = Self::Confirmed;
        }
    }

    pub(crate) fn after_attach(result: &anyhow::Result<Value>) -> Self {
        match result {
            Ok(_) => Self::Confirmed,
            Err(e) if control::is_outcome_unknown(e) => Self::Unanswered,
            Err(_) => Self::NeedsAttach,
        }
    }
}

struct Leases {
    connection: u64,
    shown: String,
    shown_lease: ShownLease,
    // An expired entry can also represent an attachment awaiting immediate
    // release (for example, after a refused close with no earlier history).
    deadlines: HashMap<String, Instant>,
    unconfirmed: HashMap<String, usize>,
    empty_after_exit: HashMap<String, EmptyCleanup>,
    forward_holds: HashMap<String, Vec<Weak<String>>>,
}

impl Leases {
    fn reconnect(&mut self, connection: u64, client_since: u64) -> bool {
        let resumed = (client_since..connection).contains(&self.connection);
        self.connection = connection;
        self.forward_holds.clear();
        if !resumed {
            self.deadlines.clear();
            self.unconfirmed.clear();
            self.empty_after_exit.clear();
            self.shown_lease = ShownLease::NeedsAttach;
        }
        resumed
    }

    fn show(&mut self, session: &str, now: Instant) -> Option<String> {
        self.shown_lease = ShownLease::Confirmed;
        if self.shown == session {
            return None;
        }
        let old = std::mem::replace(&mut self.shown, session.to_owned());
        self.deadlines.entry(old.clone()).or_insert(now);
        Some(old)
    }

    fn forward_hold(&mut self, session: &str, block: String) -> Arc<String> {
        let block = Arc::new(block);
        self.forward_holds.entry(session.to_owned()).or_default().push(Arc::downgrade(&block));
        block
    }

    fn forward_blocks(&self, session: &str) -> impl Iterator<Item = Arc<String>> + '_ {
        self.forward_holds.get(session).into_iter().flatten().filter_map(Weak::upgrade)
    }

    fn release(&mut self, session: &str, now: Instant) -> bool {
        if let Some(holds) = self.forward_holds.get_mut(session) {
            holds.retain(|hold| hold.strong_count() > 0);
            if !holds.is_empty() {
                return false;
            }
            self.forward_holds.remove(session);
        }
        if self.has_hold(session, now) || !self.deadlines.contains_key(session) {
            return false;
        }
        self.deadlines.remove(session);
        session != self.shown
    }

    fn take_due_cleanup(&mut self, session: &str, now: Instant) -> Option<EmptyCleanup> {
        if self.has_hold(session, now) { None } else { self.empty_after_exit.remove(session) }
    }

    /// Move replies can arrive out of order, and an older empty revision can no longer match.
    fn hold_cleanup(&mut self, session: &str, cleanup: EmptyCleanup) {
        if self.empty_after_exit.get(session).is_none_or(|held| held.revision() <= cleanup.revision()) {
            self.empty_after_exit.insert(session.to_owned(), cleanup);
        }
    }

    fn extend_hold(&mut self, session: &str, deadline: Instant) -> bool {
        // A later close with a shorter hold cannot release an older one.
        if self.deadlines.get(session).is_some_and(|existing| *existing >= deadline) {
            return false;
        }
        self.deadlines.insert(session.to_owned(), deadline);
        true
    }

    fn has_hold(&self, session: &str, now: Instant) -> bool {
        self.unconfirmed.contains_key(session) || self.deadlines.get(session).is_some_and(|deadline| *deadline > now)
    }
}

/// Requests in one transaction belong to the socket the transaction started on.
#[derive(Clone)]
pub(crate) struct Socket {
    control: Control,
    connection: u64,
}

impl Socket {
    pub(crate) fn new(control: Control, connection: u64) -> Self {
        Self { control, connection }
    }

    pub(crate) async fn call(&self, method: &str, payload: Value) -> anyhow::Result<Value> {
        self.control.call_on_connection(self.connection, method, payload).await
    }

    pub(crate) fn revision(&self) -> anyhow::Result<u64> {
        Ok(self.control.info_on_connection(self.connection)?.revision)
    }

    pub(crate) fn request(
        &self,
        method: &str,
        payload: Value,
    ) -> impl Future<Output = anyhow::Result<Value>> + Send + use<> {
        self.control.request_on_connection(self.connection, method, payload)
    }

    pub(crate) fn request_close(
        &self,
        method: &str,
        payload: Value,
    ) -> impl Future<Output = (anyhow::Result<Value>, Option<control::LateClose>)> + Send + use<> {
        self.control.request_undoable_close(self.connection, method, payload)
    }

    pub(crate) fn undoable_with_hold(
        &self,
        payload: Value,
        hold: rex_core::session::close::UndoHold,
    ) -> anyhow::Result<Value> {
        rex_core::session::close::undoable_with_hold(&self.control, self.connection, payload, hold)
    }

    pub(crate) fn create(
        &self,
        input: rex_core::session::create::CreateSession,
    ) -> impl Future<Output = anyhow::Result<String>> + Send + use<> {
        let create = self.control.prepare_creation(self.connection).map(|action| action.with(input));
        async move { create?.session_id().await }
    }

    pub(crate) fn new_window(
        &self,
        input: rex_core::session::create::NewWindow,
    ) -> impl Future<Output = anyhow::Result<rex_core::session::create::CreatedWindow>> + Send + use<> {
        let create = self.control.prepare_creation(self.connection).map(|action| action.with(input));
        async move { create?.send().await }
    }

    pub(crate) async fn list_sessions(&self) -> anyhow::Result<(Vec<rex_core::session::SessionEntry>, u64)> {
        rex_core::session::list_sessions_on_connection(&self.control, self.connection).await
    }

    /// Rex hides another client's Undo Close holds, so any attachment but ours may have one.
    pub(crate) async fn no_other_client(&self, session: &str) -> bool {
        let Some(client) = self.control.client_on_connection(self.connection) else { return false };
        let list = self.call("session.list_clients", json!({"session_id": session})).await;
        list.is_ok_and(|list| match list.get("clients") {
            Some(Value::Null) => true,
            Some(Value::Array(rows)) => rows.iter().all(|row| row["client_id"].as_str() == Some(&client)),
            _ => false,
        })
    }

    async fn attach(&self, session: &str) -> anyhow::Result<Value> {
        let attached = self.call("session.attach", json!({"session_id": session})).await?;
        Ok(attached["view"].clone())
    }

    async fn read_shown_view(&self, session: &str) -> anyhow::Result<Value> {
        self.call("session.view", json!({"session_id": session})).await
    }
}

/// A dial block needs a direct attachment even when another session is shown.
/// Dropping the last forward lets the usual idle-session cleanup detach it.
pub(crate) struct ForwardAttachment {
    gate: Attachments,
    connection: u64,
    session: String,
    block: Option<Arc<String>>,
    runtime: tokio::runtime::Handle,
}

impl Drop for ForwardAttachment {
    fn drop(&mut self) {
        drop(self.block.take());
        let (gate, connection, session) = (self.gate.clone(), self.connection, std::mem::take(&mut self.session));
        self.runtime.spawn(async move {
            if let Ok(mut tx) = gate.begin(connection).await {
                tx.release_idle(&session).await;
            }
        });
    }
}

pub(crate) struct Transaction<'a> {
    gate: &'a Attachments,
    leases: MutexGuard<'a, Leases>,
    pub(crate) socket: Socket,
}

/// The pinned check result. A view alone cannot prove that the lease was confirmed.
pub struct ShownCheck {
    connection: u64,
    session: String,
    view: Option<Value>,
}

impl ShownCheck {
    pub(crate) fn target(&self) -> (u64, &str) {
        (self.connection, &self.session)
    }

    pub(crate) fn succeeded(&self) -> bool {
        self.view.is_some()
    }

    pub(crate) fn into_view(self) -> Option<Value> {
        self.view
    }
}

impl Attachments {
    pub(crate) fn new(control: Control, connection: u64, shown: String) -> Self {
        let leases = Leases {
            connection,
            shown,
            unconfirmed: HashMap::new(),
            shown_lease: ShownLease::Confirmed,
            deadlines: HashMap::new(),
            empty_after_exit: HashMap::new(),
            forward_holds: HashMap::new(),
        };
        Self(Arc::new(Gate { control, leases: Mutex::new(leases), undo: Default::default() }))
    }

    fn current(&self, connection: u64) -> bool {
        self.0.control.is_up() && self.0.control.connection() == connection
    }

    pub(crate) fn socket_on(&self, connection: u64) -> Socket {
        Socket::new(self.0.control.clone(), connection)
    }

    fn transaction<'a>(&'a self, leases: MutexGuard<'a, Leases>) -> Transaction<'a> {
        let socket = self.socket_on(leases.connection);
        Transaction { gate: self, leases, socket }
    }

    pub(crate) async fn begin(&self, connection: u64) -> anyhow::Result<Transaction<'_>> {
        let leases = self.0.leases.lock().await;
        anyhow::ensure!(leases.connection == connection && self.current(connection), "The Rex connection changed");
        Ok(self.transaction(leases))
    }

    pub(crate) async fn confirm_shown(&self, connection: u64, session: String) -> ShownCheck {
        let view = match self.begin(connection).await {
            Ok(mut attach) => attach.confirmed_shown_view(&session).await,
            Err(_) => None,
        };
        ShownCheck { connection, session, view }
    }

    pub(crate) async fn reconnect(
        &self,
        connection: u64,
        client_since: u64,
    ) -> anyhow::Result<(Transaction<'_>, bool)> {
        let mut leases = self.0.leases.lock().await;
        anyhow::ensure!(self.current(connection), "The Rex connection changed");
        // A claimed resume cannot preserve leases or undo history if the
        // control identified a different client in the handshake chain.
        let client_since =
            if self.0.control.retains_server_client(leases.connection) { client_since } else { connection };
        let resumed = leases.reconnect(connection, client_since);
        if resumed {
            // A confirmed resume inherits the attachments, but no task from
            // the old socket may send a detach on this one.
            for (session, deadline) in &leases.deadlines {
                self.schedule(connection, session, *deadline);
            }
        } else {
            *self.0.undo.lock().unwrap() = Default::default();
        }
        Ok((self.transaction(leases), resumed))
    }

    fn schedule(&self, connection: u64, session: &str, deadline: Instant) {
        let (weak, session) = (Arc::downgrade(&self.0), session.to_owned());
        tokio::spawn(async move {
            sleep_until(deadline).await;
            let Some(gate) = weak.upgrade().map(Self) else { return };
            if let Ok(mut tx) = gate.begin(connection).await {
                tx.release_idle(&session).await;
            }
        });
    }
}

impl Transaction<'_> {
    pub(crate) fn is_showing(&self, session: &str) -> bool {
        self.leases.shown == session && self.leases.shown_lease != ShownLease::NeedsAttach
    }

    pub(crate) fn keep_for_forward(&mut self, session: &str, block: String) -> ForwardAttachment {
        ForwardAttachment {
            gate: self.gate.clone(),
            connection: self.socket.connection,
            session: session.to_owned(),
            block: Some(self.leases.forward_hold(session, block)),
            runtime: tokio::runtime::Handle::current(),
        }
    }

    pub(crate) async fn attach_exact_pane(
        &mut self,
        session: &str,
        block: &str,
        outcome: &mut Option<AttachOutcome>,
        focus_wanted: impl FnOnce() -> bool,
    ) -> anyhow::Result<Option<Value>> {
        let view = match self.attach_without_ownership_observed(session, outcome).await {
            Ok(view) => view,
            Err(e) if matches!(control::rpc_error_code(&e), Some("not_found" | "session_not_found")) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if focus_wanted() && self.select_attached_pane(session, block, &view).await? {
            self.confirm_exact_pane(session, block).await
        } else {
            Ok(None)
        }
    }

    pub(crate) async fn select_attached_pane(&self, session: &str, block: &str, view: &Value) -> anyhow::Result<bool> {
        rex_core::session::select_attached_pane(&self.socket.control, self.socket.connection, session, block, view)
            .await
    }

    pub(crate) async fn confirm_exact_pane(&self, session: &str, block: &str) -> anyhow::Result<Option<Value>> {
        rex_core::session::confirmed_pane_view(&self.socket.control, self.socket.connection, session, block).await
    }

    pub(crate) fn recovered_attachment(&self) -> (&str, ShownLease) {
        (&self.leases.shown, self.leases.shown_lease)
    }

    /// A read of the direct attachment list can settle a lost attach reply;
    /// a session view or the global event subscription cannot.
    async fn confirmed_shown_view(&mut self, session: &str) -> Option<Value> {
        if self.leases.shown != session {
            return None;
        }
        if self.leases.shown_lease == ShownLease::Unanswered
            && let Some(client) = self.socket.control.client_on_connection(self.socket.connection)
            && let Ok(list) = self.socket.call("session.list_clients", json!({"session_id": session})).await
        {
            self.leases.shown_lease.observe_attached_clients(&client, &list);
        }
        if self.leases.shown_lease != ShownLease::Confirmed {
            return None;
        }
        self.socket.read_shown_view(&self.leases.shown).await.ok()
    }

    pub(crate) async fn recover_shown(
        &mut self,
        restoring: bool,
        resumed: bool,
        outcome: &mut Option<AttachOutcome>,
    ) -> anyhow::Result<Value> {
        let attached = if restoring && resumed {
            // Undo may have lost the attach reply. Neither an old lease nor a
            // session view proves whether this client is directly attached now.
            let client = self
                .socket
                .control
                .client_on_connection(self.socket.connection)
                .ok_or_else(|| anyhow::anyhow!("Rex did not identify the resumed client"))?;
            let list = self.socket.call("session.list_clients", json!({"session_id": self.leases.shown})).await?;
            let clients =
                list["clients"].as_array().ok_or_else(|| anyhow::anyhow!("Rex did not return the attached clients"))?;
            let attached = clients.iter().any(|row| row["client_id"].as_str() == Some(&client));
            if attached && matches!(self.leases.shown_lease, ShownLease::NeedsAttach | ShownLease::Unanswered) {
                self.leases.shown_lease = ShownLease::Confirmed;
            }
            attached
        } else {
            !restoring && self.leases.shown_lease != ShownLease::NeedsAttach
        };
        if attached {
            return self.socket.read_shown_view(&self.leases.shown).await;
        }
        anyhow::ensure!(self.gate.current(self.socket.connection), "The Rex connection changed");
        let result = self.socket.attach(&self.leases.shown).await;
        *outcome = Some(AttachOutcome::from_result(&result));
        // A later resume still needs a refused or unsent attach, but cannot
        // replay one whose outcome is unknown.
        self.leases.shown_lease = ShownLease::after_attach(&result);
        result
    }

    /// The UI accepted the switched view, even if the socket went away again
    /// before we received its acknowledgement.
    pub(crate) async fn shown(&mut self, session: &str) {
        if let Some(old) = self.leases.show(session, Instant::now()) {
            let forwards: Vec<_> = self.leases.forward_blocks(&old).collect();
            if !forwards.is_empty() {
                // Other clients may take over the panes, but the tunnel needs
                // this client to keep owning its dial block as well as stay attached.
                if let Ok(list) = self.socket.call("session.list_blocks", json!({"session_id": old})).await {
                    let disown: Vec<_> = list["blocks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|b| b["block_id"].as_str())
                        .filter(|id| !forwards.iter().any(|block| block.as_str() == *id))
                        .collect();
                    if !disown.is_empty() {
                        let _ = self
                            .socket
                            .call("session.disown_block", json!({"session_id": old, "block_ids": disown}))
                            .await;
                    }
                }
            } else if self.has_hold(&old) {
                // Keep the history, but give sizing back to other clients.
                let _ = self.socket.call("session.disown_block", json!({"session_id": old})).await;
            } else {
                self.release_idle(&old).await;
            }
        }
    }

    pub(crate) async fn attach_without_ownership(&mut self, session: &str) -> anyhow::Result<Value> {
        self.attach_without_ownership_observed(session, &mut None).await
    }

    pub(crate) async fn attach_without_ownership_observed(
        &mut self,
        session: &str,
        outcome: &mut Option<AttachOutcome>,
    ) -> anyhow::Result<Value> {
        self.attach_with_hold(session, outcome, HOLD_FOR).await
    }

    pub(crate) async fn view_for_tab_transfer(&mut self, session: &str) -> anyhow::Result<Value> {
        if session == self.leases.shown
            || self.has_hold(session)
            || self.leases.forward_blocks(session).next().is_some()
        {
            return self.socket.read_shown_view(session).await;
        }
        self.attach_with_hold(session, &mut None, Duration::ZERO).await
    }

    async fn attach_with_hold(
        &mut self,
        session: &str,
        outcome: &mut Option<AttachOutcome>,
        uncertain_hold: Duration,
    ) -> anyhow::Result<Value> {
        let view = self.socket.attach(session).await;
        *outcome = Some(AttachOutcome::from_result(&view));
        if session != self.leases.shown {
            if view.is_ok() || (uncertain_hold.is_zero() && view.as_ref().is_err_and(control::is_outcome_unknown)) {
                self.leases.deadlines.entry(session.to_owned()).or_insert_with(Instant::now);
            } else if !uncertain_hold.is_zero() && view.as_ref().is_err_and(|e| control::rpc_error_code(e).is_none()) {
                self.keep_until(session, Instant::now() + uncertain_hold);
            }
        }
        view
    }

    pub(crate) async fn close(&mut self, method: &str, session: &str, payload: Value) -> anyhow::Result<Value> {
        let lease = close_lease(&payload);
        let result = self.socket.request_close(method, payload).await;
        self.finish_close(method, session, lease, result).await
    }

    pub(crate) async fn finish_close(
        &mut self,
        method: &str,
        session: &str,
        lease: Duration,
        (result, late): (anyhow::Result<Value>, Option<control::LateClose>),
    ) -> anyhow::Result<Value> {
        match &result {
            Ok(_) => self.record_close(method, session, lease),
            Err(e) if control::is_outcome_unknown(e) => self.await_close(method, session, lease, late),
            Err(_) => self.release_idle(session).await,
        }
        result
    }

    fn keep_until(&mut self, session: &str, deadline: Instant) {
        if self.leases.extend_hold(session, deadline) {
            self.gate.schedule(self.socket.connection, session, deadline);
        }
    }

    pub(crate) fn has_hold(&self, session: &str) -> bool {
        self.leases.has_hold(session, Instant::now())
    }

    pub(crate) async fn clear_history(&mut self) {
        self.clear_confirmed_history();
        let sessions: Vec<_> = self.leases.deadlines.keys().cloned().collect();
        for session in sessions {
            self.release_idle(&session).await;
        }
    }

    pub(crate) async fn cleanup_after_hold(&mut self, session: &str, cleanup: EmptyCleanup) {
        if self.has_hold(session) {
            // If it was the only session when the shell exited, don't turn a
            // new session created during the hold into a reason to close it.
            match self.socket.other_session(session).await {
                Some(true) => self.leases.hold_cleanup(session, cleanup),
                Some(false) if cleanup.closes_window() => {
                    self.leases.hold_cleanup(session, cleanup.keeping_session());
                }
                _ => {}
            }
        } else {
            cleanup.run(&self.socket, session, self.socket.connection).await;
        }
    }

    pub(crate) async fn release_idle(&mut self, session: &str) {
        if !self.gate.current(self.socket.connection) {
            return;
        }
        if let Some(cleanup) = self.leases.take_due_cleanup(session, Instant::now()) {
            cleanup.run(&self.socket, session, self.socket.connection).await;
        }
        if self.leases.release(session, Instant::now()) {
            // Consume the entry before sending. An unanswered detach may
            // already have taken effect and must not be sent again.
            let result = self.socket.call("session.detach", json!({"session_id": session})).await;
            if !self.gate.current(self.socket.connection)
                && AttachOutcome::from_result(&result) == AttachOutcome::LocalFailure
            {
                // Resume can release an attachment whose detach never reached the old socket.
                self.leases.deadlines.insert(session.to_owned(), Instant::now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leases() -> Leases {
        Leases {
            connection: 1,
            shown: "a".into(),
            unconfirmed: HashMap::new(),
            shown_lease: ShownLease::Confirmed,
            deadlines: HashMap::new(),
            empty_after_exit: HashMap::new(),
            forward_holds: HashMap::new(),
        }
    }

    #[test]
    fn a_hidden_session_stays_attached_until_its_last_forward_ends() {
        let mut leases = leases();
        let now = Instant::now();
        let first = leases.forward_hold("a", "block:one".into());
        let second = leases.forward_hold("a", "block:two".into());
        assert_eq!(leases.forward_blocks("a").count(), 2);
        assert_eq!(leases.show("b", now).as_deref(), Some("a"));
        assert!(!leases.release("a", now));
        drop(first);
        assert!(!leases.release("a", now));
        drop(second);
        assert!(leases.release("a", now));
    }

    #[test]
    fn shown_session_is_never_released_even_on_a_same_id_switch() {
        let now = Instant::now();
        let mut leases = leases();
        leases.deadlines.insert("a".into(), now);
        assert_eq!(leases.show("a", now), None);
        assert!(!leases.release("a", now));
        assert_eq!(leases.show("b", now).as_deref(), Some("a"));
        assert!(leases.release("a", now));
        assert!(!leases.release("a", now), "detach is consumed once");
    }

    #[test]
    fn switching_to_another_restored_session_keeps_both_holds() {
        let now = Instant::now();
        let mut leases = leases();
        leases.deadlines.insert("a".into(), now + HOLD_FOR);
        leases.deadlines.insert("b".into(), now + HOLD_FOR);
        leases.show("b", now);
        assert!(!leases.release("a", now));
        leases.show("a", now);
        assert!(!leases.release("b", now));
        assert!(leases.release("b", now + HOLD_FOR));
        assert!(!leases.release("a", now + HOLD_FOR));
    }

    #[test]
    fn only_reconnects_to_the_same_server_client_inherit_leases() {
        let mut leases = leases();
        let deadline = Instant::now() + HOLD_FOR;
        leases.deadlines.insert("b".into(), deadline);
        assert!(leases.reconnect(3, 1), "an intermediate resumed socket can be skipped");
        assert_eq!(leases.deadlines.get("b"), Some(&deadline));
        assert!(!leases.reconnect(5, 4), "a skipped fresh socket broke continuity");
        assert!(!leases.release("b", deadline));
        assert_eq!(leases.shown, "a", "the UI is still showing the same session");
        assert!(leases.reconnect(6, 4));
        assert_eq!(leases.shown_lease, ShownLease::NeedsAttach);
    }

    #[test]
    fn a_resumed_socket_does_not_confirm_or_replay_an_unanswered_attachment() {
        let mut leases = leases();
        let timeout = control::Unanswered { waited: Duration::from_secs(1) };
        leases.shown_lease = ShownLease::after_attach(&Err(timeout.into()));
        assert!(leases.reconnect(2, 1));
        assert_eq!(leases.shown_lease, ShownLease::Unanswered);
        leases.show("a", Instant::now());
        assert_eq!(leases.shown_lease, ShownLease::Confirmed);
    }

    #[test]
    fn a_known_unsent_attach_is_still_needed_after_resume() {
        let mut leases = leases();
        leases.shown_lease = ShownLease::after_attach(&Err(anyhow::anyhow!("The Rex connection changed")));
        assert!(leases.reconnect(2, 1));
        assert_eq!(leases.shown_lease, ShownLease::NeedsAttach);
    }

    #[test]
    fn deferred_cleanup_follows_the_hold_across_resume_but_not_a_fresh_client() {
        let now = Instant::now();
        let deadline = now + HOLD_FOR;
        let mut leases = leases();
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        for id in ["a", "b"] {
            leases.deadlines.insert(id.into(), deadline);
            let permit = crate::closing::ImplicitEnd::new(crate::settings::LastTabClosing::CloseSession);
            leases.empty_after_exit.insert(id.into(), EmptyCleanup::new(3, tx.clone(), permit));
        }
        assert!(leases.reconnect(2, 1));
        assert!(leases.take_due_cleanup("a", now).is_none());
        assert!(leases.take_due_cleanup("a", deadline).is_some());
        assert!(leases.take_due_cleanup("a", deadline).is_none(), "a timer cannot retry a destroy");
        assert!(!leases.reconnect(3, 3));
        assert!(leases.take_due_cleanup("b", deadline).is_none());
    }

    #[test]
    fn a_standard_close_does_not_shorten_an_earlier_extended_hold() {
        let mut leases = leases();
        let now = Instant::now();
        let extended = close_lease(&json!({"undoable_for_secs":600}));
        assert_eq!(extended, Duration::from_secs(601));
        assert_eq!(close_lease(&json!({"undoable":true})), HOLD_FOR);
        assert_eq!(close_lease(&json!({"undoable_for_secs":60})), HOLD_FOR);
        assert!(leases.extend_hold("b", now + extended));
        assert!(!leases.extend_hold("b", now + Duration::from_secs(10) + HOLD_FOR));
        assert!(!leases.release("b", now + Duration::from_secs(75)));
        assert!(leases.release("b", now + extended));
    }

    #[test]
    fn an_old_timer_cannot_release_a_renewed_hold() {
        let now = Instant::now();
        let mut leases = leases();
        leases.deadlines.insert("b".into(), now + HOLD_FOR);
        let renewed = now + HOLD_FOR + Duration::from_secs(1);
        leases.deadlines.insert("b".into(), renewed);
        assert!(!leases.release("b", now + HOLD_FOR));
        assert!(leases.release("b", renewed));
    }
}
