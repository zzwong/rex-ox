//! Coalesce announcements for the shown attachment. Replacing the attachment
//! retires its reads even if the new one has the same session ID and revision.

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use serde_json::{Value, json};

use super::{Announced, SessionView};
use crate::{control::Control, session};

#[derive(Default)]
pub struct Refresh {
    reading: Option<Arc<()>>,
    failed: Option<u64>,
}

pub struct Read {
    generation: Weak<()>,
    floor: u64,
}

pub struct Reply {
    read: Read,
    view: Option<Value>,
}

pub enum Outcome {
    Ignore,
    Apply(Value),
    NewerAnnouncement,
    Stalled,
}

impl Refresh {
    pub fn stalled(&self) -> bool {
        self.failed.is_some()
    }

    /// Allow one more bounded read sequence when the user asks to retry.
    pub fn retry_stalled(&mut self) -> bool {
        self.failed.take().is_some()
    }

    /// A new event after exhaustion can start another bounded set of reads.
    pub fn begin(&mut self, session: &str, announced: &Announced) -> Option<Read> {
        let floor = *announced.0.get(session)?;
        if self.reading.is_some() || self.failed.is_some_and(|rev| rev >= floor) {
            return None;
        }
        self.failed = None;
        let generation = Arc::downgrade(self.reading.insert(Arc::new(())));
        Some(Read { generation, floor })
    }

    pub fn finish(&mut self, reply: Reply, session: &str, announced: &Announced) -> Outcome {
        let Reply { read, view } = reply;
        if !self.reading.as_ref().is_some_and(|id| Weak::ptr_eq(&read.generation, &Arc::downgrade(id))) {
            return Outcome::Ignore;
        }
        self.reading = None;
        match view {
            Some(view) if !announced.newer_than(session, SessionView::of(&view).revision()) => Outcome::Apply(view),
            _ if announced.newer_than(session, read.floor) => Outcome::NewerAnnouncement,
            _ => {
                self.failed = Some(read.floor);
                Outcome::Stalled
            }
        }
    }
}

impl Read {
    pub async fn run(self, ctl: &Control, connection: u64, session: &str) -> Reply {
        for delay in [0, 250, 1000] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if self.generation.strong_count() == 0 || !ctl.is_up() || ctl.connection() != connection {
                break;
            }
            let result = ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await;
            if let Ok(view) = result.map(session::unwrap_view)
                && view.is_object()
                && SessionView::of(&view).supersedes(session, self.floor)
            {
                return Reply { read: self, view: Some(view) };
            }
        }
        Reply { read: self, view: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_reply_cannot_retire_the_next_read_even_for_the_same_session_and_revision() {
        let mut announcements = Announced::default();
        announcements.note("s", 2);
        let mut refresh = Refresh::default();
        let retired = refresh.begin("s", &announcements).unwrap();
        refresh = Refresh::default();
        let current = refresh.begin("s", &announcements).unwrap();
        let reply = |read| Reply { read, view: Some(json!({"session_id":"s","revision":2})) };
        assert!(matches!(refresh.finish(reply(retired), "s", &announcements), Outcome::Ignore));
        assert!(refresh.begin("s", &announcements).is_none());
        assert!(matches!(refresh.finish(reply(current), "s", &announcements), Outcome::Apply(_)));
    }
}
