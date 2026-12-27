use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering::Relaxed},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::CloseFrame,
    },
};

use super::*;
use crate::control::{
    Event,
    tests::{PeerWs, answer, next_request, serve_one, until_closed},
};
use StreamPhase::*;

const TOKEN: [u8; 16] = [42; 16];
const FIRST: &[u8] = b"first output";
const MARKER: &[u8] = b"recovered";

async fn data_listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    (listener, endpoint)
}

#[allow(clippy::result_large_err)]
fn terminal_protocol(
    request: &Request,
    mut response: Response,
) -> Result<Response, tokio_tungstenite::tungstenite::handshake::server::ErrorResponse> {
    assert_eq!(request.uri().path(), "/api/data");
    assert_eq!(request.headers()["Sec-WebSocket-Protocol"], TERMINAL_SUBPROTOCOL);
    response.headers_mut().insert("Sec-WebSocket-Protocol", TERMINAL_SUBPROTOCOL.parse().unwrap());
    Ok(response)
}

async fn data_peer(listener: &TcpListener) -> (PeerWs, Vec<u8>) {
    let (socket, _) = listener.accept().await.unwrap();
    // Send WELCOME and the first chunk without waiting for a delayed ACK.
    socket.set_nodelay(true).unwrap();
    let mut ws = accept_hdr_async(socket, terminal_protocol).await.unwrap();
    let Message::Binary(first) = ws.next().await.unwrap().unwrap() else { panic!("expected binary HELLO or RESUME") };
    (ws, first.to_vec())
}

fn hello(ticket: u8) -> Vec<u8> {
    [&[1][..], &[ticket; 16]].concat()
}

fn resume_message() -> Vec<u8> {
    [&[2][..], &TOKEN, &(FIRST.len() as u64).to_le_bytes()].concat()
}

async fn welcome(ws: &mut PeerWs, window_ms: u32, nonce: u64) {
    let reply = [&[0x81][..], &TOKEN, &[0; 3], &window_ms.to_le_bytes(), &nonce.to_le_bytes()].concat();
    ws.send(Message::binary(reply)).await.unwrap();
}

struct Fixture {
    retries: mpsc::UnboundedReceiver<Duration>,
    listener: TcpListener,
    ctl: Control,
    control_peer: JoinHandle<()>,
    tickets: Arc<AtomicU8>,
    phases: Arc<Mutex<Vec<StreamPhase>>>,
    cancel: watch::Sender<()>,
    rx: mpsc::UnboundedReceiver<DataMsg>,
}

impl Fixture {
    async fn new() -> Self {
        let (listener, data_endpoint) = data_listener().await;
        let (ctl, control_peer, tickets) = control_fixture().await;
        let (tx, rx) = mpsc::unbounded_channel();
        let phases = Arc::new(Mutex::new(Vec::new()));
        let observations = phases.clone();
        let (retry, retries) = mpsc::unbounded_channel();
        let cancel = spawn_observed(
            ctl.clone(),
            data_endpoint,
            "session".into(),
            "block".into(),
            tx,
            Some(Box::new(move |phase| {
                observations.lock().unwrap().push(phase);
                if let RetryScheduled { delay_ms } = phase {
                    retry.send(Duration::from_millis(delay_ms.into())).unwrap();
                }
            })),
        );
        Self { retries, listener, ctl, control_peer, tickets, phases, cancel, rx }
    }

    async fn connect(&self) -> (PeerWs, Vec<u8>) {
        timeout(Duration::from_secs(1), data_peer(&self.listener)).await.expect("peer did not get an initial HELLO")
    }

    async fn establish(&mut self, window_ms: u32) -> PeerWs {
        let (mut ws, first) = self.connect().await;
        assert_eq!(first, hello(1));
        welcome(&mut ws, window_ms, 7).await;
        ws.send(Message::binary(FIRST)).await.unwrap();
        timeout(Duration::from_secs(1), async {
            expect_open(&mut self.rx, 7).await;
            expect_chunk(&mut self.rx, FIRST).await;
        })
        .await
        .expect("initial stream did not open and deliver output");
        ws
    }

    async fn advance_retry(&mut self) {
        // The peer has either withheld its reply or seen the client close.
        // Wait for the supervisor to arm its retry before advancing past it.
        tokio::time::pause();
        let delay = self.retries.recv().await.expect("stream ended before retry");
        sleep(delay).await;
        tokio::time::resume();
    }

    async fn recover(&mut self, deadline: Duration, expected: &[StreamPhase]) {
        let started = Instant::now();
        timeout(deadline, async {
            assert_eq!(self.ctl.call("server.status", json!({})).await.unwrap(), "alive");
            self.advance_retry().await;
            let (mut ws, first) = data_peer(&self.listener).await;
            assert_eq!(first, hello(2));
            welcome(&mut ws, 0, 8).await;
            ws.send(Message::binary(MARKER)).await.unwrap();
            expect_open(&mut self.rx, 8).await;
            expect_chunk(&mut self.rx, MARKER).await;
            assert_eq!(*self.phases.lock().unwrap(), expected);
            println!("fresh HELLO, Open and marker after {:.3}s", started.elapsed().as_secs_f64());
        })
        .await
        .unwrap_or_else(|_| {
            panic!("no fresh HELLO and recovered marker within {deadline:?} of the unanswered handshake")
        });
    }

    async fn finish(self, expected_tickets: u8) {
        let Self { ctl, control_peer, tickets, cancel, mut rx, .. } = self;
        drop(cancel);
        timeout(Duration::from_secs(1), async {
            assert!(rx.recv().await.is_none(), "stream did not stop cleanly after cancellation");
            assert_eq!(ctl.call("server.status", json!({})).await.unwrap(), "alive");
            assert_eq!(tickets.load(Relaxed), expected_tickets);
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .expect("failed to shut down the fixture");
    }
}

async fn control_fixture() -> (Control, JoinHandle<()>, Arc<AtomicU8>) {
    let tickets = Arc::new(AtomicU8::new(0));
    let issued = tickets.clone();
    let (endpoint, control_peer) = serve_one(move |mut ws| async move {
        while let Some(Ok(frame)) = ws.next().await {
            let Message::Text(t) = frame else { continue };
            let request: serde_json::Value = serde_json::from_str(&t).unwrap();
            match request["method"].as_str() {
                Some("data.connect") => {
                    let number = issued.fetch_add(1, Relaxed) + 1;
                    answer(&mut ws, &request, json!({"ticket": URL_SAFE_NO_PAD.encode([number; 16])})).await;
                }
                Some("server.status") => answer(&mut ws, &request, json!("alive")).await,
                other => panic!("unexpected control request: {other:?}"),
            }
        }
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    (ctl, control_peer, tickets)
}

#[tokio::test]
async fn a_failed_guest_uses_a_fresh_workspace_ticket_and_never_forwards_the_resume_token() {
    for opened in [false, true] {
        timeout(Duration::from_secs(5), async {
            let (listener, server) = data_listener().await;
            let (ctl, control_peer, tickets) = control_fixture().await;
            let epoch = ctl.connection();
            let (socket, peer) = tokio::net::UnixStream::pair().unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let phases = Arc::new(Mutex::new(Vec::new()));
            let observed = phases.clone();
            let cancel = spawn_routed(
                ctl.clone(),
                server,
                "session".into(),
                "block".into(),
                move |msg| tx.send(msg).ok(),
                Some(Box::new(move |phase| observed.lock().unwrap().push(phase))),
                Some(Box::pin(async move { Some((epoch, socket)) })),
            );
            let mut guest = accept_hdr_async(peer, terminal_protocol).await.unwrap();
            assert_eq!(guest.next().await.unwrap().unwrap(), Message::binary(hello(1)));
            if opened {
                let reply = [&[0x81][..], &TOKEN, &[0; 3], &5000u32.to_le_bytes(), &7u64.to_le_bytes()].concat();
                guest.send(Message::binary(reply)).await.unwrap();
                expect_open(&mut rx, 7).await;
            }
            drop(guest);
            let (mut workspace, first) = data_peer(&listener).await;
            assert_eq!(first, hello(2));
            welcome(&mut workspace, 0, 8).await;
            expect_open(&mut rx, 8).await;
            let recorded = phases.lock().unwrap().clone();
            assert_eq!(recorded.contains(&GuestOpened), opened);
            assert!(recorded.contains(&GuestFallback));
            assert!(!recorded.contains(&ResumeAttempted));
            assert_eq!(recorded.last(), Some(&SnapshotOpened));
            assert_eq!(tickets.load(Relaxed), 2);
            drop(cancel);
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn full_inbox_preserves_bytes_and_resume_offset() {
    timeout(Duration::from_secs(5), async {
        let (listener, server) = data_listener().await;
        let (ctl, control_peer, tickets) = control_fixture().await;
        let (tx, mut rx) = bounded_channel();
        let cancel = spawn_bounded(ctl.clone(), server, "session".into(), "block".into(), 7, tx);
        let (mut peer, first) = data_peer(&listener).await;
        assert_eq!(first, hello(1));
        welcome(&mut peer, 5_000, 8).await;

        let payload: Vec<_> =
            (0..(QUEUE_CAPACITY + 2) * MAX_QUEUED_CHUNK + 11).map(|i| (i / MAX_QUEUED_CHUNK + i % 251) as u8).collect();
        peer.send(Message::binary(payload.clone())).await.unwrap();
        while rx.len() < QUEUE_CAPACITY {
            tokio::task::yield_now().await;
        }
        assert_eq!(ctl.call("server.status", json!({})).await.unwrap(), "alive");
        assert_eq!(rx.len(), QUEUE_CAPACITY);
        drop(peer);

        let open = rx.recv().await.unwrap();
        assert_eq!(open.generation, 7);
        assert!(matches!(open.message, DataMsg::Open { nonce: 8, .. }));
        for expected in payload.chunks(MAX_QUEUED_CHUNK) {
            let queued = rx.recv().await.unwrap();
            assert_eq!(queued.generation, 7);
            assert!(matches!(queued.message, DataMsg::Chunk { bytes, .. } if bytes == expected));
        }
        let (mut peer, first) = data_peer(&listener).await;
        let expected = [&[2][..], &TOKEN, &(payload.len() as u64).to_le_bytes()].concat();
        assert_eq!(first, expected);
        welcome(&mut peer, 5_000, 8).await;
        peer.send(Message::binary(MARKER)).await.unwrap();
        let queued = rx.recv().await.unwrap();
        assert_eq!(queued.generation, 7);
        assert!(matches!(queued.message, DataMsg::Chunk { bytes, .. } if bytes == MARKER));

        peer.send(Message::binary(payload)).await.unwrap();
        while rx.len() < QUEUE_CAPACITY {
            tokio::task::yield_now().await;
        }
        drop(cancel);
        // The producer has to close while the inbox still has no space.
        until_closed(peer).await;
        assert_eq!(rx.len(), QUEUE_CAPACITY);
        for _ in 0..QUEUE_CAPACITY {
            rx.recv().await.unwrap();
        }
        assert!(rx.recv().await.is_none());
        assert_eq!(tickets.load(Relaxed), 1);
        ctl.close();
        control_peer.await.unwrap();
    })
    .await
    .expect("slow inbox did not recover or cancel");
}

async fn expect_open(rx: &mut mpsc::UnboundedReceiver<DataMsg>, expected_nonce: u64) {
    match rx.recv().await {
        Some(DataMsg::Open { nonce, .. }) => assert_eq!(nonce, expected_nonce),
        Some(DataMsg::Closed { why, .. }) => panic!("stream closed before Open: {why}"),
        _ => panic!("expected Open"),
    }
}

async fn expect_chunk(rx: &mut mpsc::UnboundedReceiver<DataMsg>, expected: &[u8]) {
    match rx.recv().await {
        Some(DataMsg::Chunk { bytes, .. }) => assert_eq!(bytes, expected),
        Some(DataMsg::Open { .. }) => panic!("unexpected Open in place of output"),
        Some(DataMsg::Closed { why, .. }) => panic!("stream closed before output: {why}"),
        None => panic!("no output"),
    }
}

#[tokio::test]
async fn unanswered_hello_opens_a_fresh_stream() {
    let mut f = Fixture::new().await;
    let (unanswered, first) = f.connect().await;
    assert_eq!(first, hello(1));
    f.recover(Duration::from_secs(8), &[RetryScheduled { delay_ms: 500 }, SnapshotOpened]).await;
    timeout(Duration::from_secs(1), until_closed(unanswered)).await.expect("timed-out HELLO socket stayed open");
    f.finish(2).await;
}

#[tokio::test]
async fn snapshot_refusal_is_reported_while_waiting_for_control() {
    let (listener, data_endpoint) = data_listener().await;
    let (disconnect, disconnected) = tokio::sync::oneshot::channel();
    let (endpoint, control_peer) = serve_one(move |mut ws| async move {
        let request = next_request(&mut ws).await;
        assert_eq!(request["method"], "data.connect");
        answer(&mut ws, &request, json!({"ticket": URL_SAFE_NO_PAD.encode([1; 16])})).await;
        disconnected.await.unwrap();
    })
    .await;
    let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (observe, mut phases) = mpsc::unbounded_channel();
    let cancel = spawn_observed(
        ctl.clone(),
        data_endpoint,
        "session".into(),
        "block".into(),
        tx,
        Some(Box::new(move |phase| observe.send(phase).unwrap())),
    );
    timeout(Duration::from_secs(3), async {
        let (mut peer, first) = data_peer(&listener).await;
        assert_eq!(first, hello(1));
        disconnect.send(()).unwrap();
        control_peer.await.unwrap();
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(!ctl.is_up());

        peer.send(Message::binary(vec![0x82, 0x01])).await.unwrap();
        assert_eq!(phases.recv().await, Some(SnapshotRefused));
        assert_eq!(phases.recv().await, Some(WaitingForControl));

        drop(cancel);
        assert!(rx.recv().await.is_none());
        assert_eq!(phases.recv().await, None);
    })
    .await
    .expect("stream did not record the refusal and wait for control");
}

#[tokio::test]
async fn unanswered_resume_opens_a_fresh_stream() {
    let mut f = Fixture::new().await;
    drop(f.establish(150).await);
    let (unanswered, first) = timeout(Duration::from_secs(1), data_peer(&f.listener)).await.expect("no RESUME");
    assert_eq!(first, resume_message());
    f.recover(
        Duration::from_secs(2),
        &[
            SnapshotOpened,
            LinkDropped,
            ResumeAttempted,
            ResumeWindowElapsed,
            RetryScheduled { delay_ms: 500 },
            SnapshotOpened,
        ],
    )
    .await;
    timeout(Duration::from_secs(1), until_closed(unanswered)).await.expect("timed-out RESUME socket stayed open");
    f.finish(2).await;
}

#[tokio::test]
async fn resume_only_reports_retries_that_fit_the_window() {
    let mut f = Fixture::new().await;
    drop(f.establish(1_200).await);
    for attempt in 0..2 {
        if attempt == 1 {
            timeout(Duration::from_secs(1), f.advance_retry()).await.unwrap();
        }
        let (mut peer, first) = f.connect().await;
        assert_eq!(first, resume_message());
        // Half-close so we can observe the failed RESUME before advancing time.
        peer.get_mut().shutdown().await.unwrap();
        timeout(Duration::from_secs(1), until_closed(peer)).await.expect("failed RESUME socket stayed open");
    }
    f.recover(
        Duration::from_secs(2),
        &[
            SnapshotOpened,
            LinkDropped,
            ResumeAttempted,
            RetryScheduled { delay_ms: 500 },
            ResumeAttempted,
            ResumeWindowElapsed,
            RetryScheduled { delay_ms: 500 },
            SnapshotOpened,
        ],
    )
    .await;
    f.finish(2).await;
}

#[tokio::test]
async fn successful_resume_keeps_the_offset_and_does_not_open() {
    let mut f = Fixture::new().await;
    // A long window, so a slow scheduler can't expire it before the WELCOME.
    drop(f.establish(5_000).await);
    timeout(Duration::from_secs(2), async {
        let (mut ws, first) = data_peer(&f.listener).await;
        assert_eq!(first, resume_message());
        welcome(&mut ws, 5_000, 7).await;
        ws.send(Message::binary(MARKER)).await.unwrap();
        expect_chunk(&mut f.rx, MARKER).await;
        for _ in 0..512 {
            ws.send(Message::binary(MARKER)).await.unwrap();
        }
        for _ in 0..512 {
            expect_chunk(&mut f.rx, MARKER).await;
        }
        assert_eq!(*f.phases.lock().unwrap(), [SnapshotOpened, LinkDropped, ResumeAttempted, Resumed]);
        ws.send(Message::Close(Some(CloseFrame {
            code: 1011.into(),
            reason: "fixture-private\nS99 data transport silent".into(),
        })))
        .await
        .unwrap();
        assert!(matches!(f.rx.recv().await, Some(DataMsg::Closed { why, .. }) if why.contains("fixture-private")));
        assert_eq!(*f.phases.lock().unwrap(), [SnapshotOpened, LinkDropped, ResumeAttempted, Resumed, Ended]);
        f.finish(1).await;
    })
    .await
    .expect("successful RESUME did not continue the stream");
}

#[tokio::test]
async fn rejected_resume_falls_back_to_a_snapshot() {
    let mut f = Fixture::new().await;
    drop(f.establish(5_000).await);
    let (mut peer, first) = f.connect().await;
    assert_eq!(first, resume_message());
    peer.send(Message::binary(vec![0x82, 0x01])).await.unwrap();
    timeout(Duration::from_secs(1), until_closed(peer)).await.expect("refused RESUME socket stayed open");
    f.recover(
        Duration::from_secs(2),
        &[
            SnapshotOpened,
            LinkDropped,
            ResumeAttempted,
            ResumeRefused,
            RetryScheduled { delay_ms: 500 },
            SnapshotOpened,
        ],
    )
    .await;
    f.finish(2).await;
}

#[tokio::test]
async fn dropping_handle_cancels_an_unanswered_handshake() {
    for resume in [false, true] {
        let mut f = Fixture::new().await;
        let unanswered = if resume {
            drop(f.establish(1_000).await);
            let (peer, first) = timeout(Duration::from_secs(1), data_peer(&f.listener)).await.expect("no RESUME");
            assert_eq!(first, resume_message());
            peer
        } else {
            let (peer, first) = f.connect().await;
            assert_eq!(first, hello(1));
            peer
        };
        let phases = f.phases.clone();
        f.finish(1).await;
        let expected = if resume { &[SnapshotOpened, LinkDropped, ResumeAttempted][..] } else { &[] };
        assert_eq!(*phases.lock().unwrap(), expected);
        timeout(Duration::from_secs(1), until_closed(unanswered))
            .await
            .expect("cancelled handshake socket stayed open");
    }
}

#[tokio::test]
async fn terminal_open_and_resume_read_frames_larger_than_the_initial_buffer() {
    use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

    let (listener, endpoint) = data_listener().await;
    let payload: Vec<u8> = (0..=255).cycle().take(256 * 1024).collect();
    let defaults = WebSocketConfig::default();
    for resume in [false, true] {
        timeout(Duration::from_secs(5), async {
            let client = async {
                let mut conn = if resume {
                    DataConn::resume(&endpoint, &TOKEN, FIRST.len() as u64).await.unwrap()
                } else {
                    DataConn::open(&endpoint, "AQEBAQEBAQEBAQEBAQEBAQ").await.unwrap()
                };
                let config = conn.ws.get_config();
                assert_eq!(config.read_buffer_size, 4096, "resume={resume}");
                assert_eq!(config.max_frame_size, defaults.max_frame_size);
                assert_eq!(config.max_message_size, defaults.max_message_size);
                assert_eq!(config.write_buffer_size, defaults.write_buffer_size);
                assert_eq!(config.max_write_buffer_size, defaults.max_write_buffer_size);
                assert_eq!(conn.next_chunk().await.unwrap(), payload);
            };
            let peer = async {
                let (mut ws, first) = data_peer(&listener).await;
                assert_eq!(first, if resume { resume_message() } else { hello(1) });
                welcome(&mut ws, 5_000, 7).await;
                ws.send(Message::binary(payload.clone())).await.unwrap();
            };
            tokio::join!(client, peer);
        })
        .await
        .expect("terminal data did not arrive");
    }
}

#[tokio::test]
async fn handshake_returns_typed_rejection() {
    let (listener, endpoint) = data_listener().await;
    timeout(Duration::from_secs(2), async {
        let client = DataConn::open(&endpoint, "AQEBAQEBAQEBAQEBAQEBAQ");
        let peer = async {
            let (mut ws, first) = data_peer(&listener).await;
            assert_eq!(first, hello(1));
            ws.send(Message::binary(vec![0x82, 0x01])).await.unwrap();
        };
        let (result, ()) = tokio::join!(client, peer);
        let err = result.err().expect("rejection accepted");
        assert!(matches!(err.downcast_ref::<Rejected>(), Some(Rejected(1))), "{err:#}");
    })
    .await
    .expect("explicit rejection did not return promptly");
}

#[tokio::test]
async fn handshake_pings_do_not_extend_the_welcome_deadline() {
    let (listener, endpoint) = data_listener().await;
    let client = DataConn::open(&endpoint, "AQEBAQEBAQEBAQEBAQEBAQ");
    let peer = async {
        let (mut ws, first) = data_peer(&listener).await;
        assert_eq!(first, hello(1));
        // Keep real time for socket I/O. Each pong proves that the client
        // processed a ping before the original welcome deadline.
        for byte in [1, 2] {
            tokio::time::pause();
            sleep(Duration::from_secs(2)).await;
            tokio::time::resume();
            ws.send(Message::Ping(vec![byte].into())).await.unwrap();
            assert_eq!(ws.next().await.unwrap().unwrap(), Message::Pong(vec![byte].into()));
        }
        ws
    };
    let started = Instant::now();
    let result = timeout(Duration::from_secs(7), async {
        tokio::pin!(client);
        let _peer = tokio::select! {
            result = &mut client => panic!("handshake ended before both pongs: {:?}", result.err()),
            ws = peer => ws,
        };
        // Keep the socket open without a WELCOME until the next deadline.
        tokio::time::pause();
        client.await
    })
    .await
    .expect("data welcome deadline did not expire while peer sent pings");
    let err = result.err().expect("missing WELCOME was accepted");
    assert_eq!(err.to_string(), "no Rex data welcome within 5s");
    assert!(started.elapsed() >= Duration::from_secs(5));
}
