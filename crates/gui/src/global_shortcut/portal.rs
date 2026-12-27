use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use ashpd::{
    WindowIdentifier,
    desktop::{
        Session,
        global_shortcuts::{Activated, Deactivated, GlobalShortcuts, NewShortcut},
    },
    enumflags2::BitFlags,
    zbus::{self, Connection, fdo},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};
use futures::StreamExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::{Action, Activation, Change, Event, Request, Status};

const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const SERVICE: &str = "org.freedesktop.portal.Desktop";
const GNOME: &str = "org.freedesktop.impl.portal.desktop.gnome";
const OWNER: &str = "io.github.zzwong.RexOx.GlobalShortcut";

#[cfg(test)]
mod tests;

impl Action {
    fn id(self) -> &'static str {
        match self {
            Self::Visibility => crate::commands::VISIBILITY_ACTION,
            Self::QuickTerminal => crate::commands::QUICK_TERMINAL_ACTION,
        }
    }

    fn offer(self) -> NewShortcut {
        match self {
            Self::Visibility => NewShortcut::new(self.id(), "Toggle Visibility").preferred_trigger("CTRL+SHIFT+F8"),
            Self::QuickTerminal => {
                NewShortcut::new(self.id(), "Toggle Quick Terminal").preferred_trigger("CTRL+SHIFT+F9")
            }
        }
    }

    fn marker(self) -> &'static str {
        match self {
            Self::Visibility => "desktop-shortcut-enabled",
            Self::QuickTerminal => "quick-terminal-shortcut-enabled",
        }
    }
}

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

async fn checked_portal() -> Result<GlobalShortcuts> {
    tokio::time::timeout(Duration::from_secs(6), connect())
        .await
        .context("Desktop shortcut portal did not answer.")?
        .context("GNOME’s global shortcut portal is unavailable.")
}

// A marker opts in to reconnect. Only a current grant enables activation.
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

pub(super) struct Preference {
    path: Option<PathBuf>,
    disabled_at: Mutex<Option<u64>>,
}

impl Preference {
    fn new(path: Option<PathBuf>) -> Self {
        Self { path, disabled_at: Mutex::new(None) }
    }

    fn opted_in(&self) -> bool {
        self.path.as_ref().is_some_and(|p| p.is_file())
    }

    pub(super) fn disable(&self, revision: u64) {
        let mut disabled_at = self.disabled_at.lock().unwrap();
        if disabled_at.is_none_or(|previous| previous < revision) {
            *disabled_at = Some(revision);
            remember(self.path.as_deref(), false);
        }
    }

    fn grant(&self, revision: u64) -> bool {
        // Serialize marker writes with opt-out, including grants that finish before the worker sees Disable.
        let disabled_at = self.disabled_at.lock().unwrap();
        if disabled_at.is_some_and(|previous| previous >= revision) {
            return false;
        }
        // A startup grant must never recreate an opt-in removed by another process.
        if revision == 0 {
            return self.opted_in();
        }
        remember(self.path.as_deref(), true);
        true
    }
}

pub(super) type Preferences = [Arc<Preference>; 2];

pub(super) fn preferences() -> Preferences {
    let dir = crate::last_session::state_dir();
    Action::ALL.map(|a| Arc::new(Preference::new(dir.as_ref().map(|d| d.join(a.marker())))))
}

struct Slot {
    preference: Arc<Preference>,
    revision: u64,
    wanted: bool,
    committed: bool,
    active: bool,
}

type Slots = [Slot; 2];

impl Slot {
    fn new(preference: Arc<Preference>) -> Self {
        let committed = preference.opted_in();
        Self { preference, revision: 0, wanted: committed, committed, active: false }
    }

    fn report(&mut self, action: Action, status: Status, events: &UnboundedSender<Event>) {
        self.active = matches!(status, Status::On(_));
        let _ = events.send(Event::Status(action, self.revision, status));
    }

    fn off(&mut self, action: Action, reason: &str, events: &UnboundedSender<Event>) {
        self.wanted = false;
        self.report(action, Status::Off(reason.into()), events);
    }

    fn revoke(&mut self, action: Action, reason: &str, events: &UnboundedSender<Event>) {
        self.preference.disable(self.revision);
        self.committed = false;
        self.off(action, reason, events);
    }
}

pub(super) async fn run(
    requests: UnboundedReceiver<Request>,
    events: UnboundedSender<Event>,
    preferences: Preferences,
) {
    if let Err(e) = checked_portal().await {
        for action in Action::ALL {
            let _ = events.send(Event::Status(action, 0, Status::Unavailable(e.to_string())));
        }
        return;
    }
    run_ready(requests, events, preferences.map(Slot::new), checked_portal).await;
}

fn apply(
    request: Request,
    slots: &mut Slots,
    events: &UnboundedSender<Event>,
) -> Option<tokio::sync::oneshot::Receiver<Option<WindowIdentifier>>> {
    let Request(action, revision, change) = request;
    let slot = &mut slots[action as usize];
    slot.revision = revision;
    match change {
        Change::Enable(parent) => {
            slot.wanted = true;
            slot.committed = false;
            Some(parent)
        }
        Change::Disable(reason) => {
            slot.committed = false;
            slot.off(action, reason, events);
            None
        }
    }
}

async fn acquire_owner(connection: &Connection, restoring: bool) -> Result<()> {
    let bus = fdo::DBusProxy::new(connection).await?;
    // Subscribe first so an exit between RequestName and its reply cannot strand the waiter.
    let mut acquired = bus.receive_name_acquired_with_args(&[(0, OWNER)]).await?;
    let flags = if restoring { BitFlags::empty() } else { fdo::RequestNameFlags::DoNotQueue.into() };
    match bus.request_name(OWNER.try_into()?, flags).await? {
        fdo::RequestNameReply::InQueue => {
            acquired.next().await.context("Lost the desktop shortcut ownership request.")?;
        }
        fdo::RequestNameReply::Exists => bail!("Another instance of Rex Ox is using the desktop shortcut."),
        fdo::RequestNameReply::PrimaryOwner | fdo::RequestNameReply::AlreadyOwner => (),
    }
    Ok(())
}

async fn run_ready<F: Future<Output = Result<GlobalShortcuts>> + Send>(
    mut requests: UnboundedReceiver<Request>,
    events: UnboundedSender<Event>,
    mut slots: Slots,
    open: impl Fn() -> F,
) {
    for action in Action::ALL {
        let slot = &mut slots[action as usize];
        slot.report(action, if slot.wanted { Status::Waiting } else { Status::Off(action.purpose().into()) }, &events);
    }
    // GNOME rebinds one session per app ID, and the portal binds only once per session.
    let mut owner = None;
    let mut parent = None;
    loop {
        while let Ok(request) = requests.try_recv() {
            parent = apply(request, &mut slots, &events).or(parent);
        }
        if !slots.iter().any(|s| s.wanted) {
            owner = None;
            let Some(request) = requests.recv().await else { return };
            parent = apply(request, &mut slots, &events);
            continue;
        }
        let parent_window = parent.take();
        let mut attempt = Attempt::default();
        let outcome = tokio::select! {
            biased;
            request = requests.recv() => Err(request),
            result = async {
                let parent = match parent_window { Some(rx) => rx.await.unwrap_or(None), None => None };
                if owner.is_none() {
                    let c = open().await?.connection().clone();
                    let restoring = slots.iter().all(|s| !s.wanted || s.committed);
                    acquire_owner(&c, restoring).await?;
                    owner = Some(c);
                }
                let p = open().await?;
                listen(&p, parent.as_ref(), &mut attempt, &mut slots, &events).await
            } => Ok(result),
        };
        match outcome {
            Err(Some(request)) => parent = apply(request, &mut slots, &events),
            Err(None) => {
                attempt.close().await;
                return;
            }
            Ok(Ok(())) => (),
            Ok(Err(e)) => {
                // Reject a new offer without throwing away the sibling's existing opt-in.
                let adding = slots.iter().any(|s| s.wanted && !s.committed);
                let reason = e.to_string();
                for action in Action::ALL {
                    let slot = &mut slots[action as usize];
                    if slot.wanted && (!adding || !slot.committed) {
                        if e.is::<Rejected>() {
                            slot.revoke(action, &reason, &events);
                        } else {
                            slot.off(action, &reason, &events);
                        }
                    }
                }
            }
        }
        for action in Action::ALL {
            let slot = &mut slots[action as usize];
            if slot.active {
                slot.report(action, Status::Waiting, &events);
            }
        }
        attempt.close().await;
    }
}

type Properties = HashMap<String, OwnedValue>;
type Bindings = Vec<(String, Properties)>;

#[derive(Default)]
struct Attempt {
    session: Option<Session<GlobalShortcuts>>,
    request: Option<zbus::Proxy<'static>>,
}

impl Attempt {
    async fn close(self) {
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            if let Some(request) = self.request {
                let _ = request.call::<_, _, ()>("Close", &()).await;
            }
            if let Some(session) = self.session {
                let _ = session.close().await;
            }
        })
        .await;
    }
}

#[derive(Debug)]
struct Rejected(&'static str);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Rejected {}

// GNOME omits trigger_description on rows without a key, including in BindShortcuts replies.
async fn bind(
    p: &GlobalShortcuts,
    session: &Session<GlobalShortcuts>,
    pending: &mut Option<zbus::Proxy<'static>>,
    offers: &[NewShortcut],
    parent: Option<&WindowIdentifier>,
) -> Result<Bindings> {
    const TOKEN: &str = "rex_bind";
    let sender = p.connection().unique_name().context("Missing portal peer name")?;
    let sender = sender.as_str().trim_start_matches(':').replace('.', "_");
    let path = format!("{DESKTOP}/request/{sender}/{TOKEN}");
    let request =
        zbus::Proxy::new_owned(p.connection().clone(), SERVICE, path.clone(), "org.freedesktop.portal.Request").await?;
    let mut responses = request.receive_signal("Response").await?;
    *pending = Some(request);
    let parent = parent.map(ToString::to_string).unwrap_or_default();
    let options = HashMap::from([("handle_token", Value::from(TOKEN))]);
    let handle: OwnedObjectPath = p.call("BindShortcuts", &(session, offers, parent, options)).await?;
    ensure!(handle.as_str() == path, "Unexpected desktop shortcut request handle");
    let response = responses.next().await.context("Lost the desktop shortcut request.")?;
    *pending = None;
    let (status, mut data): (u32, Properties) = response.body().deserialize()?;
    if status != 0 {
        return Err(Rejected("The desktop did not approve the shortcut.").into());
    }
    match data.remove("shortcuts") {
        Some(value) => Ok(Bindings::try_from(value)?),
        None => Ok(Vec::new()),
    }
}

fn trigger(bindings: &Bindings, action: Action) -> Option<&str> {
    bindings
        .iter()
        .find(|(id, _)| id == action.id())
        .and_then(|(_, props)| props.get("trigger_description"))
        .and_then(|value| <&str>::try_from(value).ok())
        .filter(|key| !key.trim().is_empty())
}

#[derive(Default)]
struct Key {
    grant: Option<(String, Arc<()>)>,
    pressed: bool,
    last: Option<Duration>,
}

impl Key {
    fn set(&mut self, key: &str) -> bool {
        if self.grant.as_ref().is_some_and(|(current, _)| current == key) {
            return false;
        }
        self.grant = Some((key.into(), Arc::new(())));
        self.pressed = false;
        true
    }
}

async fn listen(
    p: &GlobalShortcuts,
    parent: Option<&WindowIdentifier>,
    attempt: &mut Attempt,
    slots: &mut Slots,
    events: &UnboundedSender<Event>,
) -> Result<()> {
    // The previous owner may have turned off either shortcut before releasing the name.
    for action in Action::ALL {
        let slot = &mut slots[action as usize];
        if slot.wanted && slot.revision == 0 && !slot.preference.opted_in() {
            slot.committed = false;
            slot.off(action, action.purpose(), events);
        }
    }
    if !slots.iter().any(|s| s.wanted) {
        return Ok(());
    }
    let mut owner = p.receive_owner_changed().await?;
    let session = attempt.session.insert(
        p.create_session(Default::default()).await.context("The desktop could not create a shortcut session.")?,
    );
    let mut closed = session.receive_closed().await?;
    let handle = serde_json::to_value(&session)?;
    let handle = handle.as_str().context("Invalid portal session handle")?;
    let monitor = async {
        // A custom portals.conf can route GlobalShortcuts elsewhere even when GNOME is running.
        let backend_session =
            zbus::Proxy::new(p.connection(), GNOME, handle, "org.freedesktop.impl.portal.Session").await?;
        backend_session
            .get_property::<u32>("version")
            .await
            .context("The desktop did not select the GNOME shortcut backend.")?;
        let mut signals = p.receive_all_signals().await?;
        let offers: Vec<_> = Action::ALL.into_iter().filter(|a| slots[*a as usize].wanted).map(Action::offer).collect();
        let bindings = bind(p, session, &mut attempt.request, &offers, parent).await?;
        let mut keys: [Key; 2] = Default::default();
        for action in Action::ALL {
            let slot = &mut slots[action as usize];
            if !slot.wanted {
                continue;
            }
            if let Some(key) = trigger(&bindings, action) {
                if !slot.preference.grant(slot.revision) {
                    return Ok(());
                }
                keys[action as usize].set(key);
                slot.committed = true;
                slot.report(action, Status::On(key.into()), events);
            } else {
                slot.revoke(action, "No key was granted. Choose an unused shortcut in GNOME Settings.", events);
            }
        }
        while slots.iter().any(|s| s.wanted) {
            let Some(msg) = signals.next().await else { bail!("Lost the desktop shortcut portal.") };
            match msg.header().member().map(|m| m.as_str()) {
                Some("ShortcutsChanged") => {
                    let (session, bindings): (OwnedObjectPath, Bindings) = msg.body().deserialize()?;
                    if handle != session.as_str() {
                        continue;
                    }
                    for action in Action::ALL {
                        let slot = &mut slots[action as usize];
                        if !slot.wanted {
                            continue;
                        }
                        let state = &mut keys[action as usize];
                        if let Some(key) = trigger(&bindings, action) {
                            if state.set(key) {
                                slot.report(action, Status::On(key.into()), events);
                            }
                        } else {
                            state.grant = None;
                            slot.revoke(action, "The desktop removed the shortcut.", events);
                        }
                    }
                }
                Some("Activated") => {
                    let a: Activated = msg.body().deserialize()?;
                    let Some(action) = Action::ALL.into_iter().find(|id| id.id() == a.shortcut_id()) else { continue };
                    let state = &mut keys[action as usize];
                    if handle != a.session_handle().as_str() || state.pressed || state.last == Some(a.timestamp()) {
                        continue;
                    }
                    let Some((_, grant)) = &state.grant else { continue };
                    let slot = &mut slots[action as usize];
                    let Some(token) = a
                        .options()
                        .get("activation_token")
                        .and_then(|v| <&str>::try_from(v).ok())
                        .filter(|s| !s.is_empty())
                    else {
                        slot.revoke(action, "The desktop did not authorize window activation.", events);
                        // Release the unusable key without dropping the other action's opt-in.
                        return Ok(());
                    };
                    state.pressed = true;
                    state.last = Some(a.timestamp());
                    let activation = Activation { action, revision: slot.revision, grant: Arc::downgrade(grant) };
                    let _ = events.send(Event::Activate(activation, token.into()));
                }
                Some("Deactivated") => {
                    let d: Deactivated = msg.body().deserialize()?;
                    if handle == d.session_handle().as_str()
                        && let Some(action) = Action::ALL.into_iter().find(|id| id.id() == d.shortcut_id())
                    {
                        keys[action as usize].pressed = false;
                    }
                }
                _ => (),
            }
        }
        Ok(())
    };
    tokio::select! {
        biased;
        signal = closed.next() => match signal {
            Some(_) => Err(Rejected("The desktop closed the shortcut session.").into()),
            None => Err(anyhow::anyhow!("Lost the desktop shortcut session.")),
        },
        _ = owner.next() => bail!("The desktop shortcut portal restarted."),
        r = monitor => r,
    }
}
