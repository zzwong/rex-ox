use super::*;

/// Keys queued behind a paste share the address it confirms, never a later server focus.
#[derive(Clone, Default)]
pub struct PasteKeyTarget(Arc<OnceLock<String>>);

impl PasteKeyTarget {
    pub fn confirm(&self, block: String) {
        let _ = self.0.set(block);
    }

    pub fn block(&self) -> Option<&str> {
        self.0.get().map(String::as_str)
    }
}

#[derive(Default)]
pub(super) struct KeyGate {
    pub(super) send: OnceLock<bool>,
    pub(super) paste: Option<PasteKeyTarget>,
}

/// Physical key identity for ordering, even if the press does not need a release.
#[derive(Clone, Copy)]
pub struct PhysicalKey {
    pub code: u32,
    pub pair_release: bool,
}

/// Repeats and a one-shot release on the press's lane and connection.
/// A release that outlives server focus must name the original pane.
pub struct KeyHold {
    pub(super) input: TerminalInput,
    pub(super) lane: LaneId,
    pub(super) session: String,
    pub(super) code: u32,
    pub(super) press: Arc<PressState>,
    pub(super) ready: Option<Arc<KeyGate>>,
}

impl KeyHold {
    pub fn connection(&self) -> u64 {
        self.lane.connection
    }

    pub fn repeat(&self, key: Value, prefix: &[String]) {
        let payload = focus_key_payload(&self.session, key, prefix);
        self.submit(self.held_key(payload, KeyPair::None, self.ready.clone()));
    }

    pub fn release(self, key: Value) {
        self.finish_release(key, false, false);
    }

    pub fn repeat_ordered(&self, key: Value, prefix: &[String]) -> Option<DeferredFocusKey> {
        self.defer(focus_key_payload(&self.session, key, prefix), KeyPair::None)
    }

    pub fn release_ordered(self, key: Value) -> Option<DeferredFocusKey> {
        self.finish_release(key, true, false)
    }

    /// Uses the press lane when focus may have changed before the client heard about it.
    pub fn release_for_focus_change(self, key: Value, ordered: bool) -> Option<DeferredFocusKey> {
        self.finish_release(key, ordered, true)
    }

    fn finish_release(self, key: Value, ordered: bool, pin: bool) -> Option<DeferredFocusKey> {
        if self.press.reached_terminal.get() == Some(&false) {
            return None;
        }
        let mut payload = focus_key_payload(&self.session, key, &[]);
        if pin && let LaneTarget::Block(block) = &self.lane.target {
            payload["block_id"] = json!(block);
        }
        let pair = KeyPair::Release(self.press.clone());
        if ordered {
            self.defer(payload, pair)
        } else {
            let gate = self.ready.as_ref().filter(|gate| gate.paste.is_some()).cloned();
            self.submit(self.held_key(payload, pair, gate));
            None
        }
    }

    fn defer(&self, payload: Value, pair: KeyPair) -> Option<DeferredFocusKey> {
        let (sent, submitted) = oneshot::channel();
        let mut key = self.held_key(payload, pair, None);
        let mut job = DeferredFocusKey {
            input: self.input.clone(),
            lane: self.lane.clone(),
            addressed: key.payload["block_id"].as_str().map(str::to_owned),
            ready: None,
            submitted: Some(submitted),
            pending: None,
        };
        key.submitted = Some(sent);
        match &self.lane.target {
            LaneTarget::Focus(_) => {
                let paste = self.ready.as_ref().and_then(|gate| gate.paste.clone());
                let ready = Arc::new(KeyGate { paste, ..Default::default() });
                key.ready = Some(ready.clone());
                if !self.submit(key) {
                    return None;
                }
                job.ready = Some(ready);
            }
            LaneTarget::Block(_) => {
                // A paste ahead may need this lane. Reserve only the physical key's
                // order now, so a later release cannot become a barrier to this one.
                self.input.shared.state.lock().unwrap().order.enqueue(self.lane.connection, &mut key);
                job.pending = Some(Box::new((self.session.clone(), key)));
            }
        }
        Some(job)
    }

    fn held_key(&self, mut payload: Value, pair: KeyPair, ready: Option<Arc<KeyGate>>) -> QueuedKey {
        if let Some(block) = &self.press.block {
            payload["block_id"] = json!(block);
        }
        let mut key = QueuedKey::new(payload, pair, Some(self.code), ready);
        if matches!(key.pair, KeyPair::Release(_)) {
            key.focus_epoch = self.press.focus_epoch.get().copied();
        }
        key
    }

    fn submit(&self, key: QueuedKey) -> bool {
        let shared = &self.input.shared;
        shared.ctl.connection() == self.lane.connection
            && shared.ctl.is_up()
            && shared.submit_to(self.lane.clone(), &self.session, vec![Item::Key(key)])
    }
}

/// A queued key still in the input lane. It may need to wait for a
/// focus request ahead of it. Dropping the handle cancels a key still waiting
/// for that focus request, but not a key already eligible to send.
pub struct DeferredFocusKey {
    pub(super) input: TerminalInput,
    pub(super) lane: LaneId,
    pub(super) addressed: Option<String>,
    pub(super) ready: Option<Arc<KeyGate>>,
    pub(super) submitted: Option<oneshot::Receiver<()>>,
    pub(super) pending: Option<Box<(String, QueuedKey)>>,
}

pub enum QueuedKeyTarget<'a> {
    Focus,
    Pane(&'a str),
}

impl DeferredFocusKey {
    /// The key's input lane on this connection and session, without resolving server focus.
    pub fn target(&self, connection: u64, session: &str) -> Option<QueuedKeyTarget<'_>> {
        if self.lane.connection != connection {
            return None;
        }
        let same_session = match &self.lane.target {
            LaneTarget::Focus(id) => id == session,
            LaneTarget::Block(_) => self.pending.as_ref().is_some_and(|job| job.0 == session),
        };
        if !same_session {
            return None;
        }
        if let Some(target) = self.ready.as_ref().and_then(|gate| gate.paste.as_ref()) {
            return target.block().map(QueuedKeyTarget::Pane);
        }
        Some(self.addressed.as_deref().map_or(QueuedKeyTarget::Focus, QueuedKeyTarget::Pane))
    }

    /// Keep the key before later navigation, even if its lane is busy.
    pub async fn send(mut self) {
        if self.ready.as_ref().and_then(|gate| gate.paste.as_ref()).is_some_and(|target| target.block().is_none()) {
            self.discard();
            return;
        }
        if self.pending.is_some() {
            let shared = &self.input.shared;
            if shared.ctl.connection() != self.lane.connection || !shared.ctl.is_up() {
                self.discard();
                return;
            }
            let (session, key) = *self.pending.take().unwrap();
            shared.submit_to(self.lane.clone(), &session, vec![Item::Key(key)]);
        } else {
            self.resolve(true, None);
        }
        if let Some(submitted) = self.submitted.take() {
            let _ = submitted.await;
        }
    }

    /// Abandons a key still waiting behind an ordered focus or input request.
    pub fn discard(mut self) {
        self.cancel(self.input.shared.capture(self.lane.connection));
    }

    fn resolve(&mut self, send: bool, capture: Option<u64>) -> Option<u64> {
        let ready = self.ready.take()?;
        let shared = &self.input.shared;
        #[cfg(test)]
        if let Some(run) = tests::BEFORE_DEFERRED_KEY_LOCK.take() {
            run();
        }
        let mut state = shared.state.lock().unwrap();
        // A pump must not consume the cancelled key before we can observe it.
        let send = send
            && ready.paste.as_ref().is_none_or(|target| {
                target.block().is_some_and(|block| {
                    state.unavailable.0 != self.lane.connection || !state.unavailable.1.contains(block)
                })
            });
        ready.send.set(send).ok()?;
        let State { lanes, order, .. } = &mut *state;
        let finished = order.finished;
        let mut discarded = None;
        if let Entry::Occupied(mut lane) = lanes.entry(self.lane.clone()) {
            discarded = capture.filter(|_| {
                lane.get().queue.iter().any(|item| {
                    matches!(item, Item::Key(key) if key.ready.as_ref().is_some_and(|queued| Arc::ptr_eq(queued, &ready)))
                })
            });
            shared.pump(&self.lane, lane.get_mut(), order);
            if lane.get().idle() {
                lane.remove();
            }
        }
        shared.pump_waiting(lanes, order, finished);
        discarded
    }

    fn cancel(&mut self, capture: Option<u64>) {
        let discarded = if let Some(pending) = self.pending.take() {
            let shared = &self.input.shared;
            let mut state = shared.state.lock().unwrap();
            let State { lanes, order, .. } = &mut *state;
            let finished = order.finished;
            order.finish_key(self.lane.connection, &pending.1);
            shared.pump_waiting(lanes, order, finished);
            capture
        } else {
            self.resolve(false, capture)
        };
        self.input.shared.failure(self.lane.connection, discarded, InputFailure::WaitingDiscarded);
    }
}

impl Drop for DeferredFocusKey {
    fn drop(&mut self) {
        self.cancel(None);
    }
}
