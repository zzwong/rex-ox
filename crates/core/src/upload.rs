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
/// First revision that supports terminal uploads.
pub const MIN_REVISION: u64 = 11;
/// The largest binary message a data stream takes.
const CHUNK: usize = 64 * 1024;
/// Wait for progress on each payload write, not for the whole file to arrive.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Every file in a batch needs an open stream until Rex types the paths.
pub const MAX_BATCH_FILES: usize = 16;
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
mod tests {
    use futures_util::FutureExt;
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            handshake::server::{ErrorResponse, Request, Response},
            protocol::CloseFrame,
        },
    };

    use super::*;
    use crate::control::{
        self, CONTROL_SUBPROTOCOL, Event,
        tests::{PeerWs, answer, next_request, welcome},
    };

    const NAME: &str = "clipboard.png";
    const SESSION: &str = "fixture-session";
    const BLOCK: &str = "fixture-block";
    const TICKET: &str = "BwcHBwcHBwcHBwcHBwcHBw";
    const WIRE_CHUNK: usize = 65_536;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("rex-upload-test-{}", new_uuid().unwrap()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn bounded(test: impl Future<Output = ()>) {
        tokio::time::timeout(Duration::from_secs(5), test).await.expect("mock upload peer stalled");
    }

    async fn listen() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        (listener, server)
    }

    async fn accept(listener: &TcpListener, path: &str, protocol: &str) -> PeerWs {
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let select = |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
            assert_eq!(req.uri().path(), path);
            assert_eq!(req.headers()["Sec-WebSocket-Protocol"], protocol);
            resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol.parse().unwrap());
            Ok(resp)
        };
        accept_hdr_async(stream, select).await.unwrap()
    }

    async fn control_peer(listener: &TcpListener, resumed: bool) -> PeerWs {
        let mut ws = accept(listener, "/api/control", CONTROL_SUBPROTOCOL).await;
        let hello = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let hello: Value = serde_json::from_str(hello.as_str()).unwrap();
        assert_eq!(hello["reconnect_token"].as_str(), resumed.then_some("fixture"));
        ws.send(Message::text(welcome(20, 0, 20, "fixture", resumed).to_string())).await.unwrap();
        ws
    }

    async fn wire(
        peer: impl AsyncFnOnce(&TcpListener, PeerWs),
        client: impl AsyncFnOnce(Control, &str, mpsc::UnboundedReceiver<Event>),
    ) {
        bounded(async {
            let (listener, server) = listen().await;
            tokio::join!(async { peer(&listener, control_peer(&listener, false).await).await }, async {
                let (ctl, events) = Control::connect(&server).await.unwrap();
                client(ctl, &server, events).await;
            },);
        })
        .await;
    }

    async fn data_peer(listener: &TcpListener) -> PeerWs {
        let mut ws = accept(listener, "/api/data", BYTES_SUBPROTOCOL).await;
        let mut hello = vec![0x01];
        hello.extend([7; 16]);
        assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(hello));
        let mut welcome = vec![0; 32];
        welcome[0] = 0x81;
        ws.send(Message::binary(welcome)).await.unwrap();
        ws
    }

    fn check_begin(request: &Value, name: &str, size: usize, batch: Option<(&str, usize, usize)>) {
        assert_eq!(request["method"], "com.superlogical.terminal.upload_begin");
        let reference = &request["payload"]["args"]["ref"];
        let id = reference.as_str().unwrap().strip_prefix("upload:").unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        let mut args = json!({"ref": reference, "name": name, "size": size});
        if let Some((batch, index, count)) = batch {
            args["batch"] = json!(batch);
            args["index"] = json!(index);
            args["count"] = json!(count);
        }
        assert_eq!(request["payload"], json!({"session_id": SESSION, "block_id": BLOCK, "args": args}));
    }

    async fn begin(ws: &mut PeerWs, name: &str, size: usize, batch: Option<(&str, usize, usize)>) -> Value {
        let request = next_request(ws).await;
        check_begin(&request, name, size, batch);
        request
    }

    async fn receive(ws: &mut PeerWs, bytes: &[u8]) {
        for chunk in bytes.chunks(WIRE_CHUNK) {
            assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(chunk.to_vec()));
        }
        assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(Vec::new()));
    }

    fn close(code: u16, reason: &str) -> Message {
        Message::Close(Some(CloseFrame { code: code.into(), reason: reason.into() }))
    }

    async fn send_memory(ctl: &Control, server: &str, bytes: &[u8]) -> Result<()> {
        send_bytes_on_connection(ctl, ctl.connection(), server, SESSION, BLOCK, NAME, bytes).await
    }

    async fn send_files(ctl: &Control, server: &str, files: &[Outgoing]) -> Result<()> {
        send_on_connection(ctl, ctl.connection(), server.into(), SESSION, BLOCK, files.to_vec()).await
    }

    async fn barrier(ctl: &Control) {
        ctl.call("fixture.barrier", json!({})).await.unwrap();
    }

    // The client's next request after returning must be the barrier, with
    // no intervening reservation or data reconnect.
    async fn no_retry(listener: &TcpListener, ws: &mut PeerWs) {
        let request = tokio::select! {
            biased;
            _ = listener.accept() => panic!("unexpected reconnect or data stream"),
            request = next_request(ws) => request,
        };
        assert_eq!(request["method"], "fixture.barrier");
        answer(ws, &request, json!({})).await;
    }

    #[test]
    fn upload_ids_are_lower_case_version_4_uuids() {
        let id = new_uuid().unwrap();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(id.chars().all(|c| c == '-' || c.is_ascii_digit() || ('a'..='f').contains(&c)));
        assert_eq!(&parts[2][..1], "4");
        assert!("89ab".contains(&parts[3][..1]));
    }

    #[test]
    fn begin_args_name_the_reference_and_batch() {
        let f = Outgoing { path: "/x/a b.txt".into(), name: "a b.txt".into(), size: 7 };
        let one = begin_args(&f, "u1", None);
        assert_eq!(one, json!({"ref": "upload:u1", "name": "a b.txt", "size": 7}));
        let many = begin_args(&f, "u2", Some(("b1", 1, 3)));
        assert_eq!(many["batch"], "b1");
        assert_eq!((many["index"].as_u64(), many["count"].as_u64()), (Some(1), Some(3)));
    }

    #[test]
    fn only_regular_files_go() {
        let dir = Scratch::new();
        let out = outgoing(&[dir.file("note.txt", b"hello")]).unwrap();
        assert_eq!((out[0].name.as_str(), out[0].size), ("note.txt", 5));
        assert!(outgoing(std::slice::from_ref(&dir.0)).is_err());
    }

    #[tokio::test]
    async fn disk_and_memory_send_the_same_multichunk_transcript() {
        let bytes: Vec<_> = (0..WIRE_CHUNK * 2 + 13).map(|i| (i % 251) as u8).collect();
        let dir = Scratch::new();
        let files = outgoing(&[dir.file(NAME, &bytes)]).unwrap();
        wire(
            async |listener, mut ctl| {
                let mut previous = Value::Null;
                for i in 0..2 {
                    let req = begin(&mut ctl, NAME, bytes.len(), None).await;
                    assert_ne!(req["payload"]["args"]["ref"], previous);
                    previous = req["payload"]["args"]["ref"].clone();
                    answer(&mut ctl, &req, json!({"ticket": TICKET})).await;
                    if i == 1 {
                        no_retry(listener, &mut ctl).await;
                    }
                    let mut data = data_peer(listener).await;
                    receive(&mut data, &bytes).await;
                    data.send(close(1000, "")).await.unwrap();
                    while let Some(Ok(message)) = data.next().await {
                        assert!(!message.is_binary());
                    }
                }
                no_retry(listener, &mut ctl).await;
            },
            async |ctl, server, _events| {
                send_files(&ctl, server, &files).await.unwrap();
                let pending = send_bytes_on_connection(&ctl, ctl.connection(), server, SESSION, BLOCK, NAME, &bytes);
                // The memory reservation goes out before the caller starts waiting for it.
                barrier(&ctl).await;
                pending.await.unwrap();
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn disk_batch_reserves_all_files_and_streams_them_together() {
        let dir = Scratch::new();
        let files = outgoing(&[dir.file("one", b"first"), dir.file("two", b"second")]).unwrap();
        wire(
            async |listener, mut ctl| {
                let first = next_request(&mut ctl).await;
                let batch = first["payload"]["args"]["batch"].as_str().unwrap();
                check_begin(&first, "one", 5, Some((batch, 0, 2)));
                answer(&mut ctl, &first, json!({"ticket": TICKET})).await;
                let second = begin(&mut ctl, "two", 6, Some((batch, 1, 2))).await;
                answer(&mut ctl, &second, json!({"ticket": TICKET})).await;
                let (mut a, mut b) = (data_peer(listener).await, data_peer(listener).await);
                // Neither stream receives a close until both have finished.
                let a_first = a.next().await.unwrap().unwrap();
                let b_first = b.next().await.unwrap().unwrap();
                let first = Message::binary(b"first".to_vec());
                let second = Message::binary(b"second".to_vec());
                assert!((a_first == first && b_first == second) || (b_first == first && a_first == second));
                tokio::join!(receive(&mut a, b""), receive(&mut b, b""));
                a.send(close(1000, "")).await.unwrap();
                b.send(close(1000, "")).await.unwrap();
                no_retry(listener, &mut ctl).await;
            },
            async |ctl, server, _events| {
                send_files(&ctl, server, &files).await.unwrap();
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn oversized_disk_batch_is_refused_before_any_reservation() {
        let file = Outgoing { path: NAME.into(), name: NAME.into(), size: 3 };
        let files = vec![file; MAX_BATCH_FILES + 1];
        assert!(check_batch_size(MAX_BATCH_FILES).is_ok());
        wire(
            async |listener, mut ctl| no_retry(listener, &mut ctl).await,
            async |ctl, server, _events| {
                let err = send_files(&ctl, server, &files).await.unwrap_err();
                assert_eq!(err.to_string(), format!("Select at most {MAX_BATCH_FILES} files at a time"));
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn generation_change_between_disk_reservations_does_not_send_the_rest() {
        let file = Outgoing { path: NAME.into(), name: NAME.into(), size: 3 };
        wire(
            async |listener, mut ctl| {
                let first = next_request(&mut ctl).await;
                let batch = first["payload"]["args"]["batch"].as_str().unwrap();
                check_begin(&first, NAME, 3, Some((batch, 0, 2)));
                answer(&mut ctl, &first, json!({"ticket": TICKET})).await;
                ctl.send(Message::Close(None)).await.unwrap();
                let mut ctl = control_peer(listener, true).await;
                no_retry(listener, &mut ctl).await;
            },
            async |ctl, server, mut events| {
                let generation = ctl.connection();
                let sending = send_on_connection(&ctl, generation, server.into(), SESSION, BLOCK, vec![file; 2]);
                assert!(matches!(events.recv().await, Some(Event::Lost(_))));
                assert!(
                    matches!(events.recv().await, Some(Event::Back { connection, .. }) if connection != generation)
                );
                // The first reply is already available. Only the second reservation should fail.
                let err = sending.await.unwrap_err();
                assert_eq!(err.to_string(), format!("{UPLOAD_BEGIN}: connection changed"));
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn losing_the_ssh_forward_after_reserving_does_not_open_a_replacement() {
        let dir = Scratch::new();
        let socket_dir = crate::test_socket::SocketDir::new("ssh.sock");
        let socket = socket_dir.path().join("ssh.sock");
        let forward = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let files = outgoing(&[dir.file(NAME, b"img")]).unwrap();
        wire(
            async |listener, mut ctl| {
                let req = begin(&mut ctl, NAME, 3, None).await;
                drop(forward);
                std::fs::remove_file(&socket).unwrap();
                answer(&mut ctl, &req, json!({"ticket": TICKET})).await;
                no_retry(listener, &mut ctl).await;
            },
            async |mut ctl, _server, _events| {
                control::tests::install_test_ssh_attachment(&mut ctl, socket.clone());
                // This address cannot dial; the failure must come from the pinned Unix socket.
                let err = send_files(&ctl, "ssh://", &files).await.unwrap_err();
                let io = err.downcast_ref::<std::io::Error>().unwrap();
                assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
                assert!(!is_outcome_unknown(&err));
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn rpc_refusal_and_missing_reservation_reply_do_not_open_a_stream_or_retry() {
        let codes = ["too_large", "revision_too_low"];
        wire(
            async |listener, mut ctl| {
                for code in codes {
                    let req = begin(&mut ctl, NAME, 3, None).await;
                    let refusal = json!({"type": "response", "id": req["id"], "error": {"code": code, "message": "fixture refusal"}});
                    ctl.send(Message::text(refusal.to_string())).await.unwrap();
                    no_retry(listener, &mut ctl).await;
                }
                begin(&mut ctl, NAME, 3, None).await;
                no_retry(listener, &mut ctl).await;
            },
            async |mut ctl, server, _events| {
                for code in codes {
                    let err = send_memory(&ctl, server, b"img").await.unwrap_err();
                    assert_eq!(control::rpc_error(&err), Some((code, "fixture refusal")));
                    assert!(!is_outcome_unknown(&err));
                    barrier(&ctl).await;
                }
                let original = ctl.answer_within;
                ctl.answer_within = Duration::from_millis(100);
                let err = send_memory(&ctl, server, b"img").await.unwrap_err();
                assert!(control::is_unanswered(&err));
                ctl.answer_within = original;
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn losing_the_reservation_connection_never_replays_or_accepts_a_stale_generation() {
        wire(
            async |listener, mut ctl| {
                begin(&mut ctl, NAME, 3, None).await;
                drop(ctl);
                let mut ctl = control_peer(listener, true).await;
                no_retry(listener, &mut ctl).await;
            },
            async |ctl, server, mut events| {
                let generation = ctl.connection();
                let err =
                    send_bytes_on_connection(&ctl, generation, server, SESSION, BLOCK, NAME, b"img").await.unwrap_err();
                assert!(control::is_outcome_unknown(&err));
                assert!(matches!(events.recv().await, Some(Event::Lost(_))));
                assert!(
                    matches!(events.recv().await, Some(Event::Back { connection, .. }) if connection != generation)
                );
                let err = send_bytes_on_connection(&ctl, generation, server, SESSION, BLOCK, "next.png", b"new")
                    .await
                    .unwrap_err();
                assert!(!control::is_outcome_unknown(&err));
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn an_ssh_upload_without_the_captured_forward_never_reserves() {
        wire(
            async |listener, mut ctl| no_retry(listener, &mut ctl).await,
            async |ctl, _server, _events| {
                let err = send_bytes_on_connection(
                    &ctl,
                    ctl.connection(),
                    "ssh://fixture.invalid",
                    SESSION,
                    BLOCK,
                    NAME,
                    b"img",
                )
                .await
                .unwrap_err();
                assert_eq!(err.to_string(), "the Rex SSH connection changed");
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn stalled_disk_payload_writes_time_out_before_the_upload_can_commit() {
        bounded(async {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.set_recv_buffer_size(4096).unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let listener = socket.listen(1).unwrap();
            let server = format!("http://{}", listener.local_addr().unwrap());
            let dir = Scratch::new();
            let files = outgoing(&[dir.file(NAME, &vec![0; 16 * 1024 * 1024])]).unwrap();
            let sending = stream_file(Endpoint::new(&server), &files[0], TICKET.into(), Duration::from_millis(100));
            let peer = async {
                let _stalled = data_peer(&listener).await;
                // Keep the TCP connection open without reading any more bytes.
                std::future::pending::<()>().await;
            };
            let err = tokio::select! {
                result = sending => result.unwrap_err(),
                () = peer => unreachable!(),
            };
            assert_eq!(err.to_string(), "Rex stopped receiving the upload");
            assert!(err.is::<tokio::time::error::Elapsed>());
            assert!(!is_outcome_unknown(&err));
        })
        .await;
    }

    #[tokio::test]
    async fn explicit_close_status_is_a_refusal_but_missing_status_is_unknown() {
        let endings = [Some(close(1009, "size limit")), Some(Message::Close(None)), None];
        wire(
            async |listener, mut ctl| {
                for end in &endings {
                    let req = begin(&mut ctl, NAME, 3, None).await;
                    answer(&mut ctl, &req, json!({"ticket": TICKET})).await;
                    let mut data = data_peer(listener).await;
                    receive(&mut data, b"img").await;
                    if let Some(end) = end {
                        data.send(end.clone()).await.unwrap();
                    }
                    drop(data);
                    no_retry(listener, &mut ctl).await;
                }
            },
            async |ctl, server, _events| {
                for (i, _) in endings.iter().enumerate() {
                    let err = send_memory(&ctl, server, b"img").await.unwrap_err().context("pasting an image");
                    if i == 0 {
                        let refused = err.downcast_ref::<Refused>().unwrap();
                        assert_eq!((refused.code, refused.reason.as_str()), (1009, "size limit"));
                        assert!(!is_outcome_unknown(&err));
                    } else {
                        assert!(is_outcome_unknown(&err));
                    }
                    barrier(&ctl).await;
                }
            },
        )
        .await;
    }

    #[tokio::test]
    async fn disk_upload_missing_the_final_close_is_unknown_and_not_retried() {
        let dir = Scratch::new();
        let files = outgoing(&[dir.file(NAME, b"img")]).unwrap();
        wire(
            async |listener, mut ctl| {
                let req = begin(&mut ctl, NAME, 3, None).await;
                answer(&mut ctl, &req, json!({"ticket": TICKET})).await;
                let mut data = data_peer(listener).await;
                receive(&mut data, b"img").await;
                drop(data);
                no_retry(listener, &mut ctl).await;
            },
            async |ctl, server, _events| {
                let err = send_files(&ctl, server, &files).await.unwrap_err();
                assert!(is_outcome_unknown(&err));
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn a_short_disk_file_aborts_without_an_end_marker() {
        let dir = Scratch::new();
        let files = outgoing(&[dir.file(NAME, b"image")]).unwrap();
        dir.file(NAME, b"img");
        wire(
            async |listener, mut ctl| {
                let req = begin(&mut ctl, NAME, 5, None).await;
                answer(&mut ctl, &req, json!({"ticket": TICKET})).await;
                let mut data = data_peer(listener).await;
                assert_eq!(data.next().await.unwrap().unwrap(), Message::binary(b"img".to_vec()));
                assert!(!matches!(data.next().await, Some(Ok(Message::Binary(_)))));
                no_retry(listener, &mut ctl).await;
            },
            async |ctl, server, _events| {
                let err = send_files(&ctl, server, &files).await.unwrap_err();
                assert!(err.to_string().contains("changed while it was being sent"));
                assert!(!is_outcome_unknown(&err));
                barrier(&ctl).await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn an_end_marker_send_error_or_silent_peer_leaves_the_outcome_unknown() {
        bounded(async {
            let (listener, server) = listen().await;
            let peer = async {
                let mut silent = data_peer(&listener).await;
                receive(&mut silent, b"").await;
                assert!(silent.next().await.is_none_or(|m| m.is_err()));
                let mut closed = data_peer(&listener).await;
                assert_eq!(closed.next().await.unwrap().unwrap(), Message::Close(None));
            };
            let client = async {
                let mut conn = DataConn::open_as(&server, TICKET, BYTES_SUBPROTOCOL).await.unwrap();
                let err = finish(&mut conn.ws, NAME, Duration::from_millis(50)).await.unwrap_err();
                assert!(is_outcome_unknown(&err));
                assert!(err.to_string().contains("no close status"));
                drop(conn);
                let mut conn = DataConn::open_as(&server, TICKET, BYTES_SUBPROTOCOL).await.unwrap();
                conn.ws.close(None).await.unwrap();
                let err = finish(&mut conn.ws, NAME, Duration::from_secs(1)).await.unwrap_err();
                assert!(is_outcome_unknown(&err));
                assert!(!err.to_string().contains("no close status"));
            };
            tokio::join!(peer, client);
            assert!(listener.accept().now_or_never().is_none());
        })
        .await;
    }
}
