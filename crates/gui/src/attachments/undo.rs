use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

// A confirmation covers every workspace, including hosts with independent
// clocks and overlapping holds. A shorter new hold still invalidates it.
static LAST_CLOSE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Default)]
pub(crate) struct UndoConsent(u64);

impl UndoConsent {
    pub(crate) fn through_now() -> Self {
        Self(LAST_CLOSE.load(Ordering::SeqCst))
    }
}

#[derive(Default)]
pub(super) struct History {
    until: Option<Instant>,
    latest: u64,
    unconfirmed: bool,
    lost: bool,
}

impl History {
    fn invalidate_consent(&mut self) {
        self.latest = LAST_CLOSE.fetch_add(1, Ordering::SeqCst) + 1;
    }
}

pub(crate) enum UndoBlock {
    Unconfirmed,
    Lost,
    Held,
}

impl Attachments {
    pub(crate) fn undo_block(&self, consent: UndoConsent) -> Option<UndoBlock> {
        let history = self.0.undo.lock().unwrap();
        if history.latest <= consent.0 {
            return None;
        }
        if history.lost {
            return Some(UndoBlock::Lost);
        }
        if history.unconfirmed {
            return Some(UndoBlock::Unconfirmed);
        }
        history.until.is_some_and(|until| until > Instant::now()).then_some(UndoBlock::Held)
    }
}

impl Transaction<'_> {
    pub(super) fn record_close(&mut self, method: &str, session: &str, lease: Duration) {
        self.gate.0.undo.lock().unwrap().invalidate_consent();
        self.hold_close(method, session, Instant::now() + lease);
    }

    fn hold_close(&mut self, method: &str, session: &str, deadline: Instant) {
        {
            let mut history = self.gate.0.undo.lock().unwrap();
            history.until = history.until.max(Some(deadline));
        }
        if method == "session.destroy" {
            // Destroy removed the direct attachment. Older pane or tab holds
            // can still be useful if Undo restores this session.
            if !self.has_hold(session) {
                self.leases.deadlines.remove(session);
            }
        } else {
            self.keep_until(session, deadline);
        }
    }

    pub(super) fn await_close(
        &mut self,
        method: &str,
        session: &str,
        lease: Duration,
        late: Option<control::LateClose>,
    ) {
        // Without a reply there's no bound on when Rex applies the close.
        // Keep its share of the attachment until a fresh client replaces us.
        *self.leases.unconfirmed.entry(session.to_owned()).or_default() += 1;
        {
            let mut history = self.gate.0.undo.lock().unwrap();
            history.invalidate_consent();
            history.unconfirmed = true;
            history.lost |= late.is_none();
        }
        let Some(late) = late else { return };
        let weak = Arc::downgrade(&self.gate.0);
        let connection = self.socket.connection;
        let (method, session) = (method.to_owned(), session.to_owned());
        tokio::spawn(async move {
            let accepted = late.accepted().await;
            let observed = Instant::now();
            let Some(gate) = weak.upgrade().map(Attachments) else { return };
            let accepted = {
                // Undo can hold the attachment lock across an RPC. A restart
                // check during that wait must already see the new history.
                let mut history = gate.0.undo.lock().unwrap();
                if !gate.0.control.retains_server_client(connection) {
                    return;
                }
                let Some(accepted) = accepted else {
                    history.lost = true;
                    return;
                };
                if accepted {
                    history.invalidate_consent();
                }
                accepted
            };
            let leases = gate.0.leases.lock().await;
            if !gate.0.control.retains_server_client(connection) {
                return;
            }
            let mut tx = gate.transaction(leases);
            let Some(count) = tx.leases.unconfirmed.get_mut(&session) else { return };
            *count -= 1;
            if *count == 0 {
                tx.leases.unconfirmed.remove(&session);
            }
            if accepted {
                tx.hold_close(&method, &session, observed + lease);
            }
            gate.0.undo.lock().unwrap().unconfirmed = !tx.leases.unconfirmed.is_empty();
            if !accepted {
                tx.release_idle(&session).await;
            }
        });
    }

    pub(super) fn clear_confirmed_history(&mut self) {
        // An empty Undo reply need not follow an outstanding session.destroy.
        self.gate.0.undo.lock().unwrap().until = None;
        let now = Instant::now();
        for deadline in self.leases.deadlines.values_mut() {
            *deadline = now;
        }
    }
}
