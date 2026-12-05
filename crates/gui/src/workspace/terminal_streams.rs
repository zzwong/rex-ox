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
use tokio::sync::watch;

use super::{Msg, Workspace, connection_receipt::StreamBinding};
use crate::term::Term;

pub(super) struct InstalledStream {
    cancel: watch::Sender<()>,
    install: InstallId,
    pub(super) receipt: StreamBinding,
}

#[cfg(test)]
impl From<watch::Sender<()>> for InstalledStream {
    fn from(cancel: watch::Sender<()>) -> Self {
        Self { cancel, install: InstallId::next(), receipt: StreamBinding::default() }
    }
}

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

    #[cfg(test)]
    pub(super) fn of(ws: &Workspace, block: &str) -> Self {
        ws.streams[block].install
    }
}

/// A message on the terminal inbox, with the follower that sent it.
pub(super) struct StreamData {
    pub(super) install: InstallId,
    pub(super) message: DataMsg,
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
    pub(super) fn repair_closed_stream(&mut self, block: String, stream: watch::Sender<()>) {
        if self.is_terminal_block(&block)
            && self.streams.get(&block).is_some_and(|current| current.cancel.same_channel(&stream))
        {
            self.retire_pane_gestures(|b| b == block);
            self.streams.remove(&block);
            self.ensure_stream(&block);
        }
    }

    /// Whether `data` came from the follower now installed for its block.
    /// The inbox generation covers a fresh client or a switch; this covers a
    /// block reinstalled within one inbox.
    pub(super) fn sent_by_installed(&self, data: &StreamData) -> bool {
        let block = match &data.message {
            DataMsg::Open { block, .. } | DataMsg::Chunk { block, .. } | DataMsg::Closed { block, .. } => block,
        };
        self.streams.get(block).is_some_and(|s| s.install == data.install)
    }

    pub(super) fn on_data(&mut self, msg: DataMsg) {
        let block = match &msg {
            DataMsg::Open { block, .. } | DataMsg::Chunk { block, .. } | DataMsg::Closed { block, .. } => block,
        };
        // A stream ended by a session switch or a closed block may still
        // have messages in flight.
        if !self.streams.contains_key(block) {
            return;
        }
        if matches!(msg, DataMsg::Open { .. } | DataMsg::Closed { .. }) {
            self.reset_pane_scroll(block);
            self.painted_grids.remove(block);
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
                    if let Some(f) = self.find.as_mut().filter(|f| f.block == block) {
                        f.forget_terminal();
                    }
                    if let Some(c) = self.copy.as_mut().filter(|c| c.block == block) {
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
                let route = (pending_swipe || self.scroll_rows.contains_key(&block))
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
                    self.scroll_rows.remove(&block);
                    if pending_swipe {
                        self.sidebar_swipe.reset();
                    }
                }
            }
            DataMsg::Closed { block, why } => {
                if why == rex_core::data::BLOCK_CLOSED
                    && self.close_connection().is_some()
                    && let (Some(ctl), Some(stream)) =
                        (self.installed_control().cloned(), self.streams.get(&block).map(|s| s.cancel.clone()))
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

    /// Starts following a block's output. A stream that ended stays in the
    /// map, so its error shows instead of a reconnect loop.
    pub fn ensure_stream(&mut self, block: &str) {
        if self.streams.contains_key(block) || self.closed.contains(block) || !self.is_terminal_block(block) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let _guard = self.rt.enter();
        let receipt = StreamBinding::default();
        self.connection_receipt.bind_stream(&receipt);
        let (install, tx) = (InstallId::next(), self.data_tx.clone());
        let cancel = stream::spawn_with_sink(
            ctl,
            self.endpoint().to_owned(),
            self.shown_id().to_owned(),
            block.to_owned(),
            move |message| tx.send(StreamData { install, message }).ok(),
            Some(receipt.observer()),
        );
        self.streams.insert(block.to_owned(), InstalledStream { cancel, install, receipt });
    }

    pub fn can_resize_immediately(&self, block: &str) -> bool {
        self.clock.elapsed() >= RESIZE_SETTLE
            && self.drag.is_none()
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
