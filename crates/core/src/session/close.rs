//! The close and restore contract shared by the clients.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::control::{self, Control};

pub const UNDO_METHOD: &str = "client.undo_close";

pub struct Restored {
    pub session: String,
    pub window: Option<String>,
    pub block: Option<String>,
}

/// Prepare an undoable close for the same connection that will carry it.
pub fn undoable(ctl: &Control, connection: u64, payload: Value) -> Result<Value> {
    undoable_at(ctl.info_on_connection(connection)?.revision, payload)
}

fn undoable_at(revision: u64, mut payload: Value) -> Result<Value> {
    match revision {
        20..=31 => payload["undoable"] = json!(true),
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
    fn qualified_revisions_use_only_the_boolean_undo_argument() {
        for revision in 20..=31 {
            let payload = json!({"session_id": "lab", "block_id": "pane"});
            assert_eq!(
                undoable_at(revision, payload).unwrap(),
                json!({"session_id": "lab", "block_id": "pane", "undoable": true}),
            );
        }
    }

    #[test]
    fn unqualified_revisions_cannot_fall_back_to_an_immediate_close() {
        for revision in [19, 32, u64::MAX] {
            assert!(undoable_at(revision, json!({"session_id": "lab"})).is_err());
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
    async fn close_rejects_an_unqualified_revision_on_the_current_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move { until_closed(accept_revision(&listener, 32, 32).await).await });
        let (ctl, _events) = connect_for_creation_tests(&endpoint, 32).await;
        let error = undoable(&ctl, ctl.connection(), json!({"session_id": "lab"})).unwrap_err();
        assert_eq!(error.to_string(), "Undo Close is not enabled at API revision 32");
        peer.abort();
        let _ = peer.await;
    }
}
