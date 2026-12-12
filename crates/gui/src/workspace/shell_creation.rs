use gpui_kit::Context;
use rex_core::session::{
    self,
    create::{Direction, NewLayer, NewSplit, NewWindow, Side},
};
use serde_json::{Value, json};

use crate::folder_io::{FolderIo, check_working_directory};

use super::{
    Msg, Ordered, Workspace, ordered_queue::FocusRoute, presenter_window::surface_target::SurfaceTarget,
    shell_creation_error,
};

type ShellReply = anyhow::Result<session::create::ShellCreated>;
pub(super) type CreateShell = std::pin::Pin<Box<dyn Future<Output = Option<ShellReply>> + Send>>;

pub struct PresenterSplit {
    target: super::presenter_window::surface_target::SurfaceTarget,
    tab: String,
    prepared: session::create::Creation<NewSplit>,
    reply: tokio::sync::oneshot::Sender<CreateShell>,
}

impl PresenterSplit {
    pub(super) fn submit(self, ws: &Workspace) {
        if self.reply.is_closed() {
            return;
        }
        // The addressed target includes the original presenter token. Check it on
        // the UI thread that admits views, and submit before processing another view.
        let response: CreateShell = if self.target.is_current(ws)
            && ws.snapshot().window_of(&self.target.block).and_then(|tab| tab.id()) == Some(&self.tab)
        {
            let answer = self.prepared.request_shell_created();
            Box::pin(async move { Some(answer.await) })
        } else {
            Box::pin(async { Some(Err(anyhow::anyhow!("The pane is no longer in this window."))) })
        };
        let _ = self.reply.send(response);
    }
}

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
        self.create_session_with_label(None, true);
    }

    pub(crate) fn new_session_after_onboarding(&mut self) {
        self.create_session_with_label(None, false);
    }

    fn prepare_session_creation(
        &self,
        input: session::create::CreateSession,
    ) -> Option<impl Future<Output = anyhow::Result<String>> + Send + use<>> {
        let attachments = self.attachments.as_ref().filter(|_| !self.is_switching())?;
        Some(attachments.socket_on(self.accepted_epoch()).create(input))
    }

    pub fn create_session(&mut self, label: String) {
        self.create_session_with_label(Some(label), true);
    }

    fn create_session_with_label(&mut self, label: Option<String>, use_default_folder: bool) {
        if self.is_quick_terminal() || self.is_switching() {
            return;
        }
        self.choose_switch_target();
        use session::create::{Create, CreateSession};

        let argv = self.startup_argv(self.endpoint());
        let folder = use_default_folder.then(|| self.new_session_folder(self.endpoint())).flatten();
        let tx = self.msg_tx.clone();
        self.spawn_session_switch(None, move |socket| async move {
            let (cwd, notice) = resolve_new_session_folder(folder.as_deref()).await;
            let input = CreateSession::shell_in(label.as_deref(), argv.as_deref(), cwd.as_deref());
            let id = socket.create(input).await.map_err(|e| {
                if argv.is_some() && !session::create::is_create_unconfirmed(&e) {
                    shell_creation_error(CreateSession::METHOD, true, e)
                } else {
                    e
                }
            })?;
            if let Some(notice) = notice {
                let _ = tx.send(Msg::SessionFolderFallback(notice));
            }
            Ok(id)
        });
    }

    pub(super) fn new_session_folder(&self, destination: &str) -> Option<String> {
        let value = &self.settings.new_session_default_folder;
        (allows_startup_argv(destination, &self.local_server) && !value.is_empty()).then(|| value.clone())
    }

    pub(crate) fn startup_argv(&self, destination: &str) -> Option<Vec<String>> {
        startup_argv_for(destination, &self.local_server, &self.settings.startup_command)
    }

    /// Makes a new shell in the source pane's directory when known.
    pub(super) fn call_beside_focus(&mut self, place: ShellPlace, cx: &mut Context<Self>) {
        let addressed = self.main_stage_requires_address();
        match place {
            ShellPlace::Tab if !self.allows_quick_command(&super::Command::NewTab) => {}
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
                let target = if self.is_quick_terminal() {
                    let Some(target) = split.anchor_id.as_deref().and_then(|block| self.quick_pane_target(block))
                    else {
                        return;
                    };
                    Some(target)
                } else {
                    None
                };
                self.queue_shell(split, implicit, target, cx);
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
        let presented = surface.is_some() && !self.is_quick_terminal();
        let navigation = if presented { self.navigation } else { self.selecting_focus() };
        let connection = self.accepted_epoch();
        let Some((tx, ctl)) =
            self.ordered_tx.clone().zip(self.installed_control()).filter(|_| self.current_control(connection))
        else {
            self.toast(format!("Not connected to {}", self.current_host_name()), true);
            cx.notify();
            return;
        };
        let source = surface
            .as_ref()
            .map(|target| target.block.clone())
            .or_else(|| self.target_block())
            .filter(|id| self.snapshot().block(id).is_some_and(|block| session::is_terminal(block.raw())));
        let session = input.session_id().to_owned();
        let route = implicit.then(|| tx.focus_route());
        let quick_target = surface.filter(|_| self.is_quick_terminal());
        let (create, has_command) = self.prepare_shell(ctl, connection, input, source, route, quick_target);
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

    pub(super) fn queue_presenter_split(
        &mut self,
        target: &super::presenter_window::surface_target::SurfaceTarget,
        direction: Direction,
        token: super::PresenterToken,
    ) {
        use session::create::Create;
        let Some((tx, ctl)) = self.ordered_tx.clone().zip(self.installed_control()) else { return };
        let Some(tab) = self.snapshot().window_of(&target.block).and_then(|tab| tab.id()).map(str::to_owned) else {
            return;
        };
        let mut split = NewSplit::new(&target.session, Value::Null, direction, Side::After);
        split.focus = Some(!self.is_layer_stage());
        // Rex accepts either anchor_id or window_id, not both. A window-only
        // request would split its focused pane rather than the one we checked.
        split.anchor_id = Some(target.block.clone());
        let preparation = ctl.prepare_creation(target.connection).map(|action| action.with(split));
        let argv = self.startup_argv(self.endpoint());
        let has_command = argv.is_some();
        let mut completed = self.expect_tab_window_focus(token, target);
        if self.is_layer_stage() {
            completed.surface = Some(target.clone());
            completed.failure_notice = Some("Couldn’t confirm the split. Check the layout before trying again.");
        }
        let target = target.clone();
        let messages = self.msg_tx.clone();
        let connection = target.connection;
        let session = target.session.clone();
        let create = Box::pin(async move {
            let preparation = match preparation {
                Ok(preparation) => preparation,
                Err(error) => return Some(Err(error)),
            };
            let prepared = preparation.prepare_shell(Some(&target.block), argv.as_deref()).await;
            let (reply, response) = tokio::sync::oneshot::channel();
            messages.send(super::Msg::SubmitPresenterSplit(PresenterSplit { target, tab, prepared, reply })).ok()?;
            response.await.ok()?.await
        });
        let (settled, _) = tokio::sync::oneshot::channel();
        let _ = tx.send(Ordered::NewShell {
            connection,
            session,
            method: NewSplit::METHOD,
            has_command,
            create,
            pick: None,
            settled,
            completed,
        });
    }

    fn prepare_shell<T: session::create::ShellCreate + 'static>(
        &self,
        ctl: &rex_core::control::Control,
        connection: u64,
        input: T,
        source: Option<String>,
        route: Option<FocusRoute>,
        quick_target: Option<SurfaceTarget>,
    ) -> (CreateShell, bool) {
        let submission = quick_target.map(|target| (target, self.msg_tx.clone()));
        let argv = self.startup_argv(self.endpoint());
        let has_command = argv.is_some();
        let create = ctl.prepare_creation(connection).map(|action| action.with(input));
        let create = Box::pin(async move {
            let create = match create {
                Ok(create) => create.prepare_shell(source.as_deref(), argv.as_deref()).await,
                Err(error) => return Some(Err(error)),
            };
            // The anchor may have changed tabs during the working-directory lookup.
            let answer = if let Some((target, messages)) = submission {
                target.submit(&messages, move |_, _| Some(create.request_shell_created())).await?
            } else {
                FocusRoute::submit(route, || create.request_shell_created())?
            };
            Some(answer.await)
        });
        (create, has_command)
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

static FOLDER_CHECK: FolderIo = FolderIo::new();

pub(super) async fn resolve_new_session_folder(folder: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(folder) = folder else { return (None, None) };
    let home = std::env::home_dir().filter(|home| home.is_absolute());
    let path = crate::settings::expand_home_path(folder, home.as_deref())
        .and_then(|path| path.into_os_string().into_string().ok());
    let cwd = if let Some(path) = path {
        // An unavailable mount should not hold up session creation indefinitely.
        let checked = path.clone();
        let usable = FOLDER_CHECK.read(move || check_working_directory(checked.as_ref()).is_ok());
        tokio::time::timeout(std::time::Duration::from_secs(2), usable)
            .await
            .is_ok_and(|result| result == Some(true))
            .then_some(path)
    } else {
        None
    };
    let notice = cwd.is_none().then(|| {
        format!("Default folder “{folder}” isn’t available. The session starts in the server's default folder.")
    });
    (cwd, notice)
}

/// The session every window keeps after the last one closed: the oldest of
/// the one this window made and those now listed. Session IDs are UUIDv7,
/// so string order is creation order.
fn oldest_session<'a>(made: &'a str, listed: &'a [String]) -> &'a str {
    listed.iter().map(String::as_str).chain([made]).min().unwrap_or(made)
}
