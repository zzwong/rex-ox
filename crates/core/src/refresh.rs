//! Caches a server list without polling, coalescing change notices and dropping stale replies.

use serde_json::Value;

/// The first revision to report creator `generation` with `block_creators_changed`.
pub const CREATOR_GENERATION_REVISION: u64 = 43;

/// One `block_creator.list` read to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreatorFetch {
    pub connection: u64,
    pub request: u64,
}

/// What happened to a `block_creator.list` reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreatorFinished {
    /// Whether the reply was accepted and became the applied list.
    pub applied: bool,
    /// A newer notice arrived while this read was in flight, so read once more.
    pub follow_up: Option<CreatorFetch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Notice {
    generation: Option<u64>,
    seq: Option<u64>,
}

#[derive(Clone, Debug)]
struct Applied {
    connection: u64,
    generation: Option<u64>,
    list: Value,
}

/// The cached `block_creator.list` and the notifications around it.
#[derive(Debug, Default)]
pub struct CreatorCache {
    connection: Option<u64>,
    revision: u64,
    next_request: u64,
    in_flight: Option<CreatorFetch>,
    applied: Option<Applied>,
    pending: Option<Notice>,
    stale: bool,
}

impl CreatorCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads when `connection` has no fresh list and no read is in flight. A new connection drops old replies.
    pub fn ensure_fetch(&mut self, connection: u64, revision: u64) -> Option<CreatorFetch> {
        if self.connection != Some(connection) || self.revision != revision {
            self.connection = Some(connection);
            self.revision = revision;
            self.in_flight = None;
            self.pending = None;
            self.stale = true;
        }
        if self.in_flight.is_some() {
            return None;
        }
        if !self.stale && self.applied.as_ref().is_some_and(|applied| applied.connection == connection) {
            return None;
        }
        Some(self.start_fetch(None))
    }

    /// Handles `block_creators_changed {generation}` at r43 and newer.
    pub fn note_block_creators_changed(
        &mut self,
        connection: u64,
        revision: u64,
        generation: u64,
        seq: Option<u64>,
    ) -> Option<CreatorFetch> {
        if revision < CREATOR_GENERATION_REVISION || self.connection != Some(connection) {
            return None;
        }
        let notice = Notice { generation: Some(generation), seq };
        if self.in_flight.is_some() {
            self.defer(notice);
            return None;
        }
        if !self.stale
            && self
                .applied
                .as_ref()
                .is_some_and(|applied| applied.connection == connection && applied.generation == Some(generation))
        {
            return None;
        }
        Some(self.start_fetch(Some(notice)))
    }

    /// Handles `creator_changed`, the only notice below r43. From r43 it comes about 250 ms before the new generation.
    pub fn note_creator_changed(&mut self, connection: u64, seq: Option<u64>) -> Option<CreatorFetch> {
        if self.connection != Some(connection) {
            return None;
        }
        let notice = Notice { generation: None, seq };
        if self.in_flight.is_some() {
            self.defer(notice);
            return None;
        }
        Some(self.start_fetch(Some(notice)))
    }

    /// A gap in events may have carried a change; read the list again.
    pub fn invalidate_gap(&mut self, seq: Option<u64>) -> Option<CreatorFetch> {
        self.connection?;
        let notice = Notice { generation: None, seq };
        if self.in_flight.is_some() {
            self.defer(notice);
            return None;
        }
        Some(self.start_fetch(Some(notice)))
    }

    /// Applies a reply only for the current connection and newest request; others are dropped.
    pub fn finish(
        &mut self,
        fetch: CreatorFetch,
        reply_seq: Option<u64>,
        result: Result<Value, ()>,
    ) -> CreatorFinished {
        let current = self.in_flight == Some(fetch)
            && self.connection == Some(fetch.connection)
            && fetch.request == self.next_request;
        if !current {
            return CreatorFinished { applied: false, follow_up: None };
        }
        self.in_flight = None;
        let reply_ok = match result {
            Ok(list) => {
                let generation = list.get("generation").and_then(Value::as_u64);
                self.applied = Some(Applied { connection: fetch.connection, generation, list });
                self.stale = false;
                true
            }
            Err(()) => false,
        };
        let follow_up = if let Some(notice) = self.pending.take() {
            let by_generation = notice
                .generation
                .is_some_and(|generation| self.applied.as_ref().is_some_and(|a| a.generation == Some(generation)));
            let by_seq = match (notice.seq, reply_seq) {
                (Some(event), Some(reply)) => reply >= event,
                _ => false,
            };
            if reply_ok && (by_generation || by_seq) { None } else { Some(self.start_fetch(None)) }
        } else {
            None
        };
        CreatorFinished { applied: reply_ok, follow_up }
    }

    /// Forgets an in-flight read whose caller cannot send another request.
    pub fn abandon(&mut self, fetch: CreatorFetch) {
        if self.in_flight == Some(fetch) {
            self.in_flight = None;
            self.pending = None;
        }
    }

    /// The applied `block_creator.list` on `connection`, if any.
    pub fn applied_list(&self, connection: u64) -> Option<&Value> {
        self.applied.as_ref().filter(|applied| applied.connection == connection).map(|applied| &applied.list)
    }

    /// The applied list, unless a change, a gap or a failed read since leaves it in doubt.
    pub fn fresh_list(&self, connection: u64) -> Option<&Value> {
        self.applied_list(connection).filter(|_| !self.stale)
    }

    /// The applied generation on `connection`, when the server reported one.
    pub fn applied_generation(&self, connection: u64) -> Option<Option<u64>> {
        self.applied.as_ref().filter(|applied| applied.connection == connection).map(|applied| applied.generation)
    }

    pub fn is_fetching(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Keeps a notice for the reply, which decides whether another read is needed.
    fn defer(&mut self, notice: Notice) {
        self.pending = Some(match self.pending {
            // A change without a generation can only be covered by sequence, whatever generation comes with it.
            Some(last) => Notice { generation: last.generation.and(notice.generation), seq: last.seq.max(notice.seq) },
            None => notice,
        });
    }

    fn start_fetch(&mut self, notice: Option<Notice>) -> CreatorFetch {
        self.next_request = self.next_request.wrapping_add(1);
        let fetch = CreatorFetch { connection: self.connection.unwrap_or_default(), request: self.next_request };
        self.in_flight = Some(fetch);
        self.pending = notice;
        // Only a reply that applies clears this, so a failed read leaves the old list in doubt.
        self.stale = true;
        fetch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list(generation: Option<u64>, flavor: &str) -> Value {
        let mut value = json!({"creators": [{"flavors": [{"flavor": flavor}]}]});
        if let Some(generation) = generation {
            value["generation"] = json!(generation);
        }
        value
    }

    fn applied_cache(generation: u64) -> CreatorCache {
        let mut cache = CreatorCache::new();
        let fetch = cache.ensure_fetch(1, 47).expect("first read");
        let finished = cache.finish(fetch, Some(1), Ok(list(Some(generation), "example.lab.pane")));
        assert!(finished.applied && finished.follow_up.is_none());
        cache
    }

    #[test]
    fn a_changed_notification_causes_exactly_one_fetch() {
        let mut cache = applied_cache(1);
        let fetch = cache.note_block_creators_changed(1, 47, 2, Some(2)).expect("changed generation");
        assert_eq!(fetch.connection, 1);
        assert!(cache.note_block_creators_changed(1, 47, 2, Some(3)).is_none());
        let finished = cache.finish(fetch, Some(3), Ok(list(Some(2), "example.lab.pane")));
        assert!(finished.applied && finished.follow_up.is_none());
        assert_eq!(cache.applied_generation(1), Some(Some(2)));
        assert!(cache.note_block_creators_changed(1, 47, 2, Some(4)).is_none());
    }

    #[test]
    fn three_notifications_in_a_burst_cause_one_fetch_or_two_when_one_changes_mid_fetch() {
        let mut cache = applied_cache(1);
        let first = cache.note_block_creators_changed(1, 47, 2, Some(2)).expect("first notice");
        assert!(cache.note_block_creators_changed(1, 47, 2, Some(3)).is_none());
        assert!(cache.note_block_creators_changed(1, 47, 2, Some(4)).is_none());
        let finished = cache.finish(first, Some(4), Ok(list(Some(2), "example.lab.pane")));
        assert!(finished.applied && finished.follow_up.is_none());

        // A later generation arrives while the read is in flight: one follow-up.
        let first = cache.note_block_creators_changed(1, 47, 3, Some(5)).expect("first notice");
        assert!(cache.note_block_creators_changed(1, 47, 4, Some(6)).is_none());
        assert!(cache.note_block_creators_changed(1, 47, 4, Some(7)).is_none());
        let finished = cache.finish(first, Some(5), Ok(list(Some(3), "example.lab.pane")));
        assert!(finished.applied);
        let follow = finished.follow_up.expect("a newer generation needs one more read");
        let finished = cache.finish(follow, Some(7), Ok(list(Some(4), "example.lab.pane")));
        assert!(finished.applied && finished.follow_up.is_none());
        assert_eq!(cache.applied_generation(1), Some(Some(4)));
    }

    #[test]
    fn an_unchanged_notification_causes_no_fetch_and_changes_nothing() {
        let mut cache = applied_cache(3);
        let before = cache.applied_list(1).cloned();
        assert!(cache.note_block_creators_changed(1, 47, 3, Some(2)).is_none());
        assert!(!cache.is_fetching());
        assert_eq!(cache.applied_list(1).cloned(), before);
        assert_eq!(cache.applied_generation(1), Some(Some(3)));
    }

    #[test]
    fn a_list_is_fresh_only_while_nothing_says_it_changed() {
        let mut cache = applied_cache(1);
        assert_eq!(cache.fresh_list(1), cache.applied_list(1));
        assert!(cache.fresh_list(1).is_some() && cache.fresh_list(2).is_none());

        let read = cache.note_block_creators_changed(1, 47, 2, Some(2)).expect("changed generation");
        assert!(cache.fresh_list(1).is_none(), "a read is in flight");
        let retry = cache.finish(read, None, Err(())).follow_up.expect("the change is still unread");
        assert!(cache.finish(retry, None, Err(())).follow_up.is_none());
        assert!(cache.fresh_list(1).is_none() && cache.applied_list(1).is_some(), "both reads failed");

        let read = cache.ensure_fetch(1, 47).expect("a failed read can be asked for again");
        assert!(cache.finish(read, Some(3), Ok(list(Some(2), "example.lab.pane"))).applied);
        assert!(cache.fresh_list(1).is_some());

        let read = cache.note_block_creators_changed(1, 47, 3, Some(4)).expect("changed generation");
        cache.abandon(read);
        assert!(cache.fresh_list(1).is_none(), "nobody read the change");
        cache.invalidate_gap(Some(5)).expect("read after a gap");
        assert!(cache.fresh_list(1).is_none());
    }

    #[test]
    fn every_new_connection_reads_even_before_a_list_applied() {
        let mut cache = CreatorCache::new();
        let lost = cache.ensure_fetch(1, 47).expect("first read");
        let read = cache.ensure_fetch(2, 47).expect("read on the new connection");
        assert!(!cache.finish(lost, Some(1), Ok(list(Some(1), "example.lab.pane"))).applied);
        assert!(cache.finish(read, Some(1), Ok(list(Some(1), "example.lab.pane"))).applied);
        assert!(cache.fresh_list(2).is_some());
    }

    #[test]
    fn a_restarted_server_with_a_lower_generation_is_changed() {
        let mut cache = applied_cache(7);
        // Reconnect to a restarted process whose counters start again.
        let fetch = cache.ensure_fetch(2, 47).expect("read after reconnect");
        assert_eq!(fetch.connection, 2);
        let finished = cache.finish(fetch, Some(1), Ok(list(Some(1), "example.lab.pane")));
        assert!(finished.applied && finished.follow_up.is_none());
        assert_eq!(cache.applied_generation(2), Some(Some(1)));
        assert!(cache.applied_list(1).is_none(), "an old connection's list is not current");
        // Even on the same connection a lower generation is not equal.
        assert!(cache.note_block_creators_changed(2, 47, 1, Some(2)).is_none());
        assert!(cache.note_block_creators_changed(2, 47, 0, Some(3)).is_some());
    }

    #[test]
    fn a_reply_from_a_previous_connection_is_dropped() {
        let mut cache = applied_cache(1);
        let old = cache.note_block_creators_changed(1, 47, 2, Some(2)).expect("old read");
        let new = cache.ensure_fetch(2, 47).expect("read on new connection");
        assert_eq!(old.connection, 1);
        assert_eq!(new.connection, 2);
        let dropped = cache.finish(old, Some(2), Ok(list(Some(2), "old.flavor")));
        assert!(!dropped.applied && dropped.follow_up.is_none());
        assert!(cache.applied_list(2).is_none());
        let applied = cache.finish(new, Some(3), Ok(list(Some(2), "new.flavor")));
        assert!(applied.applied && applied.follow_up.is_none());
        assert!(cache.applied_list(2).is_some_and(|list| list["creators"][0]["flavors"][0]["flavor"] == "new.flavor"));
    }

    #[test]
    fn an_out_of_order_reply_is_dropped() {
        let mut cache = applied_cache(1);
        // Two live reads only occur across a reconnect, so exercise the ordering rule directly.
        let first = cache.note_block_creators_changed(1, 47, 2, Some(2)).expect("first");
        let second = cache.start_fetch(None);
        assert_ne!(first, second);
        let later = cache.finish(second, Some(3), Ok(list(Some(3), "new.flavor")));
        assert!(later.applied);
        let earlier = cache.finish(first, Some(2), Ok(list(Some(2), "old.flavor")));
        assert!(!earlier.applied);
        assert_eq!(cache.applied_generation(1), Some(Some(3)));
    }

    #[test]
    fn below_r43_uses_reload_events_and_ignores_the_generation_event() {
        let mut cache = CreatorCache::new();
        let fetch = cache.ensure_fetch(1, 42).expect("first read");
        cache.finish(fetch, Some(1), Ok(list(None, "example.lab.pane")));
        assert!(cache.note_block_creators_changed(1, 42, 2, Some(2)).is_none());
        let fetch = cache.note_creator_changed(1, Some(3)).expect("reload refreshes below r43");
        let finished = cache.finish(fetch, Some(4), Ok(list(None, "example.lab.other")));
        assert!(finished.applied && finished.follow_up.is_none());
    }

    #[test]
    fn a_reload_event_puts_the_list_in_doubt_before_its_generation_changes() {
        let mut cache = applied_cache(1);
        assert!(cache.note_creator_changed(2, Some(2)).is_none(), "another connection");
        let read = cache.note_creator_changed(1, Some(2)).expect("a plugin reloaded");
        assert!(cache.fresh_list(1).is_none());
        assert!(cache.note_creator_changed(1, Some(3)).is_none(), "a second session's event shares the read");
        let finished = cache.finish(read, Some(3), Ok(list(Some(1), "example.lab.other")));
        assert!(finished.applied && finished.follow_up.is_none());
        assert_eq!(cache.fresh_list(1), Some(&list(Some(1), "example.lab.other")));
        assert!(cache.note_block_creators_changed(1, 47, 2, Some(4)).is_some());
    }

    #[test]
    fn abandoning_a_read_clears_in_flight_and_coalesced_notices() {
        let mut cache = applied_cache(1);
        let fetch = cache.note_block_creators_changed(1, 47, 2, Some(2)).expect("read");
        assert!(cache.note_block_creators_changed(1, 47, 3, Some(3)).is_none());
        cache.abandon(fetch);
        assert!(!cache.is_fetching());
        let retry = cache.note_block_creators_changed(1, 47, 3, Some(4)).expect("later notice reads");
        assert_eq!(retry.connection, 1);
    }

    #[test]
    fn a_gap_refreshes_and_coalesces_with_a_read_in_flight() {
        let mut cache = applied_cache(1);
        let fetch = cache.invalidate_gap(Some(2)).expect("gap read");
        assert!(cache.invalidate_gap(Some(3)).is_none());
        let finished = cache.finish(fetch, Some(3), Ok(list(Some(1), "example.lab.pane")));
        assert!(finished.applied && finished.follow_up.is_none());
        assert!(!cache.is_fetching());

        let fetch = cache.invalidate_gap(Some(4)).expect("gap read");
        assert!(cache.invalidate_gap(Some(6)).is_none());
        let finished = cache.finish(fetch, Some(5), Ok(list(Some(1), "example.lab.pane")));
        assert!(finished.applied);
        assert!(finished.follow_up.is_some(), "the gap came after the reply's sequence");
    }

    #[test]
    fn a_matching_generation_does_not_cover_a_gap_after_the_reply() {
        for gap_first in [false, true] {
            let mut cache = applied_cache(1);
            let read = cache.ensure_fetch(1, 48).expect("a read with no notice behind it");
            let gap = |cache: &mut CreatorCache| assert!(cache.invalidate_gap(Some(6)).is_none());
            let changed = |cache: &mut CreatorCache, seq| {
                assert!(cache.note_block_creators_changed(1, 48, 2, Some(seq)).is_none());
            };
            if gap_first {
                gap(&mut cache);
                changed(&mut cache, 7);
            } else {
                changed(&mut cache, 4);
                gap(&mut cache);
            }
            let finished = cache.finish(read, Some(5), Ok(list(Some(2), "example.lab.pane")));
            let retry = finished.follow_up.expect("the gap can hide a change after sequence 5");
            assert!(cache.fresh_list(1).is_none(), "gap first: {gap_first}");
            let finished = cache.finish(retry, Some(8), Ok(list(Some(2), "example.lab.pane")));
            assert!(finished.applied && finished.follow_up.is_none());
            assert!(cache.fresh_list(1).is_some());
        }
    }
}
