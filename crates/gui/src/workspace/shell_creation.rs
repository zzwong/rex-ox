use gpui_kit::Context;
use rex_core::{session, view::SessionView};
use serde_json::json;

use super::{Ordered, Workspace, shell_creation_error};

#[cfg(test)]
mod tests;

impl Workspace {
    /// Makes a session to show after the last one closed. Every window
    /// showing that session gets here at once, and the server lets two
    /// sessions share a label, so each window creates one and then all keep
    /// the oldest: IDs are UUIDv7 and sort by creation time. A window that
    /// lost closes the fresh shell it made.
    pub(super) fn replace_last_session(&mut self) {
        let Some(create) = self.prepare_session_creation(session::create::CreateSession::shell(None, None)) else {
            return;
        };
        self.spawn_session_switch(None, move |socket| async move {
            let made = create.await?;
            let listed = socket.call("session.list", json!({})).await.unwrap_or_default();
            let others: Vec<String> = listed["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| entry["session_id"].as_str().map(str::to_owned))
                .collect();
            let keep = oldest_session(&made, &others).to_owned();
            if keep != made {
                let _ = socket.call("session.destroy", json!({"session_id": made})).await;
            }
            Ok(keep)
        });
    }

    pub fn new_session(&mut self) {
        self.create_session_with_label(None);
    }

    fn prepare_session_creation(
        &self,
        input: session::create::CreateSession,
    ) -> Option<impl Future<Output = anyhow::Result<String>> + Send + use<>> {
        let attachments = self.attachments.as_ref().filter(|_| !self.is_switching())?;
        Some(attachments.socket_on(self.control_connection).create(input))
    }

    pub(crate) fn spawn_session_creation(&mut self, input: session::create::CreateSession, has_command: bool) {
        use session::create::{Create, CreateSession};
        let Some(create) = self.prepare_session_creation(input) else { return };
        self.spawn_session_switch(None, move |_| async move {
            create.await.map_err(|e| {
                if has_command && !session::create::is_create_unconfirmed(&e) {
                    shell_creation_error(CreateSession::METHOD, true, e)
                } else {
                    e
                }
            })
        });
    }

    pub fn create_session(&mut self, label: String) {
        self.create_session_with_label(Some(label));
    }

    fn create_session_with_label(&mut self, label: Option<String>) {
        if self.is_switching() {
            return;
        }
        self.choose_switch_target();
        let argv = self.startup_argv(&self.server);
        let input = session::create::CreateSession::shell(label.as_deref(), argv.as_deref());
        self.spawn_session_creation(input, argv.is_some());
    }

    pub(crate) fn startup_argv(&self, destination: &str) -> Option<Vec<String>> {
        startup_argv_for(destination, &self.local_server, &self.settings.startup_command)
    }

    /// Makes a new shell in the source pane's directory when known.
    pub(super) fn call_beside_focus<T: session::create::ShellCreate + 'static>(
        &mut self,
        input: T,
        cx: &mut Context<Self>,
    ) {
        self.selecting_focus();
        let connection = self.control_connection;
        let Some((tx, ctl)) =
            self.ordered_tx.clone().zip(self.ctl.as_ref()).filter(|_| self.current_control(connection))
        else {
            self.toast(format!("Not connected to {}", self.current_host_name()), true);
            cx.notify();
            return;
        };
        let source = self
            .target_block()
            .filter(|id| SessionView::of(&self.view).block(id).is_some_and(|block| session::is_terminal(block.raw())));
        let argv = self.startup_argv(&self.server);
        let has_command = argv.is_some();
        let session = input.session_id().to_owned();
        let create = ctl.prepare_creation(connection).map(|action| action.with(input));
        let create = Box::pin(async move { create?.shell_revision(source.as_deref(), argv.as_deref()).await });
        let settled = self.focus_order.track(connection);
        let completed = self.expect_pane_focus(None, None);
        let _ = tx.send(Ordered::NewShell {
            connection,
            session,
            method: T::METHOD,
            has_command,
            create,
            settled,
            completed,
        });
    }

    pub(super) fn refresh_unconfirmed_tab(&mut self, session: &str) {
        if session == self.session_id {
            self.refresh_view();
        } else {
            self.sidebar_state.prepare_retry(session);
            self.request_session_view(session, u64::MAX);
        }
    }
}

pub(crate) fn allows_startup_argv(destination: &str, local_server: &str) -> bool {
    rex_core::server::is_local(destination) && rex_core::server::same_server(destination, local_server)
}

fn startup_argv_for(destination: &str, local_server: &str, value: &str) -> Option<Vec<String>> {
    if !allows_startup_argv(destination, local_server) {
        return None;
    }
    crate::shell_command::parse_startup_command(value).ok().flatten()
}

/// The session every window keeps after the last one closed: the oldest of
/// the one this window made and those now listed. Session IDs are UUIDv7,
/// so string order is creation order.
fn oldest_session<'a>(made: &'a str, listed: &'a [String]) -> &'a str {
    listed.iter().map(String::as_str).chain([made]).min().unwrap_or(made)
}
