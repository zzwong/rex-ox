use super::*;

impl Shared {
    pub(super) fn capture(&self, connection: u64) -> Option<u64> {
        self.observer.as_ref()?.capture(connection)
    }

    pub(super) fn failure(&self, connection: u64, capture: Option<u64>, failure: InputFailure) {
        if let Some((observer, capture)) = self.observer.as_ref().zip(capture) {
            observer.failure(connection, capture, failure);
        }
    }

    pub(super) fn note_failure(&self, connection: u64, failure: InputFailure) {
        self.failure(connection, self.capture(connection), failure);
    }

    pub(super) fn submit(
        self: &Arc<Self>,
        connection: u64,
        session_id: &str,
        block_id: &str,
        items: Vec<Item>,
    ) -> bool {
        self.submit_to(LaneId::block(connection, block_id), session_id, items)
    }

    pub(super) fn submit_to(self: &Arc<Self>, id: LaneId, session_id: &str, items: Vec<Item>) -> bool {
        self.submit_items(id, session_id, items, false)
    }

    pub(super) fn is_live(&self, connection: u64) -> bool {
        self.ctl.is_up() && self.ctl.connection() == connection
    }

    pub(super) fn submit_items(
        self: &Arc<Self>,
        id: LaneId,
        session_id: &str,
        items: Vec<Item>,
        require_idle: bool,
    ) -> bool {
        if items.is_empty() {
            return false;
        }
        let size = items.iter().map(Item::size).sum::<usize>();
        let (report, capture) = {
            let mut state = self.state.lock().unwrap();
            let State { lanes, order, told, closed, submissions, unavailable, focus } = &mut *state;
            if *closed || (require_idle && lanes.get(&id).is_some_and(|lane| !lane.idle())) {
                return false;
            }
            let blocked = unavailable.0 == id.connection
                && match &id.target {
                    LaneTarget::Block(block) => unavailable.1.contains(block),
                    LaneTarget::Focus(session) => {
                        let focused_unavailable = focus.as_ref().is_some_and(|(c, s, block)| {
                            *c == id.connection
                                && s == session
                                && block.as_ref().is_some_and(|b| unavailable.1.contains(b))
                        });
                        items.iter().any(|item| match item {
                            Item::Key(key) => {
                                key.block().map_or(focused_unavailable, |block| unavailable.1.contains(block))
                            }
                            _ => false,
                        })
                    }
                };
            if blocked {
                let finished = order.finished;
                for item in items {
                    match item {
                        Item::Key(key) => order.finish_key(id.connection, &key),
                        Item::Mouse(MouseReport::Press { press, .. }) => finish_mouse_press(press, false, order),
                        Item::Bytes { paste_end: Some(paste_end), .. }
                        | Item::TextDrop { paste_end: Some(paste_end), .. } => {
                            let _ = paste_end.send(PasteWrite::Failed);
                        }
                        _ => {}
                    }
                }
                self.pump_waiting(lanes, order, finished);
                return false;
            }
            // A key behind a paste or focus change might not reach pump until after reconnect.
            if let [Item::Key(key)] = items.as_slice()
                && !self.is_live(id.connection)
            {
                let finished = order.finished;
                order.finish_key(id.connection, key);
                self.pump_waiting(lanes, order, finished);
                drop(state);
                if key.kind() == Kind::Key {
                    self.note_failure(id.connection, InputFailure::NotSubmitted);
                    (self.report)(KEY_NOT_SENT.into());
                }
                return false;
            }
            let entry = lanes.entry(id.clone());
            let mut entry = match entry {
                Entry::Occupied(entry) => entry,
                Entry::Vacant(entry) => entry.insert_entry(Lane {
                    session: session_id.to_owned(),
                    busy: Busy::Idle,
                    queue: VecDeque::new(),
                    queued: 0,
                    waiting_for_order: false,
                }),
            };
            let lane = entry.get_mut();
            if !lane.can_queue(size) {
                let capture = self.capture(id.connection).filter(|_| items.iter().any(Item::is_waiting_input));
                let finished = order.finished;
                for item in items {
                    if let Item::Key(key) = item {
                        order.finish_key(id.connection, &key);
                    }
                }
                self.pump_waiting(lanes, order, finished);
                (tell(told, QUEUE_FULL.into()), capture)
            } else {
                let finished = order.finished;
                *submissions += 1;
                lane.queued += size;
                lane.queue.reserve(items.len());
                for mut item in items {
                    match &mut item {
                        Item::Key(key) => order.enqueue(id.connection, key),
                        Item::ReservedPaste { first, .. } => {
                            // The first paste keeps its allowance even if more input queues behind it.
                            *first = lane.queue.is_empty();
                        }
                        _ => {}
                    }
                    lane.queue.push_back(item);
                }
                self.pump(&id, lane, order);
                if lane.idle() {
                    entry.remove();
                }
                self.pump_waiting(lanes, order, finished);
                return true;
            }
        };
        self.failure(id.connection, capture, InputFailure::NotSubmitted);
        if let Some(msg) = report {
            (self.report)(msg);
        }
        false
    }

    pub(super) fn resolve_paste(
        self: &Arc<Self>,
        id: &LaneId,
        slot: &Arc<()>,
        mut items: Vec<Item>,
        safety_cancel: bool,
    ) -> bool {
        let mut accepted = false;
        let (report, rejected, discarded) = {
            let mut state = self.state.lock().unwrap();
            let State { lanes, order, told, .. } = &mut *state;
            let Some(lane) = lanes.get_mut(id) else { return false };
            let is_slot =
                |item: &Item| matches!(item, Item::ReservedPaste { slot: queued, .. } if Arc::ptr_eq(slot, queued));
            let Some(index) = lane.queue.iter().position(is_slot) else { return false };
            let finished = order.finished;
            let Some(Item::ReservedPaste { first, finished: paste_done, .. }) = lane.queue.remove(index) else {
                unreachable!()
            };
            lane.queued -= RESERVATION_SIZE;
            let mut rejected = None;
            let mut discarded = None;
            let report = if !self.is_live(id.connection) {
                if safety_cancel {
                    let _ = paste_done.send(PasteWrite::Failed);
                }
                let lost = !lane.queue.is_empty() || !items.is_empty();
                let capture = self.capture(id.connection);
                rejected = capture.filter(|_| !items.is_empty());
                discarded = lane.discard_queue(id.connection, order, false, capture);
                if lost { tell(told, CONNECTION_LOST.into()) } else { None }
            } else if safety_cancel {
                discarded = lane.discard_from(index, id.connection, order, true, self.capture(id.connection));
                let _ = paste_done.send(PasteWrite::Failed);
                self.pump(id, lane, order);
                None
            } else {
                let size = items.iter().map(Item::size).sum::<usize>();
                let report = if items.is_empty() {
                    None
                } else if !first && lane.queued + size > MOST_QUEUED {
                    rejected = self.capture(id.connection);
                    tell(told, QUEUE_FULL.into())
                } else {
                    let Some(Item::Bytes { paste_end, .. } | Item::TextDrop { paste_end, .. }) = items.last_mut()
                    else {
                        unreachable!()
                    };
                    *paste_end = Some(paste_done);
                    let count = items.len();
                    lane.queued += size;
                    lane.queue.extend(items);
                    // Move the pieces into the slot without inserting each one separately.
                    lane.queue.make_contiguous()[index..].rotate_right(count);
                    accepted = true;
                    None
                };
                self.pump(id, lane, order);
                report
            };
            if lane.idle() {
                lanes.remove(id);
            }
            self.pump_waiting(lanes, order, finished);
            (report, rejected, discarded)
        };
        self.failure(id.connection, rejected, InputFailure::NotSubmitted);
        self.failure(id.connection, discarded, InputFailure::WaitingDiscarded);
        if let Some(msg) = report {
            (self.report)(msg);
        }
        accepted
    }

    pub(super) fn offline(&self, connection: u64) {
        let (report, capture) = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            (tell(&mut state.told, "terminal input was dropped: not connected".into()), self.capture(connection))
        };
        self.failure(connection, capture, InputFailure::NotSubmitted);
        if let Some(msg) = report {
            (self.report)(msg);
        }
    }

    /// Sends what the lane's state allows, front first.
    pub(super) fn pump(self: &Arc<Self>, id: &LaneId, lane: &mut Lane, order: &mut InputOrder) {
        let connection = id.connection;
        lane.waiting_for_order = false;
        loop {
            match lane.queue.front() {
                Some(Item::Key(key)) if matches!(lane.busy, Busy::Idle | Busy::Keys(_)) => {
                    // Ordered keys also pass here when the worker releases them. A key
                    // can still be waiting on a physical release at that point.
                    let stale = key.focus_epoch.is_some_and(|epoch| epoch != order.focus_epoch);
                    // A confirmed key-down still needs its key-up, even if focus
                    // changed while the press was in flight. Never guess a pane.
                    let release_block = match (&key.pair, &id.target) {
                        (KeyPair::Release(_), LaneTarget::Block(block)) if stale => Some(block),
                        _ => None,
                    };
                    let ready = if stale && release_block.is_none() {
                        Some(false)
                    } else {
                        key.ready.as_ref().map_or(Some(true), |r| r.send.get().copied())
                    };
                    match ready {
                        None => return,
                        Some(false) => {
                            let Some(Item::Key(key)) = lane.queue.pop_front() else { unreachable!() };
                            order.finish_key(connection, &key);
                            lane.queued -= KEY_SIZE;
                            continue;
                        }
                        Some(true) => {}
                    }
                    if order.waits(connection, key) {
                        lane.waiting_for_order = true;
                        return;
                    }
                    if matches!(&key.pair, KeyPair::Release(press) if press.reached_terminal.get().is_none()) {
                        return;
                    }
                    let Some(Item::Key(mut key)) = lane.queue.pop_front() else { unreachable!() };
                    lane.queued -= KEY_SIZE;
                    order.finish_key(connection, &key);
                    if let Some(target) = key.paste_target() {
                        let Some(block) = target.block() else { continue };
                        key.payload["block_id"] = json!(block);
                    } else if let Some(block) = release_block {
                        key.payload["block_id"] = json!(block);
                    }
                    let kind = key.kind();
                    let press = match key.pair {
                        KeyPair::Release(press) if press.reached_terminal.get() == Some(&false) => continue,
                        KeyPair::Press(press) => Some(press),
                        _ => None,
                    };
                    lane.busy = Busy::Keys(if let Busy::Keys(n) = lane.busy { n + 1 } else { 1 });
                    self.start(id, kind, key.payload, press, Vec::new(), key.outcome_known);
                    if let Some(sent) = key.submitted {
                        let _ = sent.send(());
                    }
                }
                Some(Item::Fence(_)) if matches!(lane.busy, Busy::Idle) => {
                    let Some(Item::Fence(done)) = lane.queue.pop_front() else { unreachable!() };
                    lane.queued -= RESERVATION_SIZE;
                    let _ = done.send(());
                }
                Some(Item::Mouse(report)) if matches!(lane.busy, Busy::Idle) => {
                    let live = self.is_live(connection);
                    if live && report.waiting() {
                        lane.waiting_for_order = true;
                        return;
                    }
                    let item = lane.queue.pop_front().unwrap();
                    lane.queued -= item.size();
                    let Item::Mouse(report) = item else { unreachable!() };
                    if !live {
                        if let MouseReport::Press { press, .. } = report {
                            finish_mouse_press(press, false, order);
                        }
                        continue;
                    }
                    match &report {
                        MouseReport::Press { press, .. } if !press.cancelled() => {
                            lane.busy = Busy::Write { paste_end: None, mouse_press: Some(press.clone()) };
                        }
                        MouseReport::Press { press, .. } => {
                            finish_mouse_press(press.clone(), false, order);
                            continue;
                        }
                        MouseReport::Motion { press, .. } if press.confirmed() => {
                            lane.busy = Busy::Write { paste_end: None, mouse_press: None };
                        }
                        MouseReport::Release(release) if release.take() => {
                            lane.busy = Busy::Write { paste_end: None, mouse_press: None };
                        }
                        _ => continue,
                    }
                    self.start_write(id, &lane.session, report.bytes(), Vec::new());
                    return;
                }
                Some(Item::TextDrop { .. }) if matches!(lane.busy, Busy::Idle) => {
                    let LaneTarget::Block(block) = &id.target else { unreachable!() };
                    let Some(Item::TextDrop { text, paste_end }) = lane.queue.pop_front() else { unreachable!() };
                    lane.queued -= text.len();
                    let commit = Arc::new(TransferCommit::default());
                    lane.busy = Busy::TextDrop { paste_end, commit: commit.clone() };
                    let capture = self.capture(connection);
                    let answer = text::send(&self.ctl, connection, &lane.session, block, text, commit.clone());
                    let (shared, id) = (self.clone(), id.clone());
                    self.rt.spawn(async move {
                        shared.answered(&id, Kind::Write, answer.await, None, capture, Some(commit));
                    });
                    return;
                }
                Some(Item::Bytes { .. }) if matches!(lane.busy, Busy::Idle) => {
                    let LaneTarget::Block(block_id) = &id.target else { unreachable!() };
                    // Disconnected, the request fails whatever its size.
                    let budget = budget(&self.ctl, &lane.session, block_id).unwrap_or(0);
                    let (mut data, mut used, mut receipts) = (Vec::new(), 0, Vec::new());
                    let mut paste_end = None;
                    while let Some(&Item::Bytes { len, .. }) = lane.queue.front() {
                        if !data.is_empty() && used + len > budget {
                            break;
                        }
                        let Some(Item::Bytes { bytes, paste_end: ends, receipt, .. }) = lane.queue.pop_front() else {
                            unreachable!()
                        };
                        used += len;
                        lane.queued -= bytes.len();
                        data.extend(bytes);
                        receipts.extend(receipt);
                        if ends.is_some() {
                            paste_end = ends;
                            break;
                        }
                    }
                    lane.busy = Busy::Write { paste_end, mouse_press: None };
                    self.start_write(id, &lane.session, &data, receipts);
                    return;
                }
                _ => return,
            }
        }
    }

    pub(super) fn pump_waiting(
        self: &Arc<Self>,
        lanes: &mut HashMap<LaneId, Lane>,
        order: &mut InputOrder,
        mut finished: u64,
    ) {
        // A woken lane can settle a report or send a key and unblock another lane.
        while finished != order.finished {
            finished = order.finished;
            lanes.retain(|id, lane| {
                if lane.waiting_for_order {
                    self.pump(id, lane, order);
                }
                !lane.idle()
            });
        }
    }

    fn start_write(self: &Arc<Self>, id: &LaneId, session_id: &str, bytes: &[u8], receipts: Vec<oneshot::Sender<()>>) {
        let LaneTarget::Block(block_id) = &id.target else { unreachable!() };
        let args = json!({"data": String::from_utf8_lossy(bytes)});
        let payload = json!({"session_id": session_id, "block_id": block_id, "method": "write", "args": args});
        self.start(id, Kind::Write, payload, None, receipts, None);
    }

    fn start(
        self: &Arc<Self>,
        id: &LaneId,
        kind: Kind,
        payload: Value,
        press: Option<PendingPress>,
        receipts: Vec<oneshot::Sender<()>>,
        outcome_known: Option<oneshot::Sender<bool>>,
    ) {
        let method = match kind {
            Kind::Write => "block.method",
            Kind::Key | Kind::Release => "client.key",
        };
        let (sent, mut dispatched) = if receipts.is_empty() {
            (None, None)
        } else {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        };
        let capture = self.capture(id.connection);
        let answer = self.ctl.request_on_connection_with_dispatch(id.connection, method, payload, sent);
        let shared = self.clone();
        let id = id.clone();
        self.rt.spawn(async move {
            let result = answer.await;
            // A socket write isn't enough if Rex explicitly refused the input.
            if result.is_ok()
                || (result.as_ref().is_err_and(is_outcome_unknown)
                    && dispatched.as_mut().is_some_and(|rx| rx.try_recv().is_ok()))
            {
                for receipt in receipts {
                    let _ = receipt.send(());
                }
            }
            if let Some(known) = outcome_known {
                let _ = known.send(!result.as_ref().is_err_and(is_outcome_unknown));
            }
            shared.answered(&id, kind, result, press, capture, None);
        });
    }

    fn answered(
        self: &Arc<Self>,
        id: &LaneId,
        kind: Kind,
        result: Result<Value>,
        press: Option<PendingPress>,
        capture: Option<u64>,
        drop_commit: Option<Arc<TransferCommit>>,
    ) {
        let failure = capture.and_then(|_| result.as_ref().err().map(InputFailure::classify));
        let key_notice = if kind == Kind::Key {
            result.as_ref().err().and_then(rpc_error_code).map(|code| match code {
                "not_found" if matches!(id.target, LaneTarget::Block(_)) => KEY_PANE_GONE,
                "timeout" => "The shortcut took too long. Check its script.",
                "internal" => "The shortcut failed. Check its script.",
                _ => "Rex rejected the key. Check the pane and try again.",
            })
        } else {
            None
        };
        let (report, discarded) = {
            let mut state = self.state.lock().unwrap();
            // Cancellation retires the lane immediately; its next request owns any new queue.
            if drop_commit.is_some_and(|commit| commit.cancelled()) {
                return;
            }
            if let Some(press) = press {
                let reaches_terminal = result.as_ref().is_ok_and(|value| value["handled"].as_bool() != Some(true));
                let _ = press.0.reached_terminal.set(reaches_terminal);
            }
            let State { lanes, order, told, .. } = &mut *state;
            let finished = order.finished;
            let Some(lane) = lanes.get_mut(id) else { return };
            let paste_end = match std::mem::replace(&mut lane.busy, Busy::Idle) {
                Busy::Write { paste_end, mouse_press } => {
                    if let Some(ack) = mouse_press {
                        finish_mouse_press(ack, result.is_ok(), order);
                    }
                    paste_end
                }
                Busy::TextDrop { paste_end, .. } => paste_end,
                Busy::Keys(n) if n > 1 => {
                    lane.busy = Busy::Keys(n - 1);
                    None
                }
                _ => None,
            };
            let refused_key = kind == Kind::Key && result.as_ref().is_err_and(is_not_submitted);
            let uncertain_key = kind == Kind::Key && result.as_ref().is_err_and(is_outcome_unknown);
            let uncertain_paste = result.as_ref().is_err_and(|e| e.is::<text::Unconfirmed>());
            let failed = match result {
                Ok(_) => {
                    *told = false;
                    None
                }
                // A settled refusal doesn't break ordering. Report it without
                // discarding the inputs that follow or replaying the key.
                Err(e) if kind != Kind::Write && rpc_error_code(&e).is_some() => None,
                Err(_) if refused_key => Some(KEY_NOT_SENT.into()),
                Err(_) if uncertain_key => Some(KEY_UNCONFIRMED.into()),
                // A failed key-up doesn't mean the terminal missed the press.
                Err(e) if kind == Kind::Release && is_not_submitted(&e) => Some("Key release not sent.".into()),
                Err(e) if kind == Kind::Release && is_outcome_unknown(&e) => {
                    Some("Couldn't confirm the key was released.".into())
                }
                Err(_) if uncertain_paste => Some(PASTE_UNCONFIRMED.into()),
                Err(e) if is_unanswered(&e) => {
                    Some(format!("terminal input was dropped: {e:#}; the last of it may still arrive"))
                }
                Err(e) => Some(format!("terminal input was dropped: {e:#}")),
            }
            .or_else(|| (!lane.queue.is_empty() && !self.is_live(id.connection)).then(|| CONNECTION_LOST.to_owned()));
            let outcome = if failed.is_some() { PasteWrite::Failed } else { PasteWrite::Acknowledged };
            let (report, discarded) = match failed {
                Some(msg) => {
                    let capture = self.capture(id.connection);
                    let discarded = lane.discard_queue(id.connection, order, self.is_live(id.connection), capture);
                    // A new press can replace an earlier notice even if nothing was acknowledged.
                    let notice = if refused_key || uncertain_key || uncertain_paste {
                        *told |= uncertain_key || uncertain_paste;
                        Some(msg)
                    } else {
                        tell(told, msg)
                    };
                    (notice, discarded)
                }
                None => {
                    self.pump(id, lane, order);
                    (None, None)
                }
            };
            if let Some(paste_end) = paste_end {
                let _ = paste_end.send(outcome);
            }
            if lane.idle() {
                lanes.remove(id);
            }
            self.pump_waiting(lanes, order, finished);
            (report, discarded)
        };
        if let Some(failure) = failure {
            self.failure(id.connection, capture, failure);
        } else if let Some((observer, capture)) = self.observer.as_ref().zip(capture) {
            observer.recovered(id.connection, capture);
        }
        self.failure(id.connection, discarded, InputFailure::WaitingDiscarded);
        if let Some(msg) = report.or_else(|| key_notice.filter(|_| self.is_live(id.connection)).map(str::to_owned)) {
            (self.report)(msg);
        }
    }
}

impl Lane {
    pub(super) fn cancel_text_drop(&mut self) -> bool {
        let Busy::TextDrop { commit, paste_end } = &mut self.busy else { return false };
        if !commit.cancel_before_commit() {
            return false;
        }
        if let Some(done) = paste_end.take() {
            let _ = done.send(PasteWrite::Failed);
        }
        self.busy = Busy::Idle;
        true
    }

    fn can_queue(&self, size: usize) -> bool {
        self.queue.is_empty() || self.queued + size <= MOST_QUEUED
    }

    pub(super) fn discard_queue(
        &mut self,
        connection: u64,
        order: &mut InputOrder,
        live: bool,
        capture: Option<u64>,
    ) -> Option<u64> {
        self.discard_from(0, connection, order, live, capture)
    }

    fn discard_from(
        &mut self,
        index: usize,
        connection: u64,
        order: &mut InputOrder,
        live: bool,
        capture: Option<u64>,
    ) -> Option<u64> {
        let mut discarded = None;
        for item in self.queue.drain(index..) {
            self.queued -= item.size();
            if capture.is_some() && item.is_waiting_input() {
                discarded = capture;
            }
            match item {
                Item::Key(key) => order.finish_key(connection, &key),
                Item::Mouse(MouseReport::Press { press, .. }) => finish_mouse_press(press, false, order),
                // Only connection loss can leave an unsent release eligible for recovery.
                Item::Mouse(MouseReport::Release(release)) if live => release.cancel(),
                // An earlier chunk failed while the completion was still queued with the last chunk.
                Item::Bytes { paste_end: Some(paste_end), .. } | Item::TextDrop { paste_end: Some(paste_end), .. } => {
                    let _ = paste_end.send(PasteWrite::Failed);
                }
                _ => {}
            }
        }
        if self.queue.is_empty() {
            self.waiting_for_order = false;
        }
        discarded
    }

    pub(super) fn idle(&self) -> bool {
        matches!(self.busy, Busy::Idle) && self.queue.is_empty()
    }
}

fn finish_mouse_press(press: Arc<MousePress>, delivered: bool, order: &mut InputOrder) {
    press.settle(delivered);
    order.finished += 1;
}

fn tell(told: &mut bool, msg: String) -> Option<String> {
    (!std::mem::replace(told, true)).then_some(msg)
}
