//! Job flows against a loopback server that answers with the recorded r23
//! calls and replays the recorded archive.

use std::{
    io::Read,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt, future::BoxFuture};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::oneshot};
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use super::{local::tests::scratch, *};
use crate::control::tests::{PeerWs, welcome};

const FIXTURE: &str = include_str!("../../tests/fixtures/fs_transfer/roundtrip.json");
const ARCHIVE_GZ: &[u8] = include_bytes!("../../tests/fixtures/fs_transfer/roundtrip.tar.gz");
/// A ticket of 16 bytes, as the server's are.
const TICKET: &str = "BwcHBwcHBwcHBwcHBwcHBw";

#[test]
fn literal_download_paths_escape_pattern_characters() {
    assert_eq!(literal_download_arg("/[build]/~test*.?"), "/[[]build]/~test[*].[?]");
    assert_eq!(literal_download_arg(r"with\*.txt"), r"with\\[*].txt");
    assert_eq!(literal_download_arg("plain name.txt"), "plain name.txt");
}

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn recorded_archive() -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(ARCHIVE_GZ).read_to_end(&mut out).unwrap();
    out
}

fn recorded_result(method: &str) -> Value {
    let f = fixture();
    let call = f["calls"].as_array().unwrap().iter().find(|c| c["method"] == method).unwrap();
    let mut result = call["result"].clone();
    if result.get("ticket").is_some() {
        result["ticket"] = json!(TICKET);
    }
    result
}

type DataScript = Box<dyn FnOnce(PeerWs) -> BoxFuture<'static, ()> + Send>;

struct Fake {
    endpoint: String,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    streams: Arc<Mutex<usize>>,
}

impl Fake {
    fn methods(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
    }

    fn payload(&self, method: &str) -> Value {
        self.calls.lock().unwrap().iter().find(|(m, _)| m == method).unwrap().1.clone()
    }

    async fn wait_for(&self, method: &str) {
        for _ in 0..200 {
            if self.methods().iter().any(|m| m == method) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("expected a call to {method}; got {:?}", self.methods());
    }
}

struct Server {
    revision: u64,
    creators: Value,
    download_begin: Value,
    data: Option<DataScript>,
    data_prelude: Vec<Message>,
    close_reply: Option<oneshot::Receiver<()>>,
}

impl Server {
    fn new(data: impl FnOnce(PeerWs) -> BoxFuture<'static, ()> + Send + 'static) -> Self {
        Self {
            revision: 23,
            creators: json!({"creators": [{"name": "com.superlogical.fs", "flavors": [{"flavor": FLAVOR, "name": "fs"}]}]}),
            download_begin: recorded_result("com.superlogical.fs.download_begin"),
            data: Some(Box::new(data)),
            data_prelude: Vec::new(),
            close_reply: None,
        }
    }

    async fn start(self) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let streams: Arc<Mutex<usize>> = Arc::default();
        let fake = Fake { endpoint, calls: calls.clone(), streams: streams.clone() };
        let Self { revision, creators, download_begin, mut data, mut data_prelude, mut close_reply } = self;
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let asked: Arc<Mutex<String>> = Arc::default();
                let echo = asked.clone();
                #[allow(clippy::result_large_err)]
                let callback = move |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
                    let protocol = req.headers()["Sec-WebSocket-Protocol"].clone();
                    *echo.lock().unwrap() = protocol.to_str().unwrap().to_owned();
                    resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol);
                    Ok(resp)
                };
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, callback).await.unwrap();
                let protocol = asked.lock().unwrap().clone();
                if protocol == BYTES_SUBPROTOCOL {
                    *streams.lock().unwrap() += 1;
                    let Some(Ok(Message::Binary(hello))) = ws.next().await else { panic!("no HELLO") };
                    assert_eq!(hello.len(), 17);
                    assert_eq!(hello[0], 0x01);
                    let mut w = vec![0x81];
                    w.extend([9; 16]);
                    w.extend([0; 3]);
                    w.extend(0u32.to_le_bytes());
                    w.extend(1u64.to_le_bytes());
                    ws.feed(Message::binary(w)).await.unwrap();
                    for message in data_prelude.drain(..) {
                        ws.feed(message).await.unwrap();
                    }
                    ws.flush().await.unwrap();
                    let script = data.take().expect("one data stream per job");
                    tokio::spawn(script(ws));
                    continue;
                }
                ws.next().await.unwrap().unwrap();
                ws.send(Message::text(welcome(revision, 0, revision, "token", false).to_string())).await.unwrap();
                let (calls, creators, download_begin) = (calls.clone(), creators.clone(), download_begin.clone());
                let mut close_reply = close_reply.take();
                tokio::spawn(async move {
                    while let Some(Ok(msg)) = ws.next().await {
                        let Message::Text(t) = msg else { continue };
                        let req: Value = serde_json::from_str(t.as_str()).unwrap();
                        let method = req["method"].as_str().unwrap().to_owned();
                        calls.lock().unwrap().push((method.clone(), req["payload"].clone()));
                        let mut reply = json!({"type": "response", "id": req["id"], "seq": 0});
                        if method == "block.close"
                            && let Some(gate) = close_reply.take()
                        {
                            gate.await.unwrap();
                        }
                        reply["payload"] = match method.as_str() {
                            "block_creator.list" => creators.clone(),
                            "com.superlogical.fs.download_begin" => download_begin.clone(),
                            m => recorded_result(m),
                        };
                        if ws.send(Message::text(reply.to_string())).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        fake
    }
}

async fn connect(fake: &Fake) -> Control {
    Control::connect(&fake.endpoint).await.unwrap().0
}

fn target<'a>(ctl: &'a Control, fake: &'a Fake) -> Target<'a> {
    Target {
        ctl,
        connection: ctl.connection(),
        server: &fake.endpoint,
        session: "session:1",
        working_dir: "/fixture/source",
    }
}

fn close(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame { code: CloseCode::from(code), reason: reason.into() }))
}

/// Sends `archive` in the recorded download's message sizes, including
/// the empty message at the end.
async fn replay(ws: &mut PeerWs, archive: &[u8]) {
    let lengths: Vec<usize> = fixture()["streams"]["download_binary_message_lengths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap() as usize)
        .collect();
    assert_eq!(lengths.iter().sum::<usize>(), archive.len());
    let mut at = 0;
    for n in lengths {
        ws.send(Message::binary(archive[at..at + n].to_vec())).await.unwrap();
        at += n;
    }
}

/// Reads an upload until its empty end message.
async fn receive(ws: &mut PeerWs) -> Vec<u8> {
    let mut got = Vec::new();
    loop {
        match ws.next().await {
            Some(Ok(Message::Binary(b))) if b.is_empty() => return got,
            Some(Ok(Message::Binary(b))) => {
                assert!(b.len() <= MESSAGE);
                got.extend_from_slice(&b);
            }
            Some(Ok(_)) => {}
            other => panic!("the upload ended without its end message: {other:?}"),
        }
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn the_recorded_archive_passes_the_reader() {
    let f = fixture();
    let archive = recorded_archive();
    assert_eq!(archive.len() as u64, f["archive"]["bytes"].as_u64().unwrap());
    use sha2::Digest;
    let digest: String = sha2::Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(digest, f["archive"]["sha256"]);
    let begin = recorded_result("com.superlogical.fs.download_begin");
    let declared = Counts {
        roots: begin["roots"].as_u64().unwrap(),
        entries: begin["entries"].as_u64().unwrap(),
        size: begin["size"].as_u64().unwrap(),
    };
    let dir = scratch("recorded");
    let mut staging = local::Staging::new(&dir).unwrap();
    let mut reader = tar::Reader::new(declared, LIMITS);
    reader.push(&archive, &mut staging).unwrap();
    assert_eq!(reader.finish().unwrap(), declared);
    let published = staging.publish("download").unwrap();
    let members: Vec<&str> =
        f["archive"]["members"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    for name in members {
        assert!(published.join(name).exists(), "{name}");
    }
}

#[tokio::test]
async fn a_download_completes_on_a_normal_close_after_the_whole_archive() {
    let server = Server::new(|mut ws| {
        Box::pin(async move {
            replay(&mut ws, &recorded_archive()).await;
            ws.send(close(1000, "")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    });
    let fake = server.start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("download");
    let mut phases = Vec::new();
    let paths = ["tree".to_owned(), "part.bin".to_owned()];
    let done = download(target(&ctl, &fake), &paths, &dir, "lab download", |p| phases.push(p)).await.unwrap();
    assert_eq!(done.path, dir.join("lab download"));
    assert_eq!(done.counts, Counts { roots: 2, entries: 4, size: 76_805 });
    assert_eq!(std::fs::read(done.path.join("tree/note.txt")).unwrap(), b"note\n");
    assert!(done.path.join("tree/empty").is_dir());
    assert_eq!(std::fs::metadata(done.path.join("part.bin")).unwrap().len(), 76_800);
    assert_eq!(listing(&dir), ["lab download"]);
    assert_eq!(
        fake.methods(),
        ["block_creator.list", "session.new_block", "com.superlogical.fs.download_begin", "block.close"]
    );
    let block = fake.payload("session.new_block");
    assert_eq!(
        block,
        json!({"session_id": "session:1", "flavor": FLAVOR, "options": {"working_dir": "/fixture/source"}})
    );
    let begin = fake.payload("com.superlogical.fs.download_begin");
    assert_eq!(begin["args"]["paths"], json!(paths));
    assert_eq!(begin["args"]["recursive"], true);
    assert!(begin["args"]["ref"].as_str().unwrap().starts_with("download:"));
    assert_eq!(phases.first().unwrap().phase, Phase::Preparing);
    assert_eq!(*phases.last().unwrap(), Progress { phase: Phase::Finishing, done: 76_805, total: 76_805 });
}

#[tokio::test]
async fn cancelling_before_download_publication_leaves_no_files() {
    let fake = Server::new(|mut ws| {
        Box::pin(async move {
            replay(&mut ws, &recorded_archive()).await;
            ws.send(close(1000, "")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .start()
    .await;
    let ctl = connect(&fake).await;
    let dir = scratch("cancel-before-publication");
    let paths = ["tree".to_owned(), "part.bin".to_owned()];
    let commit = Arc::<TransferCommit>::default();
    let result = download_with_commit(target(&ctl, &fake), &paths, &dir, "lab download", commit.clone(), |p| {
        if p.phase == Phase::Finishing {
            assert!(commit.cancel_before_commit());
        }
    })
    .await;
    assert!(result.is_err());
    assert!(commit.cancelled());
    assert!(listing(&dir).is_empty());
    fake.wait_for("block.close").await;
}

#[tokio::test]
async fn a_download_returns_its_numbered_path_before_cleanup_answers() {
    let mut server = Server::new(|mut ws| {
        Box::pin(async move {
            replay(&mut ws, &recorded_archive()).await;
            ws.send(close(1000, "")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    });
    let (reply, gate) = oneshot::channel();
    server.close_reply = Some(gate);
    let fake = server.start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("download-before-cleanup-reply");
    std::fs::write(dir.join("fixture"), "keep").unwrap();
    let paths = ["tree".to_owned(), "part.bin".to_owned()];
    let commit = Arc::<TransferCommit>::default();
    let finished = download_with_commit(target(&ctl, &fake), &paths, &dir, "fixture", commit.clone(), |_| {});
    let done = tokio::time::timeout(Duration::from_secs(2), finished).await.unwrap().unwrap();
    assert_eq!(done.path, dir.join("fixture (2)"));
    assert_eq!(listing(&dir), ["fixture", "fixture (2)"]);
    assert_eq!(std::fs::read(done.path.join("tree/note.txt")).unwrap(), b"note\n");
    fake.wait_for("block.close").await;
    let cleanup = commit.block_cleanup().unwrap();
    let exit = BlockCleanup::drain([cleanup.clone(), commit.close_block().unwrap()]);
    tokio::pin!(exit);
    assert!(futures_util::poll!(&mut exit).is_pending());
    reply.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), exit).await.unwrap();
    assert!(cleanup.is_finished());
    ctl.call_on_connection(ctl.connection(), "block_creator.list", json!({})).await.unwrap();
    assert_eq!(fake.methods().iter().filter(|m| *m == "block.close").count(), 1);
}

#[tokio::test]
async fn an_aborted_download_and_exit_share_one_close_request() {
    let mut server = Server::new(|mut ws| {
        Box::pin(async move {
            ws.send(Message::binary(recorded_archive()[..8192].to_vec())).await.unwrap();
            let _ = ws.next().await;
        })
    });
    let (reply, gate) = oneshot::channel();
    server.close_reply = Some(gate);
    let fake = server.start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("abort-download-close");
    let commit = Arc::<TransferCommit>::default();
    let block = recorded_result("session.new_block");
    assert_eq!(commit.block_id(), None);

    {
        let (copying, mut progress) = oneshot::channel();
        let mut copying = Some(copying);
        let paths = ["tree".to_owned(), "part.bin".to_owned()];
        let job = download_with_commit(target(&ctl, &fake), &paths, &dir, "lab download", commit.clone(), |p| {
            if p.done > 0
                && let Some(copying) = copying.take()
            {
                copying.send(()).unwrap();
            }
        });
        tokio::pin!(job);
        tokio::select! {
            result = &mut job => panic!("download ended before abort: {result:?}"),
            copying = tokio::time::timeout(Duration::from_secs(2), &mut progress) => copying.unwrap().unwrap(),
        }
    }

    assert_eq!(commit.block_id(), block["block_id"].as_str());
    assert!(listing(&dir).is_empty());
    fake.wait_for("block.close").await;
    let close = commit.close_block().unwrap().wait();
    tokio::pin!(close);
    assert!(futures_util::poll!(&mut close).is_pending());
    reply.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), close).await.expect("close must return on the reply");
    ctl.call_on_connection(ctl.connection(), "block_creator.list", json!({})).await.unwrap();
    let expected = json!({"session_id": "session:1", "block_id": block["block_id"]});
    let calls = fake.calls.lock().unwrap();
    let closes: Vec<_> =
        calls.iter().filter(|(method, _)| method == "block.close").map(|(_, payload)| payload).collect();
    assert_eq!(closes, [&expected]);
}

async fn failed_download(script: impl FnOnce(PeerWs) -> BoxFuture<'static, ()> + Send + 'static) -> anyhow::Error {
    let fake = Server::new(script).start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("failed-download");
    let paths = ["tree".to_owned(), "part.bin".to_owned()];
    let err = download(target(&ctl, &fake), &paths, &dir, "lab download", |_| {}).await.unwrap_err();
    assert!(listing(&dir).is_empty(), "left behind: {:?}", listing(&dir));
    fake.wait_for("block.close").await;
    err
}

#[tokio::test]
async fn an_empty_message_and_a_normal_close_are_not_enough_without_the_whole_archive() {
    let err = failed_download(|mut ws| {
        Box::pin(async move {
            let archive = recorded_archive();
            ws.send(Message::binary(archive[..4096].to_vec())).await.unwrap();
            ws.send(Message::binary(Vec::new())).await.unwrap();
            ws.send(close(1000, "")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .await;
    assert!(err.is::<BadArchive>() && err.to_string().contains("ended early"), "{err}");
}

#[tokio::test]
async fn a_download_without_its_close_is_not_published() {
    let err = failed_download(|mut ws| {
        Box::pin(async move {
            replay(&mut ws, &recorded_archive()).await;
            drop(ws);
        })
    })
    .await;
    assert!(err.to_string().contains("stopped before it finished"), "{err}");
}

#[tokio::test]
async fn a_download_closed_with_an_error_is_not_published() {
    let err = failed_download(|mut ws| {
        Box::pin(async move {
            replay(&mut ws, &recorded_archive()).await;
            ws.send(close(1011, "read failed")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .await;
    assert!(err.to_string().contains("read failed"), "{err}");
}

#[tokio::test]
async fn a_hostile_download_is_refused_and_cleaned_up() {
    let err = failed_download(|mut ws| {
        Box::pin(async move {
            let mut archive = recorded_archive();
            // A link must have no content, even when its checksum is valid.
            let h = &mut archive[4096..4608];
            h[156] = b'2';
            h[148..156].fill(b' ');
            let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
            h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
            replay(&mut ws, &archive).await;
            ws.send(close(1000, "")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .await;
    assert!(err.is::<BadArchive>() && err.to_string().contains("link tree/note.txt has content"), "{err}");
}

#[tokio::test]
async fn an_oversize_message_is_refused() {
    let err = failed_download(|mut ws| {
        Box::pin(async move {
            ws.send(Message::binary(vec![0; MESSAGE + 1])).await.unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .await;
    println!("{err:#}");
    assert!(err.to_string().contains("65537 > 65536"), "{err}");
}

#[tokio::test]
async fn a_download_over_the_limits_never_opens_its_stream() {
    let mut server = Server::new(|_| Box::pin(async {}));
    server.download_begin["entries"] = json!(LIMITS.entries + 1);
    let fake = server.start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("over-limit");
    let err = download(target(&ctl, &fake), &["tree".into()], &dir, "x", |_| {}).await.unwrap_err();
    assert_eq!(err.downcast_ref::<OverLimit>(), Some(&OverLimit::entries(4096, 4097)));
    fake.wait_for("block.close").await;
    assert_eq!(*fake.streams.lock().unwrap(), 0);
    assert!(listing(&dir).is_empty());
}

#[tokio::test]
async fn transfers_need_r23_and_the_fs_creator() {
    let mut old = Server::new(|_| Box::pin(async {}));
    old.revision = 22;
    let fake = old.start().await;
    let ctl = connect(&fake).await;
    let err = check_support(&ctl, ctl.connection()).await.unwrap_err();
    assert_eq!(err.downcast_ref::<Unsupported>(), Some(&Unsupported::Revision(22)));
    assert!(fake.methods().is_empty());

    let mut bare = Server::new(|_| Box::pin(async {}));
    bare.creators = json!({"creators": [{"name": "com.superlogical.terminal", "flavors": [{"flavor": "com.superlogical.terminal.shell"}]}]});
    let fake = bare.start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("no-creator");
    let err = download(target(&ctl, &fake), &["tree".into()], &dir, "x", |_| {}).await.unwrap_err();
    assert_eq!(err.downcast_ref::<Unsupported>(), Some(&Unsupported::NoCreator));
    assert_eq!(fake.methods(), ["block_creator.list"]);
    assert!(listing(&dir).is_empty());

    let err = check_support(&ctl, ctl.connection() + 1).await.unwrap_err();
    assert!(err.to_string().contains("changed"), "{err}");

    let mut down = Server::new(|_| Box::pin(async {}));
    down.creators = json!({"creators": [{"availability": {"state": "unavailable"}, "flavors": [{"flavor": FLAVOR}]}]});
    let fake = down.start().await;
    let ctl = connect(&fake).await;
    let err = check_support(&ctl, ctl.connection()).await.unwrap_err();
    assert_eq!(err.downcast_ref::<Unsupported>(), Some(&Unsupported::UnavailableCreator));
    assert_eq!(err.to_string(), "File copying isn't available on this Rex server right now.");
}

fn upload_plan(name: &str) -> (local::tests::Scratch, UploadPlan) {
    let dir = scratch(name);
    let (tree, part) = local::tests::tree(&dir);
    let plan = UploadPlan::new(&[tree, part], LIMITS).unwrap();
    (dir, plan)
}

/// An upload larger than the buffers between it and the fake server (a
/// socket's send and receive buffers, a few megabytes at most), so the
/// stream can't all be written while the server reads nothing.
const BULK_UPLOAD: u64 = 16 << 20;

fn bulk_upload_plan(name: &str) -> (local::tests::Scratch, UploadPlan) {
    let dir = scratch(name);
    let file = dir.join("bulk.bin");
    std::fs::write(&file, vec![b'x'; BULK_UPLOAD as usize]).unwrap();
    let plan = UploadPlan::new(&[file], LIMITS).unwrap();
    assert_eq!(plan.counts.size, BULK_UPLOAD);
    (dir, plan)
}

#[tokio::test]
async fn an_upload_completes_on_a_normal_close_after_its_end_message() {
    let (got_tx, got_rx) = oneshot::channel();
    let fake = Server::new(|mut ws| {
        Box::pin(async move {
            // The server's own empty message comes before any input and
            // acknowledges nothing.
            ws.send(Message::binary(Vec::new())).await.unwrap();
            let got = receive(&mut ws).await;
            got_tx.send(got).unwrap();
            ws.send(close(1000, "")).await.unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .start()
    .await;
    let ctl = connect(&fake).await;
    let (dir, plan) = upload_plan("upload");
    let mut last = None;
    let done = upload(target(&ctl, &fake), &plan, Some("dest"), |p| last = Some(p)).await.unwrap();
    assert_eq!(done.path, "/fixture/source/dest");
    assert_eq!(last, Some(Progress { phase: Phase::Finishing, done: 76_805, total: 76_805 }));
    let begin = fake.payload("com.superlogical.fs.upload_begin");
    let recorded = &fixture()["calls"][2]["payload"]["args"];
    for key in ["roots", "entries", "size", "path"] {
        assert_eq!(begin["args"][key], recorded[key], "{key}");
    }
    assert!(begin["args"]["ref"].as_str().unwrap().starts_with("upload:"));
    let got = got_rx.await.unwrap();
    assert_eq!(got.len() as u64, plan.tar_len);
    let out = dir.join("out");
    std::fs::create_dir(&out).unwrap();
    let mut staging = local::Staging::new(&out).unwrap();
    let mut reader = tar::Reader::new(plan.counts, LIMITS);
    reader.push(&got, &mut staging).unwrap();
    reader.finish().unwrap();
    drop(staging);
    fake.wait_for("block.close").await;
}

#[tokio::test]
async fn cancellation_at_the_commit_boundary_sends_no_end_marker() {
    let (saw_end_tx, saw_end_rx) = oneshot::channel();
    let fake = Server::new(|mut ws| {
        Box::pin(async move {
            let mut saw_end = false;
            while let Some(Ok(message)) = ws.next().await {
                saw_end |= matches!(message, Message::Binary(bytes) if bytes.is_empty());
            }
            saw_end_tx.send(saw_end).unwrap();
        })
    })
    .start()
    .await;
    let ctl = connect(&fake).await;
    let (_dir, plan) = upload_plan("cancel-at-commit");
    let commit = TransferCommit::default();
    let result = upload_with_commit(target(&ctl, &fake), &plan, None, &commit, |p| {
        if p.phase == Phase::Copying && p.done == p.total {
            assert!(commit.cancel_before_commit());
        }
    })
    .await;
    assert!(result.is_err());
    assert!(commit.cancelled());
    assert!(!saw_end_rx.await.unwrap());
    fake.wait_for("block.close").await;

    let already_sending = TransferCommit::default();
    assert!(already_sending.begin());
    assert!(!already_sending.cancel_before_commit());
}

#[test]
fn cancelling_before_or_during_block_creation_prevents_commit() {
    let before = TransferCommit::default();
    assert!(before.cancel_before_commit());
    assert!(!before.begin_block_creation());
    assert!(!before.awaiting_block_result());

    let during = TransferCommit::default();
    assert!(during.begin_block_creation());
    assert!(during.cancel_before_commit());
    assert!(during.awaiting_block_result());
    assert!(!during.confirm_block());
    assert!(!during.awaiting_block_result());
    assert!(!during.begin());
}

async fn failed_upload(server: Server) -> anyhow::Error {
    let fake = server.start().await;
    let ctl = connect(&fake).await;
    let (_dir, plan) = upload_plan("failed-upload");
    let err = upload(target(&ctl, &fake), &plan, None, |_| {}).await.unwrap_err();
    fake.wait_for("block.close").await;
    let begins = fake.methods().iter().filter(|m| *m == "com.superlogical.fs.upload_begin").count();
    assert_eq!(begins, 1, "an upload was tried again");
    err
}

#[tokio::test]
async fn joining_an_abandoned_download_write_reclaims_its_staging_directory() {
    let dir = scratch("abandoned-write");
    let to = dir.to_path_buf();
    let commit = TransferCommit::tracking_download_writes();
    let (started, writing) = oneshot::channel();
    let (release, finish) = std::sync::mpsc::channel();
    let mut write = Box::pin(commit.write_download(move || {
        let staging = local::Staging::new(&to).unwrap();
        started.send(()).unwrap();
        finish.recv().unwrap();
        staging
    }));
    tokio::select! {
        started = writing => started.unwrap(),
        _ = &mut write => panic!("the write should still own the staging directory"),
    }
    assert_eq!(dir.read_dir().unwrap().count(), 1);
    drop(write);

    let mut cleanup = Box::pin(commit.wait_for_download_writes());
    assert!(futures_util::poll!(&mut cleanup).is_pending());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), cleanup).await.unwrap();
    assert_eq!(dir.read_dir().unwrap().count(), 0);
}

#[tokio::test]
async fn a_close_before_the_end_message_is_a_failure_not_a_success() {
    let mut server = Server::new(|mut ws| Box::pin(async move { while ws.next().await.is_some() {} }));
    // Flush these with WELCOME so the close is already readable when the
    // client starts the upload, not competing with the client's end marker.
    server.data_prelude = vec![Message::binary(Vec::new()), close(1000, "")];
    let err = failed_upload(server).await;
    assert!(!is_outcome_unknown(&err), "{err}");
    assert!(err.to_string().contains("before it was sent"), "{err}");
}

#[tokio::test]
async fn a_lost_result_after_the_end_message_is_outcome_unknown() {
    let err = failed_upload(Server::new(|mut ws| {
        Box::pin(async move {
            receive(&mut ws).await;
            drop(ws);
        })
    }))
    .await;
    assert!(is_outcome_unknown(&err), "{err}");
}

#[tokio::test]
async fn a_refusal_after_the_end_message_is_a_known_failure() {
    for (code, reason) in [(4006, "data stream broke a rule"), (1011, "write failed")] {
        let err = failed_upload(Server::new(move |mut ws| {
            Box::pin(async move {
                receive(&mut ws).await;
                ws.send(close(code, reason)).await.unwrap();
                while ws.next().await.is_some() {}
            })
        }))
        .await;
        assert_eq!(err.downcast_ref::<UploadWriteFailed>().unwrap().0, format!("{reason} ({code})"));
    }
}

#[tokio::test]
async fn shutdown_closes_after_the_end_message_leave_the_outcome_unknown() {
    for (code, reason) in [(1001, "data provider canceled"), (1012, ""), (1011, "context canceled")] {
        let err = failed_upload(Server::new(move |mut ws| {
            Box::pin(async move {
                receive(&mut ws).await;
                ws.send(close(code, reason)).await.unwrap();
                while ws.next().await.is_some() {}
            })
        }))
        .await;
        assert!(is_outcome_unknown(&err), "{err}");
    }
}

#[tokio::test]
async fn cancelling_an_upload_mid_stream_sends_no_end_and_closes_the_block() {
    let (ended_tx, ended_rx) = oneshot::channel();
    let (stopped_tx, stopped_rx) = oneshot::channel();
    let (resume_tx, resume_rx) = oneshot::channel();
    let fake = Server::new(|mut ws| {
        Box::pin(async move {
            let (mut data, mut saw_end) = (0, false);
            let mut pause = Some((stopped_tx, resume_rx));
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Binary(b) = m {
                    saw_end |= b.is_empty();
                    data += b.len();
                    if !b.is_empty() {
                        // Stop reading once the first frame is in, and say so:
                        // the cancel then can't be overtaken by the upload
                        // writing the rest of the stream, and its end message,
                        // inside the poll that fires it.
                        if let Some((stopped, resume)) = pause.take() {
                            stopped.send(()).unwrap();
                            let _ = resume.await;
                        }
                    }
                }
            }
            ended_tx.send((data, saw_end)).unwrap();
        })
    })
    .start()
    .await;
    let ctl = connect(&fake).await;
    let (_dir, plan) = bulk_upload_plan("cancel-upload");
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let mut cancel = Some(cancel_tx);
    let on_progress = move |p: Progress| {
        if p.phase == Phase::Copying && p.done > 0 {
            cancel.take().map(|c| c.send(()));
        }
    };
    tokio::select! {
        r = upload(target(&ctl, &fake), &plan, None, on_progress) => panic!("finished despite the cancel: {r:?}"),
        _ = cancel_rx => {}
    }
    // The upload is dropped now, so wait until the server has the first frame
    // and has stopped reading, then let it drain what the socket took.
    stopped_rx.await.unwrap();
    resume_tx.send(()).unwrap();
    let (data, saw_end) = ended_rx.await.unwrap();
    assert!(!saw_end, "the cancelled upload sent its end message");
    assert!(data > 0 && (data as u64) < plan.tar_len, "{data} of {} bytes arrived", plan.tar_len);
    fake.wait_for("block.close").await;
}

#[tokio::test]
async fn cancelling_a_download_mid_stream_removes_its_staging() {
    let (first_tx, first_rx) = oneshot::channel();
    let fake = Server::new(|mut ws| {
        Box::pin(async move {
            let archive = recorded_archive();
            ws.send(Message::binary(archive[..8192].to_vec())).await.unwrap();
            first_tx.send(()).unwrap();
            while ws.next().await.is_some() {}
        })
    })
    .start()
    .await;
    let ctl = connect(&fake).await;
    let dir = scratch("cancel-download");
    let paths = ["tree".to_owned(), "part.bin".to_owned()];
    let mut job = Box::pin(download(target(&ctl, &fake), &paths, &dir, "x", |_| {}));
    tokio::select! {
        r = &mut job => panic!("finished despite the cancel: {r:?}"),
        _ = first_rx => {}
    }
    // Let the job take the message it was sent before dropping it.
    let _ = tokio::time::timeout(Duration::from_millis(100), &mut job).await;
    drop(job);
    fake.wait_for("block.close").await;
    // A blocking write still running when the job was dropped finishes
    // and removes the staging directory after it.
    for _ in 0..100 {
        if listing(&dir).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(listing(&dir).is_empty(), "left behind: {:?}", listing(&dir));
}

#[test]
fn limits_match_the_issue() {
    assert_eq!(LIMITS, Limits { content: 100 * 1024 * 1024, entries: 4096, tar: 128 * 1024 * 1024 });
    assert_eq!(MESSAGE, 65_536);
    let at = Counts { roots: 1, entries: 4096, size: 100 << 20 };
    assert_eq!(LIMITS.check(at, Some(128 << 20)), Ok(()));
    assert!(LIMITS.check(Counts { entries: 4097, ..at }, None).is_err());
    assert!(LIMITS.check(Counts { size: (100 << 20) + 1, ..at }, None).is_err());
    assert!(LIMITS.check(at, Some((128 << 20) + 1)).is_err());
}

#[tokio::test]
async fn a_bundle_name_that_escapes_is_refused_before_anything_is_sent() {
    let fake = Server::new(|_| Box::pin(async {})).start().await;
    let ctl = connect(&fake).await;
    let dir = scratch("bad-bundle");
    for bundle in ["../x", "a/b", "/abs", "", ".."] {
        let paths = ["tree".to_owned(), "part.bin".to_owned()];
        let err = download(target(&ctl, &fake), &paths, &dir, bundle, |_| {}).await.unwrap_err();
        assert!(err.to_string().contains("can't be the name of a new folder"), "{err}");
    }
    assert!(fake.methods().is_empty());
    assert!(listing(&dir).is_empty());
}
