use std::{
    collections::HashSet,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use anyhow::Result;
use serde_json::json;
use tokio::sync::watch;

use super::{BlockCleanup, FLAVOR};
use crate::{
    control::{self, Control},
    server::Target,
};

/// Kept with the original control, whose supervisor reconnects to the same
/// Unix socket, TLS authority, or SSH host.
#[derive(Clone)]
pub(crate) struct Recovery {
    authenticated: bool,
    state: Arc<Mutex<RecoveryState>>,
}

#[derive(Default)]
struct RecoveryState {
    connection: u64,
    sessions: HashSet<String>,
    pending: Vec<Orphan>,
}

impl Recovery {
    pub(crate) fn new(endpoint: &str) -> Self {
        let authenticated = matches!(
            Target::parse(endpoint.trim()),
            Ok(Target::Unix(_) | Target::Ssh(_) | Target::Net { tls: true, .. })
        );
        Self { authenticated, state: Arc::default() }
    }
}

/// Marks the sessions whose subscriptions were restored on this connection.
/// A job can discover its close was unsent after the subscription is ready.
pub fn reconnect_ready(ctl: &Control, connection: u64, sessions: impl IntoIterator<Item = String>) {
    if !ctl.is_up() || ctl.connection() != connection || !ctl.transfer_recovery.authenticated {
        return;
    }
    let mut state = ctl.transfer_recovery.state.lock().unwrap();
    if state.connection > connection {
        return;
    }
    state.connection = connection;
    state.sessions = sessions.into_iter().collect();
    let RecoveryState { pending, sessions, .. } = &mut *state;
    for block in pending.extract_if(.., |block| block.after < connection && sessions.contains(&block.session)) {
        block.reconcile(ctl, connection);
    }
}

async fn instance(ctl: &Control, connection: u64) -> Result<Option<String>> {
    // This optional read should only briefly delay a transfer on servers
    // that cannot supply the identity needed for reconnect cleanup.
    let (status, _) =
        ctl.call_seq_on_connection_within(connection, "server.status", json!({}), Duration::from_secs(2)).await?;
    Ok(status["instance_id"].as_str().filter(|id| !id.trim().is_empty()).map(str::to_owned))
}

pub(super) async fn original_instance(ctl: &Control, connection: u64) -> Option<String> {
    if !ctl.transfer_recovery.authenticated {
        return None;
    }
    instance(ctl, connection).await.ok().flatten()
}

pub(super) struct DetachedBlock {
    pub(super) ctl: Control,
    pub(super) connection: u64,
    pub(super) session: String,
    pub(super) id: String,
    pub(super) instance: Option<String>,
    pub(super) cleanup: OnceLock<BlockCleanup>,
}

impl DetachedBlock {
    pub(super) fn close(self: &Arc<Self>) -> BlockCleanup {
        self.cleanup
            .get_or_init(|| {
                let (done, wait) = watch::channel(());
                let payload = json!({"session_id": self.session, "block_id": self.id});
                let reply = self.ctl.request_on_connection(self.connection, "block.close", payload);
                let block = self.clone();
                tokio::spawn(async move {
                    let result = reply.await;
                    if let Err(e) = result
                        && control::is_not_submitted(&e)
                        && let Some(original) = &block.instance
                    {
                        let orphan = Orphan {
                            after: block.connection,
                            instance: original.clone(),
                            session: block.session.clone(),
                            id: block.id.clone(),
                        };
                        orphan.defer(&block.ctl);
                    }
                    drop(done);
                });
                BlockCleanup(wait)
            })
            .clone()
    }
}

struct Orphan {
    after: u64,
    instance: String,
    session: String,
    id: String,
}

impl Orphan {
    fn defer(self, ctl: &Control) {
        let mut state = ctl.transfer_recovery.state.lock().unwrap();
        if state.connection > self.after && state.sessions.contains(&self.session) {
            self.reconcile(ctl, state.connection);
        } else {
            state.pending.push(self);
        }
    }

    fn reconcile(mut self, ctl: &Control, connection: u64) {
        let ctl = ctl.clone();
        tokio::spawn(async move {
            let retry = match self.matches_inventory(&ctl, connection).await {
                Ok(true) => {
                    let payload = json!({"session_id": self.session, "block_id": self.id});
                    let result = ctl.call_on_connection(connection, "block.close", payload).await;
                    result.as_ref().is_err_and(control::is_not_submitted)
                }
                // Reads can be checked again if their socket was lost.
                Err(_) => !ctl.is_up() || ctl.connection() != connection,
                Ok(false) => false,
            };
            if retry {
                self.after = connection;
                self.defer(&ctl);
            }
        });
    }

    async fn matches_inventory(&self, ctl: &Control, connection: u64) -> Result<bool> {
        if instance(ctl, connection).await?.as_deref() != Some(self.instance.as_str()) {
            return Ok(false);
        }
        let blocks =
            ctl.call_on_connection(connection, "session.list_blocks", json!({"session_id": self.session})).await?;
        let mut matching = blocks["blocks"].as_array().into_iter().flatten().filter(|row| row["block_id"] == self.id);
        Ok(matching
            .next()
            .is_some_and(|row| row["flavor"] == FLAVOR && row["placement"] == "detached" && row["window_id"].is_null())
            && matching.next().is_none())
    }
}

#[cfg(test)]
mod tests;
