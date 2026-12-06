//! Pane-scoped listener scans and recovery of their stored replies.

use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use crate::control::Control;

const PORTS: &str = "com.superlogical.terminal.ports";
const BLOB_READ: &str = "com.superlogical.terminal.blob_read";
// Keep recovery bounded even if a peer never sends EOF. The preview remains usable.
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_TIME: Duration = Duration::from_secs(15);

/// Get the original scan and its sequence before any discovery or blob requests.
pub async fn scan(ctl: &Control, connection: u64, session: &str, block: &str) -> Result<(Value, u64)> {
    ctl.call_seq_on_connection(connection, PORTS, json!({"session_id": session, "block_id": block, "args": {}})).await
}

/// The sequence belongs to the scan, not to the later discovery or blob replies.
pub async fn read(ctl: &Control, connection: u64, session: &str, block: &str) -> Result<(Value, u64)> {
    let (preview, seq) = scan(ctl, connection, session, block).await?;
    let full = recover(ctl, connection, session, block, &preview).await;
    Ok((full.unwrap_or(preview), seq))
}

fn stored_id(preview: &Value) -> Option<u64> {
    if preview["truncated"] != true || preview["status"] == "unsupported" {
        return None;
    }
    // Zero aliases the newest blob, which may belong to a different scan or method.
    preview["id"].as_u64().filter(|id| *id != 0)
}

pub fn has_stored_scan(preview: &Value) -> bool {
    stored_id(preview).is_some()
}

/// Expand a scan from a reply or an event. On failure the caller keeps the
/// truncated preview and its incomplete-list warning.
pub async fn recover(ctl: &Control, connection: u64, session: &str, block: &str, preview: &Value) -> Option<Value> {
    let id = stored_id(preview)?;
    let prefix = preview["ports"].as_array()?;
    tokio::time::timeout(MAX_TIME, async {
        let description = ctl
            .call_on_connection(connection, "session.describe_block", json!({"session_id": session, "block_id": block}))
            .await
            .ok()?;
        if !description["api"]["methods"]["blob_read"].is_object() {
            return None;
        }
        let mut blob = Blob { id, total: None, text: String::new() };
        loop {
            let page = ctl
                .call_on_connection(
                    connection,
                    BLOB_READ,
                    json!({"session_id": session, "block_id": block, "args": {"id": id, "offset": blob.text.len()}}),
                )
                .await
                .ok()?;
            if blob.append(&page)? {
                break;
            }
        }
        let full: Value = serde_json::from_str(&blob.text).ok()?;
        let ports = full["ports"].as_array()?;
        (full["status"] == preview["status"]
            && full["processes"].is_array()
            && full.get("truncated").is_none_or(|v| v == false)
            && ports.len() > prefix.len()
            && ports.starts_with(prefix))
        .then_some(full)
    })
    .await
    .ok()?
}

struct Blob {
    id: u64,
    total: Option<usize>,
    text: String,
}

impl Blob {
    fn append(&mut self, page: &Value) -> Option<bool> {
        let total = usize::try_from(page["total"].as_u64()?).ok()?;
        let data = page["data"].as_str()?;
        let eof = page["eof"].as_bool()?;
        let end = self.text.len().checked_add(data.len())?;
        if page["id"].as_u64() != Some(self.id)
            || total > MAX_BYTES
            || self.total.is_some_and(|prior| prior != total)
            || data.is_empty()
            || end > total
            || eof != (end == total)
        {
            return None;
        }
        self.total = Some(total);
        self.text.push_str(data);
        Some(eof)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_or_unrelated_id_never_names_a_scan() {
        for preview in [json!({"truncated":true,"id":0}), json!({"truncated":false,"id":7}), json!({"id":7})] {
            assert!(!has_stored_scan(&preview));
        }
    }

    #[test]
    fn rejects_wrong_id_inconsistent_length_and_a_stalled_page() {
        let mut blob = Blob { id: 7, total: None, text: String::new() };
        assert_eq!(blob.append(&json!({"id":7,"total":3,"eof":false,"data":"é"})), Some(false));
        for page in [
            json!({"id":7,"total":3,"eof":false,"data":""}),
            json!({"id":8,"total":3,"eof":true,"data":"a"}),
            json!({"id":7,"total":4,"eof":true,"data":"ab"}),
            json!({"id":7,"total":3,"eof":false,"data":"a"}),
            json!({"id":7,"total":3,"eof":true,"data":"ab"}),
        ] {
            assert_eq!(blob.append(&page), None);
        }
        assert_eq!(blob.append(&json!({"id":7,"total":3,"eof":true,"data":"a"})), Some(true));
        assert_eq!(blob.text, "éa");
    }

    #[test]
    fn rejects_an_oversized_blob_on_the_first_page() {
        let mut blob = Blob { id: 7, total: None, text: String::new() };
        assert_eq!(blob.append(&json!({"id":7,"total":MAX_BYTES+1,"eof":false,"data":"a"})), None);
    }
}
