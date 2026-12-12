//! One transient workspace per profile. Only the server session survives a hide.

use std::{fs::File, os::unix::fs::MetadataExt, path::Path, time::Duration};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{App, Global, Window, WindowHandle, WindowId};
use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
use tokio::runtime::Handle;

use crate::{
    settings::{QuickTerminalHost, Settings},
    workspace::{self, Command, Workspace},
};

pub(crate) mod placement;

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
    endpoint: String,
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
            if let Err(message) = show(&trigger, cx) {
                cx.global_mut::<Controller>().phase = Phase::Hidden;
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

fn show(trigger: &Trigger, cx: &mut App) -> Result<(), String> {
    let settings =
        Settings::read_committed().map_err(|_| "Cannot read Quick Terminal settings. Check settings.json.")?;
    let endpoint = match &settings.quick_terminal_host {
        QuickTerminalHost::Local => cx.global::<Controller>().local.clone(),
        choice => choice
            .remote(&settings)
            .ok_or("Choose a Quick Terminal host in Settings > Interface > Quick Terminal > Host.")?
            .address
            .clone(),
    };
    if rex_core::server::permission_endpoint(&endpoint).is_none() {
        return Err(
            "Choose a valid host in Settings > Interface > Quick Terminal > Host. Server sockets need absolute paths."
                .into(),
        );
    }
    open_workspace(trigger, endpoint, cx).map_err(|error| {
        if matches!(error.downcast_ref::<std::fs::TryLockError>(), Some(std::fs::TryLockError::WouldBlock)) {
            "Quick Terminal is open in another Rex Ox process.".to_owned()
        } else if error.is::<crate::activation::Unpublished>() {
            eprintln!("rex-gui: {error:#}");
            "Could not open Quick Terminal. Desktop activation is unavailable.".to_owned()
        } else {
            crate::window_open::report_failure("Quick Terminal", &error)
        }
    })
}

fn open_workspace(trigger: &Trigger, endpoint: String, cx: &mut App) -> Result<()> {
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
        workspace::open_quick_workspace(rt, local, endpoint.clone(), display, cx)
    })?;
    let controller = cx.global_mut::<Controller>();
    controller.owner = Some(Owner { handle, endpoint, _lock: lock });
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
            && controller
                .owner
                .as_ref()
                .is_some_and(|owner| crate::settings::same_question_address(&owner.endpoint, endpoint))
    })
}

pub(crate) fn cancel_pending_blur(cx: &mut App) {
    // Turning the setting back on should only affect the next focus loss.
    if cx.try_global::<Controller>().is_some_and(|c| matches!(c.phase, Phase::Shown { active: false })) {
        cx.global_mut::<Controller>().generation += 1;
    }
}

fn close_on_blur() -> bool {
    Settings::read_committed().is_ok_and(|settings| settings.quick_terminal_close_on_blur)
}

pub(crate) fn activation_changed(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let Some(controller) = cx.try_global::<Controller>().filter(|c| c.matches(id)) else { return };
    let Some(handle) = controller.handle() else { return };
    let controller = cx.global_mut::<Controller>();
    if !controller.focus(window.is_window_active()) || !close_on_blur() {
        return;
    }
    let generation = controller.generation;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(BLUR).await;
            let waiting = cx.update(|cx| {
                let controller = cx.global::<Controller>();
                if controller.generation != generation || !controller.matches(id) || !close_on_blur() {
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod preference_tests {
    use super::*;
    use crate::workspace::{Link, tests::with_test_clipboard_workspace};
    use gpui_kit::TestApp;
    use serde_json::json;

    type View = WindowHandle<Workspace>;
    const LOCAL: &str = "unix:///fixture/local.sock";
    const REMOTE: &str = "unix:///fixture/remote.sock";

    fn fixture(name: &str, test: impl FnOnce(View, &mut TestApp)) {
        with_test_clipboard_workspace(module_path!(), name, |main, app| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            app.update(|cx| install(rt.handle(), LOCAL.into(), cx));
            test(main, app);
        });
    }

    fn press(source: View, app: &mut TestApp) -> Option<View> {
        app.update(|cx| toggle(Trigger { source: Some(source), wayland_token: None, x11_time: None }, cx));
        app.run_until_parked();
        app.update(|cx| cx.global::<Controller>().handle())
    }

    fn focus(view: View, app: &mut TestApp) {
        app.update(|cx| view.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
    }

    #[test]
    fn committed_host_follows_id_across_rename_and_reorder_only_on_show() {
        fixture("committed_host_follows_id_across_rename_and_reorder_only_on_show", |main, app| {
            let hosts = Settings::parse_json(&json!({"remote_hosts": [
                {"id":"a", "name":"Lab Alpha", "address":"unix:///fixture/a.sock"},
                {"id":"b", "name":"Lab Beta", "address": REMOTE, "paused": true}
            ]}));
            Settings::update_committed(|s| {
                s.remote_hosts = hosts.remote_hosts;
                s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[1]);
            })
            .unwrap();
            Settings::update_committed(|s| {
                s.move_remote_host(1, -1);
                s.remote_hosts[0].name = "Lab Gamma".into();
            })
            .unwrap();
            let quick = press(main, app).unwrap();
            focus(quick, app);
            Settings::update_committed(|s| s.quick_terminal_host = QuickTerminalHost::Local).unwrap();
            app.update(|cx| {
                let ws = quick.read(cx).unwrap();
                assert_eq!(ws.endpoint(), REMOTE);
                assert!(matches!(ws.status(), Link::Paused { .. }));
                assert!(active_on(REMOTE, cx));
                assert!(!active_on(LOCAL, cx));
            });
            assert!(press(quick, app).is_none());
            let next = press(main, app).unwrap();
            app.update(|cx| assert_eq!(next.read(cx).unwrap().endpoint(), LOCAL));
        });
    }

    #[test]
    fn quick_banner_offers_resume_but_never_a_local_switch() {
        use gpui_kit::VisualTestContext;
        crate::workspace::tests::with_test_native_input_workspace(
            module_path!(),
            "quick_banner_offers_resume_but_never_a_local_switch",
            |_, cx| {
                let hosts = Settings::parse_json(&json!({"remote_hosts": [
                    {"id":"b", "name":"Lab Beta", "address":REMOTE, "paused":true}
                ]}));
                Settings::update_committed(|s| {
                    s.remote_hosts = hosts.remote_hosts;
                    s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[0]);
                })
                .unwrap();
                let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
                let handle = cx.update(|_, cx| {
                    install(rt.handle(), LOCAL.into(), cx);
                    show(&Trigger { source: None, wayland_token: None, x11_time: None }, cx).unwrap();
                    cx.global::<Controller>().handle().unwrap()
                });
                let mut quick = VisualTestContext::from_window(handle.into(), cx);
                quick.update(|w, cx| w.draw(cx).clear(cx));
                assert!(quick.debug_bounds("paused-resume-btn").is_some());
                assert!(quick.debug_bounds("paused-local-btn").is_none());
                cx.update(|_, cx| {
                    handle
                        .update(cx, |ws, _, cx| {
                            ws.settings.remote_hosts.clear();
                            cx.notify();
                        })
                        .unwrap()
                });
                quick.update(|w, cx| w.draw(cx).clear(cx));
                assert!(quick.debug_bounds("paused-resume-btn").is_none());
                assert!(quick.debug_bounds("paused-local-btn").is_none());
            },
        );
    }

    #[test]
    fn same_id_from_another_origin_requires_reselection() {
        fixture("same_id_from_another_origin_requires_reselection", |main, app| {
            for (old, new) in [(Some("home-a"), Some("home-b")), (None, Some("home-a")), (Some("home-a"), None)] {
                let hosts = Settings::parse_json(&json!({"remote_hosts": [
                    {"id":"b", "name":"Lab Beta", "address": REMOTE, "home_key":old}
                ]}));
                let saved = Settings::update_committed(|s| {
                    s.remote_hosts = hosts.remote_hosts;
                    s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[0]);
                })
                .unwrap();
                assert!(saved.quick_terminal_host.remote(&saved).is_some());
                assert!(!json!(saved.quick_terminal_host).to_string().contains("home-a"));
                Settings::update_committed(|s| {
                    s.remote_hosts[0].home_key = new.map(str::to_owned);
                    s.remote_hosts[0].address = "unix:///fixture/replacement.sock".into();
                })
                .unwrap();
                assert!(press(main, app).is_none(), "{old:?} -> {new:?}");
            }
        });
    }

    #[test]
    fn relative_socket_is_rejected_before_opening_a_workspace() {
        fixture("relative_socket_is_rejected_before_opening_a_workspace", |main, app| {
            let hosts = Settings::parse_json(&json!({"remote_hosts": [
                {"id":"b", "name":"Lab Beta", "address":"./rex.sock"}
            ]}));
            Settings::update_committed(|s| {
                s.remote_hosts = hosts.remote_hosts;
                s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[0]);
            })
            .unwrap();
            let trigger = Trigger { source: Some(main), wayland_token: None, x11_time: None };
            app.update(|cx| {
                let error = show(&trigger, cx).unwrap_err();
                assert!(error.contains("absolute paths"));
                assert_eq!(workspace::workspace_windows(cx).len(), 1);
                assert!(cx.global::<Controller>().handle().is_none());
            });
        });
    }

    #[test]
    fn missing_or_invalid_host_never_opens_a_local_workspace() {
        fixture("missing_or_invalid_host_never_opens_a_local_workspace", |main, app| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            for raw in [
                r#"{"quick_terminal_host":{"remote":{"id":"gone","origin":null}}}"#,
                r#"{"quick_terminal_host":null}"#,
                r#"{"quick_terminal_host":{"remote":{"id":"b","origin":null}},"remote_hosts":[
                    {"id":"b","name":"Lab Beta","address":"unix:///fixture/b.sock"},
                    {"id":"b","name":"Lab Gamma","address":"unix:///fixture/c.sock"}]}"#,
                "{",
            ] {
                std::fs::write(&path, raw).unwrap();
                assert!(press(main, app).is_none(), "{raw}");
            }
        });
    }

    #[test]
    fn blur_requires_the_preference_at_focus_loss_and_at_expiry() {
        fixture("blur_requires_the_preference_at_focus_loss_and_at_expiry", |main, app| {
            let quick = press(main, app).unwrap();
            for enabled in [false, true] {
                focus(quick, app);
                Settings::update_committed(|s| s.quick_terminal_close_on_blur = enabled).unwrap();
                focus(main, app);
                Settings::update_committed(|s| s.quick_terminal_close_on_blur = !enabled).unwrap();
                app.advance_clock(BLUR * 2);
                assert_eq!(press(main, app), Some(quick));
                assert_eq!(app.update(|cx| quick.is_active(cx)), Some(true));
            }
            Settings::update_committed(|s| s.quick_terminal_close_on_blur = true).unwrap();
            focus(main, app);
            app.update(cancel_pending_blur);
            app.advance_clock(BLUR * 2);
            assert_eq!(press(main, app), Some(quick));
            assert!(press(quick, app).is_none());
        });
    }
}
