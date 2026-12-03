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
                Event::Activate(token) if listening(cx) => toggle(&token, cx),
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
        let open = workspace_windows(cx);
        let controller = cx.global_mut::<DesktopShortcut>();
        if controller.awaiting_focus.as_ref().is_some_and(|(target, _)| *target == handle) {
            controller.awaiting_focus = None;
        }
        let recent = &mut controller.recent;
        recent.retain(|w| *w != handle && open.contains(w));
        recent.push(handle);
    }
}

fn toggle(token: &str, cx: &mut App) {
    let open = workspace_windows(cx);
    let handle = cx
        .active_window()
        .and_then(|w| w.downcast::<Workspace>())
        .or_else(|| cx.global::<DesktopShortcut>().recent.iter().rev().find(|w| open.contains(w)).copied())
        .or_else(|| open.first().copied());
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, w, cx| {
            if w.is_window_active() {
                w.minimize_window();
            } else {
                gpui_linux::activate_wayland_window(w, token);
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

fn listening(cx: &App) -> bool {
    cx.try_global::<DesktopShortcut>().is_some_and(|g| matches!(g.status, Status::On(_)))
}

pub struct Row {
    pub detail: String,
    pub button: &'static str,
    pub enabled: bool,
}

pub fn row(cx: &App) -> Row {
    let (detail, button, enabled) = match cx.try_global::<DesktopShortcut>().map(|g| &g.status) {
        None => ("Open Settings from a workspace.".into(), "Unavailable", false),
        Some(Status::Unavailable(reason)) => (reason.clone(), "Unavailable", false),
        Some(Status::Off(detail)) => (detail.clone(), "Set Shortcut…", true),
        Some(Status::Waiting) => ("Waiting for the desktop…".into(), "Cancel", true),
        Some(Status::On(trigger)) => {
            (format!("{}. Change the key in GNOME Settings.", shown_trigger(trigger)), "Turn Off", true)
        }
    };
    Row { detail, button, enabled }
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
