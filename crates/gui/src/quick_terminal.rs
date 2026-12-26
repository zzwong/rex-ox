//! One transient workspace per profile. Only the server session survives a hide.

use std::{fs::File, os::unix::fs::MetadataExt, path::Path, time::Duration};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{App, Global, Window, WindowHandle, WindowId};
use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
use tokio::runtime::Handle;

use crate::{
    global_shortcut::{self, Activation},
    settings::{QuickTerminalHost, Settings},
    workspace::{self, Command, Workspace},
};

pub(crate) mod placement;

const BLUR: Duration = Duration::from_millis(100);

pub(crate) struct Trigger {
    source: Option<WindowHandle<Workspace>>,
    wayland_token: Option<String>,
    x11_time: Option<u32>,
    desktop: Option<(Activation, String)>,
}

impl Trigger {
    pub(crate) fn local(window: &Window) -> Self {
        Self {
            source: window.window_handle().downcast(),
            wayland_token: None,
            x11_time: gpui_linux::x11_user_event_time(),
            desktop: None,
        }
    }

    pub(crate) fn forwarded(source: WindowHandle<Workspace>, token: Option<String>) -> Self {
        Self { source: Some(source), wayland_token: token, x11_time: None, desktop: None }
    }

    pub(crate) fn desktop(source: Option<WindowHandle<Workspace>>, token: String, activation: Activation) -> Self {
        Self { source, wayland_token: None, x11_time: None, desktop: Some((activation, token)) }
    }

    fn current(&self, cx: &App) -> bool {
        self.desktop.as_ref().is_none_or(|(activation, _)| activation.current(cx))
    }

    fn raise(self, window: &mut Window, initial_focus: Option<InitialFocus>, cx: &mut App) {
        if let Some((activation, token)) = self.desktop {
            global_shortcut::request_focus(activation, token, window, initial_focus, cx);
        } else {
            workspace::raise_window(window, self.wayland_token, cx);
        }
    }
}

enum Phase {
    Hidden,
    Opening { source: Option<WindowId>, checking: bool, activation: Option<Activation> },
    Shown { active: bool },
    Closing,
}

impl Phase {
    fn stale_open(&self, cx: &App) -> bool {
        matches!(self, Self::Opening { activation: Some(activation), .. } if !activation.current(cx))
    }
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

pub(crate) fn blocks_restart(cx: &App) -> bool {
    cx.try_global::<Controller>()
        .is_some_and(|controller| !matches!(controller.phase, Phase::Hidden) || controller.owner.is_some())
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
    if !trigger.current(cx) {
        return false;
    }
    crate::updates::idle::interrupt(cx);
    let stale_open = cx.global::<Controller>().phase.stale_open(cx);
    let controller = cx.global_mut::<Controller>();
    // A revoked shortcut no longer counts as the first press of a toggle.
    if stale_open {
        controller.phase = Phase::Hidden;
    }
    match controller.phase {
        Phase::Opening { checking: false, .. } | Phase::Closing => return false,
        // A second press during the host check cancels the open.
        Phase::Opening { checking: true, .. } => {
            controller.phase = Phase::Hidden;
            controller.generation += 1;
            return true;
        }
        Phase::Hidden => {
            controller.phase = Phase::Opening {
                source: trigger.source.map(|handle| handle.window_id()),
                checking: false,
                activation: trigger.desktop.as_ref().map(|(activation, _)| activation.clone()),
            };
        }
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
        if !trigger.current(cx) {
            if matches!(controller.phase, Phase::Opening { .. }) {
                cx.global_mut::<Controller>().phase = Phase::Hidden;
            }
            return;
        }
        let Some(handle) = controller.handle() else {
            show(trigger, cx);
            return;
        };
        let _ = handle.update(cx, |ws, window, cx| {
            if !trigger.current(cx) {
                return;
            }
            if window.is_window_active() {
                request_hide(ws, window, cx);
            } else {
                trigger.raise(window, None, cx);
            }
        });
    });
    true
}

/// The source may still have keyboard focus while the host is being checked.
/// Don't deliver early typing to that pane or replay it on an unconfirmed host.
pub(crate) fn opening_from(window: &Window, cx: &App) -> bool {
    cx.try_global::<Controller>().is_some_and(|controller| {
        matches!(controller.phase, Phase::Opening { source: Some(id), .. } if id == window.window_handle().window_id())
            && !controller.phase.stale_open(cx)
    })
}

#[derive(PartialEq)]
enum Destination {
    Local,
    Invalid,
    Remote(String),
}

fn destination(settings: &Settings) -> Destination {
    let choice = &settings.quick_terminal_host;
    if *choice == QuickTerminalHost::Local {
        return Destination::Local;
    }
    let Some(host) =
        choice.remote(settings).filter(|host| rex_core::server::permission_endpoint(&host.address).is_some())
    else {
        return Destination::Invalid;
    };
    if settings.is_host_paused(&host.address) || crate::host_link::is_disconnected(&host.address) {
        return Destination::Local;
    }
    Destination::Remote(host.address.clone())
}

/// The Quick Terminal host's SSH forward outlives its windows, so that the
/// next open finds it ready instead of starting over.
pub(crate) fn kept_forward(settings: &Settings) -> Option<String> {
    match destination(settings) {
        Destination::Remote(address) if address.trim().starts_with("ssh://") => Some(address.trim().to_owned()),
        _ => None,
    }
}

fn connected(endpoint: &str, cx: &App) -> bool {
    // Sidebar snapshots can outlive the observer socket. Only a live workspace
    // on this exact address can vouch for it without a new discovery attempt.
    if !endpoint.contains("://") && !endpoint.starts_with('/') {
        return false;
    }
    workspace::workspace_windows(cx)
        .iter()
        .filter_map(|handle| handle.read(cx).ok())
        .any(|ws| ws.endpoint() == endpoint && ws.is_connected())
}

const CHECK: Duration = Duration::from_millis(300);
// An SSH login and its forward take several round trips before the server
// can answer.
const SSH_CHECK: Duration = Duration::from_secs(2);

/// Whether to open on `endpoint`. A host that wants a password, a passphrase
/// or a host key review counts as reachable: the window asks, and a check
/// that cannot ask would otherwise fall back on every open. A changed or
/// revoked host key and a refused login count too, so the window's banner
/// shows the problem instead of every open silently landing locally.
async fn reachable(rt: &Handle, endpoint: String, label: String) -> bool {
    use rex_core::control::ProbeError;

    let ssh = endpoint.trim().starts_with("ssh://");
    let budget = if ssh { SSH_CHECK } else { CHECK };
    let (mut prompt, context) = crate::askpass::Unprompted::new();
    // A cold forward can outlast the check. Let it finish in its own task so
    // that the next open finds it ready.
    let setup = if ssh { rex_core::ssh::SETUP_TIMEOUT } else { budget };
    let mut probe = rt.spawn(rex_core::ssh::with_askpass_context(context, async move {
        // Bare-host discovery can extend a session probe's own deadline.
        rex_core::session::probe_sessions(&endpoint, "rex-gui", Some(&label), setup).await
    }));
    let checked = tokio::time::timeout(budget, async {
        tokio::select! {
            biased;
            true = prompt.asked() => {
                probe.abort();
                true
            }
            outcome = &mut probe => matches!(
                outcome,
                Ok(Ok(_) | Err(ProbeError::UntrustedHostKey | ProbeError::AuthRequired))
            ),
        }
    })
    .await;
    if checked.is_err() && !ssh {
        probe.abort();
    }
    checked.unwrap_or(false)
}

fn show(trigger: Trigger, cx: &mut App) {
    let Ok(settings) = Settings::read_committed() else {
        return show_failed(trigger.source, "Cannot read Quick Terminal settings. Check settings.json.".into(), cx);
    };
    let target = destination(&settings);
    let Destination::Remote(ref endpoint) = target else { return finish_show(trigger, target, &settings, cx) };
    if connected(endpoint, cx) {
        return finish_show(trigger, target, &settings, cx);
    }

    // Check before opening a workspace, never after it could have queued input
    // or submitted a session create.
    let (address, label) = (endpoint.clone(), settings.client_label.clone());
    let controller = cx.global_mut::<Controller>();
    if let Phase::Opening { checking, .. } = &mut controller.phase {
        *checking = true;
    }
    let (rt, generation) = (controller.rt.clone(), controller.generation);
    let check = rt.clone();
    let probe = rt.spawn(async move { reachable(&check, address, label).await });
    cx.spawn(async move |cx| {
        let online = probe.await.unwrap_or(false);
        cx.update(|cx| {
            if cx.global::<Controller>().generation != generation {
                return;
            }
            if !trigger.current(cx) {
                cx.global_mut::<Controller>().phase = Phase::Hidden;
                return;
            }
            let current = Settings::read_committed();
            if let Ok(current) = &current {
                // An edit or disconnect during the probe can revoke this destination.
                let mut chosen = destination(current);
                if matches!(chosen, Destination::Remote(_))
                    && (!online || chosen != target || current.quick_terminal_host != settings.quick_terminal_host)
                {
                    chosen = Destination::Local;
                }
                finish_show(trigger, chosen, current, cx);
            } else {
                show_failed(trigger.source, "Cannot read Quick Terminal settings. Check settings.json.".into(), cx);
            }
        });
    })
    .detach();
}

const INVALID_HOST: &str =
    "Quick Terminal opened on This Computer. Choose a host in Settings > Interface > Quick Terminal > Host.";

fn show_failed(source: Option<WindowHandle<Workspace>>, message: String, cx: &mut App) {
    cx.global_mut::<Controller>().phase = Phase::Hidden;
    if let Some(source) = source {
        let _ = source.update(cx, |ws, _, cx| {
            ws.toast(message, true);
            cx.notify();
        });
    }
}

fn finish_show(trigger: Trigger, target: Destination, settings: &Settings, cx: &mut App) {
    let invalid = matches!(target, Destination::Invalid);
    let endpoint = match target {
        Destination::Remote(address) => address,
        Destination::Local | Destination::Invalid => cx.global::<Controller>().local.clone(),
    };
    if rex_core::server::permission_endpoint(&endpoint).is_none() {
        return show_failed(trigger.source, "Quick Terminal needs an absolute server socket path.".into(), cx);
    }
    let source = trigger.source;
    if let Err(error) = open_workspace(trigger, endpoint, invalid, settings, cx) {
        let message =
            if matches!(error.downcast_ref::<std::fs::TryLockError>(), Some(std::fs::TryLockError::WouldBlock)) {
                "Quick Terminal is open in another Rex Ox process.".to_owned()
            } else if error.is::<crate::activation::Unpublished>() {
                eprintln!("rex-gui: {error:#}");
                "Could not open Quick Terminal. Desktop activation is unavailable.".to_owned()
            } else {
                crate::window_open::report_failure("Quick Terminal", &error)
            };
        show_failed(source, message, cx);
    }
}

fn open_workspace(trigger: Trigger, endpoint: String, invalid: bool, settings: &Settings, cx: &mut App) -> Result<()> {
    let lock = lock_profile(&crate::last_session::state_dir().context("missing state directory")?)?;
    let display = trigger.source.and_then(|source| {
        source
            .update(cx, |_, window, cx| placement::Source {
                display: window.display(cx).map(|d| d.id()),
                scale: window.scale_factor(),
                client_frame: matches!(window.window_decorations(), gpui_kit::Decorations::Client { .. }),
            })
            .ok()
    });
    if !trigger.current(cx) {
        cx.global_mut::<Controller>().phase = Phase::Hidden;
        return Ok(());
    }
    let controller = cx.global::<Controller>();
    let (rt, local) = (controller.rt.clone(), controller.local.clone());
    let handle = gpui_linux::with_x11_window_activation(trigger.x11_time, || {
        workspace::open_quick_workspace(rt, local, endpoint.clone(), display, settings, cx)
    })?;
    let controller = cx.global_mut::<Controller>();
    controller.owner = Some(Owner { handle, endpoint, _lock: lock });
    controller.phase = Phase::Shown { active: false };
    let initial_focus = InitialFocus { handle, generation: controller.generation };
    handle.update(cx, |ws, window, cx| {
        if invalid {
            ws.toast_wrapped(INVALID_HOST, true);
            cx.notify();
        }
        activation_changed(window, cx);
        if cx.compositor_name() == "Wayland" {
            trigger.raise(window, Some(initial_focus), cx);
        }
    })
}

pub(crate) struct InitialFocus {
    handle: WindowHandle<Workspace>,
    generation: u64,
}

impl InitialFocus {
    pub(crate) fn close_if_untouched(self, cx: &mut App) {
        // Activation can fail while the new window is still being updated.
        cx.defer(move |cx| {
            let controller = cx.global::<Controller>();
            if controller.handle() != Some(self.handle)
                || controller.generation != self.generation
                || !matches!(controller.phase, Phase::Shown { active: false })
            {
                return;
            }
            let _ = self.handle.update(cx, |ws, window, cx| {
                if !window.is_window_active() {
                    request_hide(ws, window, cx);
                }
            });
        });
    }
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
        if controller.matches(id) && matches!(controller.phase, Phase::Closing) {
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
    if window.is_window_active() {
        global_shortcut::focus_arrived(global_shortcut::Action::QuickTerminal, id, cx);
    }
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
mod check_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod preference_tests {
    use super::*;
    use crate::workspace::{
        Link,
        tests::{hold_test_root, install_test_terminal_peer, with_test_clipboard_workspace_at},
    };
    use gpui_kit::TestApp;
    use serde_json::json;

    type View = WindowHandle<Workspace>;
    const LOCAL: &str = "unix:///fixture/local.sock";
    const REMOTE: &str = "unix:///fixture/remote.sock";

    fn fixture(name: &str, test: impl FnOnce(View, &mut TestApp)) {
        with_test_clipboard_workspace_at(module_path!(), name, REMOTE, |main, app| {
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            app.update(|cx| install(rt.handle(), LOCAL.into(), cx));
            test(main, app);
        });
    }

    fn press(source: View, app: &mut TestApp) -> Option<View> {
        app.update(|cx| toggle(Trigger::forwarded(source, None), cx));
        app.run_until_parked();
        app.update(|cx| cx.global::<Controller>().handle())
    }

    fn focus(view: View, app: &mut TestApp) {
        app.update(|cx| view.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
    }

    fn select_remote() {
        let hosts = Settings::parse_json(&json!({"remote_hosts": [
            {"id":"b", "name":"Lab Beta", "address":REMOTE}
        ]}));
        Settings::update_committed(|s| {
            s.remote_hosts = hosts.remote_hosts;
            s.quick_terminal_host = QuickTerminalHost::configured(&s.remote_hosts[0]);
        })
        .unwrap();
    }

    fn assert_fallback(main: View, quick: View, invalid: bool, app: &mut TestApp) {
        app.update(|cx| {
            let ws = quick.read(cx).unwrap();
            assert!(ws.is_quick_terminal());
            assert_eq!(ws.endpoint(), LOCAL);
            assert!(main.read(cx).unwrap().toast.is_none());
            assert_eq!(ws.toast.as_ref().map(|toast| toast.text.as_ref()), invalid.then_some(INVALID_HOST));
        });
        focus(quick, app);
        assert!(press(quick, app).is_none());
    }

    #[test]
    fn unreachable_remote_opens_locally_without_a_notice() {
        fixture("unreachable_remote_opens_locally_without_a_notice", |main, app| {
            select_remote();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
            app.update(|cx| install(rt.handle(), LOCAL.into(), cx));
            // A missing socket fails immediately. A listener that never responds
            // must not hold the window until the ordinary connection timeout.
            let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            for endpoint in [REMOTE.into(), format!("http://{}", stalled.local_addr().unwrap())] {
                Settings::update_committed(|s| s.remote_hosts[0].address = endpoint).unwrap();
                press(main, app);
                rt.block_on(async { tokio::time::sleep(Duration::from_millis(350)).await });
                app.run_until_parked();
                let quick = app.update(|cx| cx.global::<Controller>().handle().unwrap());
                assert_fallback(main, quick, false, app);
            }
        });
    }

    #[test]
    fn keys_during_a_probe_do_not_reach_the_source_terminal() {
        use futures::StreamExt;
        use gpui_kit::{EntityInputHandler, KeyDownEvent, Keystroke};

        fixture("keys_during_a_probe_do_not_reach_the_source_terminal", |main, app| {
            select_remote();
            Settings::update_committed(|s| s.remote_hosts[0].address = "unix:///fixture/b.sock".into()).unwrap();
            let (rt, mut peer) = app.update(|cx| main.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap());
            // Leave the controller runtime parked so that the probe cannot finish.
            press(main, app);
            app.update(|cx| {
                main.update(cx, |ws, window, cx| {
                    ws.on_key_down(
                        &KeyDownEvent {
                            keystroke: Keystroke::parse("enter").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                    ws.replace_text_in_range(None, "a", window, cx);
                    for back in [false, true] {
                        ws.tab_key(back, None, window, cx);
                    }
                })
                .unwrap();
            });
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(100), peer.next()).await.is_err());
            });
        });
    }

    #[test]
    fn paused_host_opens_locally_without_waiting_for_a_probe() {
        fixture("paused_host_opens_locally_without_waiting_for_a_probe", |main, app| {
            select_remote();
            Settings::update_committed(|s| s.remote_hosts[0].paused = true).unwrap();
            assert_fallback(main, press(main, app).unwrap(), false, app);
        });
    }

    #[test]
    fn a_drop_keeps_the_shown_host_but_a_fresh_open_checks_again() {
        fixture("a_drop_keeps_the_shown_host_but_a_fresh_open_checks_again", |main, app| {
            select_remote();
            let _peer = app.update(|cx| main.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap());
            let quick = press(main, app).unwrap();
            focus(quick, app);
            let _quick_peer = app.update(|cx| {
                quick
                    .update(cx, |ws, window, cx| {
                        let peer = install_test_terminal_peer(ws);
                        ws.observe_test_host_lost(window, cx);
                        assert!(matches!(ws.status(), Link::Lost(_)));
                        peer
                    })
                    .unwrap()
            });
            crate::host_link::disconnect(REMOTE);
            focus(main, app);
            assert_eq!(press(main, app), Some(quick));
            app.update(|cx| assert_eq!(quick.read(cx).unwrap().endpoint(), REMOTE));
            assert!(press(quick, app).is_none());
            let local = press(main, app).unwrap();
            assert_fallback(main, local, false, app);
            app.update(|cx| assert!(matches!(main.read(cx).unwrap().status(), Link::Disconnected { .. })));
            crate::host_link::reconnect(REMOTE);
            app.run_until_parked();
            // A fresh open skips discovery only once a workspace is connected again.
            let _restored = app.update(|cx| main.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap());
            let recovered = press(main, app).unwrap();
            app.update(|cx| assert_eq!(recovered.read(cx).unwrap().endpoint(), REMOTE));
        });
    }

    #[test]
    fn committed_host_follows_id_across_rename_and_reorder_only_on_show() {
        fixture("committed_host_follows_id_across_rename_and_reorder_only_on_show", |main, app| {
            let hosts = Settings::parse_json(&json!({"remote_hosts": [
                {"id":"a", "name":"Lab Alpha", "address":"unix:///fixture/a.sock"},
                {"id":"b", "name":"Lab Beta", "address": REMOTE}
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
            let _peer = app.update(|cx| main.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap());
            let quick = press(main, app).unwrap();
            focus(quick, app);
            Settings::update_committed(|s| s.quick_terminal_host = QuickTerminalHost::Local).unwrap();
            app.update(|cx| {
                let ws = quick.read(cx).unwrap();
                assert_eq!(ws.endpoint(), REMOTE);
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
                select_remote();
                let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
                let handle = cx.update(|_, cx| {
                    workspace::open_quick_workspace(
                        rt.handle().clone(),
                        LOCAL.into(),
                        REMOTE.into(),
                        None,
                        &Settings::default(),
                        cx,
                    )
                    .unwrap()
                });
                let mut quick = VisualTestContext::from_window(handle.into(), cx);
                for paused in [true, false] {
                    cx.update(|_, cx| {
                        handle
                            .update(cx, |ws, _, cx| {
                                hold_test_root(ws, paused, "Lab Beta");
                                cx.notify();
                            })
                            .unwrap()
                    });
                    quick.update(|w, cx| w.draw(cx).clear(cx));
                    assert!(quick.debug_bounds("paused-resume-btn").is_some());
                    assert!(quick.debug_bounds("paused-local-btn").is_none());
                }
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
                assert_fallback(main, press(main, app).unwrap(), true, app);
            }
        });
    }

    #[test]
    fn relative_socket_opens_locally_with_a_host_notice() {
        fixture("relative_socket_opens_locally_with_a_host_notice", |main, app| {
            select_remote();
            Settings::update_committed(|s| s.remote_hosts[0].address = "./rex.sock".into()).unwrap();
            assert_fallback(main, press(main, app).unwrap(), true, app);
        });
    }

    #[test]
    fn ambiguous_host_opens_locally_with_a_host_notice() {
        fixture("ambiguous_host_opens_locally_with_a_host_notice", |main, app| {
            select_remote();
            Settings::update_committed(|s| {
                let mut other = s.remote_hosts[0].clone();
                other.home_key = Some("home-b".into());
                other.address = "unix:///fixture/b.sock".into();
                s.remote_hosts.push(other);
            })
            .unwrap();
            assert_eq!(Settings::read_committed().unwrap().remote_hosts.len(), 2);
            assert_fallback(main, press(main, app).unwrap(), true, app);
        });
    }

    #[test]
    fn removed_or_malformed_choice_opens_locally_but_unreadable_settings_do_not() {
        fixture("removed_or_malformed_choice_opens_locally_but_unreadable_settings_do_not", |main, app| {
            select_remote();
            Settings::update_committed(|s| s.remote_hosts.clear()).unwrap();
            assert_fallback(main, press(main, app).unwrap(), true, app);
            let path = Settings::settings_path().unwrap();
            std::fs::write(&path, r#"{"quick_terminal_host":null}"#).unwrap();
            assert_fallback(main, press(main, app).unwrap(), true, app);
            std::fs::write(&path, "{").unwrap();
            assert!(press(main, app).is_none());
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
