use rex_core::session::PaneResize;
use serde_json::Value;

use crate::layout::{ResizeDirection, place_window};

use super::{App, AppMsg, CommandContext, Result, control};

const LAYOUT_CHANGED: &str = "Layout changed. Try resizing again.";
const RESIZE_PENDING: &str = "Waiting for Rex to confirm the resize.";
const RESIZE_REFUSED: &str = "Rex refused the pane resize.";
const RESIZE_UNCONFIRMED: &str = "Pane resize unconfirmed. Check the layout.";

impl App {
    pub(super) fn resize_pane(&mut self, context: CommandContext, direction: ResizeDirection) {
        let Some(connection) = context.connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c))
        else {
            self.connection_changed();
            return;
        };
        let epoch = self.display.epoch();
        if context.layout_epoch != Some(epoch) || self.attachment.shown_has_newer_announcement() {
            self.status = Some(LAYOUT_CHANGED.into());
            return;
        }
        if self.resize_pending.is_some() {
            self.status = Some(RESIZE_PENDING.into());
            return;
        }
        let Some(window) = self.active_window() else { return };
        let Some(block) = self.focused_block() else { return };
        let placement = place_window(window, self.pane_area());
        let Some((border, ratio)) = placement.resize_border(&block, direction) else { return };

        self.resize_pending = Some(epoch);
        let reply = self.attachment.control().request_on_connection(
            connection,
            PaneResize::METHOD,
            border.resize(ratio).payload(self.attachment.session()),
        );
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let _ = tx.send(AppMsg::PaneResized { connection, epoch, result: reply.await });
        });
    }

    pub(super) fn pane_resized(&mut self, connection: u64, epoch: u64, result: Result<Value>) {
        if self.resize_pending != Some(epoch) {
            return;
        }
        self.clear_pending_resize();
        if !self.accepts(connection) {
            return;
        }
        if let Err(error) = result {
            let message = if control::is_unanswered(&error) || control::rpc_error_code(&error).is_none() {
                RESIZE_UNCONFIRMED
            } else {
                RESIZE_REFUSED
            };
            self.status = Some(message.into());
            self.refresh_view(connection);
        }
    }

    pub(super) fn clear_pending_resize(&mut self) {
        self.resize_pending = None;
        if self.status.as_deref() == Some(RESIZE_PENDING) {
            self.status = None;
        }
    }
}

#[cfg(test)]
mod tests;
