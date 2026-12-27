//! A bare launch can advertise its first workspace before creating the window.

use std::{cell::Cell, os::unix::fs::MetadataExt as _, rc::Rc, time::Duration};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{App, WindowHandle};
use rustix::time::{ClockId, clock_gettime};
use tokio::runtime::Handle;

use super::{Advertisement, Endpoint, Publication, Windows, connect, listen};
use crate::{
    last_session,
    settings::Settings,
    workspace::{self, Workspace},
};

pub(super) struct Pending {
    entry: Advertisement,
    owner: Rc<Cell<Option<WindowHandle<Workspace>>>>,
    runtime: Handle,
    local: String,
}

impl Pending {
    // Keep the same listening socket, including requests already in flight.
    pub(super) fn promote(self, handle: WindowHandle<Workspace>, cx: &mut App) -> Advertisement {
        self.owner.set(Some(handle));
        if handle.is_active(cx) == Some(true) {
            self.entry.record_focus(clock_gettime(ClockId::Monotonic), None);
        }
        self.entry
    }
}

pub(crate) fn waiting(cx: &App) -> bool {
    cx.try_global::<Windows>().is_some_and(|windows| windows.pending.is_some())
}

pub(crate) fn wait(runtime: &Handle, local: String, cx: &mut App) -> Result<()> {
    let windows = cx.try_global::<Windows>().context("desktop activation unavailable")?;
    ensure!(windows.pending.is_none() && windows.entries.is_empty(), "workspace already advertised");
    let scope = windows.scope.clone();
    let owner = Rc::new(Cell::new(None));
    let target = owner.clone();
    let entry = listen(&scope, Endpoint::Workspace, move || target.get(), runtime, cx)?;
    let location = scope.location.clone();
    let public = location.join(entry.path.file_name().unwrap());
    let original = std::fs::symlink_metadata(&entry.path)?;
    let reachable = move || {
        let private = |path: &std::path::Path| {
            std::fs::symlink_metadata(path).is_ok_and(|m| super::private_directory_metadata(&m))
        };
        private(&location)
            && location.parent().is_some_and(private)
            && std::fs::symlink_metadata(&public).is_ok_and(|m| {
                (m.dev(), m.ino()) == (original.dev(), original.ino())
                    && super::same_user(m.uid())
                    && m.mode() & 0o200 != 0
            })
    };
    ensure!(reachable(), "desktop activation socket is unreachable");
    cx.global_mut::<Windows>().pending = Some(Pending { entry, owner, runtime: runtime.clone(), local });
    // A removed runtime directory leaves a bound socket alive but impossible to reach.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            if !cx.update(|cx| waiting(cx)) {
                break;
            }
            if !reachable() {
                cx.update(unavailable);
                break;
            }
            cx.update(retire_if_replaced);
        }
    })
    .detach();
    Ok(())
}

fn retire_if_replaced(cx: &mut App) {
    if !cx.windows().is_empty() || crate::quick_terminal::blocks_restart(cx) {
        return;
    }
    let windows = cx.global::<Windows>();
    let Some(pending) = &windows.pending else { return };
    let Ok(_gate) = windows.scope.reserve_restart() else { return };
    let Ok(paths) = windows.scope.candidates() else { return };
    // Connecting without a frame checks the listener without raising its window.
    if paths.iter().any(|path| path != &pending.entry.path && matches!(connect(path), Ok(Some(_)))) {
        cx.global_mut::<Windows>().pending = None;
        workspace::quit_if_idle(cx);
    }
}

pub(super) fn unavailable(cx: &mut App) {
    if waiting(cx) {
        cx.global_mut::<Windows>().pending = None;
        eprintln!("rex-gui: lost desktop activation while waiting for the first workspace");
        workspace::quit_if_idle(cx);
    }
}

pub(crate) fn show(cx: &mut App) -> Option<WindowHandle<Workspace>> {
    let pending = cx.try_global::<Windows>()?.pending.as_ref()?;
    let owner = pending.owner.clone();
    let runtime = pending.runtime.clone();
    let local = pending.local.clone();
    // Standalone Settings can change both launch policy and process-wide preferences while we wait.
    let settings = Settings::load();
    crate::kinetic::configure(settings.scroll_momentum, cx);
    crate::notify::Notifier::update_tailscale_preferences(&settings, cx);
    let has_settings = Settings::file_exists();
    let last = has_settings.then(last_session::load).flatten();
    let launch = last_session::launch(None, None, last.as_ref(), &local, &settings, has_settings);
    if let Err(error) =
        workspace::open_workspace(runtime, local, launch.server, launch.opening, false, Publication::Required, cx)
    {
        crate::window_open::log_failure("the workspace window", &error);
        cx.global_mut::<Windows>().pending = None;
        workspace::quit_if_idle(cx);
        return None;
    }
    owner.get()
}
