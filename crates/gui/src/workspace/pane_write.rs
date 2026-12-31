use std::{borrow::Cow, time::Instant};

use gpui_kit::Context;
use rex_core::input::{InputFailure, MouseWrite, TerminalInput};
use tokio::sync::oneshot;

use super::{SurfaceKey, Workspace, ordered_queue::PaneWriteEnqueue, presenter_window::surface_target::SurfaceTarget};

pub(crate) enum PointerWriteTarget<'a> {
    Ordinary(&'a str),
    Addressed(SurfaceTarget),
}

pub(super) struct FailedPaneInput {
    pub(super) connection: u64,
    pub(super) session: String,
    pub(super) block: String,
}

/// A write keeps the pane that produced the report, not the focus at delivery.
pub(super) struct PaneWrite {
    connection: u64,
    session: String,
    block: String,
    input: TerminalInput,
    batch: Vec<Report>,
    discard: bool,
    _ordered: oneshot::Sender<()>,
}

struct Report {
    data: ReportData<'static>,
    earlier_keys: oneshot::Receiver<()>,
}

enum ReportData<'a> {
    Raw(Cow<'a, [u8]>),
    Mouse(MouseWrite),
}

impl ReportData<'_> {
    fn byte_len(&self) -> usize {
        match self {
            Self::Raw(bytes) => bytes.len(),
            Self::Mouse(write) => write.byte_len(),
        }
    }

    fn into_owned(self) -> ReportData<'static> {
        match self {
            Self::Raw(bytes) => ReportData::Raw(Cow::Owned(bytes.into_owned())),
            Self::Mouse(write) => ReportData::Mouse(write),
        }
    }
}

impl PaneWrite {
    fn new(
        connection: u64,
        session: &str,
        block: &str,
        input: &TerminalInput,
        data: ReportData<'static>,
        sent: oneshot::Sender<()>,
    ) -> Self {
        Self {
            connection,
            session: session.to_owned(),
            block: block.to_owned(),
            input: input.clone(),
            batch: vec![Report { data, earlier_keys: input.focus_fence(connection, session) }],
            discard: false,
            _ordered: sent,
        }
    }

    pub(super) fn charge(bytes: usize) -> usize {
        // Charge each event for queue overhead even when batched with others.
        (size_of::<Self>() + size_of::<Report>()).saturating_add(bytes)
    }

    pub(super) fn size(&self) -> usize {
        self.batch.iter().map(|report| Self::charge(report.data.byte_len())).sum()
    }

    pub(super) fn append(&mut self, mut next: Self) -> Result<(), Self> {
        // Typed reports need their own write and acknowledgment.
        if self.discard
            || matches!(self.batch[0].data, ReportData::Mouse(_))
            || matches!(next.batch[0].data, ReportData::Mouse(_))
            || self.connection != next.connection
            || self.session != next.session
            || self.block != next.block
        {
            return Err(next);
        }
        self.batch.append(&mut next.batch);
        self._ordered = next._ordered;
        Ok(())
    }

    pub(super) fn discard_after(&mut self, failed: &FailedPaneInput) {
        if self.connection == failed.connection && self.session == failed.session && self.block == failed.block {
            // Keep the receipt in order, but invalidate any release before a later disconnect.
            self.discard = true;
            if let ReportData::Mouse(write) = &self.batch[0].data {
                write.discard_after_failure();
            }
        }
    }

    pub(super) async fn run(&mut self) -> Option<FailedPaneInput> {
        if self.discard {
            if matches!(self.batch[0].data, ReportData::Raw(_)) {
                self.input.note_waiting_discarded(self.connection);
            }
            return None;
        }
        let mut batch = Vec::with_capacity(self.batch.len());
        let mut mouse_ok = None;
        for Report { data, earlier_keys } in std::mem::take(&mut self.batch) {
            // Focus-routed keys use another lane and must be answered, not just sent.
            if earlier_keys.await.is_err() {
                match data {
                    ReportData::Mouse(write) => write.discard_after_failure(),
                    ReportData::Raw(_) => self.input.note_waiting_discarded(self.connection),
                }
                return None;
            }
            match data {
                ReportData::Raw(bytes) => batch.push(bytes.into_owned()),
                ReportData::Mouse(write) => mouse_ok = Some(write.send().await),
            }
        }
        let ok = match mouse_ok {
            Some(ok) => ok,
            None => self.input.write_ordered(self.connection, &self.session, &self.block, batch).await,
        };
        (!ok).then(|| FailedPaneInput {
            connection: self.connection,
            session: self.session.clone(),
            block: self.block.clone(),
        })
    }
}

impl Workspace {
    pub(super) fn earlier_pane_input(&self, connection: u64) -> bool {
        self.focus_order.pane_input_pending(connection)
            || self.input.as_ref().is_some_and(|input| input.focus_keys_pending(connection, self.shown_id()))
    }

    pub(super) fn write_pane_input(&mut self, block: &str, bytes: &[u8]) {
        self.route_pane_write(block, ReportData::Raw(Cow::Borrowed(bytes)), None);
    }

    pub(super) fn write_mouse_input(&mut self, block: &str, write: MouseWrite) -> bool {
        self.route_pane_write(block, ReportData::Mouse(write), None)
    }

    fn route_pane_write(&mut self, block: &str, data: ReportData<'_>, target: Option<&SurfaceTarget>) -> bool {
        let Some(input) = &self.input else { return false };
        let connection = target.map_or_else(|| self.accepted_epoch(), |target| target.connection);
        if let Some(queue) = &self.ordered_tx
            && self.earlier_pane_input(connection)
        {
            // A pending paste may not know its lane yet. Keep reports in the
            // same queue as the paste and any later focus changes and keys.
            // The job tracks its order through `focus_order`, so it can't also borrow the whole root.
            let session = target.map_or_else(|| self.shown_id().to_owned(), |target| target.session.clone());
            let outcome = queue.queue_pane_write(PaneWrite::charge(data.byte_len()), &self.msg_tx, || {
                PaneWrite::new(
                    connection,
                    &session,
                    block,
                    input,
                    data.into_owned(),
                    self.focus_order.track_following_input(connection, true),
                )
            });
            match outcome {
                PaneWriteEnqueue::Queued => true,
                PaneWriteEnqueue::Overflow => {
                    self.connection_receipt.input.note_failure(connection, InputFailure::NotSubmitted);
                    false
                }
                PaneWriteEnqueue::Closed => false,
            }
        } else {
            match data {
                ReportData::Raw(bytes) => match target {
                    Some(target) => input.write_on_connection(connection, &target.session, block, &bytes).is_some(),
                    None => {
                        input.write(self.shown_id(), block, &bytes);
                        true
                    }
                },
                ReportData::Mouse(write) => write.submit(),
            }
        }
    }

    pub fn write(&mut self, block: &str, bytes: &[u8]) {
        if !self.terminals.contains(block) || bytes.is_empty() {
            return;
        }
        #[cfg(test)]
        self.test_writes.borrow_mut().push((block.to_owned(), bytes.to_vec()));
        self.write_pane_input(block, bytes);
    }

    pub(crate) fn pointer_write_target<'a>(&self, block: &'a str) -> Option<PointerWriteTarget<'a>> {
        if self.session_input_paused() {
            return None;
        }
        if !self.main_stage_requires_address() {
            return Some(PointerWriteTarget::Ordinary(block));
        }
        if self.post_restore.is_some() {
            return None;
        }
        self.surface_target(self.entered_presenter(), block).map(PointerWriteTarget::Addressed)
    }

    pub(crate) fn write_pointer_input(&mut self, target: PointerWriteTarget<'_>, bytes: &[u8]) {
        match target {
            PointerWriteTarget::Ordinary(block) => self.write(block, bytes),
            PointerWriteTarget::Addressed(target) => self.write_addressed_pointer_input(&target, bytes),
        }
    }

    pub(super) fn write_addressed_pointer_input(&mut self, target: &SurfaceTarget, bytes: &[u8]) {
        if bytes.is_empty() || !self.terminals.contains(&target.block) || !target.same_attachment(self) {
            return;
        }
        self.route_pane_write(&target.block, ReportData::Raw(Cow::Borrowed(bytes)), Some(target));
    }

    pub fn reset_cursor_blink_at(&mut self, now: Instant) {
        self.surface.cursor_blink_at = now;
        self.surface.cursor_blink_gen = self.surface.cursor_blink_gen.wrapping_add(1);
        self.surface.cursor_blink_timer = None;
    }

    /// A lit cursor keeps its wake. That paint or an earlier reply will
    /// schedule the next flip from the new start.
    fn restart_input_blink(&mut self, block: &str, now: Instant) -> bool {
        if let Some((due, true, _)) = &self.surface.cursor_blink_timer
            && *due > now
            && self.surface.cursor_at.as_ref().is_some_and(|(pane, ..)| pane == block)
        {
            self.surface.cursor_blink_at = now;
            return false;
        }
        let redraw = self.surface.cursor_blink_timer.is_some();
        self.reset_cursor_blink_at(now);
        redraw
    }

    pub(crate) fn clear_scroll_overlays(&mut self, block: &str) -> bool {
        let shine = self.surface.key.allows_stage_input() && self.shine.as_ref().is_some_and(|s| s.block == block);
        let flash = self.surface.opened_link.as_ref().is_some_and(|h| h.block == block);
        if shine {
            self.shine = None;
        }
        if flash {
            self.surface.opened_link = None;
        }
        shine || flash
    }

    pub(crate) fn reset_pane_scroll(&mut self, block: &str) -> bool {
        self.surface.momentum.stop();
        self.surface.scroll_rows.remove(block);
        let mut changed = self.clear_scroll_overlays(block);
        if self.surface.key.allows_stage_input()
            && let Some(mut t) = self.terminals.present(block)
        {
            changed |= t.fraction_bits() != 0;
            t.clear_fraction();
        }
        changed
    }

    pub(crate) fn reset_scrolling(&mut self) {
        self.surface.momentum.stop();
        self.surface.scroll_rows.clear();
        self.surface.opened_link = None;
        if self.surface.key.allows_stage_input() {
            self.shine = None;
            for (_, mut t) in self.terminals.present_each() {
                t.clear_fraction();
            }
        }
    }

    pub(super) fn prepare_addressed_terminal_input(&mut self, target: &SurfaceTarget, cx: &mut Context<Self>) {
        let key = target.surface_key();
        if key == SurfaceKey::Main {
            self.prepare_terminal_input(&target.block, cx);
        } else {
            self.with_surface(key, |ws| {
                ws.prepare_terminal_input(&target.block, cx);
                if let Some(mut term) = ws.terminals.present(&target.block) {
                    term.refresh();
                }
                ws.redraw_entered_stage(cx);
            });
        }
    }

    /// Typing returns the pane to its live screen, not its copy-mode entry view.
    pub(super) fn prepare_terminal_input(&mut self, block: &str, cx: &mut Context<Self>) {
        if self.surface.copy.as_ref().is_some_and(|copy| copy.block == block) {
            self.surface.copy = None;
            self.cancel_copy_find(block, cx);
            cx.notify();
        }
        let mut redraw = self.restart_input_blink(block, Instant::now());
        redraw |= self.reset_pane_scroll(block);
        if let Some(mut t) = self.terminals.present(block) {
            let viewport = t.pane.viewport_revision();
            t.scroll_edge(false);
            redraw |= viewport != t.pane.viewport_revision()
                || t.pane.terminal().is_some_and(|tty| !matches!(tty.selection(), Ok(None)));
            t.clear_selection();
        }
        // Local changes must appear even when the program never echoes.
        if redraw {
            self.redraw_entered_stage(cx);
        }
    }

    /// The pane is named because a click that focuses it pastes before the
    /// server has said it's focused.
    pub fn paste_into(&mut self, block: &str, text: String, cx: &mut Context<Self>) {
        if self.reject_pending_session_input(cx) {
            return;
        }
        if !self.surface.key.allows_stage_input() {
            if let Some(target) = self.surface_target(self.entered_presenter(), block) {
                self.paste_on_surface(target, super::image_paste::PasteContent::Text(text), cx);
            }
            return;
        }
        if !self.is_terminal_block(block) {
            return;
        }
        self.queue_pane_text(block.to_owned(), text, cx);
    }
}
