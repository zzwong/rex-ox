use super::{runner::TransferResult, *};
use crate::workspace::workspace_windows;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared, join_all},
};
use std::{collections::HashMap, rc::Rc};
use tokio::{task::AbortHandle, time};

const EXIT_CLOSE_LIMIT: Duration = Duration::from_secs(2);

enum TransferCleanup {
    KnownBlock(Arc<TransferCommit>),
    PendingBlock { abort: AbortHandle, result: TransferResult },
}

impl TransferCleanup {
    async fn wait(self, deadline: time::Instant) {
        match self {
            Self::KnownBlock(commit) => {
                if let Some(cleanup) = commit.close_block() {
                    let _ = time::timeout_at(deadline, cleanup.wait()).await;
                }
            }
            Self::PendingBlock { abort, mut result } => {
                if time::timeout_at(deadline, &mut result).await.is_err() {
                    abort.abort();
                    // The task owns local staging until it returns or is dropped.
                    let _ = result.await;
                }
            }
        }
    }
}

type WindowCleanup = Shared<BoxFuture<'static, ()>>;

/// Protects a closing window's connection and lets Quit join its cleanup.
#[derive(Default)]
struct TransferExits {
    closing: HashMap<WindowId, WindowCleanup>,
    terminal_uploads: Rc<()>,
    workers: usize,
    block_closes: Vec<BlockCleanup>,
    quitting: bool,
}

impl Global for TransferExits {}

impl TransferExits {
    fn quitting(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|exits| exits.quitting)
    }
}

impl Workspace {
    pub(in crate::workspace) fn confirm_transfer_host_change(
        &mut self,
        change: HostChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(page) = self.file_transfer.host_change_page(change) else { return false };
        self.open_palette(Mode::Transfer(page), window, cx);
        true
    }

    pub(crate) fn transfer_exit_pending(&self, cx: &App) -> bool {
        cx.try_global::<TransferExits>()
            .is_some_and(|exits| exits.quitting || exits.closing.contains_key(&self.surface.window_handle.window_id()))
    }

    #[cfg(test)]
    pub(in crate::workspace) fn mark_test_transfer_exit(&self, cx: &mut App) {
        cx.default_global::<TransferExits>().quitting = true;
    }

    // Terminal uploads can overlap and outlive the root that submitted them. Keep a
    // claim in each UI task until it has handled the result, including early returns.
    pub(in crate::workspace) fn hold_terminal_upload(cx: &mut App) -> Rc<()> {
        crate::updates::idle::interrupt(cx);
        cx.default_global::<TransferExits>().terminal_uploads.clone()
    }

    // Cancellation can end the card or replace its workspace before the worker
    // drops its block. Only after joining the worker is its close handle final.
    pub(super) fn track_transfer_cleanup(result: TransferResult, commit: Arc<TransferCommit>, cx: &mut App) {
        crate::updates::idle::interrupt(cx);
        cx.default_global::<TransferExits>().workers += 1;
        cx.spawn(async move |cx| {
            result.await;
            cx.update(|cx| {
                let exits = cx.global_mut::<TransferExits>();
                exits.workers -= 1;
                exits.block_closes.retain(|cleanup| !cleanup.is_finished());
                exits.block_closes.extend(commit.block_cleanup());
            });
        })
        .detach();
    }

    pub(crate) fn restart_blocked_by_transfer(&self, cx: &App) -> bool {
        cx.try_global::<TransferExits>().is_some_and(|exits| {
            exits.quitting || !exits.closing.is_empty() || Rc::strong_count(&exits.terminal_uploads) > 1
                || exits.workers != 0 || exits.block_closes.iter().any(|cleanup| !cleanup.is_finished())
        })
            || matches!(self.file_transfer.waiting, Some((_, Wait::Work)))
            || self.export_blocks_restart(cx)
            || self.released_drop.is_some()
            || self.tab_move_pending()
            // A download can still be publishing after it stops offering a quit confirmation.
            || self.file_transfer.running().is_some()
            || self.file_transfer.cleanups.iter().any(|cleanup| !cleanup.is_finished())
    }

    pub(crate) fn defer_transfer_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.transfer_exit_pending(cx) || self.confirm_transfer_host_change(HostChange::CloseWindow, window, cx) {
            return true;
        }
        self.wait_then_close(cx)
    }

    pub(in crate::workspace) fn request_transfer_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if TransferExits::quitting(cx) {
            return;
        }
        let page = workspace_windows(cx).into_iter().find_map(|handle| {
            // The command is already updating its own workspace.
            let transfers = if handle.window_id() == window.window_handle().window_id() {
                &self.file_transfer
            } else {
                &handle.read(cx).ok()?.file_transfer
            };
            transfers.host_change_page(HostChange::Quit)
        });
        if let Some(page) = page {
            self.open_palette(Mode::Transfer(page), window, cx);
        } else {
            self.quit_after_transfers(cx);
        }
    }

    fn stop_transfer_for_exit(&mut self, cx: &mut Context<Self>) -> Option<TransferCleanup> {
        let Job { state: State::Running { commit, stopping, task, .. }, .. } = self.file_transfer.job.as_mut()? else {
            return None;
        };
        if commit.cancel_for_exit() {
            // A disconnect or a second Stop must not abort the worker ahead of the deadline.
            stopping.get_or_insert(Outcome::Cancelled);
            return Some(TransferCleanup::PendingBlock { abort: task.abort.clone(), result: task.result.clone() });
        }
        let active = commit.block_id().map(|_| TransferCleanup::KnownBlock(commit.clone()));
        self.stop_transfer(false, cx);
        active
    }

    fn take_block_cleanups(&mut self) -> Vec<BlockCleanup> {
        let mut cleanups = std::mem::take(&mut self.file_transfer.cleanups);
        cleanups.retain(|cleanup| !cleanup.is_finished());
        cleanups
    }

    pub(super) fn close_after_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.transfer_exit_pending(cx) && !self.wait_then_close(cx) {
            self.finish_transfer_close(window, cx);
        }
    }

    fn wait_then_close(&mut self, cx: &mut Context<Self>) -> bool {
        let active = self.stop_transfer_for_exit(cx);
        let cleanups = self.take_block_cleanups();
        if active.is_none() && cleanups.is_empty() {
            return false;
        }
        if self.cancel_geometry_capture() {
            cx.notify();
        }
        let handle = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        let cleanup = self.wait_for_transfer_blocks(active.into_iter().collect(), cleanups);
        cx.default_global::<TransferExits>().closing.insert(handle.window_id(), cleanup.clone());
        cx.spawn(async move |_, cx| {
            cleanup.await;
            cx.update(|cx| {
                cx.global_mut::<TransferExits>().closing.remove(&handle.window_id());
                let _ = handle.update(cx, Self::finish_transfer_close);
            });
        })
        .detach();
        true
    }

    fn finish_transfer_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_geometry_capture();
        self.stop_all_forwards();
        self.prune_after_close(cx);
        window.remove_window();
    }

    pub(super) fn quit_after_transfers(&mut self, cx: &mut Context<Self>) {
        if TransferExits::quitting(cx) {
            return;
        }
        let exits = cx.default_global::<TransferExits>();
        exits.quitting = true;
        let closing = exits.closing.clone();
        if self.cancel_geometry_capture() {
            cx.notify();
        }
        let me = self.surface.window_handle.window_id();
        let mut active = Vec::new();
        let mut blocks = Vec::new();
        for handle in workspace_windows(cx) {
            if closing.contains_key(&handle.window_id()) {
                continue;
            }
            let (commit, cleanups) = if handle.window_id() == me {
                (self.stop_transfer_for_exit(cx), self.take_block_cleanups())
            } else {
                handle
                    .update(cx, |ws, _, cx| {
                        if ws.cancel_geometry_capture() {
                            cx.notify();
                        }
                        (ws.stop_transfer_for_exit(cx), ws.take_block_cleanups())
                    })
                    .unwrap_or_default()
            };
            active.extend(commit);
            blocks.extend(cleanups);
        }
        if closing.is_empty() && active.is_empty() && blocks.is_empty() {
            cx.quit();
            return;
        }
        let mut cleanups: Vec<_> = closing.into_values().collect();
        if !active.is_empty() || !blocks.is_empty() {
            cleanups.push(self.wait_for_transfer_blocks(active, blocks));
        }
        cx.spawn(async move |_, cx| {
            join_all(cleanups).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    fn wait_for_transfer_blocks(&self, active: Vec<TransferCleanup>, cleanups: Vec<BlockCleanup>) -> WindowCleanup {
        let deadline = time::Instant::now() + EXIT_CLOSE_LIMIT;
        let task = self.rt.spawn(async move {
            let active = active.into_iter().map(|close| close.wait(deadline));
            let closing = cleanups.into_iter().map(|cleanup| time::timeout_at(deadline, cleanup.wait()));
            tokio::join!(join_all(active), join_all(closing));
        });
        async move {
            let _ = task.await;
        }
        .boxed()
        .shared()
    }
}

#[cfg(test)]
mod tests;
