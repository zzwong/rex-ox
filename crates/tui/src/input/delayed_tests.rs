use super::*;

fn delayed(chunks: &[&[u8]], gap: Duration, poll_between: bool) -> Vec<Input> {
    let start = Instant::now();
    let mut at = start + Duration::from_secs(2);
    let (mut parser, mut out) =
        StartupInput::new(start + Duration::from_secs(1)).into_reader(1, InputTarget::default());
    for bytes in chunks {
        if poll_between {
            parser.expire(at, &mut out);
        }
        parser.push_at(bytes, at, InputTarget::Pane(Some(1)), |_| false, &mut out);
        at += gap;
    }
    parser.expire(at + FRAME_IDLE, &mut out);
    out.into_iter().map(|ev| ev.input).collect()
}

#[test]
fn after_startup_every_delayed_marker_split_keeps_the_payload_together() {
    let body = b"aYb\rc";
    let gap = Duration::from_millis(75);
    for poll in [false, true] {
        for first in 1..=PASTE_START.len() {
            for last in 1..=PASTE_END.len() {
                let middle = [&PASTE_START[first..], body, &PASTE_END[..last]].concat();
                let tail = [&PASTE_END[last..], b"z"].concat();
                let mut expected = Vec::new();
                // A lone Escape is already a key at 10 ms. Its delayed
                // suffix can still protect the entire paste payload.
                if first == 1 {
                    expected.push(key(KeyCode::Esc, KeyModifiers::NONE));
                }
                expected.push(Input::Event(Event::Paste("aYb\rc".into())));
                expected.push(key(KeyCode::Char('z'), KeyModifiers::NONE));
                assert_eq!(
                    delayed(&[&PASTE_START[..first], &middle, &tail], gap, poll),
                    expected,
                    "start {first}, end {last}, poll {poll}"
                );
            }
        }
        let bytes = b"\x1b[200~aYb\rc\x1b[201~";
        let reads: Vec<_> = bytes.chunks(1).collect();
        assert_eq!(
            delayed(&reads, gap, poll),
            [key(KeyCode::Esc, KeyModifiers::NONE), Input::Event(Event::Paste("aYb\rc".into()))]
        );
        assert_eq!(
            delayed(&[b"\x1b[2", b"0", b"0", b"~aYb\rc\x1b[201~"], Duration::from_secs(5), poll),
            [Input::Event(Event::Paste("aYb\rc".into()))]
        );
    }
}

#[test]
fn possible_paste_does_not_swallow_unrelated_keys() {
    let gap = Duration::from_millis(75);
    for poll in [false, true] {
        let plain = |c| key(KeyCode::Char(c), KeyModifiers::NONE);
        let esc = key(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(delayed(&[b"\x1b["], gap, poll), [key(KeyCode::Char('['), KeyModifiers::ALT)]);
        assert!(delayed(&[b"\x1b[", b"2"], gap, poll).is_empty());
        assert_eq!(
            delayed(&[b"\x1b[", b"2", b"x"], gap, poll),
            [key(KeyCode::Char('['), KeyModifiers::ALT), plain('2'), plain('x')]
        );
        assert_eq!(delayed(&[b"\x1b", b"[20", b"x"], gap, poll), [esc, plain('['), plain('2'), plain('0'), plain('x')]);
        assert_eq!(delayed(&[b"\x1b[20", b"x"], Duration::from_secs(5), poll), [plain('x')]);
        assert_eq!(
            delayed(&[b"\x1b", b"[200~"], Duration::from_secs(5), poll),
            [key(KeyCode::Esc, KeyModifiers::NONE), plain('['), plain('2'), plain('0'), plain('0'), plain('~')]
        );
    }
}

#[test]
fn slow_utf8_keeps_the_scalar_and_recovers_at_an_invalid_continuation() {
    let gap = Duration::from_secs(5);
    for poll in [false, true] {
        for text in ["é", "你", "😀"] {
            let bytes = format!("a{text}Z");
            let reads: Vec<_> = bytes.as_bytes().chunks(1).collect();
            let expected: Vec<_> = bytes.chars().map(|c| key(KeyCode::Char(c), KeyModifiers::NONE)).collect();
            assert_eq!(delayed(&reads, gap, poll), expected);
        }
        assert_eq!(
            delayed(&[b"\x1b]\xe4", b"\xbd\xa0Z"], Duration::from_millis(75), poll),
            [
                key(KeyCode::Char(']'), KeyModifiers::ALT),
                key(KeyCode::Char('你'), KeyModifiers::NONE),
                key(KeyCode::Char('Z'), KeyModifiers::NONE),
            ]
        );
        assert_eq!(delayed(&[b"\x1b\xc3", b"\xa9"], gap, poll), [key(KeyCode::Char('é'), KeyModifiers::ALT)]);
        assert_eq!(
            delayed(&[b"\xe4", b"\xbd", b"x\xff\xc0\xf4\x90", b"y"], gap, poll),
            [key(KeyCode::Char('x'), KeyModifiers::NONE), key(KeyCode::Char('y'), KeyModifiers::NONE)]
        );
    }
}

#[test]
fn a_delayed_numeric_marker_stays_discarded_across_workspaces() {
    let mut parser = Parser::default();
    let mut out = Vec::new();
    let target = InputTarget::Pane(Some(1));
    let mut at = Instant::now();
    parser.push_at(b"\x1b[2", at, target, |_| false, &mut out);
    parser.set_workspace(1);
    for chunk in [b"0".as_slice(), b"0", b"~a\rb\x1b[201~x"] {
        at += Duration::from_secs(5);
        parser.expire(at, &mut out);
        parser.push_at(chunk, at, target, |_| false, &mut out);
    }
    assert_eq!(out, [Received { input: key(KeyCode::Char('x'), KeyModifiers::NONE), workspace: 1, target }]);
}

#[test]
fn a_digit_after_a_short_pause_protects_paste_across_a_long_pause() {
    let target = InputTarget::Pane(Some(1));
    let frame = b"\x1b[200~aYb\rc\x1b[201~";
    for first in [1, 2] {
        for second in 3..PASTE_START.len() {
            for poll in [false, true] {
                let mut at = Instant::now();
                let mut parser = Parser::default();
                let mut out = Vec::new();
                parser.push_at(&frame[..first], at, target, |_| false, &mut out);
                if poll {
                    parser.expire(at + LONE_ESC_TIMEOUT, &mut out);
                }
                at += Duration::from_millis(75);
                parser.push_at(&frame[first..second], at, target, |_| false, &mut out);
                if first == 1 {
                    assert_eq!(out, [Received { input: key(KeyCode::Esc, KeyModifiers::NONE), workspace: 0, target }]);
                    out.clear();
                }
                at += Duration::from_secs(5);
                if poll {
                    parser.expire(at, &mut out);
                }
                assert!(out.is_empty(), "first {first}, second {second}, poll {poll}");
                parser.push_at(&frame[second..], at, target, |_| false, &mut out);
                assert_eq!(
                    out,
                    [Received { input: Input::Event(Event::Paste("aYb\rc".into())), workspace: 0, target }]
                );
            }
        }
    }
}

#[test]
fn partial_keys_keep_the_generation_of_the_first_byte() {
    let target = InputTarget::Pane(Some(1));
    for frame in [b"\x1b[97;1:3u".as_slice(), b"\x1b[A", b"\x1b[<0;3;1m", "文".as_bytes()] {
        let mut whole = Vec::new();
        Parser::default().push(frame, target, &mut whole);
        assert_eq!(whole.len(), 1);
        whole.push(Received { input: key(KeyCode::Char('z'), KeyModifiers::NONE), workspace: 1, target });
        for cut in 1..frame.len() {
            let mut parser = Parser::default();
            let mut out = Vec::new();
            parser.push(&frame[..cut], target, &mut out);
            parser.set_workspace(1);
            parser.push(&[&frame[cut..], b"z"].concat(), target, &mut out);
            assert_eq!(out, whole, "frame {frame:?}, cut {cut}");
        }
    }
}
