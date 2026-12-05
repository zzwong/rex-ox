use gpui_kit::Context;
use rex_core::session::{
    self,
    create::{Direction, NewLayer, NewSplit, NewWindow, Side},
};
use serde_json::{Value, json};

use super::{
    Ordered, Workspace, ordered_queue::FocusRoute, presenter_window::surface_target::SurfaceTarget,
    shell_creation_error,
};

pub(super) type CreateShell =
    std::pin::Pin<Box<dyn Future<Output = Option<anyhow::Result<session::create::ShellCreated>>> + Send>>;

pub(super) enum ShellPlace {
    Tab,
    Split(Direction, Side),
    Floating,
}

#[cfg(test)]
mod tests;

pub(super) struct MainTabCreation {
    scope: super::ShownCommandTarget,
    navigation: u64,
    created: Option<(String, u64)>,
}

impl MainTabCreation {
    fn is_current(&self, ws: &Workspace) -> bool {
        self.navigation == ws.navigation && self.scope.is_current(ws) && ws.presenters.keeps_main_tab()
    }
}

impl Workspace {
    pub(super) fn main_tab_creation_pending(&self) -> bool {
        self.surface.main_tab_creation.as_ref().is_some_and(|choice| choice.is_current(self))
    }

    pub(super) fn confirm_main_tab_creation(&mut self, navigation: u64, created: Option<(String, u64)>) {
        if !self
            .surface
            .main_tab_creation
            .as_ref()
            .is_some_and(|choice| choice.navigation == navigation && choice.is_current(self))
        {
            return;
        }
        let Some(created) = created else {
            self.surface.main_tab_creation = None;
            return;
        };
        self.surface.main_tab_creation.as_mut().unwrap().created = Some(created);
        if self.reconcile_main_tab_creation() {
            self.sync_main_tab_shelf();
        } else if self.surface.main_tab_creation.is_some() {
            self.refresh_view();
        }
    }

    pub(super) fn reconcile_main_tab_creation(&mut self) -> bool {
        let Some(choice) = self.surface.main_tab_creation.take().filter(|choice| choice.is_current(self)) else {
            return false;
        };
        let Some((tab, revision)) = &choice.created else {
            self.surface.main_tab_creation = Some(choice);
            return false;
        };
        if self.snapshot().revision() < *revision {
            self.surface.main_tab_creation = Some(choice);
            return false;
        }
        if self.snapshot().window(tab).is_none() {
            return false;
        }
        self.choose_main_tab(tab);
        self.sidebar_swipe.reset();
        self.local_pane_focus = None;
        true
    }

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
        Some(attachments.socket_on(self.accepted_epoch()).create(input))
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
        let argv = self.startup_argv(self.endpoint());
        let input = session::create::CreateSession::shell(label.as_deref(), argv.as_deref());
        self.spawn_session_creation(input, argv.is_some());
    }

    pub(crate) fn startup_argv(&self, destination: &str) -> Option<Vec<String>> {
        startup_argv_for(destination, &self.local_server, &self.settings.startup_command)
    }

    /// Makes a new shell in the source pane's directory when known.
    pub(super) fn call_beside_focus(&mut self, place: ShellPlace, cx: &mut Context<Self>) {
        let addressed = self.main_stage_requires_address();
        match place {
            ShellPlace::Tab => self.queue_shell(NewWindow::new(self.shown_id(), Value::Null), false, None, cx),
            ShellPlace::Split(direction, side) => {
                let mut split = NewSplit::new(self.shown_id(), Value::Null, direction, side);
                split.focus = Some(true);
                split.anchor_id = if addressed {
                    let Some(block) = self.displayed_command_block() else { return };
                    Some(block)
                } else {
                    self.target_block()
                };
                let implicit = split.anchor_id.is_none();
                self.queue_shell(split, implicit, None, cx);
            }
            ShellPlace::Floating => {
                let window_id = if addressed {
                    let Some(tab) = self.main_tab_id().filter(|tab| self.presented_tab(tab).is_none()) else { return };
                    Some(tab.to_owned())
                } else {
                    None
                };
                let implicit = window_id.is_none();
                self.queue_shell(
                    NewLayer {
                        session_id: self.shown_id().to_owned(),
                        layout: Value::Null,
                        bounds: [0.15, 0.12, 0.7, 0.72],
                        window_id,
                        focus: Some(true),
                    },
                    implicit,
                    None,
                    cx,
                );
            }
        }
    }

    pub(super) fn split_presented_pane(&mut self, target: SurfaceTarget, vertical: bool, cx: &mut Context<Self>) {
        if !self.can_split_block(&target.block, vertical) {
            return;
        }
        let direction = if vertical { Direction::Vertical } else { Direction::Horizontal };
        let mut split = NewSplit::new(&target.session, Value::Null, direction, Side::After);
        split.anchor_id = Some(target.block.clone());
        // A layout button does not implicitly choose a different input pane.
        split.focus = Some(false);
        self.queue_shell(split, false, Some(target), cx);
    }

    fn queue_shell<T: session::create::ShellCreate + 'static>(
        &mut self,
        input: T,
        implicit: bool,
        surface: Option<SurfaceTarget>,
        cx: &mut Context<Self>,
    ) {
        let navigation = if surface.is_none() { self.selecting_focus() } else { self.navigation };
        let connection = self.accepted_epoch();
        let Some((tx, ctl)) =
            self.ordered_tx.clone().zip(self.installed_control()).filter(|_| self.current_control(connection))
        else {
            self.toast(format!("Not connected to {}", self.current_host_name()), true);
            cx.notify();
            return;
        };
        let presented = surface.is_some();
        let source = surface
            .map(|target| target.block)
            .or_else(|| self.target_block())
            .filter(|id| self.snapshot().block(id).is_some_and(|block| session::is_terminal(block.raw())));
        let argv = self.startup_argv(self.endpoint());
        let has_command = argv.is_some();
        let session = input.session_id().to_owned();
        let route = implicit.then(|| tx.focus_route());
        let create = ctl.prepare_creation(connection).map(|action| action.with(input));
        let create = Box::pin(async move {
            let create = match create {
                Ok(create) => create.prepare_shell(source.as_deref(), argv.as_deref()).await,
                Err(error) => return Some(Err(error)),
            };
            let answer = FocusRoute::submit(route, || create.request_shell_created())?;
            Some(answer.await)
        });
        let pick = if T::METHOD == "session.new_window" && self.presenters.keeps_main_tab() {
            self.surface.main_tab_creation =
                self.shown_command_target().map(|scope| MainTabCreation { scope, navigation, created: None });
            self.surface.main_tab_creation.as_ref().map(|_| navigation)
        } else {
            None
        };
        let (settled, completed) = if presented {
            (self.presenter_focus_order.track(connection), self.focus_completion())
        } else {
            (self.focus_order.track(connection), self.expect_pane_focus(None, None))
        };
        let queued = tx.send(Ordered::NewShell {
            connection,
            session,
            method: T::METHOD,
            has_command,
            create,
            pick,
            settled,
            completed,
        });
        if queued.is_err() && pick.is_some() {
            self.surface.main_tab_creation = None;
        }
    }

    pub(super) fn refresh_unconfirmed_tab(&mut self, session: &str) {
        if session == self.shown_id() {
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
