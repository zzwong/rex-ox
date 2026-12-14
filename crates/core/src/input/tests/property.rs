use super::*;
use crate::property::{SplitMix64, check, seeds};

const SUITE: &str = "input lanes";
const PANES: [&str; 2] = ["a", "b"];
const TEXT: &str = "é日\né日\né日\né日\né日\né日\né日\né日\né日";
const BUDGET: usize = 24;
const MARKER: &str = "fixture.barrier";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ItemOnWire {
    Bytes(String),
    Key(Value),
}
use ItemOnWire::{Bytes, Key};
type Wire = (u64, String, ItemOnWire);

#[derive(Clone, Copy, Debug)]
enum Outcome {
    Ack,
    Refuse,
    Unanswered,
}

fn model_paste(bracketed: bool) -> String {
    if bracketed { format!("\x1b[200~{TEXT}\x1b[201~") } else { TEXT.replace('\n', "\r") }
}

async fn accept(listener: &tokio::net::TcpListener, resumed: bool) -> PeerWs {
    let (stream, _) = listener.accept().await.unwrap();
    // Send adjacent replies without waiting for a delayed ACK.
    stream.set_nodelay(true).unwrap();
    let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
    ws.next().await.unwrap().unwrap();
    let rev = crate::control::API_REVISION;
    let mut hello = welcome(rev, 0, rev, "token", resumed);
    hello["limits"]["max_message_bytes"] = json!(512 + 2 + BUDGET);
    ws.send(Message::text(hello.to_string())).await.unwrap();
    ws
}

fn wire(connection: u64, request: &Value) -> Wire {
    assert_eq!(request["payload"]["session_id"], "s", "{request}");
    let pane = request["payload"]["block_id"].as_str().unwrap_or("unaddressed").to_owned();
    let item = match request["method"].as_str() {
        Some("block.method") => {
            assert_eq!(request["payload"]["method"], "write");
            Bytes(data(request).into())
        }
        Some("client.key") => Key(request["payload"]["key"].clone()),
        _ => panic!("unexpected request: {request}"),
    };
    (connection, pane, item)
}

struct Case<'a> {
    seed: u64,
    trace: Vec<String>,
    ctl: &'a Control,
    connection: u64,
    socket: PeerWs,
}

impl Case<'_> {
    fn expected(&self, pane: &str, item: ItemOnWire) -> Wire {
        (self.connection, pane.into(), item)
    }

    async fn next(&mut self, expected: &impl std::fmt::Debug) -> Value {
        tokio::time::timeout(Duration::from_secs(2), next_request(&mut self.socket)).await.unwrap_or_else(|_| {
            panic!(
                "{SUITE}, seed {}, executed prefix: {:?}\nexpected: {expected:?}\nactual: peer stalled",
                self.seed, self.trace
            )
        })
    }

    async fn request(&mut self, expected: Wire) -> Value {
        let request = self.next(&expected).await;
        check(SUITE, self.seed, &self.trace, expected, wire(self.connection, &request));
        request
    }

    fn consume_chunk(&self, pane: &str, remaining: &mut &str, request: &Value) {
        let actual = wire(self.connection, request);
        if let (_, actual_pane, Bytes(bytes)) = &actual
            && actual_pane == pane
            && !bytes.is_empty()
            && serde_json::to_string(bytes).unwrap().len() - 2 <= BUDGET
            && let Some(after) = remaining.strip_prefix(bytes)
        {
            *remaining = after;
        } else {
            panic!(
                "{SUITE}, seed {}, executed prefix: {:?}\nexpected: a nonempty UTF-8 prefix of {remaining:?} on {pane}, at most {BUDGET} encoded bytes\nactual: {actual:?}",
                self.seed, self.trace,
            );
        }
    }

    async fn chunk(&mut self, pane: &str, remaining: &mut &str) -> Value {
        let frame = self.next(&(pane, &remaining, BUDGET)).await;
        self.consume_chunk(pane, remaining, &frame);
        frame
    }

    async fn checkpoint(&mut self, mut expected: Vec<Wire>) -> Vec<Value> {
        let frames = self.checkpoint_frames(&expected).await;
        let mut actual: Vec<_> = frames.iter().map(|r| wire(self.connection, r)).collect();
        // Stable sort keeps order within a pane, not between panes.
        expected.sort_by(|a, b| a.1.cmp(&b.1));
        actual.sort_by(|a, b| a.1.cmp(&b.1));
        check(SUITE, self.seed, &self.trace, expected, actual);
        frames
    }

    // The marker follows every synchronously submitted request on this socket.
    // No reply is sent until this snapshots both lanes with their gates closed.
    async fn checkpoint_frames(&mut self, expected: &impl std::fmt::Debug) -> Vec<Value> {
        self.ctl.send(MARKER, json!({}));
        let mut frames = Vec::new();
        for _ in 0..32 {
            let frame = tokio::time::timeout(Duration::from_secs(2), next_request(&mut self.socket))
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{SUITE}, seed {}, {:?}: expected {expected:?} and a marker, got {frames:?}",
                        self.seed, self.trace
                    )
                });
            if frame["method"] == MARKER {
                return frames;
            }
            frames.push(frame);
        }
        panic!("{SUITE}, seed {}, {:?}: no marker in {frames:?}", self.seed, self.trace);
    }
}

async fn wait_idle(input: &TerminalInput) {
    while !input.shared.state.lock().unwrap().lanes.is_empty() {
        tokio::task::yield_now().await;
    }
}

async fn run(seed: u64) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (connected, socket) = tokio::join!(Control::connect(&endpoint), accept(&listener, false));
    let (mut ctl, _events) = connected.unwrap();
    ctl.answer_within = Duration::from_millis(300);
    let mut case = Case { seed, trace: vec![], ctl: &ctl, connection: ctl.connection(), socket };
    let mut rng = SplitMix64(seed);
    let mut outcomes = [Outcome::Ack, Outcome::Refuse, Outcome::Unanswered];
    rng.shuffle(&mut outcomes);
    for outcome in outcomes {
        let (input, mut reports) = input(&ctl);
        case.trace.clear();
        let [pane, other] = if rng.index(2) == 0 { PANES } else { [PANES[1], PANES[0]] };
        let bracketed = rng.index(2) == 0;
        let paste = model_paste(bracketed);
        let mut remaining = paste.as_str();
        assert!(serde_json::to_string(&paste).unwrap().len() - 2 > 2 * BUDGET);
        case.trace.push(format!("Paste({pane}, bracketed={bracketed}); other={other}; outcome={outcome:?}"));
        input.paste("s", pane, TEXT, bracketed);
        let mut actions = [(pane, false, "t"), (other, true, "k"), (pane, true, "x"), (other, false, "w")];
        rng.shuffle(&mut actions);
        let other_actions: Vec<_> = actions.iter().filter(|a| a.0 == other).copied().collect();
        let mut tail_receipt = None;
        for (block, is_key, text) in actions {
            case.trace.push(format!("{}({block}, {text})", if is_key { "Key" } else { "Write" }));
            if is_key {
                input.key_to_block("s", block, typed(text.chars().next().unwrap()));
            } else if block == pane {
                tail_receipt = input.write_on_connection(case.connection, "s", pane, text.as_bytes());
            } else {
                input.write("s", block, text.as_bytes());
            }
        }
        let make_item =
            |key, text: &str| if key { Key(typed(text.chars().next().unwrap())) } else { Bytes(text.into()) };
        let other_first = case.expected(other, make_item(other_actions[0].1, other_actions[0].2));
        let mut frames = case.checkpoint_frames(&((pane, "first paste chunk"), &other_first)).await;
        check(SUITE, seed, &case.trace, 2, frames.len());
        if frames[0]["payload"]["block_id"] != pane {
            frames.swap(0, 1);
        }
        let [first, unrelated] = frames.as_slice() else { unreachable!() };
        case.consume_chunk(pane, &mut remaining, first);
        check(SUITE, seed, &case.trace, other_first, wire(case.connection, unrelated));
        let mut tail_receipt = tail_receipt.unwrap();
        check(SUITE, seed, &case.trace, Err(oneshot::error::TryRecvError::Empty), tail_receipt.try_recv());
        // A refused key is not a failed write. Its queued successor still reaches Rex.
        if other_actions[0].1 {
            refuse_key(&mut case.socket, unrelated).await;
            check(SUITE, seed, &case.trace, Some(KEY_PANE_GONE), reports.recv().await.as_deref());
        } else {
            answer(&mut case.socket, unrelated, json!({})).await;
        }
        let next = case.request(case.expected(other, make_item(other_actions[1].1, other_actions[1].2))).await;
        answer(&mut case.socket, &next, json!({})).await;
        answer(&mut case.socket, first, json!({})).await;
        case.trace.push("Ack(first chunk)".into());
        let second = case.chunk(pane, &mut remaining).await;
        case.checkpoint(vec![]).await;
        match outcome {
            Outcome::Ack => {
                answer(&mut case.socket, &second, json!({})).await;
                let mut expected = vec![Bytes(remaining.into())];
                for (_, key, text) in actions.into_iter().filter(|a| a.0 == pane) {
                    match (expected.last_mut(), make_item(key, text)) {
                        (Some(Bytes(previous)), Bytes(next)) => previous.push_str(&next),
                        (_, item) => expected.push(item),
                    }
                }
                for item in expected {
                    if let Bytes(bytes) = item {
                        let mut remaining = bytes.as_str();
                        while !remaining.is_empty() {
                            let frame = case.chunk(pane, &mut remaining).await;
                            answer(&mut case.socket, &frame, json!({})).await;
                        }
                    } else {
                        let key = case.request(case.expected(pane, item)).await;
                        answer(&mut case.socket, &key, json!({})).await;
                    }
                }
            }
            Outcome::Refuse | Outcome::Unanswered => {
                if matches!(outcome, Outcome::Refuse) {
                    refuse_key(&mut case.socket, &second).await;
                } else {
                    // The barrier confirmed the second chunk. Only its reply timer remains.
                    tokio::time::pause();
                }
                let report = reports.recv().await.unwrap();
                check(
                    SUITE,
                    seed,
                    &case.trace,
                    matches!(outcome, Outcome::Unanswered),
                    report.contains("may still arrive"),
                );
                if matches!(outcome, Outcome::Unanswered) {
                    tokio::time::resume();
                    case.trace.push("Late reply(second chunk)".into());
                    answer(&mut case.socket, &second, json!({})).await;
                }
                case.checkpoint(vec![]).await;
            }
        }
        wait_idle(&input).await;
        let expected_receipt =
            if matches!(outcome, Outcome::Ack) { Ok(()) } else { Err(oneshot::error::TryRecvError::Closed) };
        check(SUITE, seed, &case.trace, expected_receipt, tail_receipt.try_recv());
        case.checkpoint(vec![]).await;
    }
    ctl.close();
}

async fn answer_and_flush(case: &mut Case<'_>, request: &Value) {
    answer(&mut case.socket, request, json!({})).await;
    // A reply to this later RPC proves control read the earlier reply, even
    // though the separate input executor has not polled its callback.
    let barrier = case.ctl.request(MARKER, json!({}));
    let marker = next_request(&mut case.socket).await;
    assert_eq!(marker["method"], MARKER);
    answer(&mut case.socket, &marker, json!({})).await;
    barrier.await.unwrap();
}

fn reconnect_with_pending_answer(control: &tokio::runtime::Runtime, answers: &tokio::runtime::Runtime, seed: u64) {
    let pane = PANES[SplitMix64(seed).index(2)];
    let trace = vec![format!("Write({pane}, old), Key(x), reply held, reconnect, Write({pane}, fresh), Key(y)")];
    let (ctl, mut events, listener, socket) = control.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (connection, socket) = tokio::join!(Control::connect(&endpoint), accept(&listener, false));
        let (ctl, events) = connection.unwrap();
        (ctl, events, listener, socket)
    });
    let (tx, mut reports) = mpsc::unbounded_channel();
    let input = TerminalInput::new(ctl.clone(), answers.handle().clone(), move |msg| {
        let _ = tx.send(msg);
    });
    let mut case = Case { seed, trace, ctl: &ctl, connection: ctl.connection(), socket };
    let fresh = control.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            input.write("s", pane, b"old");
            input.key_to_block("s", pane, typed('x'));
            let old = case.checkpoint(vec![case.expected(pane, Bytes("old".into()))]).await;
            answer_and_flush(&mut case, &old[0]).await;
            case.socket.send(Message::Close(None)).await.unwrap();
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            // Skip the first reconnect delay with the answer runtime still gated.
            tokio::time::pause();
            tokio::time::advance(Duration::from_millis(250)).await;
            tokio::time::resume();
            case.socket = accept(&listener, true).await;
            assert!(matches!(events.recv().await, Some(Event::Back { .. })));
            assert_ne!(case.connection, ctl.connection());
            case.connection = ctl.connection();
            input.write("s", pane, b"fresh");
            input.key_to_block("s", pane, typed('y'));
            case.checkpoint(vec![case.expected(pane, Bytes("fresh".into()))]).await
        })
        .await
        .unwrap_or_else(|_| panic!("{SUITE}, seed {seed}: reconnect did not finish"))
    });
    let report =
        answers.block_on(async { tokio::time::timeout(Duration::from_secs(2), reports.recv()).await.ok().flatten() });
    check(SUITE, seed, &case.trace, Some(true), report.map(|r| r == CONNECTION_LOST));
    control.block_on(async {
        case.checkpoint(vec![]).await;
        answer_and_flush(&mut case, &fresh[0]).await;
    });
    // Poll the fresh callback until it releases the queued key. Its answer
    // is still gated by the peer.
    answers.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !input.shared.state.lock().unwrap().lanes.values().any(|lane| matches!(lane.busy, Busy::Keys(_))) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{SUITE}, seed {seed}, {:?}: fresh callback did not release its key", case.trace));
    });
    control.block_on(async {
        let key = case.checkpoint(vec![case.expected(pane, Key(typed('y')))]).await;
        answer_and_flush(&mut case, &key[0]).await;
    });
    answers.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), wait_idle(&input)).await.unwrap();
    });
    ctl.close();
}

#[test]
fn property_input_lanes() {
    let runtime = || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (control, answers) = (runtime(), runtime());
    for seed in seeds(16) {
        control.block_on(async {
            tokio::time::timeout(Duration::from_secs(6), run(seed))
                .await
                .unwrap_or_else(|_| panic!("{SUITE}, seed {seed}: trace did not finish"));
        });
        reconnect_with_pending_answer(&control, &answers, seed);
    }
}
