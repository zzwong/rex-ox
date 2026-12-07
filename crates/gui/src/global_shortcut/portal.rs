use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use ashpd::{
    WindowIdentifier,
    desktop::global_shortcuts::{Activated, Deactivated, GlobalShortcuts, NewShortcut, Shortcut},
    zbus::{self, Connection, fdo},
    zvariant::{OwnedObjectPath, OwnedValue},
};
use futures::StreamExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::{Event, PURPOSE, Request, Status};
use crate::commands::VISIBILITY_ACTION as ID;

const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const GNOME: &str = "org.freedesktop.impl.portal.desktop.gnome";
const OWNER: &str = "io.github.zzwong.RexOx.GlobalShortcut";

#[cfg(test)]
mod tests;

async fn connect() -> Result<GlobalShortcuts> {
    let c = Connection::session().await?;
    ashpd::register_host_app_with_connection(c.clone(), crate::DESKTOP_APP_ID.try_into()?).await?;
    let p = GlobalShortcuts::with_connection(c.clone()).await?;
    ensure!(p.get_property::<u32>("version").await? >= 1, "No GlobalShortcuts portal");
    let bus = fdo::DBusProxy::new(&c).await?;
    for service in ["org.gnome.Shell", GNOME] {
        ensure!(bus.name_has_owner(service.try_into()?).await?, "GNOME shortcut backend is not running");
    }
    let backend = zbus::Proxy::new(&c, GNOME, DESKTOP, "org.freedesktop.impl.portal.GlobalShortcuts").await?;
    ensure!(backend.get_property::<u32>("version").await? >= 1, "GNOME has no shortcut backend");
    Ok(p)
}

fn preference() -> Option<PathBuf> {
    Some(crate::last_session::state_dir()?.join("desktop-shortcut-enabled"))
}

// This marker is only an opt-in to reconnect. A key description or a
// successful grant from an earlier session is never proof of a live binding.
fn remember(path: Option<&Path>, on: bool) {
    let Some(path) = path else { return };
    let result = if on {
        std::fs::create_dir_all(path.parent().unwrap()).and_then(|_| std::fs::File::create_new(path).map(drop))
    } else {
        std::fs::remove_file(path)
    };
    if let Err(e) = result
        && !matches!((on, e.kind()), (false, std::io::ErrorKind::NotFound) | (true, std::io::ErrorKind::AlreadyExists))
    {
        eprintln!("rex-gui: could not save desktop shortcut preference: {e}");
    }
}

pub(super) async fn run(mut requests: UnboundedReceiver<Request>, events: UnboundedSender<Event>) {
    if let Err(e) = checked_portal().await {
        let _ = events.send(Event::Status(Status::Unavailable(e.to_string())));
        return;
    }
    let path = preference();
    let mut next = if path.as_ref().is_some_and(|p| p.is_file()) {
        Some(Request::Enable(None))
    } else {
        let _ = events.send(Event::Status(Status::Off(PURPOSE.into())));
        requests.recv().await
    };
    while let Some(request) = next {
        match request {
            Request::Enable(parent) => {
                let _ = events.send(Event::Status(Status::Waiting));
                let result = tokio::select! {
                    biased;
                    r = requests.recv() => { next = r; continue; }
                    result = async {
                        let parent = match parent { Some(rx) => rx.await?, None => None };
                        let p = checked_portal().await?;
                        listen(&p, parent, &events, path.as_deref()).await
                    } => result
                };
                if let Err(e) = result {
                    let _ = events.send(Event::Status(Status::Off(e.to_string())));
                }
            }
            Request::Disable(reason) => {
                remember(path.as_deref(), false);
                let _ = events.send(Event::Status(Status::Off(reason.into())));
            }
        }
        next = requests.recv().await;
    }
}

async fn checked_portal() -> Result<GlobalShortcuts> {
    tokio::time::timeout(Duration::from_secs(6), connect())
        .await
        .context("Desktop shortcut portal did not answer.")?
        .context("GNOME’s global shortcut portal is unavailable.")
}

type Bindings = Vec<(String, HashMap<String, OwnedValue>)>;

async fn listen(
    p: &GlobalShortcuts,
    parent: Option<WindowIdentifier>,
    events: &UnboundedSender<Event>,
    preference: Option<&Path>,
) -> Result<()> {
    // Only one process can own this app's portal binding on a desktop.
    p.connection()
        .request_name_with_flags(OWNER, fdo::RequestNameFlags::DoNotQueue.into())
        .await
        .context("Another instance of Rex Ox is using the desktop shortcut.")?;
    let mut owner = p.receive_owner_changed().await?;
    let session =
        p.create_session(Default::default()).await.context("The desktop could not create a shortcut session.")?;
    let mut closed = session.receive_closed().await?;
    // Session serializes as its object path. Signals on the desktop proxy
    // aren't scoped to a session by their D-Bus object path.
    let handle = serde_json::to_value(&session)?;
    let handle = handle.as_str().context("Invalid portal session handle")?;
    // A custom portals.conf can route GlobalShortcuts elsewhere even
    // while the GNOME backend is running for file choosers or Settings.
    let backend_session =
        zbus::Proxy::new(p.connection(), GNOME, handle, "org.freedesktop.impl.portal.Session").await?;
    backend_session
        .get_property::<u32>("version")
        .await
        .context("The desktop did not select the GNOME shortcut backend.")?;
    let monitor = async {
        let mut signals = p.receive_all_signals().await?;
        let binding = NewShortcut::new(ID, "Toggle Visibility").preferred_trigger("CTRL+SHIFT+F8");
        let reply = p
            .bind_shortcuts(&session, &[binding], parent.as_ref(), Default::default())
            .await
            .inspect_err(|_| remember(preference, false))
            .context("The desktop did not return a usable shortcut. Check the key in GNOME Settings.")?
            .response()
            .inspect_err(|_| remember(preference, false))
            .context("The desktop did not approve the shortcut.")?;
        let Some(key) = reply
            .shortcuts()
            .iter()
            .find(|s| s.id() == ID)
            .map(Shortcut::trigger_description)
            .filter(|s| !s.trim().is_empty())
        else {
            remember(preference, false);
            bail!("No key was granted. Choose an unused shortcut in GNOME Settings.");
        };
        let _ = events.send(Event::Status(Status::On(key.into())));
        remember(preference, true);
        let mut pressed = false;
        let mut last = None;
        while let Some(msg) = signals.next().await {
            match msg.header().member().map(|m| m.as_str()) {
                Some("ShortcutsChanged") => {
                    // GNOME keeps the ID and description when the user clears
                    // the key, but omits trigger_description from that row.
                    let (session, bindings): (OwnedObjectPath, Bindings) = msg.body().deserialize()?;
                    if handle != session.as_str() {
                        continue;
                    }
                    pressed = false;
                    let Some(key) = bindings
                        .iter()
                        .find(|(id, _)| id == ID)
                        .and_then(|(_, props)| props.get("trigger_description"))
                        .and_then(|v| <&str>::try_from(v).ok())
                        .filter(|s| !s.trim().is_empty())
                    else {
                        remember(preference, false);
                        bail!("The desktop removed the shortcut.")
                    };
                    let _ = events.send(Event::Status(Status::On(key.into())));
                }
                Some("Activated") => {
                    let a: Activated = msg.body().deserialize()?;
                    if handle != a.session_handle().as_str()
                        || a.shortcut_id() != ID
                        || pressed
                        || last == Some(a.timestamp())
                    {
                        continue;
                    }
                    let Some(token) = a
                        .options()
                        .get("activation_token")
                        .and_then(|v| <&str>::try_from(v).ok())
                        .filter(|s| !s.is_empty())
                    else {
                        remember(preference, false);
                        bail!("The desktop did not authorize window activation.");
                    };
                    pressed = true;
                    last = Some(a.timestamp());
                    let _ = events.send(Event::Activate(token.into()));
                }
                Some("Deactivated") => {
                    let d: Deactivated = msg.body().deserialize()?;
                    if handle == d.session_handle().as_str() && d.shortcut_id() == ID {
                        pressed = false;
                    }
                }
                _ => (),
            }
        }
        bail!("Lost the desktop shortcut portal.")
    };
    tokio::select! {
        r = monitor => r,
        _ = closed.next() => { remember(preference, false); bail!("The desktop closed the shortcut session.") },
        _ = owner.next() => bail!("The desktop shortcut portal restarted."),
    }
}
