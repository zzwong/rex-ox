//! Holds terminal keys typed after a relative focus request until Rex confirms which pane it focused.

use std::collections::VecDeque;

use rex_core::keys::RexKey;

use super::*;

#[cfg(test)]
mod tests;

const HOLD_TIME: Duration = Duration::from_secs(3);
/// Earlier Kitty repeats count toward `MOST_HELD_BYTES` only.
const MOST_HELD_KEYS: usize = 256;
const MOST_HELD_BYTES: usize = 16 << 10;
const MOST_SEEN_VIEWS: usize = 16;
pub(super) const KEYS_UNCONFIRMED: &str = "Keys not sent. Rex did not confirm which pane has focus.";
pub(super) const KEYS_OVERFLOW: &str = "Keys not sent. Too much typing while waiting for Rex to focus the pane.";
pub(super) const PASTE_UNCONFIRMED: &str = "Paste not sent. Rex has not confirmed which pane has focus.";

pub(super) struct RelativeFocus {
    request: u64,
    connection: u64,
    session: String,
    prediction: Option<String>,
    deadline: Instant,
    replied: Option<u64>,
    seen: VecDeque<Seen>,
    keys: Vec<Held>,
    /// Held events other than earlier repeats, which a key held down for the whole wait can fill.
    events: usize,
    bytes: usize,
    /// Input after a refusal reaches no pane until this hold ends.
    refused: Option<&'static str>,
    /// Presses sent before the move whose release waits behind held keys.
    earlier: HashMap<u32, KeyHold>,
}

/// A view applied during the hold, as it stood when applied; recovery later must not make it eligible.
struct Seen {
    revision: u64,
    focused: Option<String>,
    eligible: bool,
}

/// What showed when a key was typed: the applied view and the painted frame can each lag the other.
struct Shown {
    revision: u64,
    focused: Option<String>,
}

enum Held {
    Key {
        code: Option<u32>,
        kind: KeyEventKind,
        key: RexKey,
        shown: [Shown; 2],
    },
    /// A repeat or release of a press sent to `block` before the move.
    Earlier {
        code: u32,
        block: String,
        kind: KeyEventKind,
        key: RexKey,
    },
}

pub(super) struct Reply {
    request: u64,
    connection: u64,
    method: String,
    result: Result<Value>,
}

#[cfg(test)]
impl Reply {
    pub(super) fn refused(&self) -> bool {
        self.result.is_err()
    }
}

impl App {
    pub(super) fn request_relative_focus(&mut self, connection: u64, focus: FocusRequest) {
        self.supersede_pointer_focus();
        // Typing after the move belongs to the move, not to a pending create's source pane.
        self.shell_creates.follow_pointer_focus();
        let prediction = self.relative_focus_target(&focus);
        self.end_relative_focus(KEYS_UNCONFIRMED);
        self.reset_navigation();
        self.focus_requests = self.focus_requests.wrapping_add(1);
        let request = self.focus_requests;
        let mut hold = RelativeFocus {
            request,
            connection,
            session: self.attachment.session().to_owned(),
            prediction,
            deadline: Instant::now() + HOLD_TIME,
            replied: None,
            seen: VecDeque::new(),
            keys: Vec::new(),
            events: 0,
            bytes: 0,
            refused: None,
            earlier: HashMap::new(),
        };
        // A view read on an earlier connection may come from a restarted server with reused revisions.
        if self.attachment.accepted_on(connection) {
            hold.seen.push_back(self.seen_now());
        }
        let payload = focus.payload(&hold.session);
        self.relative_focus = Some(hold);
        let method = focus.method();
        let response = self.attachment.control().request_on_connection(connection, method, payload);
        let (tx, method) = (self.msg_tx.clone(), method.to_owned());
        self.tasks.spawn(async move {
            let result = response.await;
            let _ = tx.send(AppMsg::RelativeFocus(Reply { request, connection, method, result }));
        });
    }

    fn seen_now(&self) -> Seen {
        let focused = self.focused_block();
        let eligible =
            focused.as_deref().is_some_and(|block| self.is_terminal(block) && self.pane_availability(block).is_none());
        Seen { revision: self.attachment.revision(), focused, eligible }
    }

    /// The predicted pane, for availability checks and the origin of a further move.
    pub(super) fn pending_focus_block(&self) -> Option<&str> {
        let hold = self.relative_focus.as_ref()?;
        (hold.connection == self.attachment.generation() && hold.session == self.attachment.session())
            .then_some(hold.prediction.as_deref())
            .flatten()
    }

    /// Creates, pointer focus and navigation route their own input.
    pub(super) fn relative_focus_holds_input(&self) -> bool {
        self.relative_focus.is_some()
            && !self.navigation.holds_input()
            && self.shell_creates.source().is_none()
            && self.pending_pointer_focus().is_none()
    }

    /// Returns false if the key should take the usual route.
    pub(super) fn hold_relative_key(&mut self, k: &KeyEvent, info: &KeyInfo, connection: Option<u64>) -> bool {
        self.expire_relative_focus();
        if !self.relative_focus_holds_input() {
            return false;
        }
        let Some(hold) = &self.relative_focus else { return false };
        if !self.accepts(hold.connection) || hold.session != self.attachment.session() {
            self.end_relative_focus(KEYS_UNCONFIRMED);
            return false;
        }
        if connection != Some(hold.connection) || self.display.displayed() != connection {
            self.status = Some(KEY_NOT_SENT.into());
            self.dirty = true;
            return true;
        }
        if hold.prediction.as_deref().is_some_and(|block| self.pane_availability(block).is_some()) {
            return true;
        }
        if let Some(key) = keys::to_rex(k, info) {
            self.hold_relative(self.kitty_code(info), k.kind, key);
        }
        true
    }

    pub(super) fn hold_relative(&mut self, code: Option<u32>, kind: KeyEventKind, key: RexKey) {
        let bytes = key.key.len() + key.text.len();
        let shown = [
            Shown { revision: self.attachment.revision(), focused: self.focused_block() },
            Shown { revision: self.display.painted_revision(), focused: self.clipboard.painted_block.clone() },
        ];
        if self.admit_held(bytes, true) {
            if let (Some(code), KeyEventKind::Press) = (code, kind) {
                self.held_keys.insert(code, KeyPress::Relative { name: key.key.clone(), unshifted: key.unshifted });
            }
            self.relative_focus.as_mut().unwrap().keys.push(Held::Key { code, kind, key, shown });
        }
    }

    fn admit_held(&mut self, bytes: usize, counted: bool) -> bool {
        let Some(hold) = self.relative_focus.as_mut() else { return false };
        if let Some(reason) = hold.refused {
            self.status = Some(reason.into());
            self.dirty = true;
            return false;
        }
        if (counted && hold.events == MOST_HELD_KEYS) || bytes > MOST_HELD_BYTES - hold.bytes {
            self.refuse_relative_input(KEYS_OVERFLOW, true);
            return false;
        }
        hold.bytes += bytes;
        hold.events += usize::from(counted);
        true
    }

    /// Repeats and releases of earlier presses must not overtake held keys.
    pub(super) fn queues_earlier(&self) -> bool {
        self.relative_focus.as_ref().is_some_and(|hold| !hold.keys.is_empty())
    }

    pub(super) fn queue_earlier_repeat(&mut self, code: u32, block: String, key: RexKey) {
        if self.admit_held(key.key.len() + key.text.len(), false) {
            let kind = KeyEventKind::Repeat;
            self.relative_focus.as_mut().unwrap().keys.push(Held::Earlier { code, block, kind, key });
        }
    }

    /// Releases a press sent before the move, after any held keys.
    pub(super) fn release_earlier_press(&mut self, code: u32, block: String, press: KeyHold, key: RexKey) {
        if !self.queues_earlier() || !self.admit_held(key.key.len() + key.text.len(), true) {
            return press.release(key.to_json());
        }
        let hold = self.relative_focus.as_mut().unwrap();
        hold.earlier.insert(code, press);
        hold.keys.push(Held::Earlier { code, block, kind: KeyEventKind::Release, key });
    }

    /// Returns true if a paste can't keep its place behind held keys.
    pub(super) fn refuse_paste_for_relative_focus(&mut self) -> bool {
        self.expire_relative_focus();
        if !self.relative_focus_holds_input() {
            return false;
        }
        self.refuse_relative_input(PASTE_UNCONFIRMED, true);
        true
    }

    /// A paste too large to send still splits what was typed around it.
    pub(super) fn oversized_paste_for_relative_focus(&mut self) {
        if self.relative_focus_holds_input() {
            self.refuse_relative_input(PASTE_UNCONFIRMED, false);
        }
    }

    fn refuse_relative_input(&mut self, reason: &'static str, notice: bool) {
        let Some(hold) = self.relative_focus.as_mut() else { return };
        release_earlier(hold);
        hold.refused = Some(reason);
        self.held_keys.retain(|_, press| !matches!(press, KeyPress::Relative { .. }));
        if notice {
            self.status = Some(reason.into());
            self.dirty = true;
        }
    }

    /// Discards held keys, saying why if any were typed.
    pub(super) fn end_relative_focus(&mut self, reason: &'static str) {
        let Some(mut hold) = self.relative_focus.take() else { return };
        self.held_keys.retain(|_, press| !matches!(press, KeyPress::Relative { .. }));
        if hold.keys.iter().any(|held| matches!(held, Held::Key { .. })) {
            self.status = Some(reason.into());
            self.dirty = true;
        }
        release_earlier(&mut hold);
    }

    pub(super) fn expire_relative_focus(&mut self) {
        let Some(hold) = self.relative_focus.as_ref().filter(|hold| Instant::now() >= hold.deadline) else { return };
        let (connection, session, replied) = (hold.connection, hold.session.clone(), hold.replied);
        self.end_relative_focus(KEYS_UNCONFIRMED);
        // Rex is past the shown view, so refuse fresh input without the usual quick-refresh grace.
        if let Some(revision) = replied
            && self.accepts(connection)
            && self.attachment.note_change(connection, &session, revision)
        {
            self.relative_floor = Some((connection, session, revision));
            if !self.navigation.pending() {
                self.refresh_view(connection);
            }
        }
    }

    /// Until that revision is painted, the screen may show a pane Rex no longer focuses.
    pub(super) fn relative_floor_refuses_input(&mut self) -> bool {
        let Some((connection, session, revision)) = &self.relative_floor else { return false };
        let painted = self.display.displayed() == Some(*connection) && self.display.painted_revision() >= *revision;
        if painted || !self.accepts(*connection) || session != self.attachment.session() {
            self.relative_floor = None;
            return false;
        }
        true
    }

    pub(super) fn relative_focus_replied(&mut self, Reply { request, connection, method, result }: Reply) {
        let current =
            self.relative_focus.as_ref().is_some_and(|hold| hold.request == request && hold.connection == connection);
        let revision = match result {
            Ok(reply) => reply["revision"].as_u64(),
            Err(error) => {
                if self.accepts(connection) {
                    self.status = Some(format!("{method}: {error:#}"));
                    self.dirty = true;
                }
                None
            }
        };
        if !current {
            return;
        }
        let Some(revision) = revision else { return self.end_relative_focus(KEYS_UNCONFIRMED) };
        if let Some(hold) = self.relative_focus.as_mut() {
            hold.replied = Some(revision);
        }
        self.settle_relative_focus();
    }

    pub(super) fn relative_focus_viewed(&mut self) {
        let seen = self.seen_now();
        let Some(hold) = self.relative_focus.as_mut() else { return };
        if hold.seen.len() == MOST_SEEN_VIEWS {
            hold.seen.pop_front();
        }
        hold.seen.push_back(seen);
        let blocks: HashSet<String> = hold
            .seen
            .iter()
            .filter_map(|seen| seen.focused.clone())
            .chain(hold.keys.iter().filter_map(|held| match held {
                Held::Earlier { block, .. } => Some(block.clone()),
                Held::Key { .. } => None,
            }))
            .collect();
        // A view between the matching one and now can show the pane gone, even with no event for it.
        for block in blocks {
            if !self.is_terminal(&block) || self.pane_availability(&block).is_some() {
                self.relative_target_lost(&block);
            }
        }
        self.settle_relative_focus();
    }

    /// A pane that closed or changed availability can't take keys held before it did.
    pub(super) fn relative_target_lost(&mut self, block: &str) {
        let Some(hold) = self.relative_focus.as_mut() else { return };
        for seen in hold.seen.iter_mut().filter(|seen| seen.focused.as_deref() == Some(block)) {
            seen.eligible = false;
        }
        let earlier = &mut hold.earlier;
        hold.keys.retain(|held| match held {
            Held::Earlier { code, block: sent_to, .. } if sent_to == block => {
                earlier.remove(code);
                false
            }
            _ => true,
        });
    }

    /// Only the view at the reply's revision says which pane this request focused; a later one may show a peer's move.
    fn settle_relative_focus(&mut self) {
        self.expire_relative_focus();
        let Some(hold) = &self.relative_focus else { return };
        if self.current_input_view() != Some(hold.connection)
            || hold.session != self.attachment.session()
            || self.attachment.is_closed()
        {
            return self.end_relative_focus(KEYS_UNCONFIRMED);
        }
        let Some(revision) = hold.replied else { return };
        let Some(confirmed) = hold.seen.iter().find(|seen| seen.revision == revision) else {
            if self.attachment.revision() > revision {
                self.end_relative_focus(KEYS_UNCONFIRMED);
            }
            return;
        };
        let target = confirmed
            .focused
            .clone()
            .filter(|block| confirmed.eligible && self.is_terminal(block) && self.pane_availability(block).is_none());
        match target.filter(|_| hold.refused.is_none()) {
            Some(block) => {
                let hold = self.relative_focus.take().unwrap();
                self.deliver_relative_keys(hold, revision, &block);
            }
            None => self.end_relative_focus(KEYS_UNCONFIRMED),
        }
    }

    fn deliver_relative_keys(&mut self, hold: RelativeFocus, revision: u64, block: &str) {
        let RelativeFocus { connection, keys, mut earlier, .. } = hold;
        // A key typed while a later view or frame showed another pane was meant for that pane.
        let meant_here = |shown: &[Shown; 2]| {
            shown.iter().all(|shown| shown.revision <= revision || shown.focused.as_deref() == Some(block))
        };
        let session = self.attachment.session().to_owned();
        let mut presses = HashMap::new();
        let mut dropped = false;
        for held in keys {
            match held {
                Held::Earlier { code, kind: KeyEventKind::Release, key, .. } => {
                    if let Some(press) = earlier.remove(&code) {
                        press.release(key.to_json());
                    }
                }
                Held::Earlier { code, block: sent_to, key, .. } => {
                    match (earlier.get(&code), self.held_keys.get(&code)) {
                        (Some(press), _) => press.repeat(key.to_json(), &[]),
                        (None, Some(KeyPress::Terminal { hold: press, block, .. })) if *block == sent_to => {
                            press.repeat(key.to_json(), &[]);
                        }
                        _ => {}
                    }
                }
                Held::Key { code, kind, key, shown } => {
                    if kind == KeyEventKind::Press && !meant_here(&shown) {
                        dropped = true;
                        continue;
                    }
                    let Some(code) = code else {
                        self.input.key_to_block_on_connection(connection, &session, block, key.to_json(), &[]);
                        continue;
                    };
                    match kind {
                        KeyEventKind::Press => {
                            let (name, unshifted) = (key.key.clone(), key.unshifted);
                            if let Some(press) =
                                self.input.hold_key_on_connection(connection, &session, block, key.to_json(), code)
                            {
                                presses.insert(code, (press, name, unshifted));
                            }
                        }
                        KeyEventKind::Repeat => {
                            if let Some((press, ..)) = presses.get(&code) {
                                press.repeat(key.to_json(), &[]);
                            }
                        }
                        KeyEventKind::Release => {
                            if let Some((press, ..)) = presses.remove(&code) {
                                press.release(key.to_json());
                            }
                        }
                    }
                }
            }
        }
        if dropped {
            self.status = Some(KEYS_UNCONFIRMED.into());
            self.dirty = true;
        }
        // Keys still down keep their confirmed pane for later repeats and the release.
        self.held_keys.retain(|code, press| {
            if !matches!(press, KeyPress::Relative { .. }) {
                return true;
            }
            let Some((hold, name, unshifted)) = presses.remove(code) else { return false };
            *press = KeyPress::Terminal { hold, block: block.to_owned(), name, unshifted };
            true
        });
    }
}

/// Earlier presses already reached their pane, so their releases go even when held keys don't.
fn release_earlier(hold: &mut RelativeFocus) {
    for held in hold.keys.drain(..) {
        if let Held::Earlier { code, kind: KeyEventKind::Release, key, .. } = held
            && let Some(press) = hold.earlier.remove(&code)
        {
            press.release(key.to_json());
        }
    }
    hold.events = 0;
    hold.bytes = 0;
}
