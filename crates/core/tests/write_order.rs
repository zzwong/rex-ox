//! Opt-in check that terminal input reaches the program in the order it
//! was sent, against an isolated Rex server.
//!
//! Provision a session whose only pane copies its input to a file without
//! the tty changing it, then point the test at both:
//!
//! ```sh
//! rex -S "unix://$lab/rex.sock" --autostart=false new write-order -- \
//!     /bin/sh -c 'stty raw -echo; exec cat > "$0"' "$lab/received"
//! REX_ORDER_SOCKET="$lab/rex.sock" REX_ORDER_FILE="$lab/received" \
//!     cargo test --locked -p rex-core --test write_order -- --ignored --nocapture
//! ```
//!
//! With `REX_ORDER_RAW=1` each write goes straight out with `Control::send`,
//! as the clients sent input before [`rex_core::input`], and the counts show
//! how far the server reorders it.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rex_core::{
    control::Control,
    input::TerminalInput,
    keys::RexKey,
    session::{self, list_sessions},
};
use serde_json::json;

const SESSION: &str = "write-order";

struct Target {
    ctl: Control,
    input: TerminalInput,
    raw: bool,
    session: String,
    block: String,
    file: PathBuf,
}

impl Target {
    fn write_payload(&self, data: &str) -> serde_json::Value {
        json!({"session_id": self.session, "block_id": self.block, "method": "write", "args": {"data": data}})
    }

    /// Types each piece separately, back to back.
    fn send(&self, pieces: &[String]) {
        for p in pieces {
            if self.raw {
                self.ctl.send("block.method", self.write_payload(p));
            } else {
                self.input.write(&self.session, &self.block, p.as_bytes());
            }
        }
    }

    fn key(&self, c: char) {
        let key = RexKey::typed(c).to_json();
        if self.raw {
            self.ctl.send("client.key", json!({"session_id": self.session, "key": key}));
        } else {
            self.input.key(&self.session, Some(&self.block), key, &[]);
        }
    }

    fn len(&self) -> u64 {
        std::fs::metadata(&self.file).map_or(0, |m| m.len())
    }

    /// Waits for `want` more bytes after `from`, and returns them.
    async fn received(&self, from: u64, want: usize) -> Vec<u8> {
        let started = Instant::now();
        while self.len() < from + want as u64 {
            assert!(started.elapsed() < Duration::from_secs(60), "only {} of {want} bytes arrived", self.len() - from);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Anything more is a stray byte from the run before, which a
        // shorter read would hide.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let all = std::fs::read(&self.file).unwrap();
        all[from as usize..].to_vec()
    }
}

/// Write `i` of a run, `size` bytes long, naming its place when there is
/// room to.
fn piece(i: usize, size: usize) -> String {
    const CYCLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let tag = format!("<{i}>");
    if size < tag.len() {
        return (0..size).map(|k| CYCLE[(i * size + k) % CYCLE.len()] as char).collect();
    }
    let mut s = tag;
    s.extend(std::iter::repeat_n('.', size - s.len()));
    s
}

#[derive(Default)]
struct Tally {
    runs: usize,
    disordered: usize,
    /// Writes not at their place, summed over runs.
    misplaced: usize,
    /// The furthest any write landed from its place.
    max_shift: usize,
}

/// Compares what arrived with what was sent. For tagged writes the order
/// they arrived in is read back; for single bytes only positions compare.
fn judge(sent: &[String], got: &[u8], tally: &mut Tally) {
    let want: String = sent.concat();
    tally.runs += 1;
    assert_eq!(got.len(), want.len(), "bytes lost or added");
    if got == want.as_bytes() {
        return;
    }
    tally.disordered += 1;
    let got = String::from_utf8_lossy(got);
    if sent[0].starts_with('<') {
        let order: Vec<usize> =
            got.split('<').filter(|s| !s.is_empty()).map(|s| s[..s.find('>').unwrap()].parse().unwrap()).collect();
        assert_eq!(order.len(), sent.len());
        for (place, &i) in order.iter().enumerate() {
            if place != i {
                tally.misplaced += 1;
                tally.max_shift = tally.max_shift.max(place.abs_diff(i));
            }
        }
    } else {
        tally.misplaced += got.bytes().zip(want.bytes()).filter(|(a, b)| a != b).count();
    }
}

async fn connect() -> Target {
    let socket = std::env::var("REX_ORDER_SOCKET").expect("set the disposable Unix socket explicitly");
    let file = PathBuf::from(std::env::var("REX_ORDER_FILE").expect("set the file the fixture pane writes"));
    assert!(Path::new(&socket).is_absolute() && file.is_absolute());
    let (ctl, _events) = Control::connect_as(&format!("unix://{socket}"), "rex-tui-write-order").await.unwrap();
    let entry =
        list_sessions(&ctl).await.unwrap().into_iter().find(|s| s.label == SESSION).expect("the write-order session");
    let view = session::attach(&ctl, &entry.id).await.unwrap();
    let block = session::blocks(&view).next().unwrap()["block_id"].as_str().unwrap().to_owned();
    let input = TerminalInput::new(ctl.clone(), tokio::runtime::Handle::current(), |msg| panic!("{msg}"));
    let raw = std::env::var_os("REX_ORDER_RAW").is_some();
    Target { ctl, input, raw, session: entry.id, block, file }
}

#[tokio::test]
#[ignore = "start an isolated Rex server and provision the write-order session first"]
async fn writes_sent_back_to_back_arrive_in_order() {
    let t = connect().await;
    let info = t.ctl.connection_info().unwrap();
    let version = session::server_version(&t.ctl).await.unwrap().rex_version;
    let path = if t.raw { "each write sent at once" } else { "rex_core::input" };
    let mut report = format!("Rex {version}, r{}, {path}\n", info.revision);
    let mut failed = false;
    for (burst, sizes, runs) in [
        (2, &[1usize, 8, 64][..], 50),
        (10, &[1, 8, 64, 1024][..], 30),
        (100, &[1, 8, 64, 1024][..], 20),
        (1000, &[1, 8, 64, 1024][..], 5),
        (100, &[16_384][..], 5),
    ] {
        for &size in sizes {
            let mut tally = Tally::default();
            for _ in 0..runs {
                let sent: Vec<String> = (0..burst).map(|i| piece(i, size)).collect();
                let from = t.len();
                t.send(&sent);
                let got = t.received(from, burst * size).await;
                judge(&sent, &got, &mut tally);
            }
            failed |= tally.disordered > 0;
            writeln!(
                report,
                "burst {burst:>4} x {size:>5} B: {}/{} runs out of order, {} writes misplaced, furthest {}",
                tally.disordered, tally.runs, tally.misplaced, tally.max_shift
            )
            .unwrap();
        }
    }
    let mut tally = Tally::default();
    for _ in 0..50 {
        let sent = ["\x1b[<0;10;5M".to_owned(), "\x1b[<0;10;5m".to_owned()];
        let from = t.len();
        t.send(&sent);
        let got = t.received(from, sent.concat().len()).await;
        judge(&sent, &got, &mut tally);
    }
    failed |= tally.disordered > 0;
    writeln!(report, "mouse press then release: {}/{} runs out of order", tally.disordered, tally.runs).unwrap();
    let (keys, keys_failed) = keys_and_writes(&t).await;
    failed |= keys_failed;
    report.push_str(&keys);
    println!("{report}");
    t.ctl.close();
    assert!(!failed, "writes arrived out of order:\n{report}");
}

/// A key sent with `client.key` right after a `write`, as when a key
/// follows a paste, and a `write` right after a key, as a click after
/// typing.
async fn keys_and_writes(t: &Target) -> (String, bool) {
    let mut out = String::new();
    let mut failed = false;
    let runs = 30;
    for size in [1usize, 64, 4096] {
        let mut overtaken = 0;
        for _ in 0..runs {
            let text = ".".repeat(size);
            let from = t.len();
            t.send(std::slice::from_ref(&text));
            t.key('x');
            let got = t.received(from, size + 1).await;
            overtaken += usize::from(got.last() != Some(&b'x'));
        }
        failed |= overtaken > 0;
        writeln!(out, "client.key after a {size:>4} B write: key overtook the write in {overtaken}/{runs} runs")
            .unwrap();
    }
    let mut overtaken = 0;
    for _ in 0..runs {
        let from = t.len();
        t.key('x');
        t.send(&[".".to_owned()]);
        let got = t.received(from, 2).await;
        overtaken += usize::from(got.first() != Some(&b'x'));
    }
    failed |= overtaken > 0;
    writeln!(out, "write after a client.key: write overtook the key in {overtaken}/{runs} runs").unwrap();
    (out, failed)
}
