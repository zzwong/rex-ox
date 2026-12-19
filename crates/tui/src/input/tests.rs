use super::*;
use crate::property::{SplitMix64, check, seeds};

fn read_stamped(painted: &PaintedConnection, buf: &mut [u8]) -> (usize, u64, InputTarget) {
    let (n, workspace, target, _) = painted.read_ready(buf).unwrap();
    (n, workspace, target)
}

fn parse(chunks: &[&[u8]]) -> Vec<Input> {
    let mut parser = Parser::default();
    let mut out = Vec::new();
    for chunk in chunks {
        parser.push(chunk, InputTarget::Pane(None), &mut out);
    }
    parser.flush(&mut out);
    out.into_iter().map(|received| received.input).collect()
}

fn keys(chunks: &[&[u8]]) -> Vec<(KeyCode, KeyModifiers, KeyInfo)> {
    parse(chunks)
        .into_iter()
        .filter_map(|i| match i {
            Input::Key(k, info) => Some((k.code, k.modifiers, KeyInfo { kitty_code: None, ..info })),
            _ => None,
        })
        .collect()
}

fn plain(code: KeyCode, mods: KeyModifiers) -> (KeyCode, KeyModifiers, KeyInfo) {
    (code, mods, KeyInfo::default())
}

#[test]
fn legacy_keys() {
    let ctrl = KeyModifiers::CONTROL;
    assert_eq!(
        keys(&[b"a\r\x7f\x03\x1d\x1bx\xc3\xa9\x1b[A\x1b[1;5C\x1bOP\x1b[3~\x1b[5;5~\x1b[15;2~\x1b[Z"]),
        vec![
            plain(KeyCode::Char('a'), KeyModifiers::NONE),
            plain(KeyCode::Enter, KeyModifiers::NONE),
            plain(KeyCode::Backspace, KeyModifiers::NONE),
            plain(KeyCode::Char('c'), ctrl),
            plain(KeyCode::Char(']'), ctrl),
            plain(KeyCode::Char('x'), KeyModifiers::ALT),
            plain(KeyCode::Char('é'), KeyModifiers::NONE),
            plain(KeyCode::Up, KeyModifiers::NONE),
            plain(KeyCode::Right, ctrl),
            plain(KeyCode::F(1), KeyModifiers::NONE),
            plain(KeyCode::Delete, KeyModifiers::NONE),
            plain(KeyCode::PageUp, ctrl),
            plain(KeyCode::F(5), KeyModifiers::SHIFT),
            plain(KeyCode::BackTab, KeyModifiers::SHIFT),
        ]
    );
}

#[test]
fn only_legacy_modified_f3_overlaps_a_cursor_position_report() {
    let f3 = |mods| functional_key(KeyCode::F(3), mods, KeyEventKind::Press);
    assert_eq!(
        parse(&[b"\x1bOR\x1b[1;2R\x1b[1;", b"5R\x1b[13;5~"]),
        [f3(KeyModifiers::NONE), f3(KeyModifiers::SHIFT), f3(KeyModifiers::CONTROL), f3(KeyModifiers::CONTROL)]
    );
    assert!(parse(&[b"\x1b[24;80R\x1b[2;5R\x1b[?1;5R\x1b[1;1R\x1b[1;9R\x1b[1;5;1R\x1b[1;5:2R\x1b[R"]).is_empty());
    for modifier in 2..=8 {
        let legacy = format!("\x1b[1;{modifier}R");
        let kitty = format!("\x1b[13;{modifier}~");
        assert_eq!(parse_expecting(&[legacy.as_bytes()], true), parse(&[kitty.as_bytes()]));
    }
}

#[test]
fn a_pending_cursor_query_can_intercept_the_ambiguous_reply_once() {
    let mut pending = true;
    let mut parser = Parser::default();
    let mut out = Vec::new();
    for bytes in [b"\x1b[1;".as_slice(), b"5R\x1b[1;5R"] {
        parser.push_with(
            bytes,
            InputTarget::default(),
            |frame| frame == b"\x1b[1;5R" && std::mem::take(&mut pending),
            &mut out,
        );
    }
    assert!(!pending);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].input, functional_key(KeyCode::F(3), KeyModifiers::CONTROL, KeyEventKind::Press));
}

#[test]
fn modify_other_keys_matches_kitty() {
    for code in [13, 9, 97, 233, 27, 127] {
        for mods in [1, 2, 5, 6, 8, 64] {
            let legacy = format!("\x1b[27;{mods};{code}~");
            let kitty = format!("\x1b[{code};{mods}u");
            let expected = keys(&[kitty.as_bytes()]);
            assert_eq!(expected.len(), 1);
            assert_eq!(keys(&[legacy.as_bytes()]), expected, "{legacy:?}");
        }
    }
    assert!(keys(&[b"\x1b[27;6~\x1b[27;6;1114112~\x1b[27;6;55296~"]).is_empty());
    assert_eq!(keys(&[b"\x1b[27;6;", b"13~"]), keys(&[b"\x1b[13;6u"]));
}

#[test]
fn sequences_split_across_reads_and_a_lone_escape() {
    assert_eq!(
        keys(&[b"\x1b[", b"1;5", b"D\xc3", b"\xa9\x1b"]),
        vec![
            plain(KeyCode::Left, KeyModifiers::CONTROL),
            plain(KeyCode::Char('é'), KeyModifiers::NONE),
            plain(KeyCode::Esc, KeyModifiers::NONE),
        ]
    );
}

#[test]
fn unread_terminal_bytes_cannot_acquire_the_next_paints_connection() {
    use std::{io::Write, os::fd::OwnedFd};

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    painted.publish(0, InputTarget::Pane(Some(1))).unwrap();
    writer.write_all(b"\x1dc\x1d").unwrap();
    painted.clear();
    painted.publish(0, InputTarget::Pane(Some(2))).unwrap();
    writer.write_all(b"%\x1dc").unwrap();
    drop(writer);

    let mut parser = Parser::default();
    let mut keys = Vec::new();
    let mut buf = [0; 2];
    while keys.len() < 6 {
        let (n, _, stamp) = read_stamped(&painted, &mut buf);
        assert!(n > 0);
        parser.push(&buf[..n], stamp, &mut keys);
        painted.publish(0, InputTarget::Pane(Some(2))).unwrap();
    }
    assert_eq!(
        keys.iter().map(|key| key.target.connection()).collect::<Vec<_>>(),
        [None, None, None, Some(2), Some(2), Some(2)]
    );
}

#[tokio::test]
async fn startup_bytes_precede_unread_input_and_keep_the_prepaint_stamp() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let mut typeahead = StartupInput::default();
    typeahead.push(b"a\xc3", Instant::now(), |_| false);
    let painted = PaintedConnection::with_startup_input(OwnedFd::from(reader).into(), 5, Some(2), typeahead).unwrap();
    writer.write_all(b"\xa9").unwrap();
    let layout = InputTarget::Layout { connection: 2, epoch: 1 };
    painted.publish(5, layout).unwrap();
    writer.write_all(b"b").unwrap();

    let mut events = Reader::spawn(painted).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let pane = InputTarget::Pane(Some(2));
        for (code, target) in [('a', pane), ('é', pane), ('b', layout)] {
            let event = events.recv().await.unwrap();
            assert_eq!(event.workspace, 5);
            assert_eq!(event.target, target);
            assert_eq!(event.input, key(KeyCode::Char(code), KeyModifiers::NONE));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn startup_resolves_pauses_without_splitting_a_reply_or_paste() {
    use std::os::fd::OwnedFd;

    let (reader, _writer) = io::pipe().unwrap();
    let start = Instant::now() - Duration::from_secs(1);
    let mut startup = StartupInput::new(start + Duration::from_secs(1));
    for (i, bytes) in
        [b"\x1b[".as_slice(), b"200", b"~paste\x1b[?1;2c\x1b[201", b"~\x1b[", b"x\x1b]52;c;", b"YQ==\x07\x1b", b"y"]
            .into_iter()
            .enumerate()
    {
        startup.push(bytes, start + Duration::from_millis(i as u64 * 65), |frame| frame.starts_with(b"\x1b[?"));
    }
    let pane = InputTarget::Pane(Some(2));
    let painted = PaintedConnection::with_startup_input(OwnedFd::from(reader).into(), 5, Some(2), startup).unwrap();
    let mut events = Reader::spawn(painted).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        for expected in [
            Input::Event(Event::Paste("paste\x1b[?1;2c".into())),
            key(KeyCode::Char('['), KeyModifiers::ALT),
            key(KeyCode::Char('x'), KeyModifiers::NONE),
            Input::Osc("52;c;YQ==".into()),
            key(KeyCode::Esc, KeyModifiers::NONE),
            key(KeyCode::Char('y'), KeyModifiers::NONE),
        ] {
            assert_eq!(events.recv().await.unwrap(), Received { input: expected, workspace: 5, target: pane });
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn frames_completed_on_the_pty_survive_the_handoff() {
    use std::os::fd::OwnedFd;

    for (prefix, suffix, expected) in [
        (b"\x1b[".as_slice(), b"200~data\x1b[201~".as_slice(), Input::Event(Event::Paste("data".into()))),
        (b"\x1b]52;c;", b"YQ==\x07", Input::Osc("52;c;YQ==".into())),
    ] {
        let (reader, mut writer) = io::pipe().unwrap();
        let mut startup = StartupInput::new(Instant::now() + FRAME_IDLE);
        startup.push(prefix, Instant::now() - Duration::from_millis(65), |_| false);
        writer.write_all(suffix).unwrap();
        let painted = PaintedConnection::with_startup_input(OwnedFd::from(reader).into(), 5, Some(2), startup).unwrap();
        let mut events = Reader::spawn(painted).unwrap();
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv()).await.unwrap().unwrap();
        assert_eq!(event.input, expected);
    }
}

#[test]
fn a_host_switch_fences_unread_input_even_when_both_connections_are_one() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    painted.publish(0, InputTarget::Pane(Some(1))).unwrap();
    writer.write_all(b"old").unwrap();
    painted.publish(1, InputTarget::Pane(Some(1))).unwrap();
    writer.write_all(b"new").unwrap();
    let mut bytes = [0; 3];
    assert_eq!(read_stamped(&painted, &mut bytes), (3, 0, InputTarget::Pane(None)));
    assert_eq!(&bytes, b"old");
    assert_eq!(read_stamped(&painted, &mut bytes), (3, 1, InputTarget::Pane(Some(1))));
    assert_eq!(&bytes, b"new");
}

#[test]
fn a_workspace_change_discards_paste_until_the_full_end_marker() {
    let target = InputTarget::Pane(Some(1));
    let frame = b"\x1b[200~old\rnew\x1b[201~";
    for cut in 1..frame.len() {
        let mut parser = Parser::default();
        let mut out = Vec::new();
        parser.push(&frame[..cut], target, &mut out);
        parser.set_workspace(1);
        parser.push(&frame[cut..], target, &mut out);
        parser.push(b"n", target, &mut out);
        assert_eq!(
            out,
            [Received { input: key(KeyCode::Char('n'), KeyModifiers::NONE), workspace: 1, target }],
            "cut {cut}"
        );
    }
}

#[test]
fn a_missing_end_marker_does_not_release_input_or_retain_the_payload() {
    let mut parser = Parser::default();
    let mut out = Vec::new();
    let target = InputTarget::Pane(Some(1));
    parser.push(b"\x1b[200~old", target, &mut out);
    parser.set_workspace(1);
    for _ in 0..=MAX_PASTE_BYTES / READ_BYTES {
        parser.push(&[b'x'; READ_BYTES], target, &mut out);
        assert!(parser.buf.is_empty());
        assert!(parser.paste.as_ref().unwrap().bytes.is_none());
    }
    parser.push(b"\x1d%\r\x1b[201", target, &mut out);
    parser.flush(&mut out);
    parser.set_workspace(2);
    parser.push(b"~", target, &mut out);
    assert!(out.is_empty());
    assert!(parser.paste.is_none());
}

#[tokio::test]
async fn a_repaint_fences_the_entire_raw_pty_backlog() {
    use std::os::fd::FromRawFd;

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes both descriptors on success. Null optional
    // arguments request the default terminal settings and no name.
    assert_eq!(
        unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) },
        0
    );
    // SAFETY: each descriptor is newly owned and wrapped once.
    let (mut writer, reader) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    let mut attrs = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr initializes attrs, and the slave stays open throughout.
    unsafe {
        assert_eq!(libc::tcgetattr(slave, attrs.as_mut_ptr()), 0);
        let mut attrs = attrs.assume_init();
        libc::cfmakeraw(&mut attrs);
        assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &attrs), 0);
    }
    let painted = PaintedConnection::with_input(reader).unwrap();
    painted.publish(0, InputTarget::Pane(Some(1))).unwrap();
    let mut backlog = vec![b'a'; 7000];
    backlog.extend(b"\x1dc");
    writer.write_all(&backlog).unwrap();
    painted.publish(0, InputTarget::Pane(Some(2))).unwrap();
    let mut keys = Reader::spawn(painted.clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while keys.rx.len() < QUEUE_EVENTS {
            tokio::task::yield_now().await;
        }
        painted.publish(0, InputTarget::Pane(Some(3))).unwrap();
        for byte in backlog {
            let key = keys.recv().await.unwrap();
            assert_eq!(key.target.connection(), None);
            let code = if byte == 0x1d { ']' } else { byte as char };
            assert!(matches!(key.input, Input::Key(k, _) if k.code == KeyCode::Char(code)));
        }
        writer.write_all(b"\x1d%").unwrap();
        for _ in 0..2 {
            assert_eq!(keys.recv().await.unwrap().target.connection(), Some(3));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_parsed_focus_loss_fences_clipboard_copies_while_the_queue_is_full() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    let mut burst = vec![b'a'; QUEUE_EVENTS + 1];
    burst.extend(b"\x1b[O");
    writer.write_all(&burst).unwrap();
    let mut events = Reader::spawn(painted.clone()).unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        while events.rx.len() < QUEUE_EVENTS {
            tokio::task::yield_now().await;
        }
        assert_eq!(painted.clipboard_focus(), None);
        for _ in 0..=QUEUE_EVENTS {
            assert_eq!(events.recv().await.unwrap().input, key(KeyCode::Char('a'), KeyModifiers::NONE));
        }
        assert_eq!(events.recv().await.unwrap().input, Input::Event(Event::FocusLost));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_reader_can_stop_with_a_full_queue() {
    use std::os::fd::OwnedFd;

    let (input, mut host) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(input).into()).unwrap();
    host.write_all(&[b'a'; QUEUE_EVENTS + 1]).unwrap();
    let reader = Reader::spawn(painted).unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        while reader.rx.len() < QUEUE_EVENTS {
            tokio::task::yield_now().await;
        }
        let (stopped, joined) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            drop(reader);
            let _ = stopped.send(());
        });
        joined.await.unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn unread_question_bytes_cannot_become_pane_input_after_repaint() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    painted.publish(0, InputTarget::ScriptQuestion(1)).unwrap();
    writer.write_all(b"q").unwrap();
    painted.publish(0, InputTarget::Pane(Some(1))).unwrap();
    writer.write_all(b"p").unwrap();

    let mut buf = [0; 1];
    assert_eq!(read_stamped(&painted, &mut buf), (1, 0, InputTarget::Discard));
    assert_eq!(buf, *b"q");
    assert_eq!(read_stamped(&painted, &mut buf), (1, 0, InputTarget::Pane(Some(1))));
    assert_eq!(buf, *b"p");
}

#[test]
fn unread_picker_bytes_keep_their_row_stamp_across_repaint() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    let before = InputTarget::Ports { connection: 1, picker: 1, rows: 1 };
    let after = InputTarget::Ports { connection: 1, picker: 1, rows: 2 };
    painted.publish(0, before).unwrap();
    writer.write_all(b"q\r").unwrap();
    painted.publish(0, after).unwrap();

    let mut buf = [0; 2];
    assert_eq!(read_stamped(&painted, &mut buf), (2, 0, before));
    assert_eq!(buf, *b"q\r");
}

#[test]
fn a_paste_crossing_the_question_boundary_is_discarded() {
    let mut parser = Parser::default();
    let mut out = Vec::new();
    parser.push(b"\x1b[200~fixture", InputTarget::ScriptQuestion(1), &mut out);
    parser.push(b"\x1b[201~p", InputTarget::Pane(Some(1)), &mut out);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].target, InputTarget::Discard);
    assert_eq!(out[1].target, InputTarget::Pane(Some(1)));
}

#[test]
fn a_key_with_bytes_from_two_connections_has_no_stamp() {
    let mut parser = Parser::default();
    let mut out = Vec::new();
    parser.push(b"\x1b[99;", InputTarget::Pane(Some(1)), &mut out);
    parser.push(b"1uc", InputTarget::Pane(Some(2)), &mut out);
    assert_eq!(out.len(), 2);
    for received in &out {
        assert!(matches!(received.input, Input::Key(k, _) if k.code == KeyCode::Char('c')));
    }
    assert_eq!(out[0].target.connection(), None);
    assert_eq!(out[1].target.connection(), Some(2));
}

#[test]
fn repaint_does_not_assign_queued_keys_to_a_new_layout() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    let before = InputTarget::Layout { connection: 1, epoch: 7 };
    let after = InputTarget::Layout { connection: 1, epoch: 8 };
    painted.publish(0, before).unwrap();
    writer.write_all(b"\x1dH").unwrap();
    painted.publish(0, after).unwrap();
    writer.write_all(b"\x1dL").unwrap();

    let mut buf = [0; 2];
    assert_eq!(read_stamped(&painted, &mut buf), (2, 0, InputTarget::Pane(Some(1))));
    assert_eq!(buf, *b"\x1dH");
    assert_eq!(read_stamped(&painted, &mut buf), (2, 0, after));
    assert_eq!(buf, *b"\x1dL");
}

#[test]
fn unread_picker_bytes_keep_a_picker_stamp_when_the_prompt_is_drawn() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    let picker = InputTarget::SessionPicker { id: 7, paint: 3, connection: Some(1) };
    let prompt = InputTarget::NewSessionPrompt { picker: 7, connection: 1 };
    painted.publish(0, picker).unwrap();
    writer.write_all(b"a\r").unwrap();
    painted.publish(0, prompt).unwrap();
    writer.write_all(b"b\r").unwrap();

    let mut buf = [0; 2];
    assert_eq!(
        read_stamped(&painted, &mut buf),
        (2, 0, InputTarget::SessionPicker { id: 7, paint: 0, connection: None })
    );
    assert_eq!(buf, *b"a\r");
    assert_eq!(read_stamped(&painted, &mut buf), (2, 0, prompt));
    assert_eq!(buf, *b"b\r");
}

#[test]
fn a_new_review_fences_queued_and_partial_keys_on_the_same_connection() {
    use std::os::fd::OwnedFd;

    let (reader, mut writer) = io::pipe().unwrap();
    let painted = PaintedConnection::with_input(OwnedFd::from(reader).into()).unwrap();
    let pane = InputTarget::Pane(Some(1));
    let review = InputTarget::OpenReview { connection: 1, offer: 2 };
    painted.publish(0, pane).unwrap();
    writer.write_all(b"c").unwrap();
    painted.publish(0, review).unwrap();
    writer.write_all(b"c").unwrap();
    let mut buf = [0];
    assert_eq!(read_stamped(&painted, &mut buf), (1, 0, InputTarget::default()));
    assert_eq!(read_stamped(&painted, &mut buf), (1, 0, review));

    // Closing the review must leave a queued workspace shortcut usable.
    writer.write_all(b"\x1dc").unwrap();
    painted.publish(0, pane).unwrap();
    let mut shortcut = [0; 2];
    assert_eq!(read_stamped(&painted, &mut shortcut), (2, 0, pane));
    assert_eq!(&shortcut, b"\x1dc");

    let mut parser = Parser::default();
    let mut keys = Vec::new();
    parser.push(b"\x1b[99;", pane, &mut keys);
    parser.push(b"1uc", review, &mut keys);
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0].target, pane);
    assert_eq!(keys[1].target, review);
}

#[test]
fn kitty_keys_carry_the_physical_key() {
    let info = |physical, unshifted, text: &str| KeyInfo {
        physical: Some(physical),
        unshifted: Some(unshifted),
        text: (!text.is_empty()).then(|| text.to_owned()),
        kitty_code: None,
    };
    assert_eq!(
        keys(&[b"\x1b[122::121;;122u\x1b[252:220:91;2;220u\x1b[99;5u\x1b[27u\x1b[13u\x1b[57441;2u\x1b[57400;;49u"]),
        vec![
            // z on a German keyboard, on the key where US has y.
            (KeyCode::Char('z'), KeyModifiers::NONE, info('y', 'z', "z")),
            (KeyCode::Char('Ü'), KeyModifiers::SHIFT, info('[', 'ü', "Ü")),
            (KeyCode::Char('c'), KeyModifiers::CONTROL, info('c', 'c', "")),
            plain(KeyCode::Esc, KeyModifiers::NONE),
            plain(KeyCode::Enter, KeyModifiers::NONE),
            // Shift alone is skipped; keypad 1 types 1.
            (KeyCode::Char('1'), KeyModifiers::NONE, KeyInfo { text: Some("1".into()), ..KeyInfo::default() }),
        ]
    );
}

#[test]
fn copy_mode_symbols_are_typed_characters_not_physical_keys() {
    for (base, shifted) in [('4', '$'), ('6', '^'), ('[', '{'), (']', '}'), ('/', '?'), (';', ':'), ('w', 'W')] {
        let legacy = keys(&[shifted.to_string().as_bytes()]);
        assert_eq!(legacy[0].0, KeyCode::Char(shifted));
        assert_eq!(legacy[0].1, KeyModifiers::NONE);
        for text in [String::new(), format!(";{}", shifted as u32)] {
            let kitty = format!("\x1b[{}:{};2{text}u", base as u32, shifted as u32);
            let parsed = keys(&[kitty.as_bytes()]);
            assert_eq!(parsed[0].0, KeyCode::Char(shifted));
            assert_eq!(parsed[0].1, KeyModifiers::SHIFT);
            assert_eq!(parsed[0].2.physical, Some(base));
        }
    }
    let leader = keys(&[b"\x1b[32;6u"]);
    assert_eq!(leader[0].0, KeyCode::Char(' '));
    assert_eq!(leader[0].1, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
    assert_eq!(keys(&[b"\0"])[0].1, KeyModifiers::CONTROL);
}

#[test]
fn mouse_paste_focus_and_replies() {
    let out = parse(&[
        b"\x1b[<0;3;4M\x1b[<32;5;4M\x1b[<0;5;4m\x1b[<65;1;1M\x1b[<35;2;2M",
        b"\x1b[200~pasted \x1b[A text\x1b[201~\x1b[I",
        b"\x1b]11;rgb:1a1a/1b1b/2626\x1b\\\x1b]4;1;rgb:f7/76/8e\x07\x1b[?62;22c\x1b[?997;2n\x1b[?1u\x1bP>|kitty\x1b\\x",
    ]);
    let mouse = |kind, column, row| Event::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
    let mut it = out.into_iter();
    let mut next_event = || match it.next() {
        Some(Input::Event(e)) => format!("{e:?}"),
        Some(Input::PasteTooLarge) => "paste too large".into(),
        Some(Input::Osc(s)) => format!("osc {s}"),
        Some(Input::Attributes) => "attributes".into(),
        Some(Input::SchemeChanged) => "scheme".into(),
        Some(Input::Key(k, _)) => format!("key {:?}", k.code),
        None => "end".into(),
    };
    let expect = [
        format!("{:?}", mouse(MouseEventKind::Down(MouseButton::Left), 2, 3)),
        format!("{:?}", mouse(MouseEventKind::Drag(MouseButton::Left), 4, 3)),
        format!("{:?}", mouse(MouseEventKind::Up(MouseButton::Left), 4, 3)),
        format!("{:?}", mouse(MouseEventKind::ScrollDown, 0, 0)),
        format!("{:?}", mouse(MouseEventKind::Moved, 1, 1)),
        format!("{:?}", Event::Paste("pasted \x1b[A text".into())),
        format!("{:?}", Event::FocusGained),
        "osc 11;rgb:1a1a/1b1b/2626".into(),
        "osc 4;1;rgb:f7/76/8e".into(),
        "attributes".into(),
        "scheme".into(),
        "key Char('x')".into(),
        "end".into(),
    ];
    for want in expect {
        assert_eq!(next_event(), want);
    }
}

fn parse_expecting(chunks: &[&[u8]], expecting: bool) -> Vec<Input> {
    let mut p = Parser { expecting, ..Parser::default() };
    let mut out = Vec::new();
    for c in chunks {
        p.push(c, InputTarget::Pane(None), &mut out);
        p.flush(&mut out);
    }
    out.into_iter().map(|received| received.input).collect()
}

fn describe(inputs: Vec<Input>) -> Vec<String> {
    inputs
        .into_iter()
        .map(|i| match i {
            Input::Key(k, _) => format!("{:?} {:?}", k.code, k.modifiers),
            Input::PasteTooLarge => "paste too large".into(),
            Input::Osc(s) => format!("osc {s}"),
            Input::Event(e) => format!("{e:?}"),
            Input::Attributes => "attributes".into(),
            Input::SchemeChanged => "scheme".into(),
        })
        .collect()
}

#[test]
fn alt_with_a_string_introducer_is_a_key_unless_a_reply_is_due() {
    // alt+_ then a, in a terminal without the kitty protocol.
    assert_eq!(
        describe(parse_expecting(&[b"\x1b_a"], false)),
        ["Char('_') KeyModifiers(ALT)", "Char('a') KeyModifiers(0x0)"]
    );
    assert_eq!(describe(parse_expecting(&[b"\x1b["], false)), ["Char('[') KeyModifiers(ALT)"]);
    // A reply split by a pause, while one is due, still arrives whole.
    assert_eq!(
        describe(parse_expecting(&[b"\x1b]11;rgb:1a", b"1a/1b1b/2626\x1b\\"], true)),
        ["osc 11;rgb:1a1a/1b1b/2626"]
    );
    // A key sequence cut short is dropped rather than typed.
    assert!(parse_expecting(&[b"\x1b[1;5", b""], false).is_empty());
}

#[test]
fn kitty_text_names_the_character() {
    // Caps lock (mods bit 64) and a, then AltGr+q on a German keyboard.
    assert_eq!(
        keys(&[b"\x1b[97;65;65u\x1b[113;;64u"]).into_iter().map(|(c, _, _)| c).collect::<Vec<_>>(),
        [KeyCode::Char('A'), KeyCode::Char('@')]
    );
}

#[test]
fn console_function_keys_and_extra_mouse_buttons() {
    assert_eq!(describe(parse(&[b"\x1b[[A\x1b[[E"])), ["F(1) KeyModifiers(0x0)", "F(5) KeyModifiers(0x0)"]);
    assert!(parse(&[b"\x1b[<128;10;5M\x1b[<129;10;5M"]).is_empty());
}

#[test]
fn a_paste_split_across_reads() {
    let mut p = Parser::default();
    let mut out = Vec::new();
    for chunk in [&b"\x1b[200~one "[..], b"two\x1b[2", b"01~"] {
        p.push(chunk, InputTarget::Pane(Some(1)), &mut out);
    }
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].target.connection(), Some(1));
    assert!(matches!(&out[0].input, Input::Event(Event::Paste(s)) if s == "one two"));
}

#[test]
fn a_paste_at_the_limit_is_delivered_whole() {
    let mut text = "é".repeat(MAX_PASTE_BYTES / 2 - 2);
    text.push_str("\x1b[20");
    assert_eq!(text.len(), MAX_PASTE_BYTES);
    assert_eq!(
        parse(&[b"\x1b[200~", text.as_bytes(), b"\x1b[201", b"~x"]),
        [Input::Event(Event::Paste(text)), key(KeyCode::Char('x'), KeyModifiers::NONE)]
    );
}

#[test]
fn an_oversized_paste_drains_through_the_end_marker_even_across_a_pause_and_workspace_change() {
    let mut parser = Parser::default();
    let mut out = Vec::new();
    let target = InputTarget::Pane(Some(1));
    parser.push(b"\x1b[200~", target, &mut out);
    let body = [b'x'; READ_BYTES];
    for _ in 0..MAX_PASTE_BYTES / READ_BYTES {
        parser.push(&body, target, &mut out);
        assert!(parser.buf.is_empty());
    }
    assert!(out.is_empty());

    parser.push(b"x", target, &mut out);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].input, Input::PasteTooLarge);
    assert!(parser.paste.as_ref().unwrap().bytes.is_none());
    for _ in 0..MAX_PASTE_BYTES / READ_BYTES {
        parser.push(&body, target, &mut out);
        assert!(parser.buf.is_empty());
    }
    parser.push(b"\x1d%\x1b[201", target, &mut out);
    parser.flush(&mut out);
    assert_eq!(parser.buf, b"\x1b[201");
    parser.set_workspace(1);
    parser.push(b"~z", InputTarget::Pane(Some(2)), &mut out);
    assert_eq!(out.len(), 2);
    assert_eq!(
        out[1],
        Received {
            input: key(KeyCode::Char('z'), KeyModifiers::NONE),
            workspace: 1,
            target: InputTarget::Pane(Some(2))
        }
    );
    assert!(parser.paste.is_none());
}

#[test]
fn utf8_replacements_count_towards_the_paste_limit() {
    let malformed = vec![0xff; MAX_PASTE_BYTES / 3 + 1];
    assert_eq!(
        parse(&[b"\x1b[200~", &malformed, b"\x1b[201~x"]),
        [Input::PasteTooLarge, key(KeyCode::Char('x'), KeyModifiers::NONE)]
    );
    assert_eq!(parse(&[b"\x1b[200~\xff\x1b[201~"]), [Input::Event(Event::Paste("�".into()))]);
}

#[test]
fn control_limits_include_framing() {
    let body = "a".repeat(MAX_CONTROL_BYTES - 4);
    assert_eq!(
        parse(&[b"\x1b]", body.as_bytes(), b"\x1b", b"\\x"]),
        [Input::Osc(body.clone()), key(KeyCode::Char('x'), KeyModifiers::NONE)]
    );
    assert_eq!(parse(&[b"\x1b]", body.as_bytes(), b"a\x1b", b"\\x"]), [key(KeyCode::Char('x'), KeyModifiers::NONE)]);
}

#[test]
fn pauses_disambiguate_esc_and_drop_unterminated_replies() {
    let mut p = Parser::default();
    let mut out = Vec::new();
    let target = InputTarget::default();
    p.push(b"\x1b", target, &mut out);
    assert_eq!(p.escape_timeout(), Some(LONE_ESC_TIMEOUT));
    p.flush(&mut out);
    p.push(b"x", target, &mut out);
    p.expecting = true;
    p.push(b"\x1b]11;rgb:bad", target, &mut out);
    p.flush(&mut out);
    p.expecting = false;
    p.flush(&mut out);
    p.push(b"\x1b[", target, &mut out);
    p.push(&vec![b';'; MAX_CONTROL_BYTES], target, &mut out);
    p.flush(&mut out);
    p.push(b"y", target, &mut out);
    assert_eq!(
        out.into_iter().map(|r| r.input).collect::<Vec<_>>(),
        [
            key(KeyCode::Esc, KeyModifiers::NONE),
            key(KeyCode::Char('x'), KeyModifiers::NONE),
            key(KeyCode::Char('y'), KeyModifiers::NONE),
        ]
    );
    assert_eq!(parse(&[b"\x1b", b"x"]), [key(KeyCode::Char('x'), KeyModifiers::ALT)]);
}

#[test]
fn property_host_input_partitions() {
    for seed in seeds(32) {
        let mut rng = SplitMix64(seed);
        let large_osc = [b"\x1b]".as_slice(), &vec![b'o'; MAX_CONTROL_BYTES + rng.index(100)], b"\x1b\\z"].concat();
        let large_csi = [b"\x1b[".as_slice(), &vec![b';'; MAX_CONTROL_BYTES + rng.index(100)], b"ux"].concat();
        let key_char = |c| key(KeyCode::Char(c), KeyModifiers::NONE);
        let mut samples = [
            ("é日😀".as_bytes(), vec![key_char('é'), key_char('日'), key_char('😀')]),
            (
                b"\x1b[122::121;;122u".as_slice(),
                vec![Input::Key(
                    KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
                    KeyInfo {
                        kitty_code: Some(u32::from('y')),
                        physical: Some('y'),
                        unshifted: Some('z'),
                        text: Some("z".into()),
                    },
                )],
            ),
            (
                b"\x1bOP\r\x1bx",
                vec![
                    functional_key(KeyCode::F(1), KeyModifiers::NONE, KeyEventKind::Press),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                    key(KeyCode::Char('x'), KeyModifiers::ALT),
                ],
            ),
            (
                b"\x1b]11;rgb:aa/bb/cc\x1b\\\x1b]12;rgb:cc/bb/aa\x07\x1b[?62;22c",
                vec![Input::Osc("11;rgb:aa/bb/cc".into()), Input::Osc("12;rgb:cc/bb/aa".into()), Input::Attributes],
            ),
            (b"\x1b[200~\xc3\xa9\x1b[2\x1b[201~", vec![Input::Event(Event::Paste("é\x1b[2".into()))]),
            (
                b"\xe2\x82z\x1b[1;\x1b[A\x1b]broken\x1b[D",
                vec![
                    key_char('z'),
                    functional_key(KeyCode::Up, KeyModifiers::NONE, KeyEventKind::Press),
                    functional_key(KeyCode::Left, KeyModifiers::NONE, KeyEventKind::Press),
                ],
            ),
            (&large_osc, vec![key_char('z')]),
            (&large_csi, vec![key_char('x')]),
        ];
        rng.shuffle(&mut samples);
        let mut bytes = Vec::new();
        let mut expected = Vec::new();
        for (sample, events) in samples {
            bytes.extend(sample);
            expected.extend(events);
        }
        // A final unterminated reply is pending until the reply window expires.
        let incomplete = b"\x1bPpartial";
        bytes.extend(incomplete);
        let mut p = Parser { expecting: true, ..Parser::default() };
        let mut out = Vec::new();
        let mut cuts = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + 1 + rng.index(97)).min(bytes.len());
            cuts.push(end);
            p.push(&bytes[offset..end], InputTarget::default(), &mut out);
            assert!(p.buf.len() < MAX_CONTROL_BYTES, "seed {seed}, cuts {cuts:?}");
            assert_eq!(p.buf.len(), p.stamps.iter().map(|(n, _, _)| n).sum::<usize>(), "seed {seed}, cuts {cuts:?}");
            offset = end;
        }
        check("host input pending", seed, &cuts, incomplete.as_slice(), p.buf.as_slice());
        check("host input transcript", seed, &cuts, expected, out.into_iter().map(|r| r.input).collect());
    }
}
