//! Sending files from this device to a terminal's machine, where Rex types
//! their paths into the terminal once they've all arrived.
//!
//! Each file is reserved with `upload_begin`, which returns a ticket for a
//! `rex.data.bytes.v1` stream. The stream carries exactly the file's size in
//! bytes and then one empty message. The server closes it with 1000 once
//! the whole batch's paths are typed, so a batch's streams run together;
//! any other explicit close status means nothing was typed and nothing is
//! left behind. Without a status after sending the end marker, the outcome
//! is unknown. The control connection has to stay up until the server
//! finishes, or it cancels.

use std::{fmt, path::PathBuf, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt, future::try_join_all};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    control::Control,
    data::{BYTES_SUBPROTOCOL, DataConn, ssh_data_endpoint},
    server::Endpoint,
    server::Ws,
};

const UPLOAD_BEGIN: &str = "com.superlogical.terminal.upload_begin";
/// The largest binary message a data stream takes.
const CHUNK: usize = 64 * 1024;
/// Wait for progress on each payload write, not for the whole file to arrive.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Every file in a batch needs an open stream until Rex types the paths.
pub const MAX_BATCH_FILES: usize = 16;
/// Rex refuses a larger file.
pub const MAX_FILE: u64 = 100 << 20;
/// How long the server may take to type the paths after the last byte.
const FINISH_TIMEOUT: Duration = Duration::from_secs(120);

/// Rex explicitly rejected the upload on the data stream.
#[derive(Debug)]
pub struct Refused {
    name: String,
    pub code: u16,
    pub reason: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Rex refused {}", self.name)?;
        if !self.reason.is_empty() {
            write!(f, ": {}", self.reason)?;
        }
        write!(f, " ({})", self.code)
    }
}

impl std::error::Error for Refused {}

/// Rex may already have typed the path; don't retry the upload.
#[derive(Debug)]
pub struct OutcomeUnknown(String);

impl fmt::Display for OutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Rex didn't confirm the upload: {}", self.0)
    }
}

impl std::error::Error for OutcomeUnknown {}

/// The end marker may have reached Rex, but no close status confirmed the outcome.
pub fn is_outcome_unknown(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| cause.is::<OutcomeUnknown>())
}

/// A file to send: where it is here, and its name and size there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

/// Reads what to send for each path. Only regular files can be sent.
pub fn outgoing(paths: &[PathBuf]) -> Result<Vec<Outgoing>> {
    check_batch_size(paths.len())?;
    paths
        .iter()
        .map(|path| {
            let meta = std::fs::metadata(path).with_context(|| format!("{} can't be read", path.display()))?;
            ensure!(meta.is_file(), "{} isn't a regular file", path.display());
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or_else(|| anyhow!("{} has no file name", path.display()))?;
            Ok(Outgoing { path: path.clone(), name, size: meta.len() })
        })
        .collect()
}

/// A random version 4 UUID in lower-case canonical form, as `upload_begin`
/// wants for references and batches.
pub fn new_uuid() -> Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b))
        .context("reading random bytes")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// The `upload_begin` arguments for file `index` of `count` in `batch`.
pub fn begin_args(file: &Outgoing, reference: &str, batch: Option<(&str, usize, usize)>) -> Value {
    reservation_args(&file.name, file.size, reference, batch)
}

fn reservation_args(name: &str, size: u64, reference: &str, batch: Option<(&str, usize, usize)>) -> Value {
    let mut args = json!({"ref": format!("upload:{reference}"), "name": name, "size": size});
    if let Some((id, index, count)) = batch {
        args["batch"] = json!(id);
        args["index"] = json!(index);
        args["count"] = json!(count);
    }
    args
}

fn check_batch_size(count: usize) -> Result<()> {
    ensure!(count <= MAX_BATCH_FILES, "Select at most {MAX_BATCH_FILES} files at a time");
    Ok(())
}

/// Sends one batch whose paths Rex types together, in selection order.
/// Queue the first reservation in the same turn as the caller's target check.
/// Neither the remaining reservations nor the SSH data streams can move to a replacement connection.
pub fn send_on_connection(
    ctl: &Control,
    generation: u64,
    server: String,
    session: &str,
    block: &str,
    files: Vec<Outgoing>,
) -> impl Future<Output = Result<()>> + Send + use<> {
    let reserved = (|| {
        check_batch_size(files.len())?;
        let endpoint = ssh_data_endpoint(ctl, generation, &server)?.unwrap_or(server);
        let batch = (files.len() > 1).then(new_uuid).transpose()?;
        let mut payloads = files
            .iter()
            .enumerate()
            .map(|(i, file)| {
                let args = begin_args(file, &new_uuid()?, batch.as_deref().map(|b| (b, i, files.len())));
                Ok(reservation_payload(session, block, args))
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter();
        let first = payloads.next().map(|payload| ctl.request_on_connection(generation, UPLOAD_BEGIN, payload));
        Ok::<_, anyhow::Error>((endpoint, first, payloads))
    })();
    let ctl = ctl.clone();
    async move {
        let (endpoint, Some(first), remaining) = reserved? else { return Ok(()) };
        let mut tickets = Vec::with_capacity(files.len());
        tickets.push(upload_ticket(first.await?)?);
        for payload in remaining {
            tickets.push(upload_ticket(ctl.call_on_connection(generation, UPLOAD_BEGIN, payload).await?)?);
        }
        ensure!(ctl.is_up() && ctl.connection() == generation, "the Rex connection changed");
        let endpoint = ctl.data_endpoint(&endpoint);
        try_join_all(
            files.iter().zip(tickets).map(|(file, ticket)| stream_file(endpoint, file, ticket, WRITE_TIMEOUT)),
        )
        .await?;
        Ok(())
    }
}

/// Queues the reservation before returning the future, in the same turn as
/// the caller's live-pane check. `request_on_connection` pins the generation
/// like `call_on_connection` without waiting for the future to be polled.
/// Reservation errors pass through from [`Control`]; [`is_outcome_unknown`]
/// detects a missing final confirmation on the data stream.
pub fn send_bytes_on_connection<'a, S: AsRef<str> + Send, B: AsRef<[u8]> + Send>(
    ctl: &Control,
    generation: u64,
    server: S,
    session: &str,
    block: &str,
    name: &'a str,
    bytes: B,
) -> impl Future<Output = Result<()>> + Send + use<'a, S, B> {
    let size = bytes.as_ref().len() as u64;
    let reservation = (|| {
        let forward = ssh_data_endpoint(ctl, generation, server.as_ref())?;
        let args = reservation_args(name, size, &new_uuid()?, None);
        let reply = ctl.request_on_connection(generation, UPLOAD_BEGIN, reservation_payload(session, block, args));
        Ok::<_, anyhow::Error>((forward, reply))
    })();
    let ctl = ctl.clone();
    async move {
        let (forward, reply) = reservation?;
        let ticket = upload_ticket(reply.await?)?;
        let endpoint = ctl.data_endpoint(forward.as_deref().unwrap_or_else(|| server.as_ref()));
        let conn = DataConn::open_at(endpoint, &ticket, BYTES_SUBPROTOCOL).await?;
        stream(conn, name, size, bytes.as_ref(), WRITE_TIMEOUT).await
    }
}

fn reservation_payload(session: &str, block: &str, args: Value) -> Value {
    json!({"session_id": session, "block_id": block, "args": args})
}

fn upload_ticket(reply: Value) -> Result<String> {
    reply["ticket"].as_str().map(str::to_owned).ok_or_else(|| anyhow!("upload_begin returned no ticket"))
}

async fn stream_file(endpoint: Endpoint<'_>, file: &Outgoing, ticket: String, write_timeout: Duration) -> Result<()> {
    let conn = DataConn::open_at(endpoint, &ticket, BYTES_SUBPROTOCOL).await?;
    let reader = tokio::fs::File::open(&file.path).await.with_context(|| format!("{} can't be read", file.name))?;
    stream(conn, &file.name, file.size, reader, write_timeout).await
}

/// Streams one reserved file: exactly its size, then an empty message.
async fn stream(
    mut conn: DataConn,
    name: &str,
    size: u64,
    reader: impl AsyncRead + Unpin,
    write_timeout: Duration,
) -> Result<()> {
    let mut reader = reader.take(size);
    let mut buf = vec![0u8; CHUNK];
    let mut sent = 0u64;
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        sent += n as u64;
        let write = conn.ws.send(Message::binary(buf[..n].to_vec()));
        tokio::time::timeout(write_timeout, write).await.context("Rex stopped receiving the upload")??;
    }
    // A short file would make the server wait; dropping the connection
    // without the end message discards what it got.
    ensure!(sent == size, "{name} changed while it was being sent");
    finish(&mut conn.ws, name, FINISH_TIMEOUT).await
}

async fn finish(ws: &mut Ws, name: &str, within: Duration) -> Result<()> {
    let closed = tokio::time::timeout(within, async {
        // A failed send can still have delivered the end marker.
        ws.send(Message::binary(Vec::new())).await.map_err(|e| OutcomeUnknown(e.to_string()))?;
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(Some(frame)))) => return Ok(frame),
                Some(Ok(Message::Close(None))) => return Err(OutcomeUnknown("closed without a status".into())),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(OutcomeUnknown(e.to_string())),
                None => return Err(OutcomeUnknown("connection lost".into())),
            }
        }
    })
    .await
    .map_err(|_| OutcomeUnknown(format!("no close status within {within:?}")))??;
    let code = u16::from(closed.code);
    if code == 1000 {
        Ok(())
    } else {
        Err(Refused { name: name.to_owned(), code, reason: closed.reason.to_string() }.into())
    }
}

#[cfg(test)]
mod tests;
