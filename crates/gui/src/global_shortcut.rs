//! Desktop grants are local to the desktop, not part of the Rex keymap.

#[cfg(test)]
mod activation_tests;
mod portal;

use std::{sync::Weak, time::Duration};

use ashpd::WindowIdentifier;
use futures::FutureExt;
use gpui_kit::{AnyWindowHandle, App, Global, Window, WindowHandle, WindowId};
use tokio::sync::{mpsc, oneshot};

use crate::{
    quick_terminal,
    workspace::{Workspace, workspace_windows},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Visibility,
    QuickTerminal,
}

impl Action {
    const ALL: [Self; 2] = [Self::Visibility, Self::QuickTerminal];

    fn purpose(self) -> &'static str {
        match self {
            Self::Visibility => "Show the last workspace from any app, or hide it when it’s in front.",
            Self::QuickTerminal => "Open or hide Quick Terminal from any app.",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Status {
    Unavailable(String),
    Off(String),
    Waiting,
    On(String),
}

enum Event {
    Status(Action, u64, Status),
    Activate(Activation, String),
}

struct Request(Action, u64, Change);

impl Request {
    fn new(action: Action, revision: u64, change: Change, preferences: Option<&portal::Preferences>) -> Self {
        if matches!(change, Change::Disable(_))
            && let Some(preferences) = preferences
        {
            // Quit can abort the portal worker before it reads this request.
            preferences[action as usize].disable(revision);
        }
        Self(action, revision, change)
    }
}

enum Change {
    Enable(oneshot::Receiver<Option<WindowIdentifier>>),
    Disable(&'static str),
}

struct Control {
    revision: u64,
    status: Status,
    awaiting_focus: Option<(WindowId, gpui_kit::Task<()>)>,
}

impl Control {
    fn new(status: Status) -> Self {
        Self { revision: 0, status, awaiting_focus: None }
    }
}

struct DesktopShortcut {
    requests: mpsc::UnboundedSender<Request>,
    controls: [Control; 2],
    recent: Vec<WindowHandle<Workspace>>,
}
impl Global for DesktopShortcut {}

struct ShortcutPreferences(portal::Preferences);
impl Global for ShortcutPreferences {}

// Both the UI request and the portal grant must still be current when a window uses the token.
#[derive(Clone)]
pub(crate) struct Activation {
    action: Action,
    revision: u64,
    grant: Weak<()>,
}

impl Activation {
    pub(crate) fn current(&self, cx: &App) -> bool {
        self.grant.upgrade().is_some()
            && cx.try_global::<DesktopShortcut>().is_some_and(|g| {
                let control = &g.controls[self.action as usize];
                self.revision == control.revision && matches!(control.status, Status::On(_))
            })
    }
}

pub fn install(rt: &tokio::runtime::Handle, cx: &mut App) {
    let (requests, rx) = mpsc::unbounded_channel();
    let qualified_desktop = cx.compositor_name() == "Wayland"
        && std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':').any(|d| d.eq_ignore_ascii_case("GNOME"));
    let status = Status::Unavailable(
        if qualified_desktop {
            "Checking the desktop shortcut portal…"
        } else {
            "Works on GNOME on Wayland. This desktop isn't supported yet."
        }
        .into(),
    );
    cx.set_global(DesktopShortcut {
        requests,
        controls: Action::ALL.map(|_| Control::new(status.clone())),
        recent: Vec::new(),
    });
    if !qualified_desktop {
        return;
    }
    let (events, mut updates) = mpsc::unbounded_channel();
    let preferences = portal::preferences();
    cx.set_global(ShortcutPreferences(preferences.clone()));
    let worker = rt.spawn(portal::run(rx, events, preferences));
    let abort = worker.abort_handle();
    // Dropping the dedicated D-Bus peer releases the session, even while a
    // consent dialog is open. Don't wait for the user in the quit handler.
    cx.on_app_quit(move |_| {
        abort.abort();
        std::future::ready(())
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(event) = updates.recv().await {
            cx.update(|cx| handle_event(event, cx));
        }
    })
    .detach();
}

fn handle_event(event: Event, cx: &mut App) {
    match event {
        Event::Status(action, revision, status) => {
            let control = &mut cx.global_mut::<DesktopShortcut>().controls[action as usize];
            if revision == control.revision && control.status != status {
                control.awaiting_focus = None;
                control.status = status;
                cx.refresh_windows();
            }
        }
        Event::Activate(activation, token) if activation.current(cx) => {
            cx.global_mut::<DesktopShortcut>().controls[activation.action as usize].awaiting_focus = None;
            dispatch(activation, token, cx);
        }
        Event::Activate(..) => (),
    }
}

pub fn focused(window: &Window, cx: &mut App) {
    if !cx.has_global::<DesktopShortcut>() {
        return;
    }
    if let Some(handle) = window.window_handle().downcast::<Workspace>() {
        // Focus is reported inside a Workspace update; its role can be read
        // only after that borrow ends.
        cx.defer(move |cx| {
            let open: Vec<_> = workspace_windows(cx).into_iter().filter(|w| visibility_workspace(*w, cx)).collect();
            let controller = cx.global_mut::<DesktopShortcut>();
            if remember_visibility_focus(handle, &mut controller.recent, &open) {
                focus_arrived(Action::Visibility, handle.window_id(), cx);
            }
        });
    }
}

pub(crate) fn focus_arrived(action: Action, id: WindowId, cx: &mut App) {
    let Some(controller) = cx.try_global::<DesktopShortcut>() else { return };
    if controller.controls[action as usize].awaiting_focus.as_ref().is_some_and(|(target, _)| *target == id) {
        cx.global_mut::<DesktopShortcut>().controls[action as usize].awaiting_focus = None;
    }
}

fn dispatch(activation: Activation, token: String, cx: &mut App) {
    let active = cx.active_window().and_then(|w| w.downcast::<Workspace>());
    if activation.action == Action::QuickTerminal {
        quick_terminal::toggle(quick_terminal::Trigger::desktop(active, token, activation), cx);
        return;
    }
    let open = workspace_windows(cx);
    let handle =
        visibility_target(active, &cx.global::<DesktopShortcut>().recent, &open, |w| visibility_workspace(w, cx));
    let opening = handle.is_none();
    if let Some(handle) = handle.or_else(|| crate::activation::background::show(cx)) {
        let _ = handle.update(cx, |_, w, cx| {
            if !activation.current(cx) {
                return;
            }
            if !opening && w.is_window_active() {
                w.minimize_window();
            } else {
                request_focus(activation, token, w, None, cx);
            }
        });
    }
}

pub(crate) fn request_focus(
    activation: Activation,
    token: String,
    window: &Window,
    initial_focus: Option<quick_terminal::InitialFocus>,
    cx: &mut App,
) {
    if !activation.current(cx) || window.is_window_active() {
        return;
    }
    if !window.activate_window_with_token(token) {
        focus_failed(activation.action, "Could not request window activation.", initial_focus, cx);
        return;
    }
    await_focus(activation, window.window_handle(), initial_focus, cx);
}

fn await_focus(
    activation: Activation,
    target: AnyWindowHandle,
    initial_focus: Option<quick_terminal::InitialFocus>,
    cx: &mut App,
) {
    let action = activation.action;
    // xdg_activation has no success reply; only the window's focus event confirms it.
    let check = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        cx.update(|cx| {
            if activation.current(cx) && target.update(cx, |_, window, _| window.is_window_active()).ok() == Some(false)
            {
                let reason = match action {
                    Action::Visibility => "GNOME did not focus the workspace.",
                    Action::QuickTerminal => "GNOME did not focus Quick Terminal.",
                };
                focus_failed(action, reason, initial_focus, cx);
            }
        });
    });
    cx.global_mut::<DesktopShortcut>().controls[action as usize].awaiting_focus = Some((target.window_id(), check));
}

fn focus_failed(
    action: Action,
    reason: &'static str,
    initial_focus: Option<quick_terminal::InitialFocus>,
    cx: &mut App,
) {
    change(action, Change::Disable(reason), cx);
    if let Some(initial_focus) = initial_focus {
        initial_focus.close_if_untouched(cx);
    }
}

fn visibility_workspace(handle: WindowHandle<Workspace>, cx: &App) -> bool {
    handle.read(cx).is_ok_and(|ws| !ws.is_quick_terminal())
}

fn remember_visibility_focus<T: Copy + PartialEq>(handle: T, recent: &mut Vec<T>, eligible: &[T]) -> bool {
    recent.retain(|w| *w != handle && eligible.contains(w));
    if !eligible.contains(&handle) {
        return false;
    }
    recent.push(handle);
    true
}

fn visibility_target<T: Copy + PartialEq>(
    active: Option<T>,
    recent: &[T],
    open: &[T],
    mut eligible: impl FnMut(T) -> bool,
) -> Option<T> {
    let mut available = |handle: &T| open.contains(handle) && eligible(*handle);
    active
        .filter(&mut available)
        .or_else(|| recent.iter().rev().copied().find(&mut available))
        .or_else(|| open.iter().copied().find(&mut available))
}

pub struct Row {
    pub shortcut: Option<String>,
    pub detail: String,
    pub button: &'static str,
    pub enabled: bool,
}

pub fn row(action: Action, cx: &App) -> Row {
    let mut shortcut = None;
    let (detail, button, enabled) =
        match cx.try_global::<DesktopShortcut>().map(|g| &g.controls[action as usize].status) {
            None => ("Open Settings from a workspace.".into(), "Unavailable", false),
            Some(Status::Unavailable(reason)) => (reason.clone(), "Unavailable", false),
            Some(Status::Off(detail)) => (detail.clone(), "Set Shortcut…", true),
            Some(Status::Waiting) => ("Waiting for the desktop…".into(), "Cancel", true),
            Some(Status::On(trigger)) => {
                let shown = shown_trigger(trigger);
                let detail = if shown.contains([' ', '<', '>']) {
                    format!("{shown}. Change the key in GNOME Settings.")
                } else {
                    shortcut = Some(shown);
                    "Change the key in GNOME Settings.".into()
                };
                (detail, "Turn Off", true)
            }
        };
    Row { shortcut, detail, button, enabled }
}

fn change(action: Action, change: Change, cx: &mut App) {
    let revision = cx.global::<DesktopShortcut>().controls[action as usize].revision + 1;
    let request = Request::new(action, revision, change, cx.try_global::<ShortcutPreferences>().map(|p| &p.0));
    let controller = cx.global_mut::<DesktopShortcut>();
    let control = &mut controller.controls[action as usize];
    control.revision = revision;
    control.awaiting_focus = None;
    control.status = match request.2 {
        Change::Enable(_) => Status::Waiting,
        Change::Disable(reason) => Status::Off(reason.into()),
    };
    if controller.requests.send(request).is_err() {
        control.status = Status::Unavailable("The desktop shortcut portal is unavailable.".into());
    }
    cx.refresh_windows();
}

pub fn configure(action: Action, window: &mut Window, cx: &mut App) {
    let Some(controller) = cx.try_global::<DesktopShortcut>() else { return };
    match &controller.controls[action as usize].status {
        Status::Off(_) => {
            let parent = raw_window_handle::HasWindowHandle::window_handle(window)
                .ok()
                .zip(raw_window_handle::HasDisplayHandle::display_handle(window).ok())
                .map(|(w, d)| (w.as_raw(), d.as_raw()));
            let (send, recv) = oneshot::channel();
            change(action, Change::Enable(recv), cx);
            // Start the export while the native handles still belong to the
            // window. Only the compositor's reply may outlive the click.
            let mut export = Box::pin(async move {
                match &parent {
                    Some((w, d)) => WindowIdentifier::from_raw_handle(w, Some(d)).await,
                    None => None,
                }
            });
            if let Some(result) = export.as_mut().now_or_never() {
                let _ = send.send(result);
            } else {
                cx.spawn(async move |_| {
                    let _ = send.send(export.await);
                })
                .detach();
            }
        }
        Status::On(_) | Status::Waiting => change(action, Change::Disable(action.purpose()), cx),
        Status::Unavailable(_) => (),
    }
}

/// GNOME describes the granted key as "Press <Shift><Control>F8". Show it the
/// way the app's own shortcut chips do, and fall back to the desktop's text.
fn shown_trigger(description: &str) -> String {
    let accel = description.strip_prefix("Press ").unwrap_or(description).trim();
    let mut rest = accel;
    let (mut ctrl, mut alt, mut shift, mut sup) = (false, false, false, false);
    while let Some(tail) = rest.strip_prefix('<') {
        let Some((name, after)) = tail.split_once('>') else { return description.to_owned() };
        match name.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => ctrl = true,
            "alt" | "mod1" => alt = true,
            "shift" => shift = true,
            "super" | "meta" | "mod4" => sup = true,
            _ => return description.to_owned(),
        }
        rest = after;
    }
    if rest.is_empty() || rest.contains(['<', '>', ' ']) {
        return description.to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    for (on, name) in [(sup, "Super"), (ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift")] {
        if on {
            parts.push(name.to_owned());
        }
    }
    let mut chars = rest.chars();
    let key: String = chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect();
    parts.push(key);
    parts.join("+")
}

#[cfg(test)]
mod visibility_tests {
    use super::{remember_visibility_focus, visibility_target};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Window {
        Quick,
        Alpha,
        Beta,
        Closed,
    }

    use Window::*;

    fn target(active: Option<Window>, recent: &[Window], open: &[Window]) -> Option<Window> {
        visibility_target(active, recent, open, |w| w != Quick)
    }

    #[test]
    fn focusing_quick_terminal_does_not_add_it_to_recent_workspaces() {
        let mut recent = vec![Alpha, Closed, Beta, Quick];
        assert!(!remember_visibility_focus(Quick, &mut recent, &[Alpha, Beta]));
        assert_eq!(recent, [Alpha, Beta]);
        assert!(!remember_visibility_focus(Quick, &mut recent, &[]));
        assert!(recent.is_empty());
    }

    #[test]
    fn focusing_a_regular_workspace_updates_recent_order() {
        let mut recent = vec![Alpha, Quick, Beta, Closed];
        assert!(remember_visibility_focus(Alpha, &mut recent, &[Alpha, Beta]));
        assert_eq!(recent, [Beta, Alpha]);
    }

    #[test]
    fn active_quick_terminal_uses_the_last_regular_workspace() {
        assert_eq!(target(Some(Quick), &[Alpha, Beta, Quick], &[Quick, Alpha, Beta]), Some(Beta));
    }

    #[test]
    fn inactive_quick_terminal_does_not_replace_the_active_workspace() {
        assert_eq!(target(Some(Alpha), &[Beta, Quick], &[Quick, Alpha, Beta]), Some(Alpha));
    }

    #[test]
    fn quick_terminal_in_recent_history_is_skipped() {
        assert_eq!(target(None, &[Alpha, Quick], &[Quick, Alpha]), Some(Alpha));
    }

    #[test]
    fn quick_terminal_is_not_a_fallback() {
        assert_eq!(target(None, &[], &[Quick, Alpha]), Some(Alpha));
        assert_eq!(target(None, &[Quick], &[Quick, Alpha]), Some(Alpha));
    }

    #[test]
    fn quick_terminal_as_the_only_workspace_is_never_targeted() {
        for active in [Some(Quick), None] {
            for recent in [&[Quick][..], &[][..]] {
                assert_eq!(target(active, recent, &[Quick]), None);
            }
        }
    }

    #[test]
    fn closed_workspaces_are_not_active_or_recent_candidates() {
        assert_eq!(target(Some(Closed), &[Alpha, Closed, Quick], &[Quick, Alpha]), Some(Alpha));
        assert_eq!(target(Some(Closed), &[Closed, Quick], &[Quick]), None);
        assert_eq!(target(None, &[Closed], &[]), None);
    }
}

#[cfg(test)]
mod shown_trigger_tests {
    use super::shown_trigger;

    #[test]
    fn gnome_accelerators_read_like_the_app_chips() {
        assert_eq!(shown_trigger("Press <Shift><Control>F8"), "Ctrl+Shift+F8");
        assert_eq!(shown_trigger("<Super>space"), "Super+Space");
        assert_eq!(shown_trigger("Press <Control><Alt>t"), "Ctrl+Alt+T");
        assert_eq!(shown_trigger("Press something odd"), "Press something odd");
        assert_eq!(shown_trigger("Press <Hyper>x"), "Press <Hyper>x");
    }
}
