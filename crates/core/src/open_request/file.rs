//! The regular-file byte stream served by a terminal pane for `rex open`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use futures_util::{Stream, StreamExt, stream};
use serde_json::json;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::{
    control::Control,
    data::{BYTES_SUBPROTOCOL, DataConn, End},
    fs_transfer::{LIMITS, local::Staging},
    upload::new_uuid,
};

use super::Deadline;

pub async fn start(
    ctl: &Control,
    connection: u64,
    session: &str,
    block: &str,
    path: &str,
    deadline: Deadline,
) -> Result<Ticket> {
    let reference = format!("download:{}", new_uuid()?);
    let payload = json!({"session_id": session, "block_id": block, "args": {"ref": reference, "path": path}});
    deadline.check()?;
    let reply = ctl.call_on_connection(connection, "com.superlogical.terminal.download_begin", payload).await?;
    let size = reply["size"].as_u64().context("download_begin returned no valid size")?;
    ensure!(size <= LIMITS.content, "Rex download exceeds the 100 MiB limit");
    let ticket = reply["ticket"].as_str().context("download_begin returned no ticket")?;
    deadline.check()?;
    Ok(Ticket { size, value: ticket.into(), ctl: ctl.clone() })
}

pub struct Ticket {
    pub size: u64,
    value: String,
    ctl: Control,
}

impl Ticket {
    pub async fn connect(self, server: &str) -> Result<DataConn> {
        DataConn::open_at(self.ctl.data_endpoint(server), &self.value, BYTES_SUBPROTOCOL).await
    }
}

pub fn chunks(conn: DataConn) -> impl Stream<Item = Result<Vec<u8>>> {
    stream::try_unfold(conn, |mut conn| async {
        match conn.next_chunk().await {
            Ok(chunk) => Ok(Some((chunk, conn))),
            Err(End::Complete) => Ok(None),
            Err(end) => bail!("Rex download ended: {}", end.reason()),
        }
    })
}

pub async fn receive(
    file: &mut (impl AsyncWrite + Unpin),
    size: u64,
    chunks: impl Stream<Item = Result<Vec<u8>>>,
    header_limit: usize,
) -> Result<Vec<u8>> {
    let mut chunks = std::pin::pin!(chunks);
    let mut remaining = size;
    let mut header = Vec::new();
    let mut ended = false;
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk?;
        ensure!(!ended, "Rex sent data after the end of the download");
        if chunk.is_empty() {
            ended = true;
            continue;
        }
        remaining = remaining.checked_sub(chunk.len() as u64).context("Rex sent more than the announced size")?;
        let sample = (header_limit - header.len()).min(chunk.len());
        header.extend_from_slice(&chunk[..sample]);
        file.write_all(&chunk).await.context("could not write the download")?;
    }
    ensure!(remaining == 0 && ended, "Rex download was incomplete");
    file.flush().await.context("could not flush the download")?;
    Ok(header)
}

/// Dropping a staged file removes it without publishing.
pub struct StagedFile(Staging);

impl StagedFile {
    pub fn publish(self) -> Result<PathBuf> {
        self.0.publish("Rex download")
    }
}

pub async fn stage(ticket: Ticket, server: &str, dir: PathBuf, name: String) -> Result<StagedFile> {
    let (staged, file) = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir).context("could not create the Downloads directory")?;
        Staging::private_file(&dir.canonicalize()?, &name)
    })
    .await??;
    let size = ticket.size;
    let conn = ticket.connect(server).await?;
    receive(&mut tokio::fs::File::from_std(file), size, chunks(conn), 0).await?;
    Ok(StagedFile(staged))
}

/// The XDG download directory, whether or not it exists yet.
pub fn downloads_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| anyhow!("cannot locate the Downloads directory without HOME"))?;
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    Ok(std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|contents| configured_download_dir(&contents, &home))
        .unwrap_or_else(|| home.join("Downloads")))
}

fn configured_download_dir(contents: &str, home: &Path) -> Option<PathBuf> {
    contents.lines().find_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        if key != "XDG_DOWNLOAD_DIR" {
            return None;
        }
        let value = value.strip_prefix('"')?.strip_suffix('"')?;
        // Only the two XDG forms are meaningful; never evaluate shell syntax.
        let (prefix, value) = match value.strip_prefix("$HOME/") {
            Some(rest) => (home, rest.trim_start_matches('/')),
            None if value.starts_with('/') => (Path::new("/"), value.trim_start_matches('/')),
            None => return None,
        };
        let mut text = String::new();
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    let escaped = chars.next()?;
                    if !matches!(escaped, '\\' | '"' | '$' | '`') {
                        text.push('\\');
                    }
                    text.push(escaped);
                }
                '$' | '`' | '"' | '\0' => return None,
                _ => text.push(c),
            }
        }
        let dir = prefix.join(text);
        (dir != home).then_some(dir)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_directory_is_parsed_as_data() {
        let home = Path::new("/home/fixture");
        let parse = |line| configured_download_dir(line, home);
        assert_eq!(parse(r#"XDG_DOWNLOAD_DIR="$HOME/My \"Downloads\"""#), Some(home.join("My \"Downloads\"")));
        assert_eq!(parse(r#"XDG_DOWNLOAD_DIR="/var/local/Inbox""#), Some("/var/local/Inbox".into()));
        assert!(parse(r#"XDG_DOWNLOAD_DIR="$HOME""#).is_none());
        assert!(parse(r#"XDG_DOWNLOAD_DIR="$HOME/$(echo unsafe)""#).is_none());
        assert!(parse(r#"XDG_DOWNLOAD_DIR="relative""#).is_none());
    }
}
