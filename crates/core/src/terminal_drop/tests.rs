//! Drops against a loopback server whose data streams each test plays by hand.

use std::{fs, path::Path, sync::Mutex};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle, time};
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use super::*;
use crate::{
    control::tests::{PeerWs, welcome},
    fs_transfer::{OverLimit, local::tests::scratch, tar},
};

mod paste;

/// Larger than the socket buffers, so an item the server doesn't read can't finish.
const BULK: usize = 16 << 20;
const SOON: Duration = Duration::from_secs(10);

/// What the server says to the drop. `None` closes the connection instead.
type Answer = fn(&Value) -> Option<Value>;

/// Asks for every item, last one first.
fn accept(payload: &Value) -> Option<Value> {
    let count = payload["args"]["items"].as_array().unwrap().len();
    let send: Vec<_> = (0..count).rev().map(|i| json!({"item": i, "ref": format!("ref-{i}")})).collect();
    Some(json!({"payload": {"send": send}}))
}

struct Rex {
    endpoint: String,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    /// Each item's stream, as it is opened.
    streams: mpsc::UnboundedReceiver<(usize, PeerWs)>,
}

impl Rex {
    async fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let (opened, streams) = mpsc::unbounded_channel();
        let seen = calls.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let mut data = false;
                #[allow(clippy::result_large_err)]
                let callback = |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
                    let protocol = req.headers()["Sec-WebSocket-Protocol"].clone();
                    data = protocol == BYTES_SUBPROTOCOL;
                    resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol);
                    Ok(resp)
                };
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, callback).await.unwrap();
                let hello = ws.next().await.unwrap().unwrap();
                if data {
                    let mut reply = vec![0x81];
                    reply.extend([9; 16]);
                    reply.extend([0; 7]);
                    reply.extend(1u64.to_le_bytes());
                    ws.send(Message::binary(reply)).await.unwrap();
                    let _ = opened.send((usize::from(hello.into_data()[1]), ws));
                    continue;
                }
                ws.send(Message::text(welcome(69, 0, 69, "token", false).to_string())).await.unwrap();
                tokio::spawn(control(ws, answer, seen.clone()));
            }
        });
        Self { endpoint, calls, streams }
    }

    fn asked(&self, method: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, payload)| payload.clone()).collect()
    }

    async fn opened(&mut self) -> (usize, PeerWs) {
        time::timeout(SOON, self.streams.recv()).await.expect("no stream was opened").unwrap()
    }

    /// The first `count` streams, in item order.
    async fn open(&mut self, count: usize) -> Vec<PeerWs> {
        let mut streams = Vec::new();
        for _ in 0..count {
            streams.push(self.opened().await);
        }
        streams.sort_by_key(|(item, _)| *item);
        streams.into_iter().map(|(_, ws)| ws).collect()
    }

    async fn drop(&self, plan: DropPlan) -> Dropping {
        let ctl = Control::connect(&self.endpoint).await.unwrap().0;
        let commit = Arc::new(TransferCommit::default());
        let (tx, progress) = watch::channel(Progress { phase: Phase::Preparing, done: 0, total: plan.size });
        let t = Terminal {
            ctl: &ctl,
            connection: ctl.connection(),
            server: &self.endpoint,
            session: "session:1",
            block: "block:1",
        };
        let task = tokio::spawn(send_on_connection(t, plan, commit.clone(), tx));
        Dropping { _ctl: ctl, commit, progress, task }
    }
}

async fn control(mut ws: PeerWs, answer: Answer, seen: Arc<Mutex<Vec<(String, Value)>>>) {
    while let Some(Ok(message)) = ws.next().await {
        let Message::Text(text) = message else { continue };
        let request: Value = serde_json::from_str(&text).unwrap();
        let (method, payload) = (request["method"].as_str().unwrap().to_owned(), request["payload"].clone());
        seen.lock().unwrap().push((method.clone(), payload.clone()));
        let result = match method.as_str() {
            DROP | BROWSER_DROP => answer(&payload),
            "block.method" | "client.key" => Some(json!({"payload": {}})),
            "data.connect" => {
                let reference = payload["data_ref_id"].as_str().unwrap();
                let item: u8 = reference
                    .strip_prefix("ref-")
                    .or_else(|| reference.strip_prefix("drag:"))
                    .unwrap()
                    .parse()
                    .unwrap();
                Some(json!({"payload": {"ticket": URL_SAFE_NO_PAD.encode([item; 16])}}))
            }
            other => panic!("unexpected request {other}"),
        };
        let Some(mut reply) = result else { return };
        reply["type"] = json!("response");
        reply["id"] = request["id"].clone();
        reply["seq"] = json!(0);
        ws.send(Message::text(reply.to_string())).await.unwrap();
    }
}

struct Dropping {
    _ctl: Control,
    commit: Arc<TransferCommit>,
    progress: watch::Receiver<Progress>,
    task: JoinHandle<Result<(), Failure>>,
}

impl Dropping {
    async fn end(self) -> Result<(), Failure> {
        time::timeout(SOON, self.task).await.expect("the drop never ended").unwrap()
    }
}

/// Reads one item up to its end message, or `None` if the stream stops first.
async fn receive(ws: &mut PeerWs) -> Option<Vec<u8>> {
    let mut got = Vec::new();
    loop {
        match time::timeout(SOON, ws.next()).await.expect("the item stalled")? {
            Ok(Message::Binary(bytes)) if bytes.is_empty() => return Some(got),
            Ok(Message::Binary(bytes)) => got.extend_from_slice(&bytes),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

async fn close(ws: &mut PeerWs, code: u16, reason: &str) {
    let frame = CloseFrame { code: CloseCode::from(code), reason: reason.into() };
    ws.send(Message::Close(Some(frame))).await.unwrap();
}

fn file(dir: &Path, name: &str, bytes: usize) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, vec![b'x'; bytes]).unwrap();
    path
}

fn files(dir: &Path, sizes: &[usize]) -> DropPlan {
    let paths: Vec<_> = sizes.iter().enumerate().map(|(i, size)| file(dir, &format!("item{i}"), *size)).collect();
    DropPlan::new(&paths).unwrap()
}

#[tokio::test]
async fn a_browser_copy_opens_each_ref_only_on_its_own_block() {
    use crate::fs_transfer::browser;

    let dir = scratch("browser-copy");
    let mut rex = Rex::start(accept).await;
    let ctl = Control::connect(&rex.endpoint).await.unwrap().0;
    let commit = Arc::new(TransferCommit::default());
    let item = browser::Item::parse(&json!({"ref":"drag:42", "kind":"file", "size":3, "name":"report"})).unwrap();
    let endpoint = rex.endpoint.clone();
    let block =
        |id| Terminal { ctl: &ctl, connection: ctl.connection(), server: &endpoint, session: "session:1", block: id };
    let receive_source = browser::stage(block("source"), &item, &dir, &commit, |_| {});
    let write = async {
        let (index, mut wire) = rex.opened().await;
        assert_eq!(index, 42);
        let mut bytes =
            tar::header(&tar::Member { path: "report".into(), kind: Kind::File, size: 3, mode: 0o700, mtime: 1 });
        bytes.extend(b"abc");
        bytes.resize(bytes.len() + tar::padding(3) as usize, 0);
        bytes.extend(tar::END);
        wire.send(Message::binary(bytes)).await.unwrap();
        wire.send(Message::binary(Vec::new())).await.unwrap();
        close(&mut wire, 1000, "").await;
    };
    let (download, ()) = tokio::join!(receive_source, write);
    assert!(!commit.started());
    let plan = DropPlan::new(&[download.unwrap().path]).unwrap();
    let progress = watch::channel(Progress { phase: Phase::Preparing, done: 0, total: 3 }).0;
    let send = tokio::spawn(send_to_on_connection(block("target"), Destination::Browser, plan, commit, progress));
    let (index, mut wire) = rex.opened().await;
    assert_eq!(index, 0);
    assert_eq!(&receive(&mut wire).await.unwrap()[512..515], b"abc");
    close(&mut wire, 1000, "").await;
    send.await.unwrap().unwrap();
    assert!(rex.asked(DROP).is_empty());
    assert_eq!(
        rex.asked(BROWSER_DROP),
        [json!({"session_id":"session:1", "block_id":"target",
        "args":{"items":[{"kind":"file","name":"report","size":3}]}})]
    );
    let refs = rex.asked("data.connect");
    assert_eq!((refs[0]["block_id"].as_str(), refs[0]["data_ref_id"].as_str()), (Some("source"), Some("drag:42")));
    assert_eq!((refs[1]["block_id"].as_str(), refs[1]["data_ref_id"].as_str()), (Some("target"), Some("ref-0")));
}

#[tokio::test]
async fn a_drop_names_its_items_and_sends_each_as_one_archive() {
    let dir = scratch("drop-items");
    let folder = dir.join("sample folder");
    fs::create_dir_all(folder.join("empty")).unwrap();
    file(&folder, "note.txt", 5);
    std::os::unix::fs::symlink("note.txt", folder.join("inner link")).unwrap();
    let linked = dir.join("my link.txt");
    std::os::unix::fs::symlink(file(&dir, "target.bin", 70_000), &linked).unwrap();
    let paths = [folder, linked, file(&dir, "nothing", 0)];
    let plan = DropPlan::new(&paths).unwrap();
    assert_eq!((plan.size, plan.skipped), (70_005, 1));

    let mut rex = Rex::start(accept).await;
    let drop = rex.drop(plan).await;
    let progress = drop.progress.clone();
    let mut streams = rex.open(3).await;
    let mut names = Vec::new();
    for ws in &mut streams {
        let got = receive(ws).await.unwrap();
        // The names in the headers, in order.
        let mut at = 0;
        while got[at] != 0 {
            let text = |range: std::ops::Range<usize>| {
                let field = &got[at + range.start..at + range.end];
                String::from_utf8(field.iter().copied().take_while(|b| *b != 0).collect()).unwrap()
            };
            names.push(text(0..100));
            let size = u64::from_str_radix(text(124..136).trim(), 8).unwrap();
            at += 512 + (size + tar::padding(size)) as usize;
        }
    }
    assert_eq!(names, ["sample folder/", "sample folder/empty/", "sample folder/note.txt", "my link.txt", "nothing"]);
    assert_eq!(progress.borrow().phase, Phase::Finishing);
    for ws in &mut streams {
        close(ws, 1000, "").await;
    }
    drop.end().await.unwrap();
    assert_eq!(progress.borrow().done, 70_005);
    assert_eq!(
        rex.asked(DROP),
        [json!({"session_id": "session:1", "block_id": "block:1", "args": {"items": [
            {"kind": "directory", "name": "sample folder"},
            {"kind": "file", "name": "my link.txt", "size": 70_000},
            {"kind": "file", "name": "nothing", "size": 0},
        ]}})]
    );
}

#[tokio::test]
async fn a_reply_that_does_not_ask_for_each_item_once_opens_no_stream() {
    let answers: [Answer; 8] = [
        |_| Some(json!({"payload": {}})),
        |_| Some(json!({"payload": {"send": [{"item": 0, "ref": "ref-0"}]}})),
        |_| {
            Some(
                json!({"payload": {"send": [{"item": 0, "ref": "ref-0"}, {"item": 1, "ref": "ref-1"}, {"item": 1, "ref": "ref-2"}]}}),
            )
        },
        |_| Some(json!({"payload": {"send": [{"item": 0, "ref": "ref-0"}, {"item": 0, "ref": "ref-1"}]}})),
        |_| Some(json!({"payload": {"send": [{"item": 0, "ref": "ref-0"}, {"item": 1, "ref": "ref-0"}]}})),
        |_| Some(json!({"payload": {"send": [{"item": 0, "ref": "ref-0"}, {"item": 1, "ref": ""}]}})),
        |_| Some(json!({"payload": {"send": [{"item": 0, "ref": "ref-0"}, {"item": 2, "ref": "ref-1"}]}})),
        // The reply is lost with its connection.
        |_| None,
    ];
    let dir = scratch("drop-reply");
    for (case, answer) in answers.into_iter().enumerate() {
        let rex = Rex::start(answer).await;
        let ended = rex.drop(files(&dir, &[1, 1])).await.end().await;
        assert!(matches!(ended, Err(Failure::BadReply)), "case {case}: {ended:?}");
        assert_eq!((rex.asked(DROP).len(), rex.asked("data.connect").len()), (1, 0), "case {case}");
    }
}

#[tokio::test]
async fn a_refusal_carries_the_servers_words_and_sends_nothing() {
    let dir = scratch("drop-refused");
    let rex = Rex::start(|_| Some(json!({"error": {"code": "refused", "message": "fixture reason"}}))).await;
    let ended = rex.drop(files(&dir, &[1])).await.end().await;
    assert!(matches!(&ended, Err(Failure::Refused(why)) if why == "fixture reason"), "{ended:?}");
    assert!(rex.asked("data.connect").is_empty());
}

#[tokio::test]
async fn at_most_eight_items_are_sent_at_once() {
    let dir = scratch("drop-at-once");
    let mut rex = Rex::start(accept).await;
    let drop = rex.drop(files(&dir, &[1; 20])).await;
    let mut open: std::collections::BTreeMap<_, _> = rex.open(AT_ONCE).await.into_iter().enumerate().collect();
    for item in 0..20 {
        let extra = time::timeout(Duration::from_millis(30), rex.streams.recv()).await;
        assert!(extra.is_err(), "a ninth stream was opened before item {item} ended");
        let mut ws = open.remove(&item).expect("items are sent in order");
        receive(&mut ws).await.unwrap();
        close(&mut ws, 1000, "").await;
        if item + AT_ONCE < 20 {
            let (next, ws) = rex.opened().await;
            open.insert(next, ws);
        }
    }
    drop.end().await.unwrap();
}

#[tokio::test]
async fn a_server_that_confirms_nothing_until_it_has_everything_gets_everything() {
    let dir = scratch("drop-in-turn");
    let mut rex = Rex::start(accept).await;
    let drop = rex.drop(files(&dir, &[BULK, BULK, 1])).await;
    let mut streams = rex.open(3).await;
    for ws in &mut streams {
        receive(ws).await.unwrap();
    }
    for ws in &mut streams {
        close(ws, 1000, "").await;
    }
    drop.end().await.unwrap();
}

#[tokio::test]
async fn the_last_end_message_never_goes_out_after_a_cancel() {
    let dir = scratch("drop-cancel");
    for finished in 0..3 {
        let sizes: Vec<_> = (0..3).map(|i| if i < finished { 1 } else { BULK }).collect();
        let mut rex = Rex::start(accept).await;
        let drop = rex.drop(files(&dir, &sizes)).await;
        let mut streams = rex.open(3).await;
        for ws in &mut streams[..finished] {
            receive(ws).await.unwrap();
        }
        assert!(!drop.commit.started());
        assert!(drop.commit.cancel_before_commit());
        let rest = streams[finished..].iter_mut().map(receive);
        let ends = futures_util::future::join_all(rest).await;
        assert!(ends.iter().any(Option::is_none), "with {finished} finished, every item was completed");
        assert!(matches!(drop.end().await, Err(Failure::Local(_))));
    }
}

/// Drops two items, takes both in full, and lets `answer` end the streams.
async fn after_everything(answer: impl AsyncFnOnce(&mut [PeerWs])) -> Result<(), Failure> {
    let dir = scratch("drop-after");
    let mut rex = Rex::start(accept).await;
    let drop = rex.drop(files(&dir, &[1, 1])).await;
    let mut streams = rex.open(2).await;
    for ws in &mut streams {
        receive(ws).await.unwrap();
    }
    assert!(drop.commit.started());
    assert!(!drop.commit.cancel_before_commit());
    answer(&mut streams).await;
    std::mem::drop(streams);
    drop.end().await
}

#[tokio::test]
async fn after_the_last_end_message_only_4006_proves_that_nothing_was_typed() {
    let ended = after_everything(async |streams| close(&mut streams[1], 4006, "").await).await;
    assert!(matches!(ended, Err(Failure::Stopped)), "{ended:?}");
    for (code, reason) in [(1011, "data provider failed"), (1011, ""), (1001, ""), (4000, "block closed")] {
        let ended = after_everything(async |streams| {
            close(&mut streams[0], code, reason).await;
            close(&mut streams[1], 1000, "").await;
        })
        .await;
        assert!(matches!(ended, Err(Failure::Unknown(_))), "{code} {reason}: {ended:?}");
    }
    let lost = after_everything(async |_| {}).await;
    assert!(matches!(lost, Err(Failure::Unknown(_))), "{lost:?}");
    // One stream's vague end doesn't hide what another one says.
    let ended = after_everything(async |streams| {
        close(&mut streams[0], 1001, "").await;
        time::sleep(Duration::from_millis(50)).await;
        close(&mut streams[1], 4006, "").await;
    })
    .await;
    assert!(matches!(ended, Err(Failure::Stopped)), "{ended:?}");
}

#[tokio::test]
async fn an_item_that_fails_early_stops_the_others() {
    let dir = scratch("drop-early");
    for (code, closed) in [(4000, true), (4006, false), (1011, false), (1000, false)] {
        let mut rex = Rex::start(accept).await;
        let drop = rex.drop(files(&dir, &[BULK, BULK])).await;
        let (commit, mut streams) = (drop.commit.clone(), rex.open(2).await);
        close(&mut streams[0], code, "").await;
        let ended = drop.end().await;
        match closed {
            true => assert!(matches!(ended, Err(Failure::PaneClosed)), "{code}: {ended:?}"),
            false => assert!(matches!(ended, Err(Failure::Stopped)), "{code}: {ended:?}"),
        }
        assert!(!commit.started());
        assert_eq!(receive(&mut streams[1]).await, None, "{code}");
    }
}

#[tokio::test]
async fn silence_counts_only_after_the_last_end_message() {
    let dir = scratch("drop-silence");
    let mut rex = Rex::start(accept).await;
    let drop = rex.drop(files(&dir, &[1, BULK])).await;
    let mut streams = rex.open(2).await;
    receive(&mut streams[0]).await.unwrap();
    time::pause();
    time::advance(FINISH_TIMEOUT * 10).await;
    assert!(!drop.task.is_finished(), "an item may wait for its turn");
    time::resume();
    receive(&mut streams[1]).await.unwrap();
    close(&mut streams[0], 1000, "").await;
    // Let the first item's result arrive before the clock stops.
    time::sleep(Duration::from_millis(50)).await;
    time::pause();
    time::advance(FINISH_TIMEOUT - Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(!drop.task.is_finished());
    time::advance(Duration::from_secs(2)).await;
    // A paused clock would skip any longer wait.
    time::resume();
    let ended = drop.end().await;
    assert!(matches!(ended, Err(Failure::Unknown(_))), "{ended:?}");
}

#[test]
fn a_drop_reads_at_most_one_gib_and_25_000_entries_in_all() {
    let dir = scratch("drop-limits");
    let sparse = |name: &str, size: u64| {
        let path = dir.join(name);
        fs::File::create(&path).unwrap().set_len(size).unwrap();
        path
    };
    let half = 1 << 29;
    let mut paths = vec![sparse("one", half), sparse("two", half)];
    assert_eq!(DropPlan::new(&paths).unwrap().size, 1 << 30);
    paths.push(sparse("three", 1));
    let over = |result: Result<DropPlan>| result.err().unwrap().downcast::<OverLimit>().unwrap().limit;
    assert_eq!(over(DropPlan::new(&paths)), LIMITS.content);
    // The archive's own header can't describe a file of this size.
    assert_eq!(over(DropPlan::new(&[sparse("huge", 1 << 33)])), LIMITS.content);

    let folder = dir.join("folder");
    fs::create_dir(&folder).unwrap();
    file(&folder, "inside", 1);
    let used = |entries| Counts { entries, ..Counts::default() };
    assert_eq!(LIMITS.entries, 25_000);
    let last = UploadPlan::dropped(&folder, used(24_998), LIMITS).unwrap();
    assert_eq!((last.counts.entries, last.counts.size), (2, 1));
    let error = UploadPlan::dropped(&folder, used(24_999), LIMITS).unwrap_err();
    assert_eq!(error.downcast::<OverLimit>().unwrap().limit, 25_000);
}

#[test]
fn an_item_that_cannot_be_read_stops_the_drop_before_it_starts() {
    let dir = scratch("drop-unreadable");
    std::os::unix::fs::symlink("nowhere", dir.join("broken")).unwrap();
    let socket = dir.join("socket");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    for path in [dir.join("missing"), dir.join("broken"), socket] {
        assert!(DropPlan::new(std::slice::from_ref(&path)).is_err(), "{}", path.display());
    }
}

#[test]
fn a_drop_takes_only_names_that_rex_accepts() {
    use std::os::unix::ffi::OsStrExt;
    let takes = |name: &str| takes_name(OsStr::new(name));
    // The first and last of each range that Rex refused when asked about every character.
    for range in [
        1..=0x1f,
        0x7f..=0x9f,
        0xad..=0xad,
        0x600..=0x605,
        0x61c..=0x61c,
        0x6dd..=0x6dd,
        0x70f..=0x70f,
        0x890..=0x891,
        0x8e2..=0x8e2,
        0x180e..=0x180e,
        0x200b..=0x200b,
        0x200e..=0x200f,
        0x202a..=0x202e,
        0x2060..=0x2064,
        0x2066..=0x206f,
        0xfeff..=0xfeff,
        0xfff9..=0xfffb,
        0x110bd..=0x110bd,
        0x110cd..=0x110cd,
        0x13430..=0x1343f,
        0x1bca0..=0x1bca3,
        0x1d173..=0x1d17a,
        0xe0001..=0xe0001,
        0xe0020..=0xe007f_u32,
    ] {
        for code in range {
            assert!(!takes(&format!("a{}b", char::from_u32(code).unwrap())), "U+{code:04X}");
        }
    }
    // Their neighbors, both joiners, and names that only look odd.
    for code in [
        0x20, 0x7e, 0xa0, 0xac, 0xae, 0x5ff, 0x606, 0x61b, 0x200a, 0x200c, 0x200d, 0x2010, 0x2029, 0x202f, 0x205f,
        0x2070, 0xfe0f, 0xfefe, 0xfff8, 0xfffc, 0x1f600, 0xe0080, 0xe0100,
    ] {
        assert!(takes(&format!("a{}b", char::from_u32(code).unwrap())), "U+{code:04X}");
    }
    for name in [" padded ", "-rf", "~", "it's $HOME.", "a:b\\c", ".hidden"] {
        assert!(takes(name), "{name}");
    }
    assert!(!takes_name(OsStr::from_bytes(b"caf\xe9")));
    assert!(takes(&"é".repeat(LONGEST_NAME / 2)));
    assert!(!takes(&("é".repeat(LONGEST_NAME / 2) + "e")));
}
