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
            assert!(matches!(events.recv().await, Some(Event::Back { connection, .. }) if connection != generation));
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
                let refusal =
                    json!({"type": "response", "id": req["id"], "error": {"code": code, "message": "fixture refusal"}});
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
            assert!(matches!(events.recv().await, Some(Event::Back { connection, .. }) if connection != generation));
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
            let err =
                send_bytes_on_connection(&ctl, ctl.connection(), "ssh://fixture.invalid", SESSION, BLOCK, NAME, b"img")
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
