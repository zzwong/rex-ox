use super::*;

/// A position in a pane's input lane while its paste text is being read.
/// Dropping the reservation lets later input through without sending a paste.
pub struct PasteReservation {
    pub(super) input: TerminalInput,
    pub(super) lane: LaneId,
    pub(super) slot: Option<Arc<()>>,
    pub(super) bracketed: bool,
    pub(super) budget: usize,
    pub(super) finished: Option<oneshot::Receiver<PasteWrite>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteWrite {
    Acknowledged,
    Failed,
}

impl PasteReservation {
    /// The mode this reservation will use when filled.
    pub fn bracketed(&self) -> bool {
        self.bracketed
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

    /// Reports the result of writing the paste. A paste cancelled before writing closes the channel instead.
    pub fn completion(&mut self) -> oneshot::Receiver<PasteWrite> {
        self.finished.take().expect("paste completion taken once")
    }

    /// Pastes in the reserved position, on the original connection and in
    /// the reserved mode unless refreshed with [`Self::with_current_mode`].
    /// Returns false if there was no text or the lane could not accept it.
    pub fn fill(self, text: &str) -> bool {
        let items = paste_items(text, self.bracketed, self.budget);
        self.fill_items(items)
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
        self.input.shared.resolve_paste(&self.lane, &slot, items)
    }
}

impl Drop for PasteReservation {
    fn drop(&mut self) {
        if let Some(slot) = &self.slot {
            self.input.shared.resolve_paste(&self.lane, slot, Vec::new());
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
