//! Reads session inventories and tracks their events for the clients and attachment preflight.

use std::collections::HashSet;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::{
    control::{
        self, Control, OneShotError, ProbeError,
        dropped::{DroppedState, SnapshotRecovery},
    },
    event::{ServerEvent, SessionEvent},
};

use super::SOURCE_READ_TIMEOUT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry {
    pub id: String,
    pub label: String,
}

pub async fn list_sessions(ctl: &Control) -> Result<Vec<SessionEntry>> {
    Ok(list_sessions_seq(ctl).await?.0)
}

/// Probes `server` via an ephemeral control connection (`hello` ->
/// `session.list` -> Close frame) without registering events or reconnecting.
pub async fn probe_sessions(
    server: &str,
    name: &str,
    label: Option<&str>,
    timeout: std::time::Duration,
) -> std::result::Result<Vec<SessionEntry>, ProbeError> {
    probe_sessions_detailed(server, name, label, timeout).await.map_err(OneShotError::into_probe_error)
}

/// The same one-shot session probe, preserving a safe bare-host failure for display.
pub async fn probe_sessions_detailed(
    server: &str,
    name: &str,
    label: Option<&str>,
    timeout: std::time::Duration,
) -> std::result::Result<Vec<SessionEntry>, OneShotError> {
    let budget = crate::server::with_bare_host_probe_time(server, timeout);
    let (_, list) = control::one_shot_call_detailed(server, name, label, "session.list", json!({}), budget).await?;
    Ok(entries(&list["sessions"]))
}

/// The sessions, with the response's `seq` for combining them with events.
pub async fn list_sessions_seq(ctl: &Control) -> Result<(Vec<SessionEntry>, u64)> {
    let (list, seq) = ctl.call_seq("session.list", json!({})).await?;
    Ok((entries(&list["sessions"]), seq))
}

/// Best-effort read when there is no active workspace to refresh after a create.
pub async fn reconcile_session_list(ctl: &Control, connection: u64) {
    let _ = tokio::time::timeout(SOURCE_READ_TIMEOUT, async {
        if let Some(current) = ctl.wait_for_same_client(connection).await {
            let _ = list_sessions_on_connection(ctl, current).await;
        }
    })
    .await;
}

pub async fn list_sessions_on_connection(ctl: &Control, connection: u64) -> Result<(Vec<SessionEntry>, u64)> {
    let (list, seq) = ctl.call_seq_on_connection(connection, "session.list", json!({})).await?;
    Ok((entries(&list["sessions"]), seq))
}

/// Reads the complete inventory for callers that cannot use partial results.
pub async fn checked_list_sessions_on_connection(ctl: &Control, connection: u64) -> Result<Vec<SessionEntry>> {
    let list = ctl.call_on_connection(connection, "session.list", json!({})).await?;
    checked_entries(list["sessions"].as_array().context("missing session inventory")?)
}

/// Starts events from every session, block events included, without
/// joining any, and returns the sessions then. It must be the first request
/// on the connection. Block events are what carry other sessions' program
/// status, which only the `all` scope sends for sessions not attached.
pub async fn bootstrap(ctl: &Control) -> Result<(Vec<SessionEntry>, u64)> {
    bootstrap_on_connection(ctl, ctl.connection()).await
}

pub async fn bootstrap_on_connection(ctl: &Control, connection: u64) -> Result<(Vec<SessionEntry>, u64)> {
    let (r, seq) = bootstrap_reply(ctl, connection).await?;
    Ok((entries(&r["attach_all"]["sessions"]), seq))
}

/// Subscribes to session inventory without requesting terminal events for
/// other sessions. Like `bootstrap`, this must be the first request.
pub async fn bootstrap_session_list(ctl: &Control, connection: u64) -> Result<(Vec<SessionEntry>, u64)> {
    let args = json!({"event_scope": "session", "attach_session_ids": []});
    let (reply, seq) = ctl.call_seq_on_connection(connection, "session.bootstrap", args).await?;
    Ok((entries(&reply["attach_all"]["sessions"]), seq))
}

/// The inventory, watermark and process identity from the same pinned reply.
pub async fn bootstrap_inventory(
    ctl: &Control,
    connection: u64,
    strict: bool,
) -> Result<(Vec<SessionEntry>, u64, Option<String>)> {
    let (reply, seq) = bootstrap_reply(ctl, connection).await?;
    let rows = &reply["attach_all"]["sessions"];
    let sessions = if strict {
        checked_entries(rows.as_array().context("missing launch target inventory")?)?
    } else {
        entries(rows)
    };
    let instance_id = reply["server_status"]["instance_id"].as_str().filter(|id| !id.trim().is_empty());
    Ok((sessions, seq, instance_id.map(str::to_owned)))
}

async fn bootstrap_reply(ctl: &Control, connection: u64) -> Result<(Value, u64)> {
    let args = json!({"event_scope": "all", "attach_session_ids": []});
    ctl.call_seq_on_connection(connection, "session.bootstrap", args).await
}

/// Starts the events `bootstrap` does again, as a client the server started
/// over after a reconnect needs, and reads the sessions afresh.
pub async fn attach_all(ctl: &Control) -> Result<(Vec<SessionEntry>, u64)> {
    let (r, seq) = ctl.call_seq("session.attach_all", json!({"event_scope": "all"})).await?;
    Ok((entries(&r["sessions"]), seq))
}

/// Renews the session subscription only on the socket being recovered.
pub async fn attach_all_on_connection(ctl: &Control, connection: u64) -> Result<(Vec<SessionEntry>, u64)> {
    let (r, seq) = ctl.call_seq_on_connection(connection, "session.attach_all", json!({"event_scope": "all"})).await?;
    Ok((entries(&r["sessions"]), seq))
}

/// Only a complete inventory can establish that a detached block is gone.
pub fn listed_block_ids(reply: &Value) -> Option<HashSet<&str>> {
    if reply["truncated"] == true {
        return None;
    }
    reply["blocks"].as_array()?.iter().map(|row| row["block_id"].as_str().filter(|id| !id.is_empty())).collect()
}

pub(super) fn entries(list: &Value) -> Vec<SessionEntry> {
    list.as_array().into_iter().flatten().filter_map(entry).collect()
}

pub(super) fn checked_entries(list: &[Value]) -> Result<Vec<SessionEntry>> {
    list.iter()
        .map(|row| {
            let id = row["session_id"].as_str().filter(|id| !id.trim().is_empty()).context("invalid session ID")?;
            let label = row["label"].as_str().context("missing session label")?;
            Ok(SessionEntry { id: id.to_owned(), label: label.to_owned() })
        })
        .collect()
}

pub(super) fn entry(s: &Value) -> Option<SessionEntry> {
    Some(SessionEntry {
        id: s["session_id"].as_str()?.to_owned(),
        label: s["label"].as_str().unwrap_or_default().to_owned(),
    })
}

impl SnapshotRecovery {
    pub fn note_session_list(&mut self, seq: u64, event: &Value) {
        if SessionList::tracks(event) {
            self.observe(seq);
        } else if matches!(
            DroppedState::from_event(event),
            Some(DroppedState::Sessions | DroppedState::SessionLabel(_))
        ) {
            self.invalidate(seq);
        }
    }
}

/// The server's sessions in `session.list` order, kept current from a
/// snapshot and the events after it.
#[derive(Debug, Default)]
pub struct SessionList {
    pub entries: Vec<SessionEntry>,
    /// The last event the entries include.
    seq: u64,
    loaded: bool,
    /// Events that arrived before the first snapshot, which may be newer.
    early: Vec<(u64, Value)>,
    /// Which connection the `seq`s count on; see `reset`.
    epoch: u64,
}

impl SessionList {
    /// The connection a snapshot requested now is read on, to hand back to
    /// `load` with it.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.entries.iter().position(|s| s.id == id)
    }

    /// Takes a snapshot read at `seq` on connection `epoch`, unless it was
    /// read on an earlier connection, whose `seq`s mean nothing now, or the
    /// entries already include later events. Returns whether it was taken.
    pub fn load(&mut self, entries: Vec<SessionEntry>, seq: u64, epoch: u64) -> bool {
        if epoch != self.epoch || (self.loaded && seq < self.seq) {
            return false;
        }
        self.entries = entries;
        self.seq = seq;
        self.loaded = true;
        for (seq, ev) in std::mem::take(&mut self.early) {
            self.apply(seq, &ev);
        }
        true
    }

    /// Applies a server event. Returns whether the entries changed.
    pub fn apply(&mut self, seq: u64, ev: &Value) -> bool {
        if !Self::tracks(ev) {
            return false;
        }
        if !self.loaded {
            self.early.push((seq, ev.clone()));
            return false;
        }
        if seq <= self.seq {
            return false;
        }
        self.seq = seq;
        let before = self.entries.clone();
        let p = &ev["payload"];
        match ServerEvent::of(ev) {
            Some(ServerEvent::SessionCreated) => {
                if let Some(e) = entry(&p["session"])
                    && !self.entries.iter().any(|s| s.id == e.id)
                {
                    self.entries.push(e);
                }
            }
            Some(ServerEvent::SessionDestroyed) => self.entries.retain(|s| p["session_id"] != s.id.as_str()),
            Some(ServerEvent::SessionMoved) => {
                let Some(at) = self.entries.iter().position(|s| p["session_id"] == s.id.as_str()) else {
                    return false;
                };
                let moved = self.entries.remove(at);
                let to = p["before_session_id"]
                    .as_str()
                    .and_then(|b| self.entries.iter().position(|s| s.id == b))
                    .unwrap_or(self.entries.len());
                self.entries.insert(to, moved);
            }
            Some(ServerEvent::Session) => {
                if let Some(label) = p["event"]["payload"]["label"].as_str()
                    && let Some(s) = self.entries.iter_mut().find(|s| p["session_id"] == s.id.as_str())
                {
                    label.clone_into(&mut s.label);
                }
            }
            _ => {}
        }
        self.entries != before
    }

    /// The connection started over and its events count from 1 again, so
    /// the next snapshot is taken whatever its `seq`, as long as it was
    /// requested after this. Events need no such guard: they come in order
    /// on one channel, so none from the old connection follow the reset.
    pub fn reset(&mut self) {
        self.loaded = false;
        self.seq = 0;
        self.early.clear();
        self.epoch += 1;
    }

    /// Whether the shown session looks gone: the list is current, no switch
    /// that would leave it anyway is in flight, and it isn't listed. A list
    /// not yet loaded after a reconnect holds its verdict until it is.
    pub fn lost(&self, shown: &str, switching: bool) -> bool {
        self.loaded && !switching && !shown.is_empty() && self.position(shown).is_none()
    }

    /// The session to show in place of one that was at `at`: the one that
    /// took its place, else the last.
    pub fn successor(&self, at: usize) -> Option<&SessionEntry> {
        self.entries.get(at).or_else(|| self.entries.last())
    }

    pub fn tracks(ev: &Value) -> bool {
        match ServerEvent::of(ev) {
            Some(ServerEvent::SessionCreated | ServerEvent::SessionDestroyed | ServerEvent::SessionMoved) => true,
            Some(ServerEvent::Session) => SessionEvent::of(&ev["payload"]["event"]) == Some(SessionEvent::LabelChanged),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_block_lists_can_retire_missing_forwards() {
        assert!(listed_block_ids(&json!({})).is_none());
        assert!(listed_block_ids(&json!({"blocks":[],"truncated":true})).is_none());
        assert!(listed_block_ids(&json!({"blocks":[{}]})).is_none());
        assert_eq!(listed_block_ids(&json!({"blocks":[]})), Some(HashSet::new()));
        assert_eq!(listed_block_ids(&json!({"blocks":[{"block_id":"forward"}]})), Some(HashSet::from(["forward"])));
    }
}
