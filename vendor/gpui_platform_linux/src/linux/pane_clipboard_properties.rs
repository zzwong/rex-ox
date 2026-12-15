// Modified by the rex-ox project; see patches/README.md.

use super::*;
use crate::property::{SplitMix64, check, seeds};

const SUITE: &str = "Wayland pipe";

#[derive(Clone, Copy, Debug)]
enum End {
    Eof,
    Stall,
}

fn transfer(seed: u64, limit: usize, len: usize, end: End, small_reads: bool) {
    let mut rng = SplitMix64(seed);
    let mut accepted = 0;
    let mut peak = 0;
    let mut trace = Vec::new();
    let mut terminal_read = false;
    let result = read_bounded(limit, |buffer| {
        let requested = buffer.len();
        assert!(
            trace.len() < 4096,
            "{SUITE}, seed {seed}: read loop did not finish, limit={limit}, len={len}, {end:?}"
        );
        if small_reads && rng.index(5) == 0 {
            trace.push((requested, Err(ErrorKind::Interrupted)));
            return Err(ErrorKind::Interrupted.into());
        }
        let max = if small_reads { 1 + rng.index(13) } else { requested };
        let got = (len - accepted).min(requested).min(max);
        if got == 0 {
            terminal_read = true;
            if matches!(end, End::Stall) {
                trace.push((requested, Err(ErrorKind::TimedOut)));
                return Err(ErrorKind::TimedOut.into());
            }
        }
        buffer[..got].fill(42);
        trace.push((requested, Ok(got)));
        peak = peak.max(accepted + got);
        accepted += got;
        Ok(got)
    });
    let mut before = 0;
    for (i, &(requested, returned)) in trace.iter().enumerate() {
        check(SUITE, seed, (limit, len, end, &trace[..=i]), true, (1..=limit + 1 - before).contains(&requested));
        before += returned.unwrap_or(0);
    }
    let expected = if len > limit {
        Err(PaneClipboardError::TooLarge)
    } else if matches!(end, End::Stall) {
        Err(PaneClipboardError::Read)
    } else {
        Ok((len, true))
    };
    check(SUITE, seed, (limit, len, end, &trace), expected, result.map(|b| (b.len(), b.iter().all(|&b| b == 42))));
    check(SUITE, seed, (limit, len, end, &trace), (len.min(limit + 1), len <= limit), (peak, terminal_read));
}

#[test]
fn property_clipboard_wayland() {
    for seed in seeds(64) {
        let mut rng = SplitMix64(seed);
        // Include zero, an exact transfer, and an overflowing source that has much more to give.
        for limit in [0, (seed % 64) as usize, 64] {
            transfer(seed, limit, rng.index(limit + 1), End::Eof, true);
            transfer(seed, limit, limit, End::Eof, true);
            transfer(seed, limit, limit, End::Stall, true);
            transfer(seed, limit, limit + 1, End::Eof, true);
            transfer(seed, limit, limit + 32, End::Eof, true);
        }
    }
}

#[test]
fn clipboard_wayland_real_limit() {
    const LIMIT: usize = 16 * 1024 * 1024;
    for len in [LIMIT - 1, LIMIT, LIMIT + 1] {
        transfer(0, LIMIT, len, End::Eof, false);
    }
    transfer(0, LIMIT, LIMIT, End::Stall, false);
}
