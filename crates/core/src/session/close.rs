//! The close and restore contract shared by the clients.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::control::{self, Control};
use crate::revision::{UNDO_CLOSE_BOOLEAN, UNDO_CLOSE_TIMED};

pub const UNDO_METHOD: &str = "client.undo_close";

pub struct Restored {
    pub session: String,
    pub window: Option<String>,
    pub block: Option<String>,
}

/// Prepare an undoable close for the same connection that will carry it.
pub fn undoable(ctl: &Control, connection: u64, payload: Value) -> Result<Value> {
    undoable_with_hold(ctl, connection, payload, UndoHold::Standard)
}

/// Older servers choose their own hold when the client asks for undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoHold {
    Standard,
    Extended,
}

pub fn undoable_with_hold(ctl: &Control, connection: u64, payload: Value, hold: UndoHold) -> Result<Value> {
    undoable_at(ctl.info_on_connection(connection)?.revision, payload, hold)
}

fn undoable_at(revision: u64, mut payload: Value, hold: UndoHold) -> Result<Value> {
    match revision {
        r if UNDO_CLOSE_BOOLEAN.contains(r) => payload["undoable"] = json!(true),
        // From r33 the server ignores the boolean without an error and closes at once.
        r if UNDO_CLOSE_TIMED.contains(r) => {
            let seconds = match hold {
                UndoHold::Standard => 60,
                UndoHold::Extended => 600,
            };
            payload["undoable_for_secs"] = json!(seconds);
        }
        // Omitting the argument would close immediately instead of preserving Undo Close.
        _ => bail!("Undo Close is not enabled at API revision {revision}"),
    }
    Ok(payload)
}

/// An empty or expired history has no session to reopen.
pub fn restored(reply: Result<Value>) -> Result<Option<Restored>> {
    match reply {
        Ok(value) => {
            let id = value["session_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .context("the server did not identify the restored session")?;
            Ok(Some(Restored {
                session: id.to_owned(),
                window: value["window_id"].as_str().map(str::to_owned),
                block: value["block_id"].as_str().map(str::to_owned),
            }))
        }
        Err(error) if control::rpc_error_code(&error) == Some("not_found") => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::{accept_revision, connect_for_creation_tests, until_closed};

    #[test]
    fn revisions_before_r33_use_only_the_boolean_undo_argument() {
        for revision in 20..=32 {
            let payload = json!({"session_id": "lab", "block_id": "pane"});
            assert_eq!(
                undoable_at(revision, payload, UndoHold::Standard).unwrap(),
                json!({"session_id": "lab", "block_id": "pane", "undoable": true}),
            );
        }
    }

    #[test]
    fn revisions_from_r33_use_only_the_timed_undo_argument() {
        for revision in 33..=crate::control::API_REVISION {
            let payload = json!({"session_id": "lab", "window_id": "tab"});
            assert_eq!(
                undoable_at(revision, payload, UndoHold::Standard).unwrap(),
                json!({"session_id": "lab", "window_id": "tab", "undoable_for_secs": 60}),
            );
        }
    }

    #[test]
    fn extended_undo_uses_the_boolean_until_the_timed_argument_is_available() {
        for revision in 20..=crate::control::API_REVISION {
            let payload = json!({"session_id": "lab"});
            let expected = if revision < 33 {
                json!({"session_id": "lab", "undoable": true})
            } else {
                json!({"session_id": "lab", "undoable_for_secs": 600})
            };
            assert_eq!(undoable_at(revision, payload, UndoHold::Extended).unwrap(), expected);
        }
    }

    #[test]
    fn unqualified_revisions_cannot_fall_back_to_an_immediate_close() {
        for revision in [19, crate::control::API_REVISION + 1, u64::MAX] {
            for hold in [UndoHold::Standard, UndoHold::Extended] {
                assert!(undoable_at(revision, json!({"session_id": "lab"}), hold).is_err());
            }
        }
    }

    #[tokio::test]
    async fn close_uses_the_selected_revision_on_its_own_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move { until_closed(accept_revision(&listener, 31, 32).await).await });
        let (ctl, _events) = connect_for_creation_tests(&endpoint, 31).await;
        let connection = ctl.connection();
        let payload = json!({"session_id": "lab"});
        assert_eq!(
            undoable(&ctl, connection, payload.clone()).unwrap(),
            json!({"session_id": "lab", "undoable": true})
        );
        assert!(undoable(&ctl, connection + 1, payload).is_err());
        peer.abort();
        let _ = peer.await;
    }

    #[tokio::test]
    async fn close_uses_the_timed_argument_on_an_r33_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move { until_closed(accept_revision(&listener, 33, 39).await).await });
        let (ctl, _events) = connect_for_creation_tests(&endpoint, 33).await;
        assert_eq!(
            undoable(&ctl, ctl.connection(), json!({"session_id": "lab"})).unwrap(),
            json!({"session_id": "lab", "undoable_for_secs": 60})
        );
        peer.abort();
        let _ = peer.await;
    }
}
