//! Desktop grants are local to the desktop, not part of the Rex keymap.

mod portal;

use ashpd::WindowIdentifier;
use futures::FutureExt;
use gpui_kit::{App, Global, Window, WindowHandle};
use tokio::sync::{mpsc, oneshot};

use crate::workspace::{Workspace, workspace_windows};

const PURPOSE: &str = "Show the last workspace from any app, or hide it when it’s in front.";

#[derive(Clone, Debug, PartialEq)]
enum Status {
    Unavailable(String),
    Off(String),
    Waiting,
    On(String),
}

enum Event {
    Status(Status),
    Activate(String),
}

enum Request {
    Enable(Option<oneshot::Receiver<Option<WindowIdentifier>>>),
    Disable(&'static str),
}

struct DesktopShortcut {
    requests: mpsc::UnboundedSender<Request>,
    status: Status,
    recent: Vec<WindowHandle<Workspace>>,
    awaiting_focus: Option<(WindowHandle<Workspace>, gpui_kit::Task<()>)>,
}
impl Global for DesktopShortcut {}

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
    cx.set_global(DesktopShortcut { requests, status, recent: Vec::new(), awaiting_focus: None });
    if !qualified_desktop {
        return;
    }
    let (events, mut updates) = mpsc::unbounded_channel();
    let worker = rt.spawn(portal::run(rx, events));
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
            cx.update(|cx| match event {
                Event::Status(status) => {
                    let controller = cx.global_mut::<DesktopShortcut>();
                    if !matches!(status, Status::On(_)) {
                        controller.awaiting_focus = None;
                    }
                    controller.status = status;
                    cx.refresh_windows();
                }
                Event::Activate(token) if listening(cx) => toggle(token, cx),
                Event::Activate(_) => (),
            });
        }
    })
    .detach();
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
            if remember_visibility_focus(handle, &mut controller.recent, &open)
                && controller.awaiting_focus.as_ref().is_some_and(|(target, _)| *target == handle)
            {
                controller.awaiting_focus = None;
            }
        });
    }
}

fn toggle(token: String, cx: &mut App) {
    let open = workspace_windows(cx);
    let handle = visibility_target(
        cx.active_window().and_then(|w| w.downcast::<Workspace>()),
        &cx.global::<DesktopShortcut>().recent,
        &open,
        |w| visibility_workspace(w, cx),
    );
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, w, cx| {
            if w.is_window_active() {
                w.minimize_window();
            } else {
                if !w.activate_window_with_token(token) {
                    let controller = cx.global_mut::<DesktopShortcut>();
                    controller.awaiting_focus = None;
                    let _ = controller.requests.send(Request::Disable("Could not request window activation."));
                    return;
                }
                // xdg_activation has no success reply. Seeing focus arrive
                // (even briefly) is different from just submitting the token.
                let check = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                    let _ = this.update(cx, |_, cx| {
                        let _ = cx
                            .global::<DesktopShortcut>()
                            .requests
                            .send(Request::Disable("GNOME did not focus the workspace."));
                    });
                });
                cx.global_mut::<DesktopShortcut>().awaiting_focus = Some((handle, check));
            }
        });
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

fn listening(cx: &App) -> bool {
    cx.try_global::<DesktopShortcut>().is_some_and(|g| matches!(g.status, Status::On(_)))
}

pub struct Row {
    pub shortcut: Option<String>,
    pub detail: String,
    pub button: &'static str,
    pub enabled: bool,
}

pub fn row(cx: &App) -> Row {
    let mut shortcut = None;
    let (detail, button, enabled) = match cx.try_global::<DesktopShortcut>().map(|g| &g.status) {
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

pub fn configure(_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App) {
    let Some(controller) = cx.try_global::<DesktopShortcut>() else { return };
    let tx = controller.requests.clone();
    match &controller.status {
        Status::Off(_) => {
            cx.global_mut::<DesktopShortcut>().status = Status::Waiting;
            let parent = raw_window_handle::HasWindowHandle::window_handle(window)
                .ok()
                .zip(raw_window_handle::HasDisplayHandle::display_handle(window).ok())
                .map(|(w, d)| (w.as_raw(), d.as_raw()));
            let (send, recv) = oneshot::channel();
            let _ = tx.send(Request::Enable(Some(recv)));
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
        Status::On(_) | Status::Waiting => {
            let _ = tx.send(Request::Disable(PURPOSE));
        }
        Status::Unavailable(_) => return,
    }
    cx.refresh_windows();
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

    #[test]
    fn unsupported_activation_disables_the_shortcut_without_waiting_for_focus() {
        use super::{DesktopShortcut, Request, Status, mpsc, toggle};
        use gpui_kit::{AppContext as _, EmptyView};

        crate::workspace::tests::with_test_clipboard_workspace(
            module_path!(),
            "unsupported_activation_disables_the_shortcut_without_waiting_for_focus",
            |workspace, app| {
                let auxiliary = app.update(|cx| {
                    let auxiliary = cx.open_window_sync(Default::default(), |_, cx| cx.new(|_| EmptyView)).unwrap();
                    auxiliary.update(cx, |_, window, _| window.activate_window()).unwrap();
                    auxiliary
                });
                app.run_until_parked();
                app.update(|cx| {
                    assert_eq!(cx.active_window(), Some(auxiliary.into()));
                    let (requests, mut rx) = mpsc::unbounded_channel();
                    cx.set_global(DesktopShortcut {
                        requests,
                        status: Status::On("fixture".into()),
                        recent: vec![workspace],
                        awaiting_focus: None,
                    });
                    toggle("synthetic".into(), cx);
                    assert!(matches!(rx.try_recv(), Ok(Request::Disable(_))));
                    assert!(cx.global::<DesktopShortcut>().awaiting_focus.is_none());
                    assert_eq!(cx.active_window(), Some(auxiliary.into()));
                });
            },
        );
    }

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
