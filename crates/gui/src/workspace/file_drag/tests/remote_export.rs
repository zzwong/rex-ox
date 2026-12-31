use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

use rex_core::fs_transfer::tar::{END, Kind, Member, header};
use tokio_tungstenite::tungstenite::{
    handshake::server::{Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use super::*;
use crate::{palette::Mode, workspace::file_transfer::Page};

fn remote(name: &str, test: impl FnOnce(&mut Lab<'_>)) {
    with_route(&format!("remote_export::{name}"), API_REVISION, false, true, |lab| {
        lab.app.set_file_drag_result(lab.window.into(), true);
        lab.set(0, "creator_name", json!("com.superlogical.fs"));
        test(lab);
    });
}

fn answer(directory: bool) -> Value {
    let mut item = if directory {
        json!({"kind":"directory", "name":"fixtures", "path":"/lab/Field notes/fixtures"})
    } else {
        file("notes.md")
    };
    item["ref"] = json!("drag:fixture");
    json!({"items":[item]})
}

fn stage_dirs() -> Vec<PathBuf> {
    fs::read_dir(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().as_encoded_bytes().starts_with(b".rex-download-v1-"))
        .map(|e| e.path())
        .collect()
}

fn ask(lab: &mut Lab<'_>, directory: bool) {
    let line = if directory { 1 } else { NOTES };
    lab.carry(line, answer(directory));
    assert!(lab.next().is_none());
    lab.outside();
    lab.input([up(point(px(-10.), px(40.)))]);
    lab.settle();
    lab.ws(|ws, _| {
        let Some(Mode::Transfer(page @ Page::Confirm(_))) = ws.palette.as_ref().map(|p| &p.mode) else {
            panic!("expected confirmation");
        };
        let (rows, prompt) = page.rows();
        assert!(prompt.contains("temporary copy"));
        assert_eq!(rows.len(), 2);
        assert!(!format!("{page:?}").contains("drag:fixture"));
    });
    assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
    // Opening any palette refreshes the session list, but must not open a data stream.
    while let Some(request) = lab.next() {
        assert_eq!(request["method"], "session.list", "{request}");
        lab.reply(&request, json!({"sessions":[{"session_id":"fixture","label":"Lab Alpha"}]}));
    }
    assert!(stage_dirs().is_empty());
}

fn start(lab: &mut Lab<'_>, directory: bool) -> Value {
    ask(lab, directory);
    lab.key("down");
    lab.key("enter");
    let request = lab.request();
    assert_eq!(request["method"], "data.connect");
    assert_eq!(request["payload"]["data_ref_id"], "drag:fixture");
    assert_eq!(request["payload"]["block_id"], "files");
    assert_eq!(stage_dirs().len(), 1);
    request
}

fn deliver(lab: &mut Lab<'_>, directory: bool, complete: bool) {
    let request = start(lab, directory);
    lab.reply(&request, json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw"}));
    let listener = lab.listener.as_ref().unwrap();
    lab.rt.block_on(async {
        let (stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept()).await.unwrap().unwrap();
        #[allow(clippy::result_large_err)]
        let handshake = |req: &Request, mut resp: Response| {
            let protocol = &req.headers()["Sec-WebSocket-Protocol"];
            assert_eq!(protocol, "rex.data.bytes.v1");
            resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol.clone());
            Ok(resp)
        };
        let mut data = tokio_tungstenite::accept_hdr_async(stream, handshake).await.unwrap();
        assert_eq!(data.next().await.unwrap().unwrap(), Message::binary([&[1][..], &[7; 16]].concat()));
        let mut welcome = vec![0x81];
        welcome.extend([9; 16]);
        welcome.extend([0; 7]);
        welcome.extend(1u64.to_le_bytes());
        data.send(Message::binary(welcome)).await.unwrap();
        let entry = |path: &str, kind, size| header(&Member { path: path.into(), kind, size, mode: 0o777, mtime: 0 });
        let mut tar = Vec::new();
        if directory {
            tar.extend(entry("fixtures", Kind::Dir, 0));
        }
        tar.extend(entry(if directory { "fixtures/notes.md" } else { "notes.md" }, Kind::File, 1));
        tar.push(b'x');
        data.send(Message::binary(tar)).await.unwrap();
        if complete {
            data.send(Message::binary([&[0; 511][..], &END].concat())).await.unwrap();
            data.send(Message::binary(Vec::new())).await.unwrap();
            data.send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() }))).await.unwrap();
        }
    });
    for _ in 0..20 {
        lab.settle();
        if lab.ws(|ws, _| ws.file_transfer.ready_export.is_some()) || stage_dirs().is_empty() {
            break;
        }
    }
    assert_eq!(lab.ws(|ws, _| ws.file_transfer.ready_export.is_some()), complete);
    assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
}

#[::core::prelude::v1::test]
fn a_remote_file_needs_consent_and_a_fresh_drag() {
    remote("a_remote_file_needs_consent_and_a_fresh_drag", |lab| handoff(lab, false));
}

#[::core::prelude::v1::test]
fn a_remote_folder_preserves_the_tree_and_offers_a_directory() {
    remote("a_remote_folder_preserves_the_tree_and_offers_a_directory", |lab| handoff(lab, true));
}

fn handoff(lab: &mut Lab<'_>, directory: bool) {
    deliver(lab, directory, true);
    assert!(lab.ws(|ws, cx| ws.restart_blocked_by_transfer(cx)));
    let mut fresh = answer(directory);
    fresh["items"][0]["ref"] = json!("drag:fresh");
    let shell = lab.carry(if directory { 1 } else { NOTES }, fresh);
    lab.outside();
    lab.input([up(shell)]);
    lab.quiet();
    let offers = lab.app.file_drag_offers(lab.window.into());
    let [(path, kind)] = offers.as_slice() else { panic!("expected exactly one copy") };
    assert_eq!(*kind, directory);
    assert!(path.starts_with(&stage_dirs()[0]));
    let notes = if directory { path.join("notes.md") } else { path.clone() };
    assert_eq!(fs::metadata(&notes).unwrap().mode() & 0o777, 0o600);
    assert!(lab.ws(|ws, cx| ws.restart_blocked_by_transfer(cx)));
    assert!(!lab.ws(|ws, _| ws.file_transfer.dismiss_ended()), "the ready card must retire at handoff");
    let id = lab.ws(|_, cx| Workspace::test_copy_press(cx));
    lab.input([PlatformInput::FileDrop(FileDropEvent::CopyEnded { id: FileDropId::allocate() })]);
    lab.app.advance_clock(Duration::from_secs(301));
    assert_eq!(fs::read(&notes).unwrap(), b"x");
    lab.input([PlatformInput::FileDrop(FileDropEvent::CopyEnded { id })]);
    lab.app.advance_clock(Duration::from_secs(299));
    assert_eq!(fs::read(notes).unwrap(), b"x");
    lab.app.advance_clock(Duration::from_secs(1));
    lab.settle();
    assert!(stage_dirs().is_empty());
    assert!(!lab.ws(|ws, cx| ws.export_blocks_restart(cx)));
}

#[::core::prelude::v1::test]
fn a_changed_descendant_invalidates_the_prepared_folder_and_card() {
    remote("a_changed_descendant_invalidates_the_prepared_folder_and_card", |lab| {
        deliver(lab, true, true);
        fs::write(stage_dirs()[0].join("content/fixtures/notes.md"), b"y").unwrap();
        lab.carry(1, answer(true));
        lab.outside();
        lab.input([up(point(px(-10.), px(40.)))]);
        lab.quiet();
        assert!(lab.app.file_drag_offers(lab.window.into()).is_empty());
        assert!(!lab.ws(|ws, _| ws.file_transfer.dismiss_ended()));
        assert!(!lab.ws(|ws, cx| ws.export_blocks_restart(cx)));
    });
}

#[::core::prelude::v1::test]
fn cancel_is_the_default_and_a_changed_row_cannot_start_a_download() {
    remote("cancel_is_the_default_and_a_changed_row_cannot_start_a_download", |lab| {
        ask(lab, false);
        lab.key("enter");
        lab.quiet();
        ask(lab, false);
        lab.feed("files", "\x1b[3;5Hother.md");
        lab.key("down");
        lab.key("enter");
        lab.quiet();
        assert!(stage_dirs().is_empty());
    });
}

#[::core::prelude::v1::test]
fn a_replaced_browser_cancels_a_stalled_download() {
    remote("a_replaced_browser_cancels_a_stalled_download", |lab| {
        let _pending = start(lab, false);
        lab.reopen("files");
        lab.app.advance_clock(Duration::from_secs(1));
        lab.quiet();
        assert!(!lab.ws(|ws, _| ws.test_transfer_running()));
        assert!(stage_dirs().is_empty());
    });
}

#[::core::prelude::v1::test]
fn cancellation_or_interruption_disposes_of_partial_copies() {
    remote("cancellation_or_interruption_disposes_of_partial_copies", |lab| {
        let late = start(lab, false);
        lab.ws(|ws, cx| ws.stop_transfer(false, cx));
        lab.reply(&late, json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw"}));
        lab.quiet();
        assert!(stage_dirs().is_empty());
        deliver(lab, true, false);
        assert!(stage_dirs().is_empty());
        lab.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_prepared_copy_expires_without_a_handoff() {
    remote("a_prepared_copy_expires_without_a_handoff", |lab| {
        deliver(lab, false, true);
        lab.app.advance_clock(Duration::from_secs(120));
        lab.settle();
        assert!(stage_dirs().is_empty());
        ask(lab, false);
        lab.key("escape");
        lab.quiet();
    });
}
