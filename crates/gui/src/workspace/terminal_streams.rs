use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use gpui_kit::Context;
use rex_core::{
    pane::Pane,
    session,
    stream::{self, DataMsg},
    view::SessionView,
};
use serde_json::json;

use super::{Msg, Workspace, connection_receipt::StreamBinding};
use crate::term::Term;

mod collection;
pub use collection::FollowerHandle;
use collection::Started;
pub(super) use collection::TerminalStreams;
#[cfg(test)]
pub(super) use collection::TestFollower;

/// Names one follower of a block. A block can leave the view and come back
/// with the same ID while the inbox still holds its old follower's output, so
/// the block ID alone can't say which follower a message came from. A plain
/// number keeps queued messages from holding the follower alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InstallId(u64);

impl InstallId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn for_test(id: u64) -> Self {
        Self(id)
    }
}

/// A message on the terminal inbox, with the follower that sent it.
pub(super) struct StreamData {
    pub(super) install: InstallId,
    pub(super) message: DataMsg,
}

impl StreamData {
    fn block(&self) -> &str {
        block_of(&self.message)
    }
}

fn block_of(message: &DataMsg) -> &str {
    match message {
        DataMsg::Open { block, .. } | DataMsg::Chunk { block, .. } | DataMsg::Closed { block, .. } => block,
    }
}

fn record_stream_close(term_errors: &mut HashMap<String, String>, block: String, why: String, pane: Option<&Pane>) {
    let snapshot_error = pane.filter(|p| !p.ready()).and_then(|p| p.error.as_ref());
    // A rejected snapshot explains the blank pane better than the stream ending.
    if snapshot_error.is_none() || term_errors.get(&block) != snapshot_error {
        term_errors.insert(block, why);
    }
}

/// A size must hold this long before it's asked of the server, so a pane
/// that animates or a window being dragged larger reflows once.
pub(super) const RESIZE_SETTLE: Duration = Duration::from_millis(90);

impl Workspace {
    pub(super) fn repair_closed_stream(&mut self, block: String, stream: FollowerHandle) {
        if self.is_terminal_block(&block) && self.terminals.holds(&block, &stream) {
            self.retire_pane_gestures(|b| b == block);
            self.terminals.retire(&block);
            self.ensure_stream(&block);
        }
    }

    /// Applies one message from the follower installed for its block. The
    /// pump drops anything else first, with `TerminalStreams::sent_by_installed`:
    /// a stream ended by a session switch or a closed block may still have
    /// messages in flight.
    pub(super) fn on_data(&mut self, msg: DataMsg) {
        if matches!(msg, DataMsg::Open { .. } | DataMsg::Closed { .. }) {
            let block = block_of(&msg);
            self.reset_pane_scroll(block);
            self.surface.painted_grids.remove(block);
            self.retire_pane_gestures(|b| b == block);
        }
        match msg {
            DataMsg::Open { block, nonce } => match Pane::new(nonce) {
                Ok(p) => {
                    self.term_errors.remove(&block);
                    let requested = self.terms.get(&block).and_then(|t| t.requested);
                    let mut term = Term::new(p);
                    term.set_theme(&self.display_defaults.args);
                    // A new stream is the same terminal; its size still holds.
                    term.requested = requested;
                    self.load_activity(&block);
                    if let Some(f) = self.surface.find.as_mut().filter(|f| f.block == block) {
                        f.forget_terminal();
                    }
                    if let Some(c) = self.surface.copy.as_mut().filter(|c| c.block == block) {
                        c.forget_terminal();
                    }
                    self.terms.insert(block, term);
                }
                Err(e) => {
                    self.term_errors.insert(block, format!("{e:#}"));
                }
            },
            DataMsg::Chunk { block, bytes } => {
                let pending_swipe = self.sidebar_swipe.pending_on(&block);
                let route = (pending_swipe || self.surface.scroll_rows.contains_key(&block))
                    .then(|| self.scroll_route_for(&block))
                    .flatten();
                if let Some(t) = self.terms.get_mut(&block) {
                    #[cfg(feature = "terminal-bench")]
                    let _timer = crate::terminal_bench::Phase::Feed.start();
                    t.pane.feed(&bytes);
                    t.after_output();
                    #[cfg(feature = "terminal-bench")]
                    drop(_timer);
                    if !t.pane.ready()
                        && let Some(e) = &t.pane.error
                    {
                        self.term_errors.entry(block.clone()).or_insert_with(|| e.clone());
                    }
                }
                self.check_mouse_report_mode(&block);
                if route.is_some() && route != self.scroll_route_for(&block) {
                    self.surface.scroll_rows.remove(&block);
                    if pending_swipe {
                        self.sidebar_swipe.reset();
                    }
                }
            }
            DataMsg::Closed { block, why } => {
                if why == rex_core::data::BLOCK_CLOSED
                    && self.close_connection().is_some()
                    && let (Some(ctl), Some(stream)) =
                        (self.installed_control().cloned(), self.terminals.repair_handle(&block))
                {
                    let (tx, id, session) = (self.msg_tx.clone(), block.clone(), self.shown_id().to_owned());
                    self.rt.spawn(async move {
                        if let Ok(view) = ctl.call("session.view", json!({"session_id": session})).await {
                            let view = session::unwrap_view(view);
                            // Only repair this stream. Layout changes must follow the
                            // control events (including the exit that explains an empty view).
                            if SessionView::of(&view).block(&id).is_some_and(|b| session::is_terminal(b.raw())) {
                                let _ = tx.send(Msg::RepairClosedStream { block: id, stream });
                            }
                        }
                    });
                }
                let pane = self.terms.get(&block).map(|t| &t.pane);
                record_stream_close(&mut self.term_errors, block, why, pane);
            }
        }
    }

    /// Starts following a terminal block's output, in any tab of the shown
    /// view, once a control is installed. A follower whose stream ended stays
    /// installed, so its error shows instead of a reconnect loop.
    pub fn ensure_stream(&mut self, block: &str) {
        let (displayed, control, receipts, rt) =
            (&self.displayed, &self.control_state, &self.connection_receipt, &self.rt);
        self.terminals.start_if_eligible(block, |follower| {
            // The same test as `is_terminal_block`, borrowing only the displayed view.
            if !displayed.snapshot().block(block).is_some_and(|b| session::is_terminal(b.raw())) {
                return None;
            }
            let ctl = control.installed()?.clone();
            let _guard = rt.enter();
            let receipt = StreamBinding::default();
            receipts.bind_stream(&receipt);
            let cancel = stream::spawn_with_sink(
                ctl,
                control.endpoint().to_owned(),
                displayed.shown_id().to_owned(),
                block.to_owned(),
                follower.sink(),
                Some(receipt.observer()),
            );
            Some(Started { cancel, receipt })
        });
    }

    /// Why a block's terminal isn't showing, if its stream or snapshot failed.
    pub(crate) fn term_error(&self, block: &str) -> Option<&str> {
        self.term_errors.get(block).map(String::as_str)
    }

    pub fn can_resize_immediately(&self, block: &str) -> bool {
        self.clock.elapsed() >= RESIZE_SETTLE
            && self.surface.drag.is_none()
            && !self.font_moving
            && self.terms.get(block).is_some_and(|t| t.requested.is_none())
    }

    /// Asks the server for a block's size immediately (when `immediate` is set)
    /// or once the size has held still for `RESIZE_SETTLE`.
    pub fn want_size(
        &mut self,
        block: &str,
        cols: u16,
        rows: u16,
        cell: (u32, u32),
        immediate: bool,
        cx: &mut Context<Self>,
    ) {
        if cols == 0 || rows == 0 {
            self.settling.remove(block);
            return;
        }
        let Some(term) = self.terms.get(block) else { return };
        let connection = self.last_direct_epoch();
        let session = self.shown_id().to_owned();
        let view = self.displayed.snapshot();
        if term.requested == Some((cols, rows)) {
            let client = self.installed_control().and_then(|ctl| ctl.client_on_connection(connection));
            if !self.pane_sizing.needs_claim(client.as_deref(), view, block) {
                self.settling.remove(block);
                return;
            }
        }
        if !immediate {
            // Use the same clock as the redraw timer, including in tests.
            let now = cx.background_executor().now();
            match self.settling.get(block) {
                Some((size, since)) if *size == (cols, rows) => {
                    if now.duration_since(*since) < RESIZE_SETTLE {
                        return;
                    }
                }
                _ => {
                    self.settling.insert(block.to_owned(), ((cols, rows), now));
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(RESIZE_SETTLE).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                    return;
                }
            }
        }
        self.settling.remove(block);
        if !self.current_control(connection)
            || self.was_destroyed()
            || self.announced_after(&session, self.view_floor())
        {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        if let Some(t) = self.terms.get_mut(block) {
            t.requested = Some((cols, rows));
        }
        let args = json!({"columns": cols, "rows": rows, "cell_width_px": cell.0, "cell_height_px": cell.1});
        if let Some(reconcile) = self.pane_sizing.resize(&ctl, connection, view, &session, block, args) {
            let (tx, session, control_id) = (self.msg_tx.clone(), session, self.incarnation());
            self.rt.spawn(async move {
                if let Some(view) = reconcile.await {
                    let _ = tx.send(Msg::View { control_id, connection, session, view });
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
