use std::{fs::Metadata, os::unix::fs::MetadataExt as _, path::PathBuf};

use rustix::time::Timespec;

// Keep the original monotonic receipt time in mtime. atime carries display
// ordering only for native observations. Split the 32-bit value so the
// encoding also fits filesystems with 32-bit seconds.
pub(super) fn access_time(received: Timespec, display_order: Option<u32>) -> Timespec {
    const NANOS: u32 = 1_000_000_000;
    display_order
        .map_or(received, |order| Timespec { tv_sec: i64::from(1 + order / NANOS), tv_nsec: i64::from(order % NANOS) })
}

pub(super) struct Candidate {
    pub(super) path: PathBuf,
    received: (i64, i64),
    order: Option<u32>,
}

impl Candidate {
    pub(super) fn new(path: PathBuf, m: &Metadata) -> Self {
        let received = (m.mtime(), m.mtime_nsec());
        let access = (m.atime(), m.atime_nsec());
        let order = if access != received && (1..=5).contains(&access.0) {
            u32::try_from((access.0 - 1) * 1_000_000_000 + access.1).ok()
        } else {
            None
        };
        Self { path, received, order }
    }
}

pub(super) fn newest_first(mut candidates: Vec<Candidate>) -> Vec<PathBuf> {
    candidates.sort_unstable_by(|a, b| (b.received, &b.path).cmp(&(a.received, &a.path)));
    let Some(newest) = candidates.first() else { return Vec::new() };
    let now = newest.received.0;
    let comparable = |c: &Candidate| {
        // X11 can wrap its millisecond counter while a window sits idle.
        // Don't compare a serial from a different half-range with a new one.
        now.saturating_sub(c.received.0) < (1_i64 << 31) / 1_000
    };
    let mut ordered = candidates
        .iter()
        .filter(|c| comparable(c))
        .filter_map(|c| Some((c.order?, c.received, &c.path)))
        .collect::<Vec<_>>();
    if let Some(&(anchor, _, _)) = ordered.first() {
        // The display counters wrap. Compare positions in the same half-range
        // around one reference so sorting still has a total order.
        ordered.sort_unstable_by_key(|&(order, received, path)| {
            std::cmp::Reverse((order.wrapping_sub(anchor) as i32, received, path))
        });
    }
    let mut ordered = ordered.into_iter();
    // Keep receipt order when the display observation isn't comparable,
    // including fresh publications and older copies of the app.
    candidates
        .iter()
        .map(|c| if comparable(c) && c.order.is_some() { ordered.next().unwrap().2 } else { &c.path }.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_focus_is_ranked_by_the_display_even_across_wrap() {
        let a = Candidate { path: "a".into(), received: (300, 0), order: Some(u32::MAX) };
        let b = Candidate { path: "b".into(), received: (100, 0), order: Some(1) };
        let legacy = Candidate { path: "other".into(), received: (200, 0), order: None };
        let actual = newest_first(vec![b, legacy, a]);
        assert_eq!(actual, ["b", "other", "a"].map(PathBuf::from));
    }

    #[test]
    fn long_idle_window_does_not_outrank_a_fresh_focus() {
        let idle = Candidate { path: "idle".into(), received: (100, 0), order: Some(100) };
        let fresh = Candidate { path: "fresh".into(), received: (3_000_000, 0), order: Some(u32::MAX) };
        assert_eq!(newest_first(vec![idle, fresh]), ["fresh", "idle"].map(PathBuf::from));
    }
}
