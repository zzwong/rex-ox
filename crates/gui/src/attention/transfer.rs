use std::sync::{Arc, Mutex, Weak};

use super::{
    Store, SystemTime, TabFlags,
    edits::{Edit, TabPatch},
    profile::Profile,
};

// A view event can prune the source before the reply. Remember the flags
// separately so pruning doesn't look like an explicit clear.
static ACTIVE: Mutex<Vec<Weak<TabTransfer>>> = Mutex::new(Vec::new());

pub(crate) struct TabTransfer {
    profile: Option<Arc<Profile>>,
    source: [String; 3],
    destination: String,
    carry: Mutex<Carry>,
}

#[derive(Clone, Copy, Default)]
struct Carry {
    flags: TabFlags,
    source_pruned: bool,
    latest: TabPatch,
}

impl TabTransfer {
    pub(super) fn capture(store: &Store, source: &str, window: &str, destination: &str) -> Arc<Self> {
        let mut active = ACTIVE.lock().unwrap();
        let transfer = Arc::new(Self {
            profile: store.profile.clone(),
            source: [store.server.clone(), source.into(), window.into()],
            destination: destination.into(),
            carry: Mutex::new(Carry { flags: store.tab(source, window), ..Carry::default() }),
        });
        active.retain(|t| t.strong_count() != 0);
        active.push(Arc::downgrade(&transfer));
        transfer
    }

    fn same_profile(&self, store: &Store) -> bool {
        match (&self.profile, &store.profile) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    pub(super) fn edit(
        store: &mut Store,
        session: &str,
        window: &str,
        explicit: bool,
        edit: impl FnOnce(TabFlags) -> TabPatch,
    ) {
        let mut active = ACTIVE.lock().unwrap();
        active.retain(|t| t.strong_count() != 0);
        let pending: Vec<_> = active
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|t| {
                let [server, source, tab] = &t.source;
                t.same_profile(store)
                    && server == &store.server
                    && tab == window
                    && (source == session || t.destination == session)
            })
            .collect();
        let source_carry = pending.iter().find(|t| t.source[1] == session).map(|t| *t.carry.lock().unwrap());
        let mut patch = TabPatch::default();
        let mut source_pruned = false;
        let server = store.server.clone();
        if store.change(explicit, |a| {
            let current = a.tab(&server, session, window);
            let before = source_carry.filter(|carry| carry.source_pruned || current == TabFlags::default());
            source_pruned = before.is_some();
            patch = edit(before.map_or(current, |carry| carry.flags));
            (explicit || patch.apply(current) != current)
                .then(|| Edit::Tab([server, session.into(), window.into()], patch, SystemTime::now()))
        }) {
            for t in pending {
                let mut carry = t.carry.lock().unwrap();
                if t.source[1] == session {
                    carry.flags = patch.apply(carry.flags);
                    carry.source_pruned |= source_pruned;
                }
                // Both ends can be edited while a move's reply is in flight.
                carry.latest.merge(patch);
            }
        }
    }

    fn movement(&self) -> Edit {
        let carry = self.carry.lock().unwrap();
        Edit::Move {
            source: self.source.clone(),
            destination: self.destination.clone(),
            carry: carry.flags,
            source_pruned: carry.source_pruned,
            latest: carry.latest,
            at: SystemTime::now(),
        }
    }

    /// The ordered job can confirm a move after its window switches hosts or closes.
    pub(crate) fn commit(&self) {
        let mut active = ACTIVE.lock().unwrap();
        active.retain(|t| t.strong_count() != 0 && !std::ptr::eq(t.as_ptr(), self));
        if let Some(profile) = &self.profile {
            profile.submit(true, |_| Some(self.movement()));
        }
    }

    pub(super) fn refresh(&self, store: &mut Store) {
        if self.profile.is_none() && store.profile.is_none() && self.source[0] == store.server {
            self.movement().apply(&mut store.memory);
        }
    }
}
