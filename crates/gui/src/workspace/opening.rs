//! Opening a workspace window and choosing the session it opens on.

use super::*;

/// Which session a workspace window opens on.
#[derive(Clone, Debug, PartialEq)]
pub enum Opening {
    /// Only the Quick Terminal identity on the chosen host.
    QuickTerminal,
    /// An explicit session query, or with no query, the first session or a new main.
    Pick(Option<String>),
    /// The session with this ID, else the first one, else a new one named
    /// main. A session from an earlier run may be gone, which isn't a
    /// failure.
    Restore(String),
    /// A new session, named by the server unless the shell has a label. A
    /// server shows one tab per session at a time, so a second window on
    /// the same session would only mirror the first.
    NewSession(Box<crate::launch_request::Shell>),
    /// A selected destination that must be confirmed without opening another one.
    Exact(ExactOpening),
    Restart(crate::updates::restart::Target),
    /// Exact ID: a missing destination must not open a different session.
    Transferred {
        id: String,
        tab: String,
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExactOpening {
    pub(super) id: String,
    label: String,
    pub(super) place: ExactPlace,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ExactPlace {
    Session,
    Tab(String),
    Pane(String),
}

impl ExactOpening {
    pub(super) fn from_target(target: &session::HostTarget) -> Option<Self> {
        use session::HostTarget::*;
        let (id, label, place) = match target {
            ExactSession { id, label } => (id, label, ExactPlace::Session),
            ExactTab { id, label, window } => (id, label, ExactPlace::Tab(window.clone())),
            ExactPane { id, label, block } => (id, label, ExactPlace::Pane(block.clone())),
            _ => return None,
        };
        Some(Self { id: id.clone(), label: label.clone(), place })
    }

    pub(super) fn host_target(self) -> session::HostTarget {
        let Self { id, label, place } = self;
        match place {
            ExactPlace::Session => session::HostTarget::ExactSession { id, label },
            ExactPlace::Tab(window) => session::HostTarget::ExactTab { id, label, window },
            ExactPlace::Pane(block) => session::HostTarget::ExactPane { id, label, block },
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum InitialSession<'a> {
    Resolve(&'a str),
    Attach(&'a str),
    Transfer { id: &'a str, tab: &'a str, name: &'a str },
    Create(Option<&'a str>),
}

impl Opening {
    pub(super) fn initial_session<'a>(
        &'a self,
        sessions: &'a [session::SessionEntry],
    ) -> anyhow::Result<InitialSession<'a>> {
        let existing = match self {
            Self::NewSession(shell) => return Ok(InitialSession::Create(shell.label.as_deref())),
            Self::Exact(_) | Self::Restart(_) => anyhow::bail!("exact openings require target confirmation"),
            Self::QuickTerminal => anyhow::bail!("Quick Terminal requires its host record"),
            Self::Transferred { id, tab, name } => return Ok(InitialSession::Transfer { id, tab, name }),
            Self::Pick(Some(query)) => return Ok(InitialSession::Resolve(query)),
            Self::Pick(None) => sessions.first(),
            Self::Restore(id) => crate::last_session::pick(sessions, id),
        };
        Ok(existing.map_or(InitialSession::Create(Some("main")), |s| InitialSession::Attach(&s.id)))
    }
}

fn ordinary_options(cx: &App, restart: Option<window_state::Record>) -> (WindowOptions, window_state::Launch) {
    let shadow = if cx.compositor_name() == "X11" { 2.0 * crate::chrome::WINDOW_SHADOW } else { 0.0 };
    // X11 measures the minimum against the CSD buffer; reserve the shared shadow on both sides
    // so its visible frame matches Wayland's 720 × 524 minimum.
    let minimum = size(px(720. + shadow), px(524. + shadow));
    let launch = window_state::Launch::new(cx, minimum, restart);
    let options =
        WindowOptions { window_bounds: Some(launch.bounds), window_min_size: Some(minimum), ..window_options(cx) };
    (options, launch)
}

pub(crate) fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        app_id: Some(crate::DESKTOP_APP_ID.into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        // Required for client-side rounded corners and drop shadows on Linux.
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    }
}

/// Opens a workspace window on `server`. Each window has its own
/// connection, so closing one leaves the others and every session running.
pub fn open_workspace(
    rt: Handle,
    local_server: String,
    server: String,
    opening: Opening,
    started_via_cli_server: bool,
    publication: crate::activation::Publication,
    cx: &mut App,
) -> anyhow::Result<()> {
    window_state::install(cx);
    let restart = match &opening {
        Opening::Restart(target) => Some(target.geometry),
        _ => None,
    };
    let (mut options, launch) = ordinary_options(cx, restart);
    if let Opening::NewSession(shell) = &opening
        && let Some(id) = &shell.app_id
    {
        options.app_id = Some(id.clone());
    }
    open_window(rt, local_server, server, opening, started_via_cli_server, options, Some((launch, publication)), cx)?;
    Ok(())
}

pub(crate) fn open_quick_workspace(
    rt: Handle,
    local_server: String,
    server: String,
    source: Option<crate::quick_terminal::placement::Source>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let options = crate::quick_terminal::placement::ordinary_options(source, cx);
    open_window(rt, local_server, server, Opening::QuickTerminal, false, options, None, cx)
}

#[allow(clippy::too_many_arguments)]
fn open_window(
    rt: Handle,
    local_server: String,
    server: String,
    opening: Opening,
    started_via_cli_server: bool,
    options: WindowOptions,
    ordinary: Option<(window_state::Launch, crate::activation::Publication)>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    // Only a launch falls back; a host resumed or switched to on purpose
    // shows why it failed.
    let falls_back = crate::last_session::falls_back(&opening, &server, &local_server, started_via_cli_server);
    let activation_runtime = rt.clone();
    let transferred = matches!(opening, Opening::Transferred { .. });
    let (launch, publication) = ordinary.unzip();
    let handle = cx.open_window_sync(options, |window, cx| {
        crate::chrome::watch_window_buttons(window);
        if transferred
            && raw_window_handle::HasWindowHandle::window_handle(window)
                .is_ok_and(|handle| matches!(handle.as_raw(), raw_window_handle::RawWindowHandle::Wayland(_)))
        {
            window.on_next_frame(|window, cx| {
                cx.activate(true);
                window.activate_window();
            });
        }
        cx.new(|cx| {
            if let Some(launch) = launch {
                launch.apply(window, cx);
            } else {
                crate::quick_terminal::placement::correct_initial_size(window, cx);
            }
            Workspace::build_base(
                rt,
                local_server,
                server,
                Default::default(),
                Some(&opening),
                started_via_cli_server,
                window,
                cx,
            )
        })
    })?;
    // A starter must publish before it can attach or create a session.
    let advertised = match publication {
        Some(_) => crate::activation::publish(handle, &activation_runtime, cx),
        None => crate::activation::publish_quick(handle, &activation_runtime, cx),
    };
    let warning = match (publication, advertised) {
        (_, Ok(())) => false,
        (None | Some(crate::activation::Publication::Required), Err(error)) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return Err(error.context(crate::activation::Unpublished));
        }
        (_, Err(error)) => {
            eprintln!("rex-gui: {}: {error:#}", crate::activation::Unpublished);
            true
        }
    };
    handle.update(cx, |ws, _, cx| {
        ws.start_opening(opening);
        ws.falls_back = falls_back && !matches!(ws.status(), Link::Paused { .. });
        if warning {
            ws.toast("Desktop relaunch is unavailable for this window.", true);
            cx.notify();
        }
    })?;
    Ok(handle)
}

/// Every workspace window, to apply a change of settings to all of them.
pub fn workspace_windows(cx: &App) -> Vec<WindowHandle<Workspace>> {
    cx.windows().into_iter().filter_map(|w| w.downcast::<Workspace>()).collect()
}

#[cfg(test)]
thread_local! {
    pub(crate) static QUICK_ATTACH_SUBMISSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Workspace {
    pub(super) fn walkthrough_on_open(opening: &Opening) -> bool {
        // The walkthrough must not take over a window opened on an explicit session or command.
        let explicit = match opening {
            Opening::Pick(Some(_)) | Opening::Exact(_) | Opening::Restart(_) | Opening::QuickTerminal => true,
            Opening::NewSession(shell) => shell.launched,
            _ => false,
        };
        !explicit && !crate::settings::Settings::file_exists()
    }

    /// Whether the window starts anew instead of coming back from an earlier run.
    pub(crate) fn opens_fresh(opening: &Opening) -> bool {
        !matches!(opening, Opening::Restore(_) | Opening::Transferred { .. })
    }

    /// Whether the window has a message, an error or a question for the user, which nothing may cover.
    pub(crate) fn needs_the_user(&self, window: &Window) -> bool {
        let connected = matches!(self.status(), Link::Connecting | Link::Up | Link::Restored(_));
        // A host switch's own toast only shows its progress.
        let told = self.toast.as_ref().is_some_and(|toast| toast.host_switch_seq.is_none())
            || self.plain_http_warning.is_some()
            || self.question_notices.toast.is_some()
            || self.remote_control.has_notices();
        let asked = self.ssh_ask.is_some()
            || self.pending_terminal_link.is_some()
            || self.has_script_question_card()
            || self.has_waiting_question()
            || window.has_active_prompt();
        !connected || told || asked || self.refresh_stalled()
    }

    pub(super) fn start_opening(&mut self, opening: Opening) {
        use attach_failure::{PendingAttach, RetryTarget};
        if matches!(opening, Opening::Restart(_)) {
            // Keep the pinned identity until finish_attached, including across a failed attempt.
            self.start_attach(RetryTarget::Original(opening));
            return;
        }
        if matches!(opening, Opening::QuickTerminal) {
            self.role = WorkspaceRole::Quick;
        }
        self.closes_with_session = ClosesWith::for_opening(&opening);
        self.launch_window |= self.closes_with_session == ClosesWith::Created;
        if self.settings.is_host_paused(self.endpoint()) {
            let host_name = self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote Host".to_owned());
            let resume_session = match &opening {
                Opening::Restore(id) | Opening::Transferred { id, .. } => Some(id.clone()),
                _ => None,
            };
            self.control_state.pause(host_name, resume_session);
            self.pending_attach = Some(PendingAttach::new(RetryTarget::Original(opening)));
            return;
        }
        // A window opened on a host the user disconnected from waits to be
        // told to connect, as one on a paused host does.
        if crate::host_link::is_disconnected(self.endpoint()) {
            let host_name = self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote Host".to_owned());
            let resume_session = match &opening {
                Opening::Restore(id) | Opening::Transferred { id, .. } => Some(id.clone()),
                _ => None,
            };
            self.control_state.disconnect_here(host_name, resume_session);
            self.pending_attach = Some(PendingAttach::new(RetryTarget::Original(opening)));
            return;
        }
        self.start_attach(RetryTarget::Original(opening));
        #[cfg(test)]
        if self.is_quick_terminal() && self.pending_attach.as_ref().and_then(PendingAttach::active_id).is_some() {
            QUICK_ATTACH_SUBMISSIONS.set(QUICK_ATTACH_SUBMISSIONS.get() + 1);
        }
    }
}

#[cfg(test)]
mod tests;
