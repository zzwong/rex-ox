use rex_core::hosts::pane::{ANOTHER_HOST, PaneHostRead, title};
use unicode_segmentation::UnicodeSegmentation as _;

use super::*;

impl App {
    pub(super) fn observe_pane_hosts(&mut self, connection: u64) {
        if self.accepts(connection) {
            let read = self.pane_hosts.observe_view(self.attachment.view());
            self.read_pane_hosts(read);
        }
    }

    pub(super) fn pane_hosts_changed(&mut self, connection: u64, seq: u64, event: &Value) {
        let read = self.pane_hosts.on_event(connection, seq, event);
        self.read_pane_hosts(read);
        self.dirty = true;
    }

    pub(super) fn finish_pane_hosts(&mut self, reply: PaneHostReply) {
        if self.accepts(self.attachment.generation()) {
            let read = self.pane_hosts.finish(reply);
            self.read_pane_hosts(read);
        } else {
            self.pane_hosts.reset(None);
        }
    }

    fn read_pane_hosts(&mut self, read: Option<PaneHostRead>) {
        let Some(read) = read else { return };
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let reply = read.run(&ctl).await;
            let _ = tx.send(AppMsg::PaneHosts(reply));
        });
    }

    pub(super) fn pane_host_heading(&self, block: &str, frame_label: Option<&str>, width: u16) -> Option<String> {
        let row = self.attachment.view().block(block)?;
        let id = row.host()?;
        let host =
            if self.accepts(self.attachment.generation()) { self.pane_hosts.label(Some(id))? } else { ANOTHER_HOST };
        let title = frame_label.or_else(|| session::block_label(row));
        let base = match title {
            Some(title) => title.to_owned(),
            None => {
                let interface = rex_core::block_view::Interface::of_row(row.raw());
                let mirror =
                    interface.is_terminal().then(|| self.terminals.pane(block).and_then(Pane::title)).flatten();
                mirror.unwrap_or_else(|| interface.presentation(None).title)
            }
        };
        Some(fit_heading(&base, host, usize::from(width)))
    }
}

fn fit_heading(base: &str, host: &str, width: usize) -> String {
    let host = cell_prefix(host, width);
    let base = base.replace(|ch| !display_text::safe_character(ch), " ");
    let base = cell_prefix(base.trim(), width.saturating_sub(host.width() + " · ".width())).trim_end();
    title(base, Some(host)).into_owned()
}

fn cell_prefix(text: &str, mut width: usize) -> &str {
    let end = text.grapheme_indices(true).find_map(|(i, g)| match width.checked_sub(g.width()) {
        Some(left) => {
            width = left;
            None
        }
        None => Some(i),
    });
    &text[..end.unwrap_or(text.len())]
}

#[cfg(test)]
mod tests;
