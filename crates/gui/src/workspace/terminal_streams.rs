use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use gpui_kit::Context;
use rex_core::{
    session,
    stream::{self, DataMsg},
    view::SessionView,
};
use serde_json::json;

use super::{Msg, SurfaceKey, Workspace, connection_receipt::StreamBinding, presenters::ResolvedScope};

mod collection;
pub use collection::FollowerHandle;
use collection::Started;
pub(crate) use collection::TerminalStreams;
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

/// A size must hold this long before it's asked of the server, so a pane
/// that animates or a window being dragged larger reflows once.
pub(super) const RESIZE_SETTLE: Duration = Duration::from_millis(90);

impl Workspace {
    pub(super) fn repair_closed_stream(&mut self, block: String, stream: FollowerHandle) {
        if self.is_terminal_block(&block) && self.terminals.holds(&block, &stream) {
            self.retire_pane_gestures(|b| b == block);
            self.terminals.retire_follower(&block);
            self.ensure_stream(&block);
        }
    }

    /// Reject retired output before joining chunks or touching presentation.
    pub(super) fn on_data(&mut self, data: StreamData, join: impl FnOnce(StreamData) -> StreamData) {
        if !self.terminals.sent_by_installed(&data) {
            return;
        }
        let msg = join(data).message;
        if matches!(msg, DataMsg::Open { .. } | DataMsg::Closed { .. }) {
            let block = block_of(&msg);
            self.for_each_surface(|ws| {
                ws.reset_pane_scroll(block);
                ws.surface.painted_grids.remove(block);
            });
            self.retire_pane_gestures(|b| b == block);
        }
        match msg {
            DataMsg::Open { block, nonce } => {
                if let Some(open) = self.terminals.prepare_open(block, nonce, &self.display_defaults.args) {
                    let block = open.block();
                    self.load_activity(block);
                    self.for_each_surface(|ws| {
                        if let Some(f) = ws.surface.find.as_mut().filter(|f| f.block == block) {
                            f.forget_terminal();
                        }
                        if let Some(c) = ws.surface.copy.as_mut().filter(|c| c.block == block) {
                            c.forget_terminal();
                        }
                    });
                    self.terminals.install_open(open);
                }
            }
            DataMsg::Chunk { block, bytes } => {
                let pending_swipe = self.sidebar_swipe.pending_on(&block);
                let mut main_route = None;
                let mut parked_routes = Vec::new();
                self.for_each_surface(|ws| {
                    let key = ws.surface.key;
                    if ws.surface.scroll_rows.contains_key(&block) || (key == SurfaceKey::Main && pending_swipe) {
                        let route = ws.scroll_route_for(&block);
                        if key == SurfaceKey::Main {
                            main_route = route;
                        } else if let Some(route) = route {
                            parked_routes.push((key, route));
                        }
                    }
                });
                self.terminals.feed_chunk(&block, &bytes);
                let view = self.displayed.snapshot();
                if self.parked_scopes(view).any(|scope| match scope {
                    ResolvedScope::Tab(tab) => {
                        view.window(tab).is_some_and(|w| w.blocks().any(|b| b.id() == Some(&block)))
                    }
                    ResolvedScope::Layer { block: pane, .. } => pane == block,
                }) {
                    self.terminals.refresh_display_frame(&block);
                }
                // One mirror feeds all stages. Each can hold a different gesture over it.
                self.for_each_surface(|ws| ws.check_mouse_report_mode(&block));
                if main_route.is_some() && main_route != self.scroll_route_for(&block) {
                    self.surface.scroll_rows.remove(&block);
                    if pending_swipe {
                        self.sidebar_swipe.reset();
                    }
                }
                for (key, route) in parked_routes {
                    self.with_surface(key, |ws| {
                        if ws.scroll_route_for(&block) != Some(route) {
                            ws.surface.scroll_rows.remove(&block);
                        }
                    });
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
                self.terminals.ended(block, why);
            }
        }
    }

    fn parked_scopes<'v>(&self, view: SessionView<'v>) -> impl Iterator<Item = ResolvedScope<'v>> {
        self.parked_surfaces.values().filter_map(move |s| s.scope.as_ref()?.resolve_in(view))
    }

    /// Publish existing mirror frames when a display-only scope opens or its view changes.
    pub(super) fn refresh_parked_frames(&mut self) {
        if self.parked_surfaces.is_empty() {
            return;
        }
        let view = self.displayed.snapshot();
        let mut blocks = std::collections::HashSet::new();
        for scope in self.parked_scopes(view) {
            match scope {
                ResolvedScope::Tab(tab) => {
                    if let Some(tab) = view.window(tab) {
                        blocks.extend(tab.blocks().filter_map(|block| block.id()));
                    }
                }
                ResolvedScope::Layer { block, .. } => {
                    blocks.insert(block);
                }
            }
        }
        for block in blocks {
            self.terminals.refresh_display_frame(block);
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
        self.terminals.error(block)
    }

    pub fn can_resize_immediately(&self, block: &str) -> bool {
        self.clock.elapsed() >= RESIZE_SETTLE
            && self.surface.drag.is_none()
            && !self.font_moving
            && self.terminals.get(block).is_some_and(|t| t.requested.is_none())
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
        let Some(term) = self.terminals.get(block) else { return };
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
                    let key = self.surface.key;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(RESIZE_SETTLE).await;
                        let _ = key.update(&this, cx, |_, cx| cx.notify());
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
        self.terminals.mark_requested(block, (cols, rows));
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
