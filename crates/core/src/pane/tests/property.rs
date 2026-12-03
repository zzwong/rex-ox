use super::*;
use crate::property::{SplitMix64, seeds};

fn partitions<'a>(bytes: &'a [u8], rng: &'a mut SplitMix64, max: usize) -> impl Iterator<Item = &'a [u8]> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let len = (1 + rng.index(max)).min(rest.len());
        let (chunk, tail) = rest.split_at(len);
        rest = tail;
        Some([(rng.index(4) == 0).then_some(&chunk[..0]), Some(chunk)])
    })
    .flatten()
    .flatten()
}

#[test]
fn property_snapshot_framing() {
    let t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 0 }).unwrap();
    let valid = snapshot::encode(&t).unwrap();
    let envelope_len = SnapshotRecords::ENVELOPE.len();
    for seed in seeds(32) {
        let mut rng = SplitMix64(seed);
        let mut envelope = valid.to_vec();
        let bad_at = rng.index(envelope_len);
        envelope[bad_at] ^= 1 + rng.index(255) as u8;

        let mut ready = SnapshotRecords::ENVELOPE.to_vec();
        ready.extend(SnapshotRecords::READY.to_le_bytes());
        ready.extend((1 + rng.index(1024) as u32).to_le_bytes());
        ready.extend([0; 4]);
        let ready_end = ready.len();
        let mut finish = valid.to_vec();
        let finish_length_at = finish.len() - 8;
        finish[finish_length_at..finish_length_at + 4].copy_from_slice(&(1 + rng.index(1024) as u32).to_le_bytes());

        let mut checksum = valid.to_vec();
        let crc_at = checksum.len() - 1 - rng.index(4);
        checksum[crc_at] ^= 1 + rng.index(255) as u8;
        let early_finish = [&valid[..envelope_len], &valid[valid.len() - 10..]].concat();
        for (case, bytes, decisive_at, decode, why) in [
            ("bad envelope", envelope, bad_at + 1, 0, "magic or version"),
            ("nonempty READY", ready, ready_end, 0, "nonempty READY or FINISH"),
            ("nonempty FINISH", finish, valid.len(), 0, "nonempty READY or FINISH"),
            ("bad checksum", checksum, valid.len(), 1, "snapshot did not decode"),
            ("early FINISH", early_finish, envelope_len + 10, 1, "snapshot did not decode"),
        ] {
            let mut p = Pane::new(NONCE).unwrap();
            DECODE_ATTEMPTS.set(0);
            let mut arrived = 0;
            for chunk in partitions(&bytes, &mut rng, 23) {
                arrived += chunk.len();
                p.feed(chunk);
                let context = format!("snapshot seed {seed}, {case}, after {arrived} bytes");
                let invalid = arrived >= decisive_at;
                assert!(!p.ready(), "{context}");
                assert_eq!(DECODE_ATTEMPTS.get(), if invalid { decode } else { 0 }, "{context}");
                if invalid {
                    assert!(p.error.as_deref().is_some_and(|err| err.contains(why)), "{context}: {:?}", p.error);
                    assert_eq!(p.snapshot.capacity(), 0, "{context}");
                } else {
                    assert!(p.error.is_none(), "{context}: {:?}", p.error);
                }
            }
            let error = p.error.clone();
            p.feed(&valid);
            p.feed(b"live output");
            assert!(!p.ready(), "snapshot seed {seed}, {case}: recovered after rejection");
            assert_eq!(p.error, error, "snapshot seed {seed}, {case}");
            assert_eq!(DECODE_ATTEMPTS.get(), decode, "snapshot seed {seed}, {case}");
        }

        // A record with an incomplete payload must not decode, even when
        // later bytes look like FINISH. A truncated snapshot can still resume.
        let mut huge = valid.to_vec();
        huge[envelope_len + 2..envelope_len + 6].copy_from_slice(&((1 << 30) + rng.index(1024) as u32).to_le_bytes());
        let cut = rng.index(valid.len());
        for (case, bytes, rest) in [
            ("incomplete record containing FINISH", huge.as_slice(), None),
            ("truncation", &valid[..cut], Some(&valid[cut..])),
        ] {
            let mut p = Pane::new(NONCE).unwrap();
            DECODE_ATTEMPTS.set(0);
            for chunk in partitions(bytes, &mut rng, 19) {
                p.feed(chunk);
            }
            let context = format!("snapshot seed {seed}, {case}, {} bytes", bytes.len());
            assert!(!p.ready() && p.error.is_none(), "{context}: {:?}", p.error);
            assert_eq!(p.snapshot, bytes, "{context}");
            assert_eq!(DECODE_ATTEMPTS.get(), 0, "{context}");
            if let Some(rest) = rest {
                p.feed(rest);
                assert!(p.ready(), "{context}: {:?}", p.error);
                assert_eq!(DECODE_ATTEMPTS.get(), 1, "{context}");
            }
        }
    }
}

fn assert_same_terminal(direct: &Terminal, p: &Pane, seed: u64, phase: &str) {
    let context = format!("mirror seed {seed}, {phase}");
    let rex = p.terminal().unwrap_or_else(|| panic!("{context}: {:?}", p.error));
    let size = |t: &Terminal| (t.cols().unwrap(), t.rows().unwrap(), t.width_px().unwrap(), t.height_px().unwrap());
    assert_eq!(size(direct), size(rex), "{context}");
    assert_eq!(direct.active_screen().unwrap(), rex.active_screen().unwrap(), "{context}");

    let cursor = |t: &Terminal| {
        let painted = RenderState::new().unwrap().update(t).unwrap().cursor().unwrap();
        (painted, t.is_cursor_pending_wrap().unwrap(), t.cursor_style().unwrap())
    };
    assert_eq!(cursor(direct), cursor(rex), "{context}");
    for y in 0..u32::from(direct.rows().unwrap()) {
        let at = |x| Point::Viewport(PointCoordinate { x, y });
        assert_eq!(grid_row(direct, at), grid_row(rex, at), "{context}, row {y}");
    }
}

#[test]
fn property_snapshot_mirror_matches_direct_vt() {
    for seed in seeds(32) {
        let mut rng = SplitMix64(seed);
        let (cols, rows) = (18 + rng.index(13) as u16, 4 + rng.index(3) as u16);
        let mut direct = Terminal::new(Options { cols, rows, max_scrollback: 1 << 20 }).unwrap();
        direct.resize(cols, rows, 10, 20).unwrap();
        direct.vt_write("\x1b[1;34mstart 漢 e\u{301}\x1b[0m\r\n\x1b[38;5;99m".as_bytes());
        let mut stream = snapshot::encode(&direct).unwrap().to_vec();
        let snapshot_end = stream.len();
        let live = format!("界 a\u{308} \x1b[0;4;38;2;10;120;230mseed {}\x1b[0m", rng.index(1000));
        stream.extend(live.as_bytes());
        let before_end = snapshot_end - 1 - rng.index(10);
        let after_end = snapshot_end + 1 + rng.index(live.len());
        let mut p = Pane::new(NONCE).unwrap();
        DECODE_ATTEMPTS.set(0);
        for chunk in partitions(&stream[..before_end], &mut rng, 37) {
            p.feed(chunk);
            assert!(!p.ready() && p.error.is_none(), "mirror seed {seed}, before FINISH: {:?}", p.error);
        }
        assert_eq!(DECODE_ATTEMPTS.get(), 0, "mirror seed {seed}");
        p.feed(&stream[before_end..after_end]);
        assert!(p.ready(), "mirror seed {seed}, final snapshot chunk {before_end}..{after_end}: {:?}", p.error);
        assert_eq!(DECODE_ATTEMPTS.get(), 1, "mirror seed {seed}");
        for chunk in partitions(&stream[after_end..], &mut rng, 7) {
            p.feed(chunk);
        }
        direct.vt_write(live.as_bytes());
        assert_same_terminal(&direct, &p, seed, "snapshot and first live bytes");

        let alt = "\x1b[?1049h\x1b[?25l\x1b[3;48;5;33malt 界 e\u{301}\x1b[0m".as_bytes();
        direct.vt_write(alt);
        for chunk in partitions(alt, &mut rng, 7) {
            p.feed(chunk);
        }
        assert_same_terminal(&direct, &p, seed, "alternate screen");

        let (cols, rows) = (13 + rng.index(5) as u16, rows + 1);
        let after_resize = format!("\r\n\x1b[32m{}\x1b[0m", "界e\u{301}".repeat(usize::from(cols) / 2));
        direct.resize(cols, rows, 10, 20).unwrap();
        direct.vt_write(after_resize.as_bytes());
        let wire = [resize_record(cols, rows).as_slice(), after_resize.as_bytes()].concat();
        for chunk in partitions(&wire, &mut rng, 17) {
            p.feed(chunk);
        }
        assert_eq!(p.resize_serial(), 1, "mirror seed {seed}");
        assert_same_terminal(&direct, &p, seed, "live resize and output");

        let primary = "\x1b[?1049l\x1b[?25h\x1b[5 q\r\nback 漢 o\u{308}".as_bytes();
        direct.vt_write(primary);
        for chunk in partitions(primary, &mut rng, 7) {
            p.feed(chunk);
        }
        assert_same_terminal(&direct, &p, seed, "return to primary screen");
        assert_eq!(DECODE_ATTEMPTS.get(), 1, "mirror seed {seed}");
    }
}
