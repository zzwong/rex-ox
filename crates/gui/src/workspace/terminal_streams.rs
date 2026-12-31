use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui_kit::Context;
use rex_core::{
    session,
    stream::{self, DataMsg},
    view::SessionView,
};
use serde_json::json;

use super::{
    Msg, SurfaceKey, Workspace,
    connection_receipt::StreamBinding,
    presenters::{Identity, Presenter},
};
use crate::term::TerminalSize;

mod collection;
mod guest;
pub use collection::FollowerHandle;
pub(super) use collection::RESIZE_SETTLE;
pub(crate) use collection::TerminalStreams;
#[cfg(test)]
pub(super) use collection::TestFollower;
use collection::{SizeDecision, Started};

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

impl Workspace {
    pub(super) fn repair_closed_stream(&mut self, block: String, stream: FollowerHandle) {
        if self.is_terminal_block(&block) && self.terminals.holds(&block, &stream) {
            self.retire_pane_gestures(|b| b == block);
            self.terminals.retire_follower(&block);
            self.ensure_stream(&block);
        }
    }

    /// Return the block to repaint. Even when no paint is needed, installed
    /// followers still feed the mirror and reconcile input and scroll state.
    pub(super) fn on_data(&mut self, data: StreamData, join: impl FnOnce(StreamData) -> StreamData) -> Option<String> {
        if !self.terminals.sent_by_installed(&data) {
            return None;
        }
        let msg = join(data).message;
        let touched = (!matches!(msg, DataMsg::Chunk { .. })).then(|| block_of(&msg).to_owned());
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
                let bold_bright = self.bold_bright();
                let opened = self.terminals.prepare_open(block, nonce, &self.display_defaults.args, bold_bright);
                if let Some(open) = opened {
                    let block = open.block();
                    // An installed stream opening proves the block is live,
                    // even one that closed earlier and came back by Undo Close,
                    // unless its session ended after the stream opened.
                    if !self.was_destroyed() {
                        self.activity.reopen(block);
                    }
                    self.load_activity(block);
                    self.for_each_surface(|ws| {
                        if let Some(f) = ws.surface.find.as_mut().filter(|f| f.block == block) {
                            f.forget_terminal();
                        }
                        if let Some(c) = ws.surface.copy.as_mut().filter(|c| c.block == block) {
                            if let Some(previous) = ws.terminals.get(block) {
                                c.prepare_reopen(&previous.pane);
                            } else {
                                c.forget_terminal();
                            }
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
                // A hidden tab still exposes its live title in the tab bar.
                // Check the parsed value across feeds, including split OSCs.
                let hidden_title = self.hidden_terminal_title(&block);
                self.terminals.feed_chunk(&block, &bytes, |pane| {
                    for surface in std::iter::once(&mut self.surface).chain(self.parked_surfaces.values_mut()) {
                        if let Some(copy) = surface.copy.as_mut().filter(|copy| copy.block == block) {
                            copy.rebind_entry(pane);
                        }
                    }
                });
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
                if let Some(before) = hidden_title
                    && self.terminals.get(&block).is_some_and(|term| term.pane.ready() && term.pane.title() == before)
                {
                    return None;
                }
                return Some(block);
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
        touched
    }

    /// Only a ready, hidden mirror can skip a repaint. Its title can be
    /// absent, so clearing an existing title must differ from no change.
    fn hidden_terminal_title(&self, block: &str) -> Option<Option<String>> {
        if !self.parked_surfaces.is_empty()
            || self.surface.placement.bounds_of(block).is_some()
            || self.stage_tab()?.block(block).is_some()
        {
            return None;
        }
        let pane = &self.terminals.get(block)?.pane;
        pane.ready().then(|| pane.title())
    }

    /// Starts following a terminal block's output, in any tab of the shown
    /// view, once a control is installed. A follower whose stream ended stays
    /// installed, so its error shows instead of a reconnect loop.
    pub fn ensure_stream(&mut self, block: &str) {
        let (displayed, control, receipts, rt) =
            (&self.displayed, &self.control_state, &self.connection_receipt, &self.rt);
        self.terminals.start_if_eligible(block, |follower| {
            // The same test as `is_terminal_block`, borrowing only the displayed view.
            let pane = displayed.snapshot().block(block)?;
            if !session::is_terminal(pane.raw()) {
                return None;
            }
            let ctl = control.installed()?.clone();
            let _guard = rt.enter();
            let receipt = StreamBinding::for_pane(pane.host().is_some());
            receipts.bind_stream(&receipt);
            let guest = pane.host().and_then(|_| {
                let host_id = pane.raw()["host_id"].as_str().filter(|id| !id.trim().is_empty())?;
                guest::dial(&self.settings, &ctl, control.endpoint(), displayed.shown_id(), block, host_id)
            });
            let cancel = stream::spawn_routed(
                ctl,
                control.endpoint().to_owned(),
                displayed.shown_id().to_owned(),
                block.to_owned(),
                follower.sink(),
                Some(receipt.observer()),
                guest,
            );
            Some(Started { cancel, receipt })
        });
    }

    /// Why a block's terminal isn't showing, if its stream or snapshot failed.
    pub(crate) fn term_error(&self, block: &str) -> Option<&str> {
        self.terminals.error(block)
    }

    pub(super) fn observe_pane_sizes(&mut self) {
        let view = self.displayed.snapshot();
        let client = self.installed_control().and_then(|ctl| ctl.client_on_connection(self.accepted_epoch()));
        let identity = Identity::new(self.incarnation(), self.endpoint(), self.shown_id());
        let main = self.surface.selected_tab_in(view);
        let scope = self.presenters.sizing_scope(&identity, view, main);
        self.pane_sizing.observe_presented(client.as_deref(), view, &scope);
        self.reconcile_size_presenters();
    }

    pub(super) fn reconcile_size_presenters(&mut self) {
        debug_assert_eq!(self.surface.key, SurfaceKey::Main);
        let view = self.displayed.snapshot();
        let identity = Identity::new(self.incarnation(), self.endpoint(), self.shown_id());
        let main = self.surface.selected_tab_in(view);
        let mut sizes: HashMap<_, _> = self
            .presenters
            .presented_blocks(&identity, view, main)
            .into_iter()
            .map(|(block, presenter)| {
                let key = match presenter {
                    Presenter::Main => SurfaceKey::Main,
                    Presenter::Window(token) => SurfaceKey::Presenter(token),
                };
                (block, (key, None))
            })
            .collect();
        // Index only the blocks authorized to offer sizes in this snapshot.
        for (location, pane) in view.indexed_blocks() {
            if let Some((_, slot)) = pane.id().and_then(|id| sizes.get_mut(id)) {
                slot.get_or_insert(location);
            }
        }
        self.terminals.set_size_presenters(sizes);
    }

    pub(crate) fn offers_stage_size(&self, block: &str) -> bool {
        !self.holds_drop_size() && self.terminals.size_offer(block, self.surface.key).is_some()
    }

    pub(crate) fn cancel_stage_sizes(&mut self) {
        self.terminals.cancel_surface_sizes(self.surface.key);
    }

    pub fn can_resize_immediately(&self, block: &str) -> bool {
        self.clock.elapsed() >= RESIZE_SETTLE
            && self.surface.drag.is_none()
            && !self.font_moving
            && self.terminals.has_unsized_mirror(block)
    }

    pub(crate) fn can_lead_stage_size(&self, block: &str) -> bool {
        let Some((false, Some(location))) = self.terminals.size_offer(block, self.surface.key) else { return false };
        let pane = self
            .snapshot()
            .block_at(location)
            .filter(|pane| pane.id() == Some(block) && session::is_terminal(pane.raw()));
        let Some(owner) = pane.and_then(|pane| pane.owner()) else { return false };
        let connection = self.last_direct_epoch();
        self.terminals.has_ready_sized_mirror(block)
            && self.can_send_stage_size(connection)
            && self.installed_control().and_then(|ctl| ctl.client_on_connection(connection)).as_deref() == Some(owner)
    }

    fn can_send_stage_size(&self, connection: u64) -> bool {
        self.current_control(connection)
            && !self.was_destroyed()
            && !self.announced_after(self.shown_id(), self.view_floor())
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
        // A resize calls the block, which can't take one while unavailable; the next layout offers it again.
        if self.holds_drop_size() || self.pane_availability(block).is_some() {
            return;
        }
        let Some((handoff, location)) = self.terminals.size_offer(block, self.surface.key) else { return };
        let size = TerminalSize { grid: (cols, rows), cell };
        let connection = self.last_direct_epoch();
        let view = self.displayed.snapshot();
        if handoff {
            self.pane_sizing.keep_peer_on_first_size(block);
        }
        let presented = || location.and_then(|location| view.block_at(location));
        match self.terminals.consider_size(
            block,
            size,
            immediate || handoff,
            // Use the same clock as the redraw timer, including in tests.
            || cx.background_executor().now(),
            || {
                let client = self.control_state.installed().and_then(|ctl| ctl.client_on_connection(connection));
                client.is_some_and(|client| {
                    self.pane_sizing.needs_claim_presented(Some(&client), view, presented(), block)
                })
            },
        ) {
            SizeDecision::Wait => {
                if handoff && self.terminals.get(block).and_then(|term| term.requested_size()) == Some(size) {
                    self.terminals.finish_size_handoff(block);
                }
                return;
            }
            SizeDecision::RedrawAfter(wake) => {
                #[cfg(feature = "terminal-bench")]
                if crate::terminal_bench::presenter_sizes() {
                    crate::terminal_bench::presenter_size_event(
                        "waiting",
                        self.surface.window_handle.window_id(),
                        block,
                        format_args!("{cols}x{rows}"),
                    );
                }
                // A canceled candidate must not wake its old window, even if a
                // later candidate for the same block has the same grid.
                let key = self.surface.key;
                let block = block.to_owned();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RESIZE_SETTLE).await;
                    let _ = key.update(&this, cx, |ws, cx| {
                        if ws.offers_stage_size(&block) && ws.terminals.awaits_size_wake(&block, wake) {
                            ws.redraw_entered_stage(cx);
                        }
                    });
                })
                .detach();
                return;
            }
            SizeDecision::Send => {}
        }
        let session = self.displayed.shown_id();
        if !self.can_send_stage_size(connection) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        if handoff {
            self.terminals.finish_size_handoff(block);
        }
        self.terminals.record_size_request(block, size);
        let args = json!({"columns": cols, "rows": rows, "cell_width_px": cell.0, "cell_height_px": cell.1});
        if let Some(reconcile) =
            self.pane_sizing.resize_presented(&ctl, connection, view, presented(), session, block, args)
        {
            let (tx, session, control_id) = (self.msg_tx.clone(), session.to_owned(), self.incarnation());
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
