//! The r20 close and restore contract shared by the clients.

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::control;

pub const UNDO_METHOD: &str = "client.undo_close";

pub struct Restored {
    pub session: String,
    pub window: Option<String>,
    pub block: Option<String>,
}

pub fn undoable(mut payload: Value) -> Value {
    payload["undoable"] = json!(true);
    payload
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
