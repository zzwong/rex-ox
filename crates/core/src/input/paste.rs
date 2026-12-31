use super::*;
use crate::{
    paste::{TEXT_DROP_LIMIT, accepts_text_drop},
    view::Block,
};

/// A position in a pane's input lane while its paste text is being read.
/// Dropping a guarded reservation also discards input that depended on the paste.
pub struct PasteReservation {
    pub(super) input: TerminalInput,
    pub(super) lane: LaneId,
    pub(super) slot: Option<Arc<()>>,
    pub(super) bracketed: bool,
    pub(super) budget: usize,
    pub(super) text_drop: bool,
    pub(super) guarded: bool,
    pub(super) finished: Option<oneshot::Receiver<PasteWrite>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteWrite {
    Acknowledged,
    Failed,
}

impl PasteReservation {
    /// The mode used for the warning and for writes. Rex wraps a text drop at commit.
    pub fn bracketed(&self) -> bool {
        self.bracketed
    }

    /// Only the addressed terminal's own row can authorize a text drop.
    pub fn allow_text_drop(&mut self, row: Option<Block<'_>>) {
        self.text_drop = row.is_some_and(|row| {
            matches!(&self.lane.target, LaneTarget::Block(block) if row.id() == Some(block.as_str()))
                && accepts_text_drop(&self.input.shared.ctl, self.lane.connection, row)
        });
    }

    /// Arm cancellation before checking the mode: a queued Enter must not run without the paste.
    pub fn guard(&mut self, text: &str) -> Option<crate::paste::Warning> {
        let warning = crate::paste::warning(text, false);
        self.guarded = warning.is_some();
        warning
    }

    pub fn recheck_brackets(&self) -> bool {
        self.guarded && self.bracketed
    }

    /// A program may change modes while the user decides. Keep the same
    /// position, but cancel if the original pane can't supply a current mode.
    pub fn with_current_mode(mut self, pane: &Pane) -> Option<Self> {
        // A retained screen can still report a mode after its stream stops updating it.
        if pane.error.is_some() {
            return None;
        }
        self.bracketed = pane.current_bracketed_paste()?;
        Some(self)
    }

    /// A safety cancellation reports failure. An unused reservation closes the channel instead.
    pub fn completion(&mut self) -> oneshot::Receiver<PasteWrite> {
        self.finished.take().expect("paste completion taken once")
    }

    /// Pastes in the reserved position on the original connection.
    /// Returns false if there was no text or the lane could not accept it.
    pub fn fill(self, text: &str) -> bool {
        let pieces = pieces(text, self.bracketed, self.budget);
        if self.text_drop && pieces.len() > 1 && can_drop(text, self.bracketed) {
            // Rex adds its own brackets. For plain input use the already normalized line endings.
            let text = if self.bracketed { text.to_owned() } else { pieces.concat() };
            return self.fill_items(vec![Item::TextDrop { text, paste_end: None }]);
        }
        self.fill_items(pieces.into_iter().map(|p| Item::bytes(p.into_bytes())).collect())
    }

    /// Fills this position with the same receipt semantics as
    /// [`TerminalInput::write_on_connection`]. Unlike `completion`, this can
    /// count an unanswered write that was dispatched to Rex.
    pub fn fill_with_receipt(self, text: &str) -> Option<oneshot::Receiver<()>> {
        let mut items = paste_items(text, self.bracketed, self.budget);
        let Some(Item::Bytes { receipt, .. }) = items.last_mut() else { return None };
        let (tx, rx) = oneshot::channel();
        *receipt = Some(tx);
        self.fill_items(items).then_some(rx)
    }

    fn fill_items(mut self, items: Vec<Item>) -> bool {
        let slot = self.slot.take().unwrap();
        self.input.shared.resolve_paste(&self.lane, &slot, items, false)
    }
}

fn can_drop(text: &str, bracketed: bool) -> bool {
    // Rex rewrites controls and can turn a bracketed newline into an unconfirmed Enter at commit.
    text.len() <= TEXT_DROP_LIMIT
        && text.chars().all(|c| !c.is_control() || c == '\t' || (!bracketed && matches!(c, '\r' | '\n')))
}

impl Drop for PasteReservation {
    fn drop(&mut self) {
        if let Some(slot) = &self.slot {
            self.input.shared.resolve_paste(&self.lane, slot, Vec::new(), self.guarded);
        }
    }
}

pub(super) fn write_items(bytes: Vec<u8>, budget: usize) -> Vec<Item> {
    let text = String::from_utf8_lossy(&bytes);
    if encoded_len(&text) <= budget {
        vec![Item::bytes(bytes)]
    } else {
        split_text(&text, budget).into_iter().map(|p| Item::bytes(p.into_bytes())).collect()
    }
}

pub(super) fn paste_items(text: &str, bracketed: bool, budget: usize) -> Vec<Item> {
    pieces(text, bracketed, budget).into_iter().map(|p| Item::bytes(p.into_bytes())).collect()
}
