//! Holds terminal keys typed after a relative focus request until Rex confirms which pane it focused.

use std::collections::VecDeque;

use rex_core::keys::RexKey;

use super::*;

#[cfg(test)]
mod tests;

const HOLD_TIME: Duration = Duration::from_secs(3);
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
    /// The focused pane of each view applied since the request, by revision.
    seen: VecDeque<(u64, Option<String>)>,
    read: bool,
    keys: Vec<HeldKey>,
    bytes: usize,
    /// Input after a refusal reaches no pane until this hold ends.
    refused: Option<&'static str>,
}

struct HeldKey {
    code: Option<u32>,
    kind: KeyEventKind,
    key: RexKey,
}

pub(super) struct Reply {
    request: u64,
    connection: u64,
    method: String,
    result: Result<Value>,
}

impl App {
    pub(super) fn request_relative_focus(&mut self, connection: u64, method: &str, payload: Value) {
        self.supersede_pointer_focus();
        let prediction = self.relative_focus_target(method, &payload);
        self.end_relative_focus(KEYS_UNCONFIRMED);
        self.reset_navigation();
        self.focus_requests = self.focus_requests.wrapping_add(1);
        let request = self.focus_requests;
        self.relative_focus = Some(RelativeFocus {
            request,
            connection,
            session: self.attachment.session().to_owned(),
            prediction,
            deadline: Instant::now() + HOLD_TIME,
            replied: None,
            seen: VecDeque::from([(self.attachment.revision(), self.focused_block())]),
            read: false,
            keys: Vec::new(),
            bytes: 0,
            refused: None,
        });
        let response = self.attachment.control().request_on_connection(connection, method, payload);
        let (tx, method) = (self.msg_tx.clone(), method.to_owned());
        self.tasks.spawn(async move {
            let result = response.await;
            let _ = tx.send(AppMsg::RelativeFocus(Reply { request, connection, method, result }));
        });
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
        let Some(hold) = self.relative_focus.as_mut() else { return };
        if let Some(reason) = hold.refused {
            self.status = Some(reason.into());
            self.dirty = true;
            return;
        }
        let bytes = key.key.len() + key.text.len();
        if hold.keys.len() == MOST_HELD_KEYS || bytes > MOST_HELD_BYTES - hold.bytes {
            self.refuse_relative_input(KEYS_OVERFLOW);
            return;
        }
        if let (Some(code), KeyEventKind::Press) = (code, kind) {
            self.held_keys.insert(code, KeyPress::Relative { name: key.key.clone(), unshifted: key.unshifted });
        }
        hold.bytes += bytes;
        hold.keys.push(HeldKey { code, kind, key });
        self.settle_relative_focus();
    }

    /// Returns true if a paste can't keep its place behind held keys.
    pub(super) fn refuse_paste_for_relative_focus(&mut self) -> bool {
        self.expire_relative_focus();
        if !self.relative_focus_holds_input() {
            return false;
        }
        self.refuse_relative_input(PASTE_UNCONFIRMED);
        true
    }

    fn refuse_relative_input(&mut self, reason: &'static str) {
        let Some(hold) = self.relative_focus.as_mut() else { return };
        hold.keys.clear();
        hold.refused = Some(reason);
        self.held_keys.retain(|_, press| !matches!(press, KeyPress::Relative { .. }));
        self.status = Some(reason.into());
        self.dirty = true;
    }

    /// Discards held keys, saying why if any were typed.
    pub(super) fn end_relative_focus(&mut self, reason: &'static str) {
        let Some(hold) = self.relative_focus.take() else { return };
        self.held_keys.retain(|_, press| !matches!(press, KeyPress::Relative { .. }));
        if !hold.keys.is_empty() {
            self.status = Some(reason.into());
            self.dirty = true;
        }
    }

    pub(super) fn expire_relative_focus(&mut self) {
        if self.relative_focus.as_ref().is_some_and(|hold| Instant::now() >= hold.deadline) {
            self.end_relative_focus(KEYS_UNCONFIRMED);
        }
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
        let seen = (self.attachment.revision(), self.focused_block());
        if let Some(hold) = self.relative_focus.as_mut() {
            if hold.seen.len() == MOST_SEEN_VIEWS {
                hold.seen.pop_front();
            }
            hold.seen.push_back(seen);
        }
        self.settle_relative_focus();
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
        if let Some((_, focused)) = hold.seen.iter().find(|(seen, _)| *seen == revision) {
            let target =
                focused.clone().filter(|block| self.is_terminal(block) && self.pane_availability(block).is_none());
            let hold = self.relative_focus.take().unwrap();
            match target.filter(|_| hold.refused.is_none()) {
                Some(block) => self.deliver_relative_keys(hold.connection, &block, hold.keys),
                None => self.held_keys.retain(|_, press| !matches!(press, KeyPress::Relative { .. })),
            }
            return;
        }
        if self.attachment.revision() > revision {
            return self.end_relative_focus(KEYS_UNCONFIRMED);
        }
        // A delayed announcement must not leave held keys waiting for the deadline.
        if !hold.read
            && !hold.keys.is_empty()
            && !self.attachment.newer_announced(&hold.session, revision.saturating_sub(1))
        {
            let connection = hold.connection;
            self.relative_focus.as_mut().unwrap().read = true;
            self.refresh_view(connection);
        }
    }

    fn deliver_relative_keys(&mut self, connection: u64, block: &str, keys: Vec<HeldKey>) {
        let session = self.attachment.session().to_owned();
        let mut presses = HashMap::new();
        for HeldKey { code, kind, key } in keys {
            let Some(code) = code else {
                self.input.key_to_block_on_connection(connection, &session, block, key.to_json(), &[]);
                continue;
            };
            match kind {
                KeyEventKind::Press => {
                    let (name, unshifted) = (key.key.clone(), key.unshifted);
                    if let Some(hold) =
                        self.input.hold_key_on_connection(connection, &session, block, key.to_json(), code)
                    {
                        presses.insert(code, (hold, name, unshifted));
                    }
                }
                KeyEventKind::Repeat => {
                    if let Some((hold, ..)) = presses.get(&code) {
                        hold.repeat(key.to_json(), &[]);
                    }
                }
                KeyEventKind::Release => {
                    if let Some((hold, ..)) = presses.remove(&code) {
                        hold.release(key.to_json());
                    }
                }
            }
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
