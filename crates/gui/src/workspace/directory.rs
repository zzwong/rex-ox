use gpui_kit::Context;
use rex_core::session;
use serde_json::json;

use super::Workspace;
use crate::dirs::{self, RecentPath};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathBrowserConnection {
    pub generation: u64,
    pub incarnation: u64,
    pub quick_tab: Option<std::sync::Arc<str>>,
}

impl Workspace {
    pub(crate) fn path_browser_connection(&self, session: &str, block: &str) -> Option<PathBrowserConnection> {
        // Back can make the new socket current before the shown session is reattached.
        let generation = self.last_direct_epoch();
        if !self.current_control(generation)
            || self.is_switching()
            || self.switches.host.is_some()
            || session != self.shown_id()
            || !self.has_terminal(session, block)
        {
            return None;
        }
        // Recompute membership at each commit, including after the foreground check.
        let quick_tab = if self.is_quick_terminal() { self.quick_pane_target(block)?.quick_tab } else { None };
        Some(PathBrowserConnection { generation, incarnation: self.incarnation(), quick_tab })
    }

    pub(crate) fn write_path_text(
        &mut self,
        connection: PathBrowserConnection,
        session: &str,
        block: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Option<tokio::sync::oneshot::Receiver<()>> {
        if self.path_browser_connection(session, block).as_ref() != Some(&connection) || !self.terminals.contains(block)
        {
            return None;
        }
        self.prepare_terminal_input(block, cx);
        let receipt =
            self.input.as_ref()?.write_on_connection(connection.generation, session, block, text.as_bytes())?;
        #[cfg(test)]
        self.test_writes.borrow_mut().push((block.to_owned(), text.as_bytes().to_vec()));
        self.note_pane_key();
        Some(receipt)
    }

    pub(crate) fn confirm_go_to_directory(
        &mut self,
        connection: PathBrowserConnection,
        session: String,
        block: String,
        path: RecentPath,
        record: Option<(String, u64)>,
        cx: &mut Context<Self>,
    ) {
        if !self.terminals.contains(&block) {
            return;
        }
        let (Some(ctl), Some(input)) = (self.installed_control().cloned(), self.input.as_ref()) else { return };
        // Later keys must wait for the check. Ctrl-U and Enter must reach the shell as keys, not bracketed text.
        let Some(reservation) = input.reserve_paste(&session, &block, false) else { return };
        // The supervisor could have replaced the socket while we reserved the slot.
        if self.path_browser_connection(&session, &block).as_ref() != Some(&connection) {
            return;
        }
        let payload = json!({"session_id": session, "block_id": block, "args": {}});
        let task = self.rt.spawn(async move {
            ctl.call_on_connection(connection.generation, &format!("{}process", session::TERMINAL_CREATOR), payload)
                .await
        });
        cx.spawn(async move |this, cx| {
            let process = task.await.ok().and_then(Result::ok);
            let _ = this.update(cx, move |ws, cx| {
                if ws.path_browser_connection(&session, &block) != Some(connection) || !ws.terminals.contains(&block) {
                    return;
                }
                match process {
                    Some(process) if dirs::program_running(&process) => {
                        ws.toast("A program is running in this pane", false);
                    }
                    Some(process) if process["child"]["pid"].is_u64() && process["foreground"]["pid"].is_u64() => {
                        let text = dirs::cd_input(&path.path);
                        if let Some(receipt) = reservation.fill_with_receipt(&text) {
                            ws.prepare_terminal_input(&block, cx);
                            #[cfg(test)]
                            ws.test_writes.borrow_mut().push((block, text.into_bytes()));
                            ws.note_pane_key();
                            Self::record_recent_path_write(receipt, path, record, cx);
                        }
                    }
                    _ => ws.toast("Could not check the pane's foreground process", true),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
