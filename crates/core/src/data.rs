//! Data connection: one block's output stream over a WebSocket at `/api/data`.
//!
//! Handshake messages are fixed binary layouts, little-endian. For a terminal
//! (`rex.data.terminal.v1`) the stream is a Ghostty snapshot followed by the
//! program's raw output, with Rex's own messages interleaved as
//! `ESC _ rex1;<nonce>;<json> ESC \`.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{Message, protocol::CloseFrame};

use crate::{
    control::Control,
    server::{Endpoint, Ws},
};

/// A ticket is valid only on the SSH transport that issued it.
pub(crate) fn ssh_data_endpoint(ctl: &Control, generation: u64, server: &str) -> Result<Option<String>> {
    if !server.trim_start().starts_with("ssh://") {
        return Ok(None);
    }
    let attachment = ctl.ssh_attachment(generation).context("the Rex SSH connection changed")?;
    let socket = attachment.socket.to_str().context("the Rex SSH socket path is not UTF-8")?;
    Ok(Some(format!("unix://{socket}")))
}

pub const TERMINAL_SUBPROTOCOL: &str = "rex.data.terminal.v1";
/// A held pane ends its stream with this reason even though it can be restored.
pub const BLOCK_CLOSED: &str = "block closed";
/// A file's bytes, in either direction, such as an upload's.
pub const BYTES_SUBPROTOCOL: &str = "rex.data.bytes.v1";

#[derive(Debug, Clone)]
pub struct Welcome {
    /// Sent in a RESUME to continue the stream on a new connection.
    pub token: [u8; 16],
    pub nonce: u64,
    pub resume_window_ms: u32,
}

/// Why a data connection stopped delivering bytes, and so what to do next.
#[derive(Debug, PartialEq)]
pub enum End {
    /// The producer closed the stream normally (WebSocket 1000).
    Complete,
    /// The stream is over, such as when its block closed.
    Finished(String),
    /// The server wants a new stream from a new ticket.
    Restart(String),
    /// No transport message arrived within the local liveness window.
    Silent,
    /// The connection dropped and the server is holding the stream for a RESUME.
    Dropped(String),
}

impl End {
    pub fn reason(self) -> String {
        match self {
            Self::Complete => "stream ended".into(),
            Self::Silent => "the server stopped answering".into(),
            Self::Finished(why) | Self::Restart(why) | Self::Dropped(why) => why,
        }
    }
}

const WELCOME_TIMEOUT: Duration = Duration::from_secs(5);

/// How often a stream asks the server whether it's still there. A quiet
/// terminal sends nothing for hours, so only the server's answers to these
/// show the connection is alive.
const PING_EVERY: Duration = Duration::from_secs(20);
/// Silence after which a stream counts its connection as dropped and
/// resumes on a new one.
const SILENT_LIMIT: Duration = Duration::from_secs(50);

pub struct DataConn {
    pub ws: Ws,
    pub welcome: Welcome,
    /// When the server last sent anything, answers to pings included.
    heard: Instant,
    next_ping: Instant,
}

impl DataConn {
    pub async fn open(server: &str, ticket_b64: &str) -> Result<Self> {
        Self::open_as(server, ticket_b64, TERMINAL_SUBPROTOCOL).await
    }

    /// Opens a stream of `subprotocol` on a ticket issued for it.
    pub async fn open_as(server: &str, ticket_b64: &str, subprotocol: &str) -> Result<Self> {
        Self::open_at(Endpoint::new(server), ticket_b64, subprotocol).await
    }

    pub(crate) async fn open_at(endpoint: Endpoint<'_>, ticket_b64: &str, subprotocol: &str) -> Result<Self> {
        let ws = if subprotocol == TERMINAL_SUBPROTOCOL {
            endpoint.open_terminal().await?
        } else {
            endpoint.open("/api/data", subprotocol).await?.0
        };
        Self::handshake(ws, hello(ticket_b64)?).await
    }

    /// Like `open_as`, ending the connection on any server message longer
    /// than `max_message` before it is held in memory.
    pub async fn open_limited(server: &str, ticket_b64: &str, subprotocol: &str, max_message: usize) -> Result<Self> {
        Self::open_limited_at(Endpoint::new(server), ticket_b64, subprotocol, max_message).await
    }

    pub(crate) async fn open_limited_at(
        endpoint: Endpoint<'_>,
        ticket_b64: &str,
        subprotocol: &str,
        max_message: usize,
    ) -> Result<Self> {
        let ws = endpoint.open_limited("/api/data", subprotocol, max_message).await?;
        Self::handshake(ws, hello(ticket_b64)?).await
    }

    /// Continues a dropped stream. `received` must count every stream byte
    /// taken so far across all of the stream's connections.
    pub async fn resume(server: &str, token: &[u8; 16], received: u64) -> Result<Self> {
        Self::resume_at(Endpoint::new(server), token, received).await
    }

    pub(crate) async fn resume_at(endpoint: Endpoint<'_>, token: &[u8; 16], received: u64) -> Result<Self> {
        let mut msg = Vec::with_capacity(25);
        msg.push(0x02);
        msg.extend_from_slice(token);
        msg.extend_from_slice(&received.to_le_bytes());
        let ws = endpoint.open_terminal().await?;
        Self::handshake(ws, msg).await
    }

    pub(crate) async fn guest(ws: Ws, ticket: &str) -> Result<Self> {
        Self::handshake(ws, hello(ticket)?).await
    }

    async fn handshake(mut ws: Ws, first_message: Vec<u8>) -> Result<Self> {
        let welcome = tokio::time::timeout(WELCOME_TIMEOUT, async {
            ws.send(Message::binary(first_message)).await?;
            loop {
                match ws.next().await.ok_or_else(|| anyhow!("data connection closed"))?? {
                    Message::Binary(b) => return parse_handshake(&b),
                    Message::Close(f) => bail!("data connection closed during handshake: {f:?}"),
                    _ => {}
                }
            }
        })
        .await
        .with_context(|| format!("no Rex data welcome within {}s", WELCOME_TIMEOUT.as_secs()))??;
        let now = Instant::now();
        Ok(Self { ws, welcome, heard: now, next_ping: now + PING_EVERY })
    }

    pub(crate) fn defer_silence_check(&mut self, paused: Duration) {
        // Time the consumer spent blocking reads tells us nothing about the peer.
        self.heard += paused;
    }

    /// The next chunk of stream bytes.
    ///
    /// A connection the server has gone silent on, as one does across a
    /// laptop's sleep or a network change, counts as dropped. It would
    /// otherwise wait on a dead socket for good, since the server's own
    /// pings and close can't reach it.
    pub async fn next_chunk(&mut self) -> Result<Vec<u8>, End> {
        loop {
            let silent_at = self.heard + SILENT_LIMIT;
            let next = tokio::select! {
                next = self.ws.next() => next,
                () = tokio::time::sleep_until(self.next_ping.min(silent_at)) => {
                    if Instant::now() >= silent_at {
                        return Err(End::Silent);
                    }
                    self.next_ping = Instant::now() + PING_EVERY;
                    if let Err(e) = self.ws.send(Message::Ping(Default::default())).await {
                        return Err(End::Dropped(e.to_string()));
                    }
                    continue;
                }
            };
            self.heard = Instant::now();
            match next {
                None => return Err(End::Dropped("connection lost".into())),
                Some(Err(e)) => return Err(End::Dropped(e.to_string())),
                Some(Ok(Message::Binary(b))) => return Ok(b.to_vec()),
                Some(Ok(Message::Close(f))) => return Err(classify_close(f.as_ref())),
                Some(Ok(_)) => {}
            }
        }
    }

    /// Ends the stream on the server too; any other close leaves it waiting
    /// for a RESUME.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// A HELLO for a ticket.
fn hello(ticket_b64: &str) -> Result<Vec<u8>> {
    let ticket = URL_SAFE_NO_PAD.decode(ticket_b64)?;
    if ticket.len() != 16 {
        bail!("ticket is {} bytes, want 16", ticket.len());
    }
    let mut hello = Vec::with_capacity(17);
    hello.push(0x01);
    hello.extend_from_slice(&ticket);
    Ok(hello)
}

fn classify_close(f: Option<&CloseFrame>) -> End {
    let Some(f) = f else { return End::Dropped("closed without a status".into()) };
    let why =
        if f.reason.is_empty() { format!("closed with status {}", u16::from(f.code)) } else { f.reason.to_string() };
    match (u16::from(f.code), f.reason.as_str()) {
        (1000, _) => End::Complete,
        (4000, _) => End::Finished(BLOCK_CLOSED.into()),
        (1001, "keepalive timeout") => End::Dropped(why),
        (1001 | 1013, _) => End::Restart(why),
        // A rejected handshake or a failed data source won't fix itself.
        (1002 | 1008 | 1011, _) => End::Finished(why),
        _ => End::Dropped(why),
    }
}

/// The server refused a HELLO or RESUME, with its reason code.
#[derive(Debug)]
pub struct Rejected(pub u8);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match self.0 {
            0x01 => "ticket unknown or expired",
            0x02 => "this client already has a connection to that stream",
            0x03 => "stream not available",
            0x04 => "server at its connection limit",
            0x05 => "malformed handshake",
            0x06 => "server failed",
            0x07 => "ticket for a different subprotocol",
            _ => "unknown reason",
        };
        write!(f, "data connection refused: {why} (0x{:02x})", self.0)
    }
}

impl std::error::Error for Rejected {}

fn parse_handshake(b: &[u8]) -> Result<Welcome> {
    match b.first() {
        // 0x81, 16-byte reconnect token, 3 padding bytes, u32 resume window, u64 nonce.
        Some(0x81) if b.len() == 32 => Ok(Welcome {
            token: b[1..17].try_into()?,
            resume_window_ms: u32::from_le_bytes(b[20..24].try_into()?),
            nonce: u64::from_le_bytes(b[24..32].try_into()?),
        }),
        Some(0x82) if b.len() >= 2 => Err(Rejected(b[1]).into()),
        _ => bail!("malformed handshake reply: {b:02x?}"),
    }
}

#[derive(Debug, PartialEq)]
pub enum Segment {
    Output(Vec<u8>),
    Rex(Value),
}

/// Splits terminal output into program bytes and Rex messages, in order.
///
/// A program can print a look-alike sequence, so only messages carrying this
/// stream's nonce are taken out; anything else passes through to the
/// emulator. A sequence split across chunks is held back until it completes.
pub struct Scanner {
    prefix: Vec<u8>,
    held: Vec<u8>,
    #[cfg(test)]
    terminator_checks: usize,
}

/// A Rex message longer than this is treated as program output.
const MAX_MESSAGE: usize = 1 << 20;

impl Scanner {
    pub fn new(nonce: u64) -> Self {
        Self {
            prefix: format!("\x1b_rex1;{nonce};").into_bytes(),
            held: Vec::new(),
            #[cfg(test)]
            terminator_checks: 0,
        }
    }

    /// Whether the chunk can go straight to the terminal without completing
    /// or starting a Rex record.
    pub(crate) fn can_bypass(&self, chunk: &[u8]) -> bool {
        self.held.is_empty() && !chunk.contains(&0x1b)
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<Segment> {
        let mut buf = std::mem::take(&mut self.held);
        // Resume a held search without skipping a split terminator.
        let mut terminator_cursor = buf.len().saturating_sub(1);
        buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut plain_start = 0;
        let mut i = 0;
        while let Some(off) = buf[i..].iter().position(|&b| b == 0x1b) {
            let esc = i + off;
            let rest = &buf[esc..];
            let n = rest.len().min(self.prefix.len());
            if rest[..n] != self.prefix[..n] {
                i = esc + 1;
                continue;
            }
            if rest.len() < self.prefix.len() {
                // Could still become a Rex message once the next chunk arrives.
                break;
            }
            let body = esc + self.prefix.len();
            // Only a terminator within the candidate's limit can complete it.
            let limit = esc + rest.len().min(MAX_MESSAGE);
            let start = body.max(terminator_cursor);
            let terminator = buf[start..limit].windows(2).position(|pair| {
                #[cfg(test)]
                {
                    self.terminator_checks += 1;
                }
                pair == b"\x1b\\"
            });
            match terminator {
                Some(end) => {
                    let end = start + end;
                    if esc > plain_start {
                        out.push(Segment::Output(buf[plain_start..esc].to_vec()));
                    }
                    match serde_json::from_slice(&buf[body..end]) {
                        Ok(v) => out.push(Segment::Rex(v)),
                        Err(_) => out.push(Segment::Output(buf[esc..end + 2].to_vec())),
                    }
                    i = end + 2;
                    plain_start = i;
                }
                None if rest.len() < MAX_MESSAGE => {
                    if esc > plain_start {
                        out.push(Segment::Output(buf[plain_start..esc].to_vec()));
                    }
                    self.held = if esc == 0 { buf } else { buf[esc..].to_vec() };
                    return out;
                }
                None => {
                    // Revisit the last byte in case its pair crosses this candidate's limit.
                    terminator_cursor = limit - 1;
                    i = esc + 1;
                }
            }
        }
        // Hold back a trailing partial prefix; everything before it is output.
        let tail = trailing_partial(&buf[plain_start..], &self.prefix);
        let split = buf.len() - tail;
        if split > plain_start {
            out.push(Segment::Output(buf[plain_start..split].to_vec()));
        }
        self.held = buf[split..].to_vec();
        out
    }
}

/// Length of the longest suffix of `buf` that is a proper prefix of `prefix`.
fn trailing_partial(buf: &[u8], prefix: &[u8]) -> usize {
    let max = buf.len().min(prefix.len() - 1);
    (1..=max).rev().find(|&n| buf[buf.len() - n..] == prefix[..n]).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod property;

    #[test]
    fn welcome_carries_token_window_and_nonce() {
        let mut b = vec![0x81];
        b.extend(1..=16u8);
        b.extend([0, 0, 0]);
        b.extend(60_000u32.to_le_bytes());
        b.extend(42u64.to_le_bytes());
        let w = parse_handshake(&b).unwrap();
        assert_eq!(w.token[0], 1);
        assert_eq!(w.token[15], 16);
        assert_eq!((w.resume_window_ms, w.nonce), (60_000, 42));
    }

    #[test]
    fn close_codes_pick_what_to_do_next() {
        let frame = |code: u16, reason: &str| CloseFrame { code: code.into(), reason: reason.into() };
        assert_eq!(classify_close(Some(&frame(4000, "block closed"))), End::Finished("block closed".into()));
        assert_eq!(classify_close(Some(&frame(1000, ""))), End::Complete);
        assert_eq!(classify_close(Some(&frame(1011, "stream ended"))), End::Finished("stream ended".into()));
        assert!(matches!(classify_close(Some(&frame(1013, "data reconnect required"))), End::Restart(_)));
        assert!(matches!(classify_close(Some(&frame(1001, "keepalive timeout"))), End::Dropped(_)));
        assert!(matches!(classify_close(Some(&frame(1001, "data provider canceled"))), End::Restart(_)));
        assert!(matches!(classify_close(None), End::Dropped(_)));
    }
    use serde_json::json;

    fn collect(s: &mut Scanner, chunks: &[&[u8]]) -> (Vec<u8>, Vec<Value>) {
        let (mut bytes, mut msgs) = (Vec::new(), Vec::new());
        for c in chunks {
            for seg in s.push(c) {
                match seg {
                    Segment::Output(b) => bytes.extend(b),
                    Segment::Rex(v) => msgs.push(v),
                }
            }
        }
        (bytes, msgs)
    }

    #[test]
    fn only_escape_prevents_bypass_in_a_fresh_scanner() {
        let s = Scanner::new(7);
        assert!(s.can_bypass(b"plain\r\n\x07\x80\xff"));
        assert!(!s.can_bypass(b"\x1b"));
    }

    #[test]
    fn held_resize_blocks_bypass_until_the_terminator() {
        let mut s = Scanner::new(7);
        let middle = br#""type":"resize","cols":12,"rows":4}"#;
        assert_eq!(s.push(b"before\x1b_rex1;7;{"), vec![Segment::Output(b"before".to_vec())]);
        assert!(!s.can_bypass(middle));
        assert!(s.push(middle).is_empty());
        assert_eq!(s.push(b"\x1b\\"), vec![Segment::Rex(json!({"type": "resize", "cols": 12, "rows": 4}))]);
        assert!(s.can_bypass(b"after"));
    }

    #[test]
    fn split_lookalikes_still_pass_through() {
        let prefix = b"\x1b_rex1;";
        for suffix in [b"not a nonce".as_slice(), b"1;{\"a\":1}\x1b\\", b"2;invalid json\x1b\\"] {
            let mut s = Scanner::new(2);
            assert!(!s.can_bypass(prefix));
            assert!(s.push(prefix).is_empty());
            assert!(!s.can_bypass(suffix));
            assert_eq!(s.push(suffix), vec![Segment::Output([prefix.as_slice(), suffix].concat())]);
        }
    }

    #[test]
    fn extracts_message_between_output() {
        let mut s = Scanner::new(7);
        let (b, m) = collect(&mut s, &[b"ab\x1b_rex1;7;{\"type\":\"resize\"}\x1b\\cd"]);
        assert_eq!(b, b"abcd");
        assert_eq!(m, vec![json!({"type": "resize"})]);
    }

    #[test]
    fn message_split_across_every_byte() {
        let input = b"x\x1b[1mhi\x1b_rex1;42;{\"a\":1}\x1b\\y";
        let mut s = Scanner::new(42);
        let chunks: Vec<&[u8]> = input.chunks(1).collect();
        let (b, m) = collect(&mut s, &chunks);
        assert_eq!(b, b"x\x1b[1mhiy");
        assert_eq!(m, vec![json!({"a": 1})]);
    }

    fn scan_in_order<'a>(chunks: impl IntoIterator<Item = &'a [u8]>, bypass: bool) -> (Vec<Segment>, Vec<u8>) {
        let mut scanner = Scanner::new(7);
        let mut segments = Vec::new();
        for chunk in chunks {
            let scanned = if bypass && scanner.can_bypass(chunk) {
                vec![Segment::Output(chunk.to_vec())]
            } else {
                scanner.push(chunk)
            };
            for segment in scanned.into_iter().filter(|s| !matches!(s, Segment::Output(bytes) if bytes.is_empty())) {
                match (segments.last_mut(), segment) {
                    (Some(Segment::Output(previous)), Segment::Output(bytes)) => previous.extend(bytes),
                    (_, segment) => segments.push(segment),
                }
            }
        }
        (segments, scanner.held)
    }

    fn assert_scan_with_splits(input: &[u8], terminator: usize, expected: &[Segment], suffix: &[u8], case: &str) {
        // Chunking may subdivide an output segment, but cannot move output across a record.
        let check = |feed: &str, (segments, held): (Vec<Segment>, Vec<u8>)| {
            assert!(segments == expected, "{case}, {feed}: ordered output and records differ");
            assert_eq!(held, suffix, "{case}, {feed}: held suffix differs");
        };
        for bypass in [false, true] {
            check("whole", scan_in_order([input], bypass));
            for (feed, cut) in [("before terminator", terminator), ("inside terminator", terminator + 1)] {
                check(feed, scan_in_order([&input[..cut], b"", &input[cut..]], bypass));
            }
        }
        let empty: &[u8] = b"";
        let chunks = input[..terminator]
            .chunks(1)
            .chain([empty, &input[terminator..terminator + 1], empty])
            .chain(input[terminator + 1..].chunks(1))
            .chain([empty]);
        check("byte by byte with empty chunks", scan_in_order(chunks, false));
    }

    #[test]
    fn scanner_candidate_limit_is_independent_of_chunks() {
        let before = b"first\x1b_rex1;7;0\x1b\\before";
        let after = b"after\x1b_rex1;7;1\x1b\\last";
        let suffix = b"\x1b_rex1;7";
        for (kind, prefix, body, valid) in [
            ("valid", b"\x1b_rex1;7;", b"true", true),
            ("wrong nonce", b"\x1b_rex1;8;", b"true", false),
            ("invalid JSON", b"\x1b_rex1;7;", b"trux", false),
        ] {
            for len in [MAX_MESSAGE + 1, MAX_MESSAGE, MAX_MESSAGE - 1] {
                let mut candidate = [prefix.as_slice(), body].concat();
                candidate.resize(len - 2, b' ');
                candidate.extend_from_slice(b"\x1b\\");
                let input = [before.as_slice(), &candidate, after, suffix].concat();
                let mut expected = vec![Segment::Output(b"first".to_vec()), Segment::Rex(json!(0))];
                if valid && len <= MAX_MESSAGE {
                    expected.extend([
                        Segment::Output(b"before".to_vec()),
                        Segment::Rex(json!(true)),
                        Segment::Output(b"after".to_vec()),
                    ]);
                } else {
                    expected.push(Segment::Output([b"before".as_slice(), &candidate, b"after"].concat()));
                }
                expected.extend([Segment::Rex(json!(1)), Segment::Output(b"last".to_vec())]);
                assert_scan_with_splits(&input, before.len() + len - 2, &expected, suffix, &format!("{kind}, {len}"));
            }
        }
    }

    #[test]
    fn nested_prefix_is_reconsidered_only_after_an_oversized_candidate() {
        let nested = b"\x1b_rex1;7;false\x1b\\";
        for len in [MAX_MESSAGE, MAX_MESSAGE + 1] {
            let mut input = b"\x1b_rex1;7;".to_vec();
            let nested_start = len - nested.len();
            input.resize(nested_start, b'x');
            input.extend_from_slice(nested);
            input.extend_from_slice(b"after");
            let mut expected = if len == MAX_MESSAGE {
                vec![Segment::Output(input.clone())]
            } else {
                vec![
                    Segment::Output(input[..nested_start].to_vec()),
                    Segment::Rex(json!(false)),
                    Segment::Output(b"after".to_vec()),
                ]
            };
            input.extend_from_slice(b"\x1b_rex1;7;true\x1b\\last\x1b_");
            expected.extend([Segment::Rex(json!(true)), Segment::Output(b"last".to_vec())]);
            assert_scan_with_splits(&input, len - 2, &expected, b"\x1b_", &format!("nested prefix, {len}"));
        }
    }

    #[test]
    fn dense_nested_prefixes_take_linear_terminator_search_work() {
        let prefix = b"\x1b_rex1;7;";
        let mut input = prefix.repeat(32);
        // Leave enough room to reject even the last of the repeated prefixes.
        let rejected_len = input.len() - prefix.len() + MAX_MESSAGE - 1;
        input.resize(rejected_len, b'x');
        input.extend_from_slice(b"\x1b_rex1;7;false\x1b\\");
        for split in [0, MAX_MESSAGE - 1, MAX_MESSAGE, rejected_len, input.len() - 1] {
            let mut s = Scanner::new(7);
            let (output, records) = collect(&mut s, &[&input[..split], &input[split..]]);
            assert!(
                s.terminator_checks <= input.len(),
                "split at {split}: checked {} pairs for {} bytes",
                s.terminator_checks,
                input.len()
            );
            assert!(output == input[..rejected_len], "split at {split}: rejected output differs");
            assert_eq!(records, vec![json!(false)]);
            assert!(s.held.is_empty());
        }
    }

    #[test]
    fn wrong_nonce_passes_through() {
        let input = b"\x1b_rex1;1;{\"a\":1}\x1b\\";
        let mut s = Scanner::new(2);
        let (b, m) = collect(&mut s, &[input]);
        assert_eq!(b, input);
        assert!(m.is_empty());
    }
}
