use std::{collections::HashMap, time::SystemTime};

use super::{Attention, OngoingSeen, TabFlags};

#[derive(Clone, Copy)]
pub(crate) enum TabEdit {
    Unread(bool),
    Mute(Option<bool>),
}

impl TabEdit {
    pub(super) fn resolve(self, flags: TabFlags) -> TabPatch {
        match self {
            Self::Unread(unread) => TabPatch { unread: Some(unread), muted: None },
            Self::Mute(muted) => TabPatch { unread: None, muted: Some(muted.unwrap_or(!flags.muted)) },
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct TabPatch {
    unread: Option<bool>,
    muted: Option<bool>,
}

impl TabPatch {
    pub(super) fn both(flags: TabFlags) -> Self {
        Self { unread: Some(flags.unread), muted: Some(flags.muted) }
    }

    pub(super) fn apply(self, flags: TabFlags) -> TabFlags {
        TabFlags { unread: self.unread.unwrap_or(flags.unread), muted: self.muted.unwrap_or(flags.muted) }
    }

    pub(super) fn merge(&mut self, next: Self) {
        self.unread = next.unread.or(self.unread);
        self.muted = next.muted.or(self.muted);
    }
}

#[derive(Clone)]
pub(super) enum Edit {
    Attach(String, SystemTime, SystemTime),
    See([String; 3], SystemTime),
    SeeOngoing([String; 4], OngoingSeen),
    Tab([String; 3], TabPatch, SystemTime),
    ForgetSession([String; 2]),
    ForgetTerminal([String; 3]),
    Move {
        source: [String; 3],
        destination: String,
        carry: TabFlags,
        source_pruned: bool,
        latest: TabPatch,
        at: SystemTime,
    },
}

impl Edit {
    pub(super) fn apply(&self, memory: &mut Attention) {
        match self {
            Self::Attach(server, first, last) => {
                let s = memory.servers.entry(server.clone()).or_default();
                s.used = s.used.max(Some(*last));
                s.baseline.get_or_insert(*first);
            }
            Self::See([server, session, block], at) => memory.see(server, session, block, *at),
            Self::SeeOngoing([server, session, block, id], seen) => {
                memory.see_ongoing(server, session, block, id, *seen);
            }
            Self::Tab([server, session, tab], patch, at) => {
                let current = memory.tab(server, session, tab);
                let flags = patch.apply(current);
                if flags != current {
                    memory.set_tab(server, session, tab, flags, *at);
                }
            }
            Self::ForgetSession([server, session]) => {
                if let Some(s) = memory.servers.get_mut(server) {
                    s.sessions.remove(session);
                }
            }
            Self::ForgetTerminal([server, session, block]) => {
                if let Some(m) = memory.servers.get_mut(server).and_then(|s| s.sessions.get_mut(session)) {
                    m.terminals.remove(block);
                }
            }
            Self::Move { source: [server, source, tab], destination, carry, source_pruned, latest, at } => {
                let current = memory.tab(server, source, tab);
                let carry = if *source_pruned || current == TabFlags::default() { *carry } else { current };
                let dest = memory.tab(server, destination, tab);
                let merged =
                    latest.apply(TabFlags { muted: carry.muted || dest.muted, unread: carry.unread || dest.unread });
                if current != TabFlags::default() {
                    memory.set_tab(server, source, tab, TabFlags::default(), *at);
                }
                if merged != dest {
                    memory.set_tab(server, destination, tab, merged, *at);
                }
            }
        }
    }

    fn key(&self) -> Option<Key> {
        Some(match self {
            Self::Attach(server, ..) => Key::Attach(server.clone()),
            Self::See(target, _) => Key::Seen(target.clone()),
            Self::SeeOngoing(target, _) => Key::Ongoing(target.clone()),
            Self::Tab(target, _, _) => Key::Tab(target.clone()),
            // Don't coalesce across a structural edit. It can observe or remove
            // an earlier value, even if there's a newer edit to the same key.
            Self::ForgetSession(_) | Self::ForgetTerminal(_) | Self::Move { .. } => return None,
        })
    }

    fn merge(&mut self, next: Self) {
        match (self, next) {
            (Self::Attach(_, _, last), Self::Attach(_, _, new)) => *last = (*last).max(new),
            (Self::See(_, at), Self::See(_, new)) => *at = (*at).max(new),
            (Self::SeeOngoing(_, seen), Self::SeeOngoing(_, new)) => *seen = seen.merge(new),
            (Self::Tab(_, patch, at), Self::Tab(_, new, time)) => {
                patch.merge(new);
                *at = time;
            }
            _ => unreachable!("an edit only merges with its own key"),
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Attach(String),
    Seen([String; 3]),
    Ongoing([String; 4]),
    Tab([String; 3]),
}

pub(super) const MAX_EDITS: usize = 8192;

#[derive(Default)]
pub(super) struct Pending {
    pub(super) edits: Vec<Edit>,
    pub(super) explicit: bool,
    tail: HashMap<Key, usize>,
}

impl Pending {
    pub(super) fn push(&mut self, edit: Edit, explicit: bool) -> bool {
        let key = edit.key();
        if let Some(index) = key.as_ref().and_then(|key| self.tail.get(key)) {
            self.edits[*index].merge(edit);
        } else {
            if self.edits.len() == MAX_EDITS {
                return false;
            }
            if let Some(key) = key {
                self.tail.insert(key, self.edits.len());
            } else {
                self.tail.clear();
            }
            self.edits.push(edit);
        }
        self.explicit |= explicit;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_edits_have_a_hard_cap_and_still_accept_a_clear_for_an_existing_key() {
        let mut pending = Pending::default();
        let edit = |n: usize, unread| {
            Edit::Tab(
                ["host".into(), "session".into(), n.to_string()],
                TabEdit::Unread(unread).resolve(TabFlags::default()),
                SystemTime::now(),
            )
        };
        for n in 0..MAX_EDITS {
            assert!(pending.push(edit(n, true), false));
        }
        assert!(!pending.push(edit(MAX_EDITS, true), true));
        assert!(pending.push(edit(MAX_EDITS - 1, false), true));
        assert_eq!(pending.edits.len(), MAX_EDITS);
        let mut memory = Attention::default();
        let tab = (MAX_EDITS - 1).to_string();
        edit(MAX_EDITS - 1, true).apply(&mut memory);
        pending.edits.last().unwrap().apply(&mut memory);
        assert!(!memory.tab("host", "session", &tab).unread);
    }
}
