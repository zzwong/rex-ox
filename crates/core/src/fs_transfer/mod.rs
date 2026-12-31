//! Copying files and directories to and from a session's server through a
//! detached `com.superlogical.fs.fs` block, as `rex cp` does. Needs API r23.
//!
//! Each job makes its own block on an attached control connection, asks it
//! for a ticket with `download_begin` or `upload_begin`, moves one
//! uncompressed tar over a `rex.data.bytes.v1` stream, and closes the block
//! on the same connection. The archive is checked against the counts the
//! sender declared and against [`LIMITS`], before the stream opens and
//! again as it arrives. See `docs/rex-api-compatibility.md` and the
//! recorded calls in `crates/core/tests/fixtures/fs_transfer/`.
//!
//! Dropping a job's future cancels it: the stream is dropped without its end
//! message, queues block cleanup and removes a download's staging directory.
//! If cleanup could not be sent, a verified reconnect can reclaim the block.
//! An upload dropped after its end message went out
//! has an unknown outcome, like one whose result was lost.
//!
//! The tar code is this crate's own rather than the `tar` crate's: the
//! release builds rex-gui and rex-tui in one cargo run, where features
//! unify, so a feature-gated dependency here would still reach rex-tui.
//! Only plain files and directories are accepted, which keeps the reader
//! small enough to check by eye.

mod cleanup;
pub mod local;
pub mod tar;

use std::{
    fmt,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use futures_util::{
    SinkExt, StreamExt,
    future::join_all,
    stream::{SplitSink, SplitStream},
};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

use cleanup::DetachedBlock;
pub(crate) use cleanup::Recovery;
pub use cleanup::reconnect_ready;
pub use local::UploadPlan;

use crate::{
    control::Control,
    data::{BYTES_SUBPROTOCOL, DataConn, End},
    server::Ws,
    tunnel::lists_flavor,
    upload::new_uuid,
};

pub const FLAVOR: &str = "com.superlogical.fs.fs";
/// The first API revision whose fs block takes `download_begin` and
/// `upload_begin`; older ones refuse both even when the block exists.
pub const MIN_REVISION: u64 = 23;
/// The largest binary message sent or accepted on a transfer stream.
pub const MESSAGE: usize = 64 * 1024;
/// How long the server may take to write an upload after its last byte.
pub(crate) const FINISH_TIMEOUT: Duration = Duration::from_secs(120);
const EXIT_CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// The most one job moves in either direction. These are this client's
/// limits, not the server's: Rex advertises none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// File content, not counting tar headers or padding.
    pub content: u64,
    /// Files and directories, roots included.
    pub entries: u64,
    /// The archive as sent, headers and padding included.
    pub tar: u64,
}

pub const LIMITS: Limits = Limits { content: 100 << 20, entries: 4096, tar: 128 << 20 };

/// What a transfer holds, as `download_begin` reports and `upload_begin`
/// declares it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub roots: u64,
    /// Every file and directory, roots and nested directories included.
    pub entries: u64,
    /// File content in bytes.
    pub size: u64,
}

impl Limits {
    pub fn check(&self, counts: Counts, tar_len: Option<u64>) -> Result<(), OverLimit> {
        if counts.entries > self.entries {
            return Err(OverLimit::entries(self.entries, counts.entries));
        }
        if counts.size > self.content {
            return Err(OverLimit::content(self.content, counts.size));
        }
        match tar_len {
            Some(len) if len > self.tar => Err(OverLimit::tar(self.tar, len)),
            _ => Ok(()),
        }
    }
}

/// A transfer passed one of the [`Limits`].
#[derive(Debug, PartialEq, Eq)]
pub struct OverLimit {
    pub what: &'static str,
    pub limit: u64,
    pub actual: u64,
}

impl OverLimit {
    pub(crate) fn entries(limit: u64, actual: u64) -> Self {
        Self { what: "files, folders and links", limit, actual }
    }
    pub(crate) fn content(limit: u64, actual: u64) -> Self {
        Self { what: "bytes of file content", limit, actual }
    }
    pub(crate) fn tar(limit: u64, actual: u64) -> Self {
        Self { what: "archive bytes", limit, actual }
    }
}

impl fmt::Display for OverLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "too much to copy: at least {} {}, and the limit is {}", self.actual, self.what, self.limit)
    }
}

impl std::error::Error for OverLimit {}

/// A download's archive broke a rule, so none of it was kept.
#[derive(Debug)]
pub struct BadArchive(pub String);

impl fmt::Display for BadArchive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the server sent an archive that can't be used: {}", self.0)
    }
}

impl std::error::Error for BadArchive {}

/// The server can't do these transfers on this connection.
#[derive(Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// The connection negotiated this revision, below [`MIN_REVISION`].
    Revision(u64),
    /// The server doesn't offer the fs block.
    NoCreator,
    /// The server lists the fs creator while reporting it unavailable.
    UnavailableCreator,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Revision(r) => {
                write!(f, "this connection uses Rex API r{r}; copying files needs r{MIN_REVISION} or newer")
            }
            Self::NoCreator => write!(f, "this Rex server doesn't offer file copying"),
            Self::UnavailableCreator => {
                write!(f, "File copying isn't available on this Rex server right now.")
            }
        }
    }
}

impl std::error::Error for Unsupported {}

/// The upload reached its end marker, but no definitive result came back. The
/// destination may or may not have changed; trying again could apply it
/// twice, so nothing does.
#[derive(Debug)]
pub struct OutcomeUnknown(pub String);

impl fmt::Display for OutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the upload was sent, but whether it finished is unknown: {}", self.0)
    }
}

impl std::error::Error for OutcomeUnknown {}

pub fn is_outcome_unknown(err: &anyhow::Error) -> bool {
    err.chain().any(|c| c.is::<OutcomeUnknown>())
}

/// Rex reported a failure after the upload began committing. Some changes
/// may already have reached the destination.
#[derive(Debug)]
pub struct UploadWriteFailed(pub String);

impl fmt::Display for UploadWriteFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UploadWriteFailed {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Copying,
    /// Every byte has moved; the server is writing an upload, or this side
    /// is publishing a download.
    Finishing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// File content bytes moved so far.
    pub done: u64,
    pub total: u64,
}

/// Where a job runs: an attached session on one control connection, and the
/// server directory its paths are relative to.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub ctl: &'a Control,
    /// The connection the session is attached on; a job never moves to
    /// another one.
    pub connection: u64,
    /// The endpoint `ctl` connected to, for the data stream.
    pub server: &'a str,
    pub session: &'a str,
    pub working_dir: &'a str,
}

/// Checks that `connection` can run transfers: revision r23 or newer and the
/// fs block among the server's creators.
pub async fn check_support(ctl: &Control, connection: u64) -> Result<()> {
    if ctl.connection() != connection {
        bail!("the connection to the Rex server changed");
    }
    let revision = ctl.connection_info().ok_or_else(|| anyhow!("not connected to the Rex server"))?.revision;
    if revision < MIN_REVISION {
        return Err(Unsupported::Revision(revision).into());
    }
    let creators = ctl.call_on_connection(connection, "block_creator.list", json!({})).await?;
    if !lists_flavor(&creators, FLAVOR) {
        let unsupported = if crate::tunnel::lists_flavor_unavailable(&creators, FLAVOR) {
            Unsupported::UnavailableCreator
        } else {
            Unsupported::NoCreator
        };
        return Err(unsupported.into());
    }
    Ok(())
}

/// The one close request for a detached block. Its task holds the original
/// connection through the control request deadline.
#[derive(Clone)]
pub struct BlockCleanup(watch::Receiver<()>);

impl BlockCleanup {
    pub fn is_finished(&self) -> bool {
        self.0.has_changed().is_err()
    }

    pub async fn wait(mut self) {
        let _ = self.0.changed().await;
    }

    /// Give all outstanding closes a shared grace period on exit.
    pub async fn drain(cleanups: impl IntoIterator<Item = Self>) {
        let _ = tokio::time::timeout(EXIT_CLOSE_LIMIT, join_all(cleanups.into_iter().map(Self::wait))).await;
    }
}

/// Closes a job's block even if its worker is cancelled.
struct Block(Arc<DetachedBlock>);

impl Block {
    async fn new(t: &Target<'_>, commit: &TransferCommit) -> Result<Self> {
        let instance = cleanup::original_instance(t.ctl, t.connection).await;
        if !commit.begin_block_creation() {
            bail!("transfer cancelled before creating its block");
        }
        let made = t
            .ctl
            .prepare_creation(t.connection)?
            .with(crate::session::create::NewBlock {
                session_id: t.session.to_owned(),
                flavor: FLAVOR.into(),
                options: Some(json!({"working_dir": t.working_dir})),
                label: None,
            })
            .open_detached()
            .await?;
        let block = Self(Arc::new(DetachedBlock {
            ctl: t.ctl.clone(),
            connection: t.connection,
            session: t.session.to_owned(),
            id: made.block_id,
            instance,
            cleanup: OnceLock::new(),
        }));
        let _ = commit.block.set(block.0.clone());
        if !commit.confirm_block() {
            if commit.wait_for_close() {
                block.0.close().wait().await;
            }
            bail!("transfer cancelled while creating its block");
        }
        Ok(block)
    }

    async fn call(&self, method: &str, args: Value) -> Result<Value> {
        let block = &self.0;
        let payload = json!({"session_id": block.session, "block_id": block.id, "args": args});
        block.ctl.call_on_connection(block.connection, method, payload).await
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn ticket(reply: &Value, method: &str) -> Result<String> {
    Ok(reply["ticket"].as_str().ok_or_else(|| anyhow!("{method} returned no ticket"))?.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uploaded {
    /// The absolute destination on the server.
    pub path: String,
    pub counts: Counts,
}

/// Arbitrates cancellation against sending an upload's end marker or
/// publishing a download. One handle belongs to one transfer.
#[derive(Default)]
pub struct TransferCommit {
    state: AtomicU8,
    block: OnceLock<Arc<DetachedBlock>>,
    local_write: Option<Arc<tokio::sync::Mutex<()>>>,
}

impl TransferCommit {
    const OPEN: u8 = 0;
    const CANCELLED: u8 = 1;
    const STARTED: u8 = 2;
    const CREATING_BLOCK: u8 = 4;
    const WAIT_FOR_CLOSE: u8 = 8;

    /// Let the caller join a staging write after dropping the download future.
    pub fn tracking_download_writes() -> Self {
        Self { local_write: Some(Arc::default()), ..Self::default() }
    }

    pub async fn wait_for_download_writes(&self) {
        if let Some(write) = &self.local_write {
            drop(write.lock().await);
        }
    }

    async fn write_download<T: Send + 'static>(&self, write: impl FnOnce() -> T + Send + 'static) -> Result<T> {
        let guard = match &self.local_write {
            Some(write) => Some(write.clone().lock_owned().await),
            None => None,
        };
        // If the join is dropped, drop its staging result before releasing the guard.
        let (result, _guard) = tokio::task::spawn_blocking(move || (write(), guard)).await?;
        Ok(result)
    }

    fn begin_block_creation(&self) -> bool {
        self.state.compare_exchange(Self::OPEN, Self::CREATING_BLOCK, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    }

    fn confirm_block(&self) -> bool {
        // Exit can only stop waiting for creation once it can read the block.
        self.state.fetch_and(!Self::CREATING_BLOCK, Ordering::Release) & Self::CANCELLED == 0
    }

    /// After cancellation, whether the worker must still deliver the creation
    /// result. On error the flag stays set until the worker reports the error.
    pub fn awaiting_block_result(&self) -> bool {
        self.state.load(Ordering::Relaxed) & Self::CREATING_BLOCK != 0
    }

    /// The detached block ID, once the server acknowledges its creation.
    pub fn block_id(&self) -> Option<&str> {
        self.block.get().map(|block| block.id.as_str())
    }

    /// Starts or joins the close of a confirmed block during shutdown.
    /// Call on the Tokio runtime after stopping the transfer.
    pub fn close_block(&self) -> Option<BlockCleanup> {
        self.block.get().map(|block| block.close())
    }

    /// The cleanup already started by the worker, if it made a block.
    pub fn block_cleanup(&self) -> Option<BlockCleanup> {
        self.block.get()?.cleanup.get().cloned()
    }

    /// Prevents the commit, if it has not started. False means that an upload's
    /// outcome may be unknown, or that local publication must finish.
    pub fn cancel_before_commit(&self) -> bool {
        self.state
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |s| (s != Self::STARTED).then_some(s | Self::CANCELLED))
            .is_ok()
    }

    /// Prevents a new create or commit. If creation is pending, the worker
    /// keeps ownership of the block and waits for its close on confirmation.
    pub fn cancel_for_exit(&self) -> bool {
        self.state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |s| {
                (s != Self::STARTED).then(|| {
                    let close = if s & Self::CREATING_BLOCK == 0 { 0 } else { Self::WAIT_FOR_CLOSE };
                    s | Self::CANCELLED | close
                })
            })
            .is_ok_and(|s| s & Self::CREATING_BLOCK != 0)
    }

    fn wait_for_close(&self) -> bool {
        self.state.load(Ordering::Relaxed) & Self::WAIT_FOR_CLOSE != 0
    }

    pub fn cancelled(&self) -> bool {
        self.state.load(Ordering::Relaxed) & Self::CANCELLED != 0
    }

    /// The upload's end marker or the download's publication can no longer be cancelled.
    pub fn started(&self) -> bool {
        self.state.load(Ordering::Relaxed) == Self::STARTED
    }

    pub(crate) fn begin(&self) -> bool {
        self.state.compare_exchange(Self::OPEN, Self::STARTED, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    }
}

/// Uploads `plan` into `dest` (relative to the working directory, or the
/// working directory itself when `None`). Matching files there are replaced
/// and directories merged.
pub async fn upload(
    t: Target<'_>,
    plan: &UploadPlan,
    dest: Option<&str>,
    progress: impl FnMut(Progress) + Send,
) -> Result<Uploaded> {
    upload_with_commit(t, plan, dest, &TransferCommit::default(), progress).await
}

/// Like [`upload`], with a handle that can stop the final end marker.
pub async fn upload_with_commit(
    t: Target<'_>,
    plan: &UploadPlan,
    dest: Option<&str>,
    commit: &TransferCommit,
    mut progress: impl FnMut(Progress) + Send,
) -> Result<Uploaded> {
    let total = plan.counts.size;
    progress(Progress { phase: Phase::Preparing, done: 0, total });
    LIMITS.check(plan.counts, Some(plan.tar_len))?;
    check_support(t.ctl, t.connection).await?;
    let block = Block::new(&t, commit).await?;
    let c = plan.counts;
    let mut args =
        json!({"ref": format!("upload:{}", new_uuid()?), "roots": c.roots, "entries": c.entries, "size": c.size});
    if let Some(dest) = dest {
        args["path"] = json!(dest);
    }
    let reply = block.call("com.superlogical.fs.upload_begin", args).await?;
    let ticket = ticket(&reply, "upload_begin")?;
    let path = reply["path"].as_str().unwrap_or_default().to_owned();
    let conn = DataConn::open_limited_at(t.ctl.data_endpoint(t.server), &ticket, BYTES_SUBPROTOCOL, MESSAGE).await?;
    send_archive(conn, plan, commit, &mut progress).await?;
    // Report the acknowledged write without waiting on an unrelated close
    // reply. Drop queues the close on this connection before we return.
    drop(block);
    Ok(Uploaded { path, counts: plan.counts })
}

/// Streams the archive, then the empty end message, then waits for the
/// server's normal close. Only that close means the upload was written.
async fn send_archive(
    conn: DataConn,
    plan: &UploadPlan,
    commit: &TransferCommit,
    progress: &mut (impl FnMut(Progress) + Send),
) -> Result<()> {
    let total = plan.counts.size;
    progress(Progress { phase: Phase::Copying, done: 0, total });
    let (mut tx, mut rx) =
        send_content(conn, plan, |done| progress(Progress { phase: Phase::Copying, done, total })).await?;
    if !commit.begin() {
        bail!("upload cancelled before sending its end marker");
    }
    progress(Progress { phase: Phase::Finishing, done: total, total });
    tokio::time::timeout(FINISH_TIMEOUT, async {
        tx.send(Message::binary(Vec::new())).await.map_err(|e| OutcomeUnknown(e.to_string()))?;
        match next_close(&mut rx).await {
            Closed::Normal => Ok(()),
            Closed::Failed(_, why) => Err(UploadWriteFailed(why).into()),
            Closed::Lost(_, why) => Err(OutcomeUnknown(why).into()),
        }
    })
    .await
    .map_err(|_| OutcomeUnknown(format!("no answer within {}s", FINISH_TIMEOUT.as_secs())))?
}

/// Streams the archive without its end message, reporting the content sent so far.
pub(crate) async fn send_content(
    conn: DataConn,
    plan: &UploadPlan,
    mut sent: impl FnMut(u64) + Send,
) -> Result<(SplitSink<Ws, Message>, SplitStream<Ws>)> {
    let (mut tx, mut rx) = conn.ws.split();
    // Reading the plan's files happens on blocking threads, a message at a time.
    let mut source = Some(plan.source(MESSAGE));
    loop {
        let mut s = source.take().expect("the source is put back after each message");
        let (s, next) = tokio::task::spawn_blocking(move || {
            let next = s.next_message();
            (s, next)
        })
        .await?;
        let done = s.content();
        source = Some(s);
        let Some(message) = next? else { break };
        ended_early(&mut rx)?;
        // Watch for the server giving up while a send waits on a full
        // socket.
        tokio::select! {
            sent = tx.send(Message::binary(message)) => sent?,
            m = next_close(&mut rx) => return Err(EndedEarly(m).into()),
        }
        sent(done);
    }
    ended_early(&mut rx)?;
    Ok((tx, rx))
}

/// Rex ended the stream before the whole archive had gone out.
#[derive(Debug)]
pub(crate) struct EndedEarly(pub Closed);

impl fmt::Display for EndedEarly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Rex stopped the upload before it was sent: {}", self.0)
    }
}

impl std::error::Error for EndedEarly {}

#[derive(Debug)]
pub(crate) enum Closed {
    Normal,
    Failed(u16, String),
    /// The close code, if Rex sent one.
    Lost(Option<u16>, String),
}

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Normal => write!(f, "it closed the stream"),
            Self::Failed(_, why) | Self::Lost(_, why) => write!(f, "{why}"),
        }
    }
}

type Incoming = Option<Result<Message, tokio_tungstenite::tungstenite::Error>>;

/// Whether `next` ends the stream, and how.
fn closing(next: Incoming) -> Option<Closed> {
    Some(match next? {
        Ok(Message::Close(Some(f))) if f.code == CloseCode::Normal => Closed::Normal,
        Ok(Message::Close(Some(f))) => {
            let code = u16::from(f.code);
            let detail = if f.reason.is_empty() {
                format!("closed with status {code}")
            } else {
                format!("{} ({code})", f.reason)
            };
            // A transport close can arrive after Rex has written the files.
            // Rex uses 4006 for fs errors, including destination conflicts.
            match (f.code, f.reason.as_str()) {
                (CloseCode::Library(4006), _) => Closed::Failed(code, detail),
                (CloseCode::Error, reason) if !matches!(reason, "" | "context canceled") => {
                    Closed::Failed(code, detail)
                }
                _ => Closed::Lost(Some(code), detail),
            }
        }
        Ok(Message::Close(None)) => Closed::Lost(None, "closed without a status".into()),
        Ok(_) => return None,
        Err(e) => Closed::Lost(None, e.to_string()),
    })
}

/// Waits for the stream to end, passing over data messages: the server's
/// own empty message can arrive before any input and means nothing.
pub(crate) async fn next_close<S>(rx: &mut S) -> Closed
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        match rx.next().await {
            None => return Closed::Lost(None, "connection lost".into()),
            next => {
                if let Some(closed) = closing(next) {
                    return closed;
                }
            }
        }
    }
}

/// Fails if the stream already ended before this side's end message, even
/// normally: a close then can't acknowledge an upload it hasn't finished
/// receiving. Only what has already arrived is checked; nothing waits.
pub(crate) fn ended_early<S>(rx: &mut S) -> Result<()>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    use futures_util::FutureExt;
    while let Some(next) = rx.next().now_or_never() {
        let closed = match next {
            None => Closed::Lost(None, "connection lost".into()),
            next => match closing(next) {
                Some(closed) => closed,
                None => continue,
            },
        };
        return Err(EndedEarly(closed).into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Downloaded {
    /// Where the download now is: the single root, or the new folder that
    /// holds several.
    pub path: std::path::PathBuf,
    pub counts: Counts,
    pub skipped_links: u64,
}

/// Encodes an exact path for Rex's `download_begin`, which uses Go `filepath.Match` patterns.
pub fn literal_download_arg(path: &str) -> String {
    let mut literal = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '*' => literal.push_str("[*]"),
            '?' => literal.push_str("[?]"),
            '[' => literal.push_str("[[]"),
            '\\' => literal.push_str("\\\\"),
            _ => literal.push(ch),
        }
    }
    literal
}

/// Downloads the path patterns in `paths` into the local directory `to`.
/// Relative patterns resolve against the block's working directory.
/// One root keeps its name. Multiple roots go into a new folder named
/// `bundle`. Neither replaces anything already there.
/// Waits for block cleanup before returning the download.
pub async fn download(
    t: Target<'_>,
    paths: &[String],
    to: &Path,
    bundle: &str,
    progress: impl FnMut(Progress) + Send,
) -> Result<Downloaded> {
    let commit = Arc::<TransferCommit>::default();
    let result = download_with_commit(t, paths, to, bundle, commit.clone(), progress).await?;
    if let Some(cleanup) = commit.block_cleanup() {
        cleanup.wait().await;
    }
    Ok(result)
}

/// Like [`download`], with a handle that can stop publication of the archive
/// and join block cleanup after the published path is returned.
pub async fn download_with_commit(
    t: Target<'_>,
    paths: &[String],
    to: &Path,
    bundle: &str,
    commit: Arc<TransferCommit>,
    mut progress: impl FnMut(Progress) + Send,
) -> Result<Downloaded> {
    if paths.is_empty() {
        bail!("nothing to download");
    }
    local::check_folder_name(bundle)?;
    progress(Progress { phase: Phase::Preparing, done: 0, total: 0 });
    check_support(t.ctl, t.connection).await?;
    let staging = local::Staging::new(to)?;
    let block = Block::new(&t, &commit).await?;
    let args = json!({"ref": format!("download:{}", new_uuid()?), "paths": paths, "recursive": true});
    let reply = block.call("com.superlogical.fs.download_begin", args).await?;
    let ticket = ticket(&reply, "download_begin")?;
    let count = |key: &str| reply[key].as_u64().ok_or_else(|| anyhow!("download_begin didn't say how many {key}"));
    let declared = Counts { roots: count("roots")?, entries: count("entries")?, size: count("size")? };
    LIMITS.check(declared, None)?;
    if declared.roots == 0 || declared.entries < declared.roots {
        return Err(BadArchive(format!(
            "the server described {} roots in {} entries",
            declared.roots, declared.entries
        ))
        .into());
    }
    let conn = DataConn::open_limited_at(t.ctl.data_endpoint(t.server), &ticket, BYTES_SUBPROTOCOL, MESSAGE).await?;
    let (staging, counts, skipped_links) = receive_archive(conn, staging, declared, &commit, &mut progress).await?;
    progress(Progress { phase: Phase::Finishing, done: counts.size, total: counts.size });
    let bundle = bundle.to_owned();
    let publish_commit = commit.clone();
    let path = commit
        .write_download(move || {
            if !publish_commit.begin() {
                bail!("download cancelled before publication");
            }
            staging.publish(&bundle)
        })
        .await??;
    drop(block);
    Ok(Downloaded { path, counts, skipped_links })
}

/// Unpacks the stream into `staging`. Only a normal close after a complete
/// archive that matches `declared` counts as done; the server's empty
/// message before the close is just the end of its output.
async fn receive_archive(
    mut conn: DataConn,
    staging: local::Staging,
    declared: Counts,
    commit: &TransferCommit,
    progress: &mut (impl FnMut(Progress) + Send),
) -> Result<(local::Staging, Counts, u64)> {
    let mut unpack = Some((tar::Reader::new(declared, LIMITS), staging));
    progress(Progress { phase: Phase::Copying, done: 0, total: declared.size });
    loop {
        let chunk = match conn.next_chunk().await {
            Ok(chunk) => chunk,
            Err(End::Complete) => break,
            Err(end) => {
                bail!("the download stopped before it finished: {}", end.reason())
            }
        };
        if chunk.is_empty() {
            continue;
        }
        let (mut reader, mut staging) = unpack.take().expect("put back after each message");
        let (reader, staging, pushed) = commit
            .write_download(move || {
                let pushed = reader.push(&chunk, &mut staging);
                (reader, staging, pushed)
            })
            .await?;
        pushed?;
        progress(Progress { phase: Phase::Copying, done: reader.content(), total: declared.size });
        unpack = Some((reader, staging));
    }
    let (reader, staging) = unpack.expect("put back after each message");
    let counts = reader.finish()?;
    Ok((staging, counts, reader.skipped_links()))
}

#[cfg(test)]
mod tests;
