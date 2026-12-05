use super::*;

fn pane_transcript(reads: &[&[u8]], pauses: usize, handoff: usize) -> (Vec<u8>, usize) {
    let target = InputTarget::Pane(Some(1));
    let mut at = Instant::now();
    let mut startup = StartupInput::new(at + Duration::from_secs(1));
    let mut replies = 0;
    for (i, bytes) in reads[..handoff].iter().enumerate() {
        if i > 0 && pauses & (1 << (i - 1)) != 0 {
            at += Duration::from_millis(65);
        }
        startup.push(bytes, at, |frame| {
            let negotiated = frame.starts_with(b"\x1b[?") || frame.starts_with(b"\x1b]11;");
            replies += usize::from(negotiated);
            negotiated
        });
    }
    let (mut parser, mut out) = startup.into_reader(1, target);
    for (i, bytes) in reads.iter().enumerate().skip(handoff) {
        if i > 0 && pauses & (1 << (i - 1)) != 0 {
            at += Duration::from_millis(65);
        }
        parser.expire(at, &mut out);
        parser.push_at(bytes, at, target, |_| false, &mut out);
    }
    parser.expire(at + FRAME_IDLE, &mut out);
    // Model the check's raw legacy pane with bracketed paste off.
    let mut pane = Vec::new();
    for ev in out {
        assert_eq!((ev.workspace, ev.target), (1, target));
        match ev.input {
            Input::Key(k, _) => {
                if k.modifiers == KeyModifiers::ALT {
                    pane.push(0x1b);
                } else {
                    assert_eq!(k.modifiers, KeyModifiers::NONE);
                }
                match k.code {
                    KeyCode::Char(c) => pane.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                    KeyCode::Esc => pane.push(0x1b),
                    _ => panic!("unexpected pane key: {k:?}"),
                }
            }
            Input::Event(Event::Paste(text)) => pane.extend_from_slice(text.as_bytes()),
            Input::Osc(_) | Input::Attributes => replies += 1,
            input => panic!("unexpected input: {input:?}"),
        }
    }
    (pane, replies)
}

#[test]
fn every_read_partition_delivers_the_same_pane_bytes_across_the_handoff() {
    for (name, bytes, pane, replies) in [
        ("Alt+[ then x", b"\x1b[x".as_slice(), None, 0),
        ("bracketed paste", b"\x1b[200~PAYLOAD\x1b[201~", Some(b"PAYLOAD".as_slice()), 0),
        ("OSC 52", b"\x1b]52;c;YQ==\x07", Some(b"".as_slice()), 1),
        ("OSC 11", b"\x1b]11;rgb:25/29/32\x1b\\", Some(b"".as_slice()), 1),
        ("device attributes", b"\x1b[?1;2c", Some(b"".as_slice()), 1),
    ] {
        for first in 1..bytes.len() {
            for second in first + 1..=bytes.len() {
                let mut reads = vec![&bytes[..first], &bytes[first..second]];
                if second < bytes.len() {
                    reads.push(&bytes[second..]);
                }
                for pauses in 0..1 << (reads.len() - 1) {
                    let baseline = pane_transcript(&reads, pauses, 0);
                    assert_eq!(baseline.1, replies, "{name}, cuts {first}/{second}, pauses {pauses:b}");
                    if let Some(pane) = pane {
                        assert_eq!(baseline.0, pane, "{name}, cuts {first}/{second}, pauses {pauses:b}");
                    }
                    for handoff in 1..=reads.len() {
                        assert_eq!(
                            pane_transcript(&reads, pauses, handoff),
                            baseline,
                            "{name}, cuts {first}/{second}, pauses {pauses:b}, handoff {handoff}"
                        );
                    }
                }
            }
        }
    }
    assert_eq!(pane_transcript(&[b"\x1b[", b"x"], 1, 0).0, b"\x1b[x");
    assert_eq!(pane_transcript(&[b"\x1b[", b"x"], 0, 0).0, b"");
}

#[test]
fn disproved_frame_preserves_the_original_key_pause() {
    let reads = [b"\x1b[".as_slice(), b"2", b"x"];
    for handoff in 0..reads.len() {
        assert_eq!(pane_transcript(&reads, 1, handoff), (b"\x1b[2x".to_vec(), 0));
    }
}

#[test]
fn handoff_keeps_the_original_idle_deadline() {
    let at = Instant::now();
    let mut startup = StartupInput::new(at + Duration::from_secs(1));
    startup.push(b"\x1b[", at, |_| false);
    let (mut parser, mut events) = startup.into_reader(1, InputTarget::default());
    assert!(events.is_empty());
    assert_eq!(parser.poll_timeout(at + Duration::from_millis(65)), 85);
    parser.expire(at + FRAME_IDLE, &mut events);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].input, key(KeyCode::Char('['), KeyModifiers::ALT));
    assert_eq!(parser.poll_timeout(at + FRAME_IDLE), -1);
    let steady = at + Duration::from_secs(2);
    parser.push_at(b"\x1b", steady, InputTarget::default(), |_| false, &mut events);
    assert_eq!(parser.poll_timeout(steady), LONE_ESC_TIMEOUT.as_millis() as libc::c_int);
}
