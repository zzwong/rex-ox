use rex_core::fs_transfer::tar::{self, Kind, Member};
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use super::*;

const SHELL: &str = "com.superlogical.terminal.drop";
const BROWSER: &str = "com.superlogical.fs.drop";

fn selection() -> Value {
    json!({"items":[{"kind":"file","name":"notes.md","path":"/lab/Field notes/notes.md","ref":"drag:one","size":1}]})
}

impl Lab<'_> {
    fn guests(&mut self, remote: &[usize]) {
        self.view(|view| {
            for (i, row) in view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().iter_mut().enumerate() {
                row["creator_name"] = if row["flavor"] == FILE_BROWSER {
                    json!("com.superlogical.fs")
                } else {
                    json!("com.superlogical.terminal")
                };
                if remote.contains(&i) {
                    row["host"] = json!("host:beta");
                    row["host_id"] = json!("h2");
                }
            }
        });
    }

    fn stream_ref(&mut self, block: &str, reference: &str) -> TestPeer {
        let connect = self.request();
        assert_eq!(connect["method"], "data.connect");
        assert_eq!(
            connect["payload"],
            json!({"session_id":"fixture", "block_id":block,
            "data_ref_id":reference, "subprotocol":"rex.data.bytes.v1"})
        );
        self.reply(&connect, json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw"}));
        #[allow(clippy::result_large_err)]
        let handshake = |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
            let protocol = req.headers()["Sec-WebSocket-Protocol"].clone();
            resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol);
            Ok(resp)
        };
        self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(3), async {
                let (stream, _) = self.listener.as_ref().unwrap().accept().await.unwrap();
                let mut data = tokio_tungstenite::accept_hdr_async(stream, handshake).await.unwrap();
                data.next().await.unwrap().unwrap();
                let mut welcome = vec![0; 32];
                welcome[0] = 0x81;
                data.send(Message::binary(welcome)).await.unwrap();
                data
            })
            .await
            .unwrap()
        })
    }

    fn deliver(&mut self, mut wire: TestPeer, name: &str, kind: Kind, close: u16) {
        let size = u64::from(kind == Kind::File);
        let mut bytes = tar::header(&Member { path: name.into(), kind, size, mode: 0o644, mtime: 0 });
        if size > 0 {
            bytes.push(b'x');
            bytes.resize(1024, 0);
        }
        bytes.extend(tar::END);
        self.rt.block_on(async {
            wire.send(Message::binary(bytes)).await.unwrap();
            wire.send(Message::binary(Vec::new())).await.unwrap();
            wire.send(Message::Close(Some(CloseFrame { code: close.into(), reason: "".into() }))).await.unwrap();
        });
    }
}

#[::core::prelude::v1::test]
fn a_guest_browser_copies_to_the_release_browser_and_keeps_focus() {
    with_lab("cross_host::a_guest_browser_copies_to_the_release_browser_and_keeps_focus", API_REVISION, |lab| {
        lab.guests(&[0]);
        let at = lab.carry_to("other", NOTES, selection());
        lab.input([up(at)]);
        let source = lab.stream_ref("files", "drag:one");
        lab.quiet();
        lab.deliver(source, "notes.md", Kind::File, 1000);
        let request = lab.request();
        assert_eq!(request["method"], BROWSER);
        assert_eq!(
            request["payload"],
            json!({"session_id":"fixture", "block_id":"other",
            "args":{"items":[{"kind":"file", "name":"notes.md", "size":1}]}})
        );
        lab.reply(&request, json!({"send":[{"item":0,"ref":"drop:one"}]}));
        let mut stream = lab.stream_ref("other", "drop:one");
        lab.rt.block_on(async {
            let mut data = Vec::new();
            loop {
                let frame =
                    tokio::time::timeout(Duration::from_secs(3), stream.next()).await.unwrap().unwrap().unwrap();
                let Message::Binary(bytes) = frame else { panic!() };
                if bytes.is_empty() {
                    break;
                }
                data.extend_from_slice(&bytes);
            }
            assert_eq!(data[512], b'x');
            stream.send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() }))).await.unwrap();
        });
        lab.quiet();
        assert!(lab.ws(|ws, cx| ws.test_transfer_card(cx).unwrap().0.starts_with("Copied notes.md to ")));
    });
}

fn two_items() -> Value {
    let mut answer = selection();
    answer["items"].as_array_mut().unwrap().push(json!({"kind":"directory", "name":"fixtures",
        "path":"/lab/Field notes/fixtures", "ref":"drag:two"}));
    answer
}

#[::core::prelude::v1::test]
fn a_secondary_row_replaced_by_a_link_before_release_blocks_the_batch() {
    with_lab("cross_host::a_secondary_row_replaced_by_a_link_before_release_blocks_the_batch", 69, |lab| {
        lab.guests(&[1]);
        let at = lab.carry(NOTES, two_items());
        lab.stream(
            "files",
            DataMsg::Chunk { block: "files".into(), bytes: "\x1b[2;1H  \u{f0c1} fixtures → elsewhere\x1b[K".into() },
        );
        lab.input([up(at)]);
        lab.quiet();
        assert!(!lab.ws(|ws, _| ws.test_transfer_running()));
    });
}

#[::core::prelude::v1::test]
fn retiring_a_copy_stops_the_pending_read_before_the_next_item() {
    with_lab("cross_host::retiring_a_copy_stops_the_pending_read_before_the_next_item", 69, |lab| {
        lab.guests(&[1]);
        let at = lab.carry(NOTES, two_items());
        lab.input([up(at)]);
        let _pending = lab.stream_ref("files", "drag:one");
        lab.ws(|ws, _| ws.retire_pane_gestures(|block| block == "shell"));
        lab.quiet();
        assert!(!lab.ws(|ws, _| ws.test_transfer_running()));
    });
}

#[::core::prelude::v1::test]
fn the_shell_gets_one_pathless_batch_only_after_both_sources_finish() {
    with_lab("cross_host::the_shell_gets_one_pathless_batch_only_after_both_sources_finish", 69, |lab| {
        lab.guests(&[1]);
        let at = lab.carry(NOTES, two_items());
        lab.input([up(at)]);
        let first = lab.stream_ref("files", "drag:one");
        lab.deliver(first, "notes.md", Kind::File, 1000);
        let second = lab.stream_ref("files", "drag:two");
        lab.quiet();
        lab.deliver(second, "fixtures", Kind::Dir, 1000);
        let request = lab.request();
        assert_eq!(request["method"], SHELL);
        assert_eq!(
            request["payload"],
            json!({"session_id":"fixture", "block_id":"shell",
            "args":{"items":[{"name":"notes.md", "kind":"file", "size":1}, {"name":"fixtures", "kind":"directory"}]}})
        );
        lab.answer(&request, json!({"error":{"code":"refused", "message":"Not writable"}}));
        lab.quiet();
        assert!(!lab.ws(|ws, _| ws.test_transfer_running()));
    });
}

#[::core::prelude::v1::test]
fn a_new_folder_in_the_receiving_browser_stops_a_stalled_read() {
    with_lab("cross_host::a_new_folder_in_the_receiving_browser_stops_a_stalled_read", API_REVISION, |lab| {
        lab.guests(&[2]);
        let at = lab.carry_to("other", NOTES, selection());
        lab.input([up(at)]);
        let _pending = lab.stream_ref("files", "drag:one");
        lab.feed("other", "\x1b[H~/Different folder\x1b[K");
        lab.settle();
        lab.quiet();
        assert!(!lab.ws(|ws, _| ws.test_transfer_running()));
    });
}

#[::core::prelude::v1::test]
fn a_cancel_bad_source_or_changed_destination_never_starts_the_drop() {
    with_lab("cross_host::a_cancel_bad_source_or_changed_destination_never_starts_the_drop", API_REVISION, |lab| {
        lab.guests(&[1]);
        for case in 0..9 {
            let at = lab.carry(NOTES, selection());
            lab.input([up(at)]);
            let stream = lab.stream_ref("files", "drag:one");
            match case {
                0 => lab.ws(|ws, cx| ws.stop_transfer(false, cx)),
                1 => lab.deliver(stream, "another.md", Kind::File, 1000),
                2 => lab.deliver(stream, "notes.md", Kind::File, 4006),
                _ => {
                    match case {
                        3 => lab.available("files", &[false, true]),
                        4 => lab.available("shell", &[false, true]),
                        5 => {
                            lab.set(0, "drag", json!(false));
                            lab.set(0, "drag", json!(true));
                        }
                        6 => {
                            lab.set(1, "host_id", json!("changed"));
                            lab.set(1, "host_id", json!("h2"));
                        }
                        7 => lab.ws(|ws, _| ws.retire_pane_gestures(|block| block == "files")),
                        _ => lab.ws(|ws, _| ws.retire_pane_gestures(|block| block == "shell")),
                    }
                    // Retirement must finish the job even if the source sends nothing else.
                    lab.quiet();
                    drop(stream);
                }
            }
            lab.quiet();
            assert!(!lab.ws(|ws, _| ws.test_transfer_running()), "case {case}");
        }
    });
}

#[::core::prelude::v1::test]
fn ambiguous_or_unscoped_browser_sources_never_leave_the_host() {
    with_lab("cross_host::ambiguous_or_unscoped_browser_sources_never_leave_the_host", API_REVISION, |lab| {
        lab.guests(&[1]);
        for (line, answer) in [
            (NOTES, items(&["notes.md"])),
            (
                5,
                json!({"items":[{"kind":"file", "name":"calibration-records-archive", "size":1,
                "path":"/lab/Field notes/calibration-records-archive", "ref":"drag:one"}]}),
            ),
        ] {
            let at = lab.carry(line, answer);
            lab.input([up(at)]);
            lab.quiet();
            assert!(lab.notice().unwrap().contains("Nothing copied"));
        }
        let pending = lab.flick();
        lab.set(1, "host", json!("host:other"));
        lab.reply(&pending, selection());
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_folder_changed_before_paint_or_an_ambiguous_name_cannot_start_a_copy() {
    with_lab(
        "cross_host::a_folder_changed_before_paint_or_an_ambiguous_name_cannot_start_a_copy",
        API_REVISION,
        |lab| {
            lab.guests(&[2]);
            let at = lab.carry_to("other", NOTES, selection());
            lab.stream("other", DataMsg::Chunk { block: "other".into(), bytes: "\x1b[H~/Another folder".into() });
            lab.input([up(at)]);
            lab.quiet();
            lab.feed("files", "\x1b[3;1H  \u{f016} notes.md  one two three four five\x1b[K");
            lab.settle();
            let at = lab.carry_to("other", NOTES, selection());
            lab.input([up(at)]);
            lab.quiet();
            assert!(lab.notice().unwrap().contains("Nothing copied"));
        },
    );
}

#[::core::prelude::v1::test]
fn a_competing_drop_cannot_replace_the_copy_or_retry_a_lost_receipt() {
    with_lab("cross_host::a_competing_drop_cannot_replace_the_copy_or_retry_a_lost_receipt", API_REVISION, |lab| {
        lab.guests(&[1, 2]);
        let target = lab.carry_to("other", NOTES, selection());
        lab.input([up(target)]);
        let stream = lab.stream_ref("files", "drag:one");
        lab.deliver(stream, "notes.md", Kind::File, 1000);
        let request = lab.request();
        assert_eq!(request["method"], BROWSER);
        let second = lab.carry(NOTES, selection());
        lab.input([up(second)]);
        lab.quiet();
        lab.reply(&request, json!({"send":[{"item":0,"ref":"drop:one"}]}));
        let mut wire = lab.stream_ref("other", "drop:one");
        lab.rt.block_on(async {
            loop {
                let frame = tokio::time::timeout(Duration::from_secs(3), wire.next()).await.unwrap().unwrap().unwrap();
                if matches!(frame, Message::Binary(bytes) if bytes.is_empty()) {
                    break;
                }
            }
        });
        drop(wire);
        lab.quiet();
        assert!(lab.ws(|ws, cx| ws.test_transfer_card(cx).unwrap().0.contains("unknown")));
    });
}

#[::core::prelude::v1::test]
fn an_older_pin_never_opens_the_source_ref() {
    with_lab("cross_host::an_older_pin_never_opens_the_source_ref", 68, |lab| {
        lab.guests(&[1]);
        let at = lab.carry(NOTES, selection());
        lab.input([up(at)]);
        lab.quiet();
        assert!(!lab.ws(|ws, _| ws.test_transfer_running()));
    });
}

#[::core::prelude::v1::test]
fn two_panes_on_the_same_guest_still_insert_the_path() {
    with_lab("cross_host::two_panes_on_the_same_guest_still_insert_the_path", API_REVISION, |lab| {
        lab.guests(&[0, 1]);
        let at = lab.carry(NOTES, selection());
        lab.input([up(at)]);
        lab.wrote("shell", TYPED);
        lab.quiet();
    });
}
