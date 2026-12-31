//! A browser supplies a one-use archive, not a path the client can open.

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{Counts, Downloaded, LIMITS, Limits, MESSAGE, Progress, TransferCommit, local, receive_archive, tar};
use crate::{
    data::{BYTES_SUBPROTOCOL, DataConn, ssh_data_endpoint},
    terminal_drop::{Terminal, takes_name},
};

/// The ref is private to the source block and must never be sent to the destination.
#[derive(Clone)]
pub struct Item {
    reference: String,
    name: String,
    file_size: Option<u64>,
}

impl Item {
    pub fn parse(value: &Value) -> Option<Self> {
        let name = value["name"].as_str()?;
        local::check_folder_name(name).ok()?;
        let reference = value["ref"].as_str()?;
        let token = reference.strip_prefix("drag:")?;
        if !takes_name(name.as_ref()) || token.is_empty() || token.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let file_size = match value["kind"].as_str()? {
            "file" => Some(value["size"].as_u64()?),
            "directory" if value["size"].is_null() => None,
            _ => return None,
        };
        Some(Self { reference: reference.into(), name: name.into(), file_size })
    }
}

/// Extract one item into a fresh private folder owned and removed by the caller.
/// The caller must reject link rows: Rex dereferences a top-level link before sending it.
pub async fn stage(
    source: Terminal<'_>,
    item: &Item,
    private_dir: &Path,
    commit: &TransferCommit,
    progress: impl FnMut(Progress) + Send,
) -> Result<Downloaded> {
    let mut batch = Batch { remaining: LIMITS, owner: None };
    stage_after(source, item, private_dir, &mut batch, commit, progress).await
}

/// One budget for the entire selection, including tar headers and padding.
pub struct Batch {
    remaining: Limits,
    owner: Option<Arc<dyn Send + Sync>>,
}

impl Batch {
    pub fn new(private_folder: Arc<dyn Send + Sync>) -> Self {
        Self { remaining: LIMITS, owner: Some(private_folder) }
    }

    fn charge(&mut self, counts: Counts, bytes: u64) -> Result<()> {
        self.remaining.check(counts, Some(bytes))?;
        self.remaining.content -= counts.size;
        self.remaining.entries -= counts.entries;
        self.remaining.tar -= bytes;
        Ok(())
    }
}

/// Like [`stage`], counting earlier items against the same transfer limits.
pub async fn stage_after(
    source: Terminal<'_>,
    item: &Item,
    private_dir: &Path,
    batch: &mut Batch,
    commit: &TransferCommit,
    mut progress: impl FnMut(Progress) + Send,
) -> Result<Downloaded> {
    let limits = batch.remaining;
    let total = item.file_size.unwrap_or(0);
    limits.check(Counts { roots: 1, entries: 1, size: total }, None)?;
    ensure!(!commit.cancelled(), "copy cancelled");
    let forward = ssh_data_endpoint(source.ctl, source.connection, source.server)?;
    let endpoint = forward.as_deref().unwrap_or(source.server);
    let payload = json!({"session_id": source.session, "block_id": source.block,
        "data_ref_id": item.reference, "subprotocol": BYTES_SUBPROTOCOL});
    let reply = source.ctl.call_on_connection(source.connection, "data.connect", payload).await?;
    let ticket = reply["ticket"].as_str().context("data.connect returned no ticket")?;
    let conn =
        DataConn::open_limited_at(source.ctl.data_endpoint(endpoint), ticket, BYTES_SUBPROTOCOL, MESSAGE).await?;
    let mut staging = local::Staging::new(private_dir)?;
    staging.parent_guard.clone_from(&batch.owner);
    let ceiling = Counts { roots: 1, entries: limits.entries, size: item.file_size.unwrap_or(limits.content) };
    let reader = tar::Reader::new(ceiling, limits);
    let (staging, reader) = receive_archive(conn, staging, reader, total, commit, &mut progress).await?;
    let counts = reader.finish_drag(&item.name, item.file_size)?;
    batch.charge(counts, reader.archive_bytes())?;
    ensure!(!commit.cancelled(), "copy cancelled");
    // Moving into private scratch is reversible. The eventual destination owns the commit.
    let path = commit.write_download(move || staging.publish("item")).await??;
    ensure!(path == private_dir.join(&item.name), "the staging folder already held that name");
    Ok(Downloaded { path, counts, skipped_links: 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_transfer::local::tests::scratch;
    use tar::{Kind, Member, Reader};

    #[test]
    fn earlier_archives_leave_only_the_unused_wire_budget() {
        let mut batch = Batch::new(Arc::new(()));
        let one = Counts { roots: 1, entries: 1, size: 0 };
        batch.charge(one, LIMITS.tar - 1024).unwrap();
        assert!(batch.charge(one, 1536).is_err());
        assert_eq!(batch.remaining.entries, LIMITS.entries - 1);
    }

    #[tokio::test]
    async fn an_aborted_download_keeps_scratch_until_the_last_write_ends() {
        let dir = Arc::new(scratch("staging-owner"));
        let path = dir.to_path_buf();
        let mut staging = local::Staging::new(&path).unwrap();
        staging.parent_guard = Some(dir);
        let (started, running) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (done, finished) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            TransferCommit::default()
                .write_download(move || {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    drop(staging);
                    done.send(()).unwrap();
                })
                .await
        });
        running.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(path.is_dir());
        release.send(()).unwrap();
        finished.await.unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn requires_a_browser_ref_and_one_safe_basename() {
        let row = json!({"name":"report", "kind":"file", "size":0, "ref":"drag:example"});
        assert!(Item::parse(&row).is_some());
        for (key, bad) in [
            ("ref", json!("terminal")),
            ("ref", json!("drag:")),
            ("ref", Value::Null),
            ("name", json!("..")),
            ("name", json!("folder/file")),
            ("name", json!("a\nb")),
            ("kind", json!("link")),
            ("size", json!(-1)),
            ("size", Value::Null),
        ] {
            let mut changed = row.clone();
            changed[key] = bad;
            assert!(Item::parse(&changed).is_none());
        }
    }

    #[test]
    fn only_a_complete_matching_archive_can_leave_staging() {
        let temp = scratch("browser");
        let mut staging = local::Staging::new(&temp).unwrap();
        let mut reader = Reader::new(Counts { roots: 1, entries: 10, size: 10 }, LIMITS);
        let header = |path: &str, kind| tar::header(&Member { path: path.into(), kind, size: 0, mode: 0, mtime: 0 });
        reader.push(&header("reports", Kind::Dir), &mut staging).unwrap();
        reader.push(&header("reports/empty", Kind::File), &mut staging).unwrap();
        assert!(reader.finish_drag("reports", None).is_err());
        reader.push(&tar::END, &mut staging).unwrap();
        assert!(reader.finish_drag("reports", Some(0)).is_err());
        assert!(reader.finish_drag("other", None).is_err());
        assert_eq!(reader.finish_drag("reports", None).unwrap().entries, 2);
        drop(staging);
        assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
    }
}
