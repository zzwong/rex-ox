//! One transient workspace per profile. Only the server session survives a hide.

use std::{fs::File, os::unix::fs::MetadataExt, path::Path, time::Duration};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{App, Global, Window, WindowHandle, WindowId};
use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
use tokio::runtime::Handle;

use crate::workspace::{self, Command, Workspace};

pub(crate) mod placement;
#[cfg(test)]
mod tests;

const BLUR: Duration = Duration::from_millis(100);

pub(crate) struct Trigger {
    pub source: Option<WindowHandle<Workspace>>,
    pub wayland_token: Option<String>,
    pub x11_time: Option<u32>,
}

impl Trigger {
    pub(crate) fn local(window: &Window) -> Self {
        Self {
            source: window.window_handle().downcast(),
            wayland_token: None,
            x11_time: gpui_linux::x11_user_event_time(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Hidden,
    Opening,
    Shown { active: bool },
    Closing,
}

struct Owner {
    handle: WindowHandle<Workspace>,
    _lock: File,
}

struct Controller {
    rt: Handle,
    local: String,
    phase: Phase,
    owner: Option<Owner>,
    // A raise invalidates an earlier focus loss even if the compositor denies it.
    generation: u64,
}

impl Global for Controller {}

impl Controller {
    fn handle(&self) -> Option<WindowHandle<Workspace>> {
        self.owner.as_ref().map(|owner| owner.handle)
    }

    fn matches(&self, id: WindowId) -> bool {
        self.handle().is_some_and(|w| w.window_id() == id)
    }

    fn focus(&mut self, active: bool) -> bool {
        let Phase::Shown { active: previous } = self.phase else { return false };
        if previous == active {
            return false;
        }
        self.generation += 1;
        self.phase = Phase::Shown { active };
        !active
    }
}

pub(crate) fn install(rt: &Handle, local: String, cx: &mut App) {
    cx.set_global(Controller { rt: rt.clone(), local, phase: Phase::Hidden, owner: None, generation: 0 });
}

fn lock_profile(profile: &Path) -> Result<File> {
    // Use the state directory itself as the identity, even across aliases and
    // launches with different runtime directories. Leave its permissions alone.
    std::fs::create_dir_all(profile)?;
    let parent = profile.canonicalize()?;
    let uid = rustix::process::geteuid().as_raw();
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = File::from(open(parent, flags, Mode::empty())?);
    let meta = parent.metadata()?;
    ensure!(meta.uid() == uid && meta.mode() & 0o002 == 0, "unsafe lock parent");
    let name = ".rex-ox-quick-terminal";
    match mkdirat(&parent, name, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(e) => return Err(e.into()),
    }
    let dir = File::from(openat(&parent, name, flags, Mode::empty())?);
    let meta = dir.metadata()?;
    ensure!(meta.uid() == uid && meta.mode() & 0o7777 == 0o700, "unsafe lock directory");
    // Keep this inode in place across owners. The session record's much shorter
    // transaction lock cannot prevent two processes from mapping windows.
    let lock = File::from(openat(
        &dir,
        "owner.lock",
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = lock.metadata()?;
    ensure!(meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0 && meta.nlink() == 1, "unsafe owner lock");
    lock.try_lock()?;
    Ok(lock)
}

/// Returns whether a toggle was scheduled, not whether the server attached.
pub(crate) fn toggle(trigger: Trigger, cx: &mut App) -> bool {
    let controller = cx.global_mut::<Controller>();
    match controller.phase {
        Phase::Opening | Phase::Closing => return false,
        Phase::Hidden => controller.phase = Phase::Opening,
        Phase::Shown { .. } => {}
    }
    controller.generation += 1;
    let generation = controller.generation;
    // The source may itself be the Quick Terminal. Never update it recursively.
    cx.defer(move |cx| {
        let controller = cx.global::<Controller>();
        if controller.generation != generation {
            return;
        }
        let Some(handle) = controller.handle() else {
            if let Err(error) = show(&trigger, cx) {
                cx.global_mut::<Controller>().phase = Phase::Hidden;
                let message =
                    if matches!(error.downcast_ref::<std::fs::TryLockError>(), Some(std::fs::TryLockError::WouldBlock))
                    {
                        "Quick Terminal is open in another Rex Ox process.".to_owned()
                    } else if error.is::<crate::activation::Unpublished>() {
                        eprintln!("rex-gui: {error:#}");
                        "Could not open Quick Terminal. Desktop activation is unavailable.".to_owned()
                    } else {
                        crate::window_open::report_failure("Quick Terminal", &error)
                    };
                if let Some(source) = trigger.source {
                    let _ = source.update(cx, |ws, _, cx| {
                        ws.toast(message, true);
                        cx.notify();
                    });
                }
            }
            return;
        };
        let _ = handle.update(cx, |ws, window, cx| {
            if window.is_window_active() {
                request_hide(ws, window, cx);
            } else {
                workspace::raise_window(window, trigger.wayland_token.as_deref(), cx);
            }
        });
    });
    true
}

fn show(trigger: &Trigger, cx: &mut App) -> Result<()> {
    let lock = lock_profile(&crate::last_session::state_dir().context("missing state directory")?)?;
    let display = trigger.source.and_then(|source| {
        source
            .update(cx, |_, window, cx| placement::Source {
                display: window.display(cx).map(|d| d.id()),
                scale: window.scale_factor(),
            })
            .ok()
    });
    let controller = cx.global::<Controller>();
    let (rt, local) = (controller.rt.clone(), controller.local.clone());
    let handle = gpui_linux::with_x11_window_activation(trigger.x11_time, || {
        workspace::open_quick_workspace(rt, local, display, cx)
    })?;
    let controller = cx.global_mut::<Controller>();
    controller.owner = Some(Owner { handle, _lock: lock });
    controller.phase = Phase::Shown { active: false };
    handle.update(cx, |_, window, cx| {
        activation_changed(window, cx);
        if cx.compositor_name() == "Wayland" {
            workspace::raise_window(window, trigger.wayland_token.as_deref(), cx);
        }
    })
}

fn request_hide(ws: &mut Workspace, window: &mut Window, cx: &mut gpui_kit::Context<Workspace>) {
    let controller = cx.global_mut::<Controller>();
    controller.generation += 1;
    controller.phase = Phase::Closing;
    ws.command_in(Command::CloseWindow, window, cx);
    if ws.transfer_exit_pending(cx) {
        return;
    }
    // Close Window can ask for confirmation instead. A cancelled transfer
    // dialog must leave the same owner available for the next toggle.
    let id = window.window_handle().window_id();
    let active = window.is_window_active();
    cx.defer(move |cx| {
        let controller = cx.global_mut::<Controller>();
        if controller.matches(id) && controller.phase == Phase::Closing {
            controller.phase = Phase::Shown { active };
        }
    });
}

pub(crate) fn active_on(endpoint: &str, cx: &App) -> bool {
    cx.try_global::<Controller>().is_some_and(|controller| {
        matches!(controller.phase, Phase::Shown { active: true })
            && crate::settings::same_question_address(&controller.local, endpoint)
    })
}

pub(crate) fn activation_changed(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let Some(controller) = cx.try_global::<Controller>().filter(|c| c.matches(id)) else { return };
    let Some(handle) = controller.handle() else { return };
    let controller = cx.global_mut::<Controller>();
    if !controller.focus(window.is_window_active()) {
        return;
    }
    let generation = controller.generation;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(BLUR).await;
            let waiting = cx.update(|cx| {
                let controller = cx.global::<Controller>();
                if controller.generation != generation || !controller.matches(id) {
                    return false;
                }
                handle
                    .update(cx, |ws, window, cx| {
                        if window.is_window_active() {
                            return false;
                        }
                        if ws.quick_dialog_open(window) {
                            return true;
                        }
                        // Menus are painted in this toplevel. A click in one keeps
                        // focus; a menu still painted after an outside click does not.
                        request_hide(ws, window, cx);
                        false
                    })
                    .unwrap_or(false)
            });
            if !waiting {
                break;
            }
        }
    })
    .detach();
}

pub(crate) fn closed(id: WindowId, cx: &mut App) {
    if cx.try_global::<Controller>().is_some_and(|c| c.matches(id)) {
        let controller = cx.global_mut::<Controller>();
        controller.generation += 1;
        controller.owner = None;
        controller.phase = Phase::Hidden;
    }
}
