//! Desktop notifications, rule gating, and non-blocking sound playback for `rex-gui`.

pub(crate) mod claims;
mod portal;
mod tailscale;

use claims::SharedClaims;

use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures::StreamExt;
use gpui_kit::gpui::{App, Global, WindowId};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
};
use zbus::{MatchRule, Message, MessageStream, Variant, connection::Builder, fdo, message::Type, names::UniqueName};

use crate::{
    activity::State,
    settings::{ActivityKind, ActivityRule, Settings, SoundChoice},
};

const DBUS_DEST: &str = "org.freedesktop.Notifications";
const DBUS_PATH: &str = "/org/freedesktop/Notifications";
const DBUS_IFACE: &str = "org.freedesktop.Notifications";
const DBUS_TIMEOUT: Duration = Duration::from_secs(3);
const SOUND_TIMEOUT: Duration = Duration::from_secs(5);
const SOUND_DESCRIPTION: &str = "Rex Ox notification";
const SOUND_COOLDOWN_MS: u64 = 150;
const MAX_PENDING_ACTIONS: usize = 128;
const MAX_RECENT_REPORTS: usize = 4096;
/// How far apart two processes can see one terminal alert, which carries no
/// identifier, and still count as one event.
const TERMINAL_PEER_WINDOW: Duration = Duration::from_secs(1);

static LAST_SOUND_MS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Urgency {
    Low = 0,
    Normal = 1,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertDecision {
    pub in_app_toast: bool,
    pub desktop: bool,
    pub sound: Option<SoundChoice>,
    pub urgency: Urgency,
}

impl AlertDecision {
    const fn suppressed() -> Self {
        Self { in_app_toast: false, desktop: false, sound: None, urgency: Urgency::Normal }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActivityFocus {
    ReceivingWindow,
    OtherRexWindow,
    OutsideRex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundSpec {
    pub event_id: &'static str,
    pub file_stems: &'static [&'static str],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationTarget {
    pub source: WindowId,
    pub host: String,
    pub session: String,
    pub block: Option<String>,
}

pub(crate) struct NotificationActivation {
    pub target: NotificationTarget,
    pub token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationRequest {
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
    pub target: Option<NotificationTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ActivityDelivery {
    host: String,
    session: String,
    block: String,
    id: String,
    state: State,
    at: SystemTime,
    inferred: bool,
}

/// Which alert an event claims. Windows and processes claim the desktop
/// notification and the sound separately, since one can be quiet where the
/// other is not.
#[derive(Clone, Copy)]
enum Channel {
    Desktop,
    Sound,
}

impl ActivityDelivery {
    fn digest(&self, channel: Channel) -> u64 {
        let at = self.at.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos().to_le_bytes();
        claims::digest(&[
            &[channel as u8, self.state as u8, u8::from(self.inferred)],
            self.host.as_bytes(),
            self.session.as_bytes(),
            self.block.as_bytes(),
            self.id.as_bytes(),
            &at,
        ])
    }
}

#[derive(Default)]
struct RecentReports {
    order: VecDeque<ActivityDelivery>,
    /// The window that claimed a report, or `None` when another process did.
    claimed: HashMap<ActivityDelivery, Option<WindowId>>,
    shared: Option<(Channel, SharedClaims)>,
}

impl RecentReports {
    fn shared(channel: Channel) -> Self {
        Self { shared: SharedClaims::from_env().map(|claims| (channel, claims)), ..Self::default() }
    }

    #[cfg(test)]
    fn from_claims(channel: Channel, runtime: &Path, bus: &str, pid: u32) -> Self {
        Self {
            shared: SharedClaims::in_runtime_dir(runtime, bus, pid).map(|claims| (channel, claims)),
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn sharing(channel: Channel, claims: SharedClaims) -> Self {
        Self { shared: Some((channel, claims)), ..Self::default() }
    }

    fn claim(&mut self, key: ActivityDelivery, window: WindowId) -> bool {
        if let Some(&claimed_by) = self.claimed.get(&key) {
            // Distinct transitions in one window can share a server timestamp.
            return claimed_by == Some(window);
        }
        let won = self.shared.as_ref().is_none_or(|(channel, claims)| claims.claim(key.digest(*channel), None));
        self.claimed.insert(key.clone(), won.then_some(window));
        // Only recent fan-out needs remembering; the app can run indefinitely.
        self.order.push_back(key);
        if self.order.len() > MAX_RECENT_REPORTS
            && let Some(old) = self.order.pop_front()
        {
            self.claimed.remove(&old);
        }
        won
    }
}

fn activity_delivery(
    server: &str,
    session: &str,
    block: &str,
    id: &str,
    record: &crate::activity::Record,
) -> Option<ActivityDelivery> {
    // Inferred finishes have window-local timestamps. Key them by the
    // server report that ended, in a namespace separate from explicit Done.
    let at = if record.inferred { record.inferred_from } else { record.at }?;
    Some(ActivityDelivery {
        host: rex_core::server::canonical_address(server),
        session: session.to_owned(),
        block: block.to_owned(),
        id: id.to_owned(),
        state: record.state,
        at,
        inferred: record.inferred,
    })
}

/// Claims desktop delivery only, after a workspace has found the report
/// eligible. One window in one process wins each report.
pub fn claim_activity_delivery(
    server: &str,
    session: &str,
    block: &str,
    id: &str,
    record: &crate::activity::Record,
    window: WindowId,
    cx: &mut App,
) -> bool {
    let Some(key) = activity_delivery(server, session, block, id, record) else { return true };
    cx.global_mut::<Notifier>().recent.claim(key, window)
}

/// Claims the sound for a report, the way [`claim_activity_delivery`] claims
/// the notification, so the windows and processes that see it play it once.
pub fn claim_activity_sound(
    server: &str,
    session: &str,
    block: &str,
    id: &str,
    record: &crate::activity::Record,
    window: WindowId,
    cx: &mut App,
) -> bool {
    let Some(key) = activity_delivery(server, session, block, id, record) else { return true };
    cx.global_mut::<Notifier>().sounds.claim(key, window)
}

/// Claims a terminal alert (OSC 9 or 777) for this process. It has no
/// occurrence ID, so another process's claim of the same text in the same
/// pane only counts for a moment.
pub fn claim_terminal_delivery(
    server: &str,
    session: &str,
    block: Option<&str>,
    title: &str,
    body: &str,
    cx: &mut App,
) -> bool {
    let Some(claims) = &cx.global::<Notifier>().terminal else { return true };
    let host = rex_core::server::canonical_address(server);
    let key = claims::digest(&[
        b"terminal",
        host.as_bytes(),
        session.as_bytes(),
        block.unwrap_or_default().as_bytes(),
        title.as_bytes(),
        body.as_bytes(),
    ]);
    claims.claim(key, Some(TERMINAL_PEER_WINDOW))
}

#[derive(Clone, Copy)]
pub(crate) struct TerminalWorkspace<'a> {
    pub window: WindowId,
    pub server: &'a str,
    pub shown_session: Option<&'a str>,
    pub control_current: bool,
}

/// Terminal events have no occurrence ID to claim across connections.
pub(crate) fn terminal_desktop_owner<'a>(
    server: &str,
    session: &str,
    workspaces: impl IntoIterator<Item = TerminalWorkspace<'a>>,
) -> Option<WindowId> {
    let host = rex_core::server::canonical_address(server);
    workspaces
        .into_iter()
        .filter(|ws| ws.control_current && rex_core::server::canonical_address(ws.server) == host)
        .min_by_key(|ws| (ws.shown_session != Some(session), ws.window.as_u64()))
        .map(|ws| ws.window)
}

pub fn state_kind(state: State) -> Option<ActivityKind> {
    match state {
        State::Working => Some(ActivityKind::Working),
        State::Blocked => Some(ActivityKind::Blocked),
        State::Error => Some(ActivityKind::Error),
        State::Done => Some(ActivityKind::Done),
        State::Idle => None,
    }
}

/// Returns the configured [`ActivityRule`] for `kind` using explicit field
/// reads so `settings_tests::live_settings_fields_match_app_reads` tracks all four.
pub fn rule_for(settings: &Settings, kind: ActivityKind) -> &ActivityRule {
    match kind {
        ActivityKind::Working => &settings.working_rule,
        ActivityKind::Blocked => &settings.blocked_rule,
        ActivityKind::Error => &settings.error_rule,
        ActivityKind::Done => &settings.done_rule,
    }
}

/// Idle has no master switch; the Activity list has its own idle setting.
pub fn activity_state_enabled(settings: &Settings, state: State) -> bool {
    state_kind(state).is_none_or(|kind| rule_for(settings, kind).enabled)
}

/// Whether tab/session badges should display `state` under current settings.
pub fn tab_shows_state(settings: &Settings, state: State) -> bool {
    settings.show_activity_in_tabs
        && activity_state_enabled(settings, state)
        && state_kind(state).is_some_and(|kind| rule_for(settings, kind).tabs)
}

/// Evaluates whether an activity transition should show an in-app toast, send
/// a desktop notification, and/or play a sound.
pub fn decide_activity(settings: &Settings, state: State, focus: ActivityFocus, in_view: bool) -> AlertDecision {
    let window_active = focus == ActivityFocus::ReceivingWindow;
    if window_active && in_view {
        return AlertDecision::suppressed();
    }
    let Some(kind) = state_kind(state) else {
        return AlertDecision::suppressed();
    };
    let rule = rule_for(settings, kind);
    if !rule.enabled {
        return AlertDecision::suppressed();
    }
    AlertDecision {
        in_app_toast: window_active && rule.notifications,
        desktop: focus == ActivityFocus::OutsideRex && settings.show_system_notifications && rule.notifications,
        sound: (settings.play_sounds && settings.sound_volume > 0 && rule.play_sound).then_some(rule.sound),
        urgency: if state == State::Working { Urgency::Low } else { Urgency::Normal },
    }
}

/// What an alert from a tab does once the tab's mute is counted: a muted
/// tab shows no toast or notification and plays no sound.
pub fn for_tab(decision: AlertDecision, muted: bool) -> AlertDecision {
    if muted { AlertDecision::suppressed() } else { decision }
}

/// Evaluates whether an OSC 9 / OSC 777 terminal notification should be shown.
pub fn decide_terminal(settings: &Settings, focus: ActivityFocus, in_view: bool) -> AlertDecision {
    if (focus == ActivityFocus::ReceivingWindow && in_view) || !settings.terminal_notifications {
        return AlertDecision::suppressed();
    }
    AlertDecision {
        in_app_toast: focus != ActivityFocus::OutsideRex,
        desktop: focus == ActivityFocus::OutsideRex,
        sound: None,
        urgency: Urgency::Normal,
    }
}

/// Normalizes summary/body fields with a tab/session location hint.
pub fn format_notification(title: &str, body: &str, place: &str) -> Option<(String, String)> {
    let title = title.trim();
    let body = body.trim();
    let place = place.trim();
    if title.is_empty() && body.is_empty() {
        return None;
    }
    if title.is_empty() {
        return Some((body.to_owned(), place.to_owned()));
    }
    let detail = match (body.is_empty(), place.is_empty()) {
        (true, true) => String::new(),
        (true, false) => place.to_owned(),
        (false, true) => body.to_owned(),
        (false, false) => format!("{body} · {place}"),
    };
    Some((title.to_owned(), detail))
}

/// Every sound rex-gui plays, as a freedesktop sound-theme event with files to
/// fall back on. The Mac's names that have no such event are not offered.
pub const fn sound_spec(kind: ActivityKind, choice: SoundChoice) -> Option<SoundSpec> {
    match choice {
        SoundChoice::Attention => Some(SoundSpec {
            event_id: "window-attention",
            file_stems: &["window-attention", "dialog-warning", "bell"],
        }),
        SoundChoice::Warning => Some(SoundSpec { event_id: "dialog-warning", file_stems: &["dialog-warning", "bell"] }),
        SoundChoice::Error => Some(SoundSpec { event_id: "dialog-error", file_stems: &["dialog-error", "bell"] }),
        SoundChoice::Success => Some(SoundSpec { event_id: "complete", file_stems: &["complete", "bell"] }),
        SoundChoice::Ready => Some(SoundSpec {
            event_id: "message-new-instant",
            file_stems: &["message-new-instant", "complete", "bell"],
        }),
        SoundChoice::Tap => Some(SoundSpec { event_id: "bell", file_stems: &["bell"] }),
        // Names an earlier version offered: still what a saved choice plays.
        SoundChoice::Default => Some(match kind {
            ActivityKind::Working => {
                SoundSpec { event_id: "dialog-information", file_stems: &["dialog-information", "bell"] }
            }
            ActivityKind::Blocked => {
                SoundSpec { event_id: "window-attention", file_stems: &["window-attention", "dialog-warning", "bell"] }
            }
            ActivityKind::Error => SoundSpec { event_id: "dialog-error", file_stems: &["dialog-error", "bell"] },
            ActivityKind::Done => SoundSpec { event_id: "complete", file_stems: &["complete", "bell"] },
        }),
        SoundChoice::Subtle => {
            Some(SoundSpec { event_id: "message", file_stems: &["message", "dialog-information", "bell"] })
        }
        SoundChoice::Chime => Some(SoundSpec {
            event_id: "message-new-instant",
            file_stems: &["message-new-instant", "complete", "bell"],
        }),
        SoundChoice::Glass => Some(SoundSpec { event_id: "bell", file_stems: &["bell"] }),
    }
}

/// Converts a 0–200 percentage value into `canberra-gtk-play` dB. Positive dB
/// is gain: the player and PipeWire take it, as they take the negative side.
pub fn volume_to_db(volume_pct: u8) -> f32 {
    let clamped = volume_pct.clamp(1, 200) as f32;
    20.0 * (clamped / 100.0).log10()
}

/// Converts a 0–200 percentage value into a `pw-play --volume` linear gain.
pub fn volume_to_linear(volume_pct: u8) -> f32 {
    f32::from(volume_pct.min(200)) / 100.0
}

pub fn default_sound_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        dirs.push(PathBuf::from(xdg).join("sounds"));
    } else if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        dirs.push(PathBuf::from(home).join(".local/share/sounds"));
    }
    dirs.push(PathBuf::from("/usr/share/sounds"));
    dirs.push(PathBuf::from("/usr/local/share/sounds"));
    dirs
}

pub fn find_sound_file(stems: &[&str], search_dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in search_dirs {
        for stem in stems {
            for ext in ["oga", "ogg", "wav"] {
                let stereo = dir.join("freedesktop/stereo").join(format!("{stem}.{ext}"));
                if stereo.is_file() {
                    return Some(stereo);
                }
                let direct = dir.join(format!("{stem}.{ext}"));
                if direct.is_file() {
                    return Some(direct);
                }
            }
        }
    }
    None
}

fn now_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn claim_sound_slot() -> bool {
    let now = now_millis();
    let prev = LAST_SOUND_MS.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < SOUND_COOLDOWN_MS {
        return false;
    }
    LAST_SOUND_MS.compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

/// Plays a sound asynchronously on the Tokio runtime with brief burst rate-limiting.
pub fn play_sound_on(rt: &Handle, kind: ActivityKind, choice: SoundChoice, volume_pct: u8) {
    #[cfg(test)]
    SOUND_PLAYS.fetch_add(1, Ordering::Relaxed);
    if volume_pct == 0 {
        return;
    }
    let Some(spec) = sound_spec(kind, choice) else { return };
    if !claim_sound_slot() {
        return;
    }
    rt.spawn(async move {
        play_sound_async(spec, volume_pct).await;
    });
}

/// Plays a sound immediately off the UI thread (used for Settings preview button).
pub fn preview_sound(kind: ActivityKind, choice: SoundChoice, volume_pct: u8) {
    if volume_pct == 0 {
        return;
    }
    let Some(spec) = sound_spec(kind, choice) else { return };
    let _ = std::thread::Builder::new().name("rex-sound-preview".into()).spawn(move || {
        play_sound_blocking(spec, volume_pct);
    });
}

async fn play_sound_async(spec: SoundSpec, volume_pct: u8) {
    let db = format!("{:.1}", volume_to_db(volume_pct));
    let canberra = tokio::process::Command::new("canberra-gtk-play")
        .args(["-i", spec.event_id, "-V", &db, "-d", SOUND_DESCRIPTION])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    if let Ok(mut child) = canberra
        && tokio::time::timeout(SOUND_TIMEOUT, child.wait()).await.is_ok_and(|r| r.is_ok_and(|s| s.success()))
    {
        return;
    }

    let Some(path) = find_sound_file(spec.file_stems, &default_sound_dirs()) else { return };
    let vol = format!("{:.3}", volume_to_linear(volume_pct));
    let pw = tokio::process::Command::new("pw-play")
        .args(["--media-role=Notification", "--volume", &vol])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    if let Ok(mut child) = pw {
        let _ = tokio::time::timeout(SOUND_TIMEOUT, child.wait()).await;
    }
}

fn play_sound_blocking(spec: SoundSpec, volume_pct: u8) {
    let db = format!("{:.1}", volume_to_db(volume_pct));
    if let Ok(status) = std::process::Command::new("canberra-gtk-play")
        .args(["-i", spec.event_id, "-V", &db, "-d", SOUND_DESCRIPTION])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        && status.success()
    {
        return;
    }

    let Some(path) = find_sound_file(spec.file_stems, &default_sound_dirs()) else { return };
    let vol = format!("{:.3}", volume_to_linear(volume_pct));
    let _ = std::process::Command::new("pw-play")
        .args(["--media-role=Notification", "--volume", &vol])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Desktop notifications outlive the workspace that submitted them.
pub struct Notifier {
    tx: mpsc::UnboundedSender<NotificationRequest>,
    recent: RecentReports,
    sounds: RecentReports,
    terminal: Option<SharedClaims>,
    tailscale_preferences: watch::Sender<tailscale::Preferences>,
}

impl Global for Notifier {}

impl Notifier {
    pub fn install(rt: &Handle, local_server: String, settings: &Settings, cx: &mut App) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (activated_tx, mut activated_rx) = mpsc::unbounded_channel();
        let (tailscale_preferences, prefs) = watch::channel(tailscale::Preferences::from(settings));
        rt.spawn(run_notifier(rx, activated_tx, || connect_dbus(notification_connection(Builder::session()))));
        // A single stream elects one sender, without handoffs or comparing
        // per-connection sequence numbers across workspace windows.
        rt.spawn(tailscale::watch_local(local_server, prefs, tx.clone()));
        cx.set_global(Self {
            tx,
            recent: RecentReports::shared(Channel::Desktop),
            sounds: RecentReports::shared(Channel::Sound),
            terminal: SharedClaims::from_env(),
            tailscale_preferences,
        });
        cx.spawn(async move |cx| {
            while let Some(activation) = activated_rx.recv().await {
                cx.update(|cx| crate::workspace::activate_notification(activation, cx));
            }
        })
        .detach();
    }

    pub fn send(&self, req: NotificationRequest) {
        let _ = self.tx.send(req);
    }

    #[cfg(test)]
    pub(crate) fn install_for_test(
        runtime: &Path,
        bus: &str,
        pid: u32,
        cx: &mut App,
    ) -> mpsc::UnboundedReceiver<NotificationRequest> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (tailscale_preferences, _) = watch::channel(tailscale::Preferences::from(&Settings::default()));
        cx.set_global(Self {
            tx,
            recent: RecentReports::from_claims(Channel::Desktop, runtime, bus, pid),
            sounds: RecentReports::from_claims(Channel::Sound, runtime, bus, pid),
            terminal: SharedClaims::in_runtime_dir(runtime, bus, pid),
            tailscale_preferences,
        });
        rx
    }

    #[cfg(test)]
    pub(crate) fn use_test_process(runtime: &Path, bus: &str, pid: u32, cx: &mut App) {
        let notifier = cx.global_mut::<Self>();
        notifier.recent = RecentReports::from_claims(Channel::Desktop, runtime, bus, pid);
        notifier.sounds = RecentReports::from_claims(Channel::Sound, runtime, bus, pid);
        notifier.terminal = SharedClaims::in_runtime_dir(runtime, bus, pid);
    }

    #[cfg(test)]
    pub(crate) fn tailscale_preferences_match(settings: &Settings, cx: &App) -> bool {
        *cx.global::<Self>().tailscale_preferences.borrow() == tailscale::Preferences::from(settings)
    }

    pub fn update_tailscale_preferences(settings: &Settings, cx: &App) {
        if let Some(notifier) = cx.try_global::<Self>() {
            notifier.tailscale_preferences.send_replace(tailscale::Preferences::from(settings));
        }
    }
}

type PendingKey = (UniqueName<'static>, u32);

struct PendingMap {
    order: VecDeque<PendingKey>,
    entries: HashMap<PendingKey, NotificationActivation>,
}

impl PendingMap {
    fn new() -> Self {
        Self { order: VecDeque::new(), entries: HashMap::new() }
    }

    fn insert(&mut self, key: PendingKey, target: NotificationTarget) {
        if self.entries.contains_key(&key) {
            self.order.retain(|x| x != &key);
        }
        while self.order.len() >= MAX_PENDING_ACTIONS {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, NotificationActivation { target, token: None });
    }

    fn set_token(&mut self, key: &PendingKey, token: String) {
        if !token.is_empty()
            && let Some(entry) = self.entries.get_mut(key)
        {
            entry.token = Some(token);
        }
    }

    fn take(&mut self, key: &PendingKey) -> Option<NotificationActivation> {
        let entry = self.entries.remove(key)?;
        self.order.retain(|x| x != key);
        Some(entry)
    }

    fn handle_signal(&mut self, signal: Message) -> Option<NotificationActivation> {
        let header = signal.header();
        let owner = header.sender()?;
        match header.member()?.as_str() {
            "ActivationToken" => {
                let (id, token) = signal.body().deserialize::<(u32, String)>().ok()?;
                self.set_token(&(owner.to_owned(), id), token);
            }
            "ActionInvoked" => {
                let (id, action) = signal.body().deserialize::<(u32, String)>().ok()?;
                if action == "default" || action.is_empty() {
                    return self.take(&(owner.to_owned(), id));
                }
            }
            "NotificationClosed" => {
                let (id, _reason) = signal.body().deserialize::<(u32, u32)>().ok()?;
                self.take(&(owner.to_owned(), id));
            }
            _ => {}
        }
        None
    }
}

struct DbusSession {
    proxy: zbus::Proxy<'static>,
    signals: Option<MessageStream>,
    capabilities: Option<(UniqueName<'static>, Vec<String>)>,
    pending: PendingMap,
    portal: Option<portal::Portal>,
    sandboxed: bool,
}

async fn notification_connection(builder: Builder<'_>) -> zbus::Result<zbus::Connection> {
    // zbus starts this timer after sending the method call.
    builder.method_timeout(DBUS_TIMEOUT).build().await
}

async fn connect_dbus(connection: impl Future<Output = zbus::Result<zbus::Connection>>) -> Option<DbusSession> {
    let conn = tokio::time::timeout(DBUS_TIMEOUT, connection).await.ok()?.ok()?;
    setup_dbus(&conn).await
}

async fn setup_dbus(conn: &zbus::Connection) -> Option<DbusSession> {
    let proxy = zbus::Proxy::new(conn, DBUS_DEST, DBUS_PATH, DBUS_IFACE).await.ok()?;
    (!conn.is_closed()).then(|| DbusSession {
        proxy,
        signals: None,
        capabilities: None,
        pending: PendingMap::new(),
        portal: None,
        sandboxed: Path::new("/.flatpak-info").is_file(),
    })
}

fn escape_markup_text(text: &str) -> Cow<'_, str> {
    if !text.contains(['&', '<', '>']) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(ch),
        }
    }
    Cow::Owned(escaped)
}

/// A daemon that reads markup would turn a program's tags into links and
/// images. The notification spec defines markup for the body alone, so a
/// daemon that advertises `body-markup` may still show the summary literally;
/// escaping both fields keeps tags out of either one, and a summary shows its
/// entities on a daemon that renders it as text. The capability says nothing
/// about summary rendering. When a known capability list omits `body-markup`,
/// both fields go out raw.
fn plain_text<'a>(capabilities: Option<&[String]>, text: &'a str) -> Cow<'a, str> {
    match capabilities {
        Some(caps) if !caps.iter().any(|c| c == "body-markup") => Cow::Borrowed(text),
        _ => escape_markup_text(text),
    }
}

enum NotifyOutcome {
    Confirmed(Option<PendingKey>),
    NotDelivered,
    UsePortal,
    Unanswered,
    ResetConnection,
}

async fn notification_owner(conn: &zbus::Connection) -> Option<UniqueName<'static>> {
    tokio::time::timeout(DBUS_TIMEOUT, async {
        let bus = fdo::DBusProxy::new(conn).await.ok()?;
        bus.get_name_owner(DBUS_DEST.try_into().ok()?).await.ok().map(Into::into)
    })
    .await
    .ok()?
}

/// Returns true when the bus refused the lookup itself: no daemon owns the name, or this
/// process may not call it. Any other failure, including a timeout, returns false.
async fn refresh_capabilities(session: &mut DbusSession) -> bool {
    let lookup = async {
        let reply = session.proxy.call_method("GetCapabilities", &()).await?;
        let owner = reply.header().sender().ok_or(zbus::Error::InvalidReply)?.to_owned();
        Ok((owner, reply.body().deserialize()?))
    };
    let capabilities = tokio::time::timeout(DBUS_TIMEOUT, lookup).await;
    if matches!(&capabilities, Ok(Err(zbus::Error::FDO(error)))
        if matches!(**error, fdo::Error::ServiceUnknown(_) | fdo::Error::NameHasNoOwner(_) | fdo::Error::AccessDenied(_)))
    {
        session.capabilities = None;
        return true;
    }
    if let Ok(Ok(caps)) = capabilities {
        session.capabilities = Some(caps);
    } else if let Some((owner, _)) = &session.capabilities
        && notification_owner(session.proxy.connection()).await.as_ref() != Some(owner)
    {
        // Only reuse capabilities when the same daemon still owns the name.
        session.capabilities = None;
    }
    false
}

async fn notification_signals(conn: &zbus::Connection) -> zbus::Result<MessageStream> {
    // Preserve token → action → close ordering, even for alerts left by a previous owner.
    // The pending map checks the actual sender, not the current owner of the well-known name.
    let rule = MatchRule::builder().msg_type(Type::Signal).path(DBUS_PATH).interface(DBUS_IFACE).build()?;
    MessageStream::for_match_rule(rule, conn, None).await
}

async fn send_dbus_notify(session: &mut DbusSession, req: &NotificationRequest) -> NotifyOutcome {
    if refresh_capabilities(session).await {
        // The route is chosen before any Notify, so the portal never receives an alert
        // that a daemon may already show.
        return NotifyOutcome::UsePortal;
    }
    let outcome = notify_once(session, req, DBUS_DEST).await;
    if !matches!(outcome, NotifyOutcome::NotDelivered) {
        return outcome;
    }

    // A dispatch error means the first attempt didn't reach Notify. A timeout doesn't.
    let rejected = session.capabilities.take().map(|(owner, _)| owner);
    // The first Notify may have reached a daemon, so this lookup never switches to the portal.
    refresh_capabilities(session).await;
    let owner = match &session.capabilities {
        Some((owner, _)) => Some(owner.clone()),
        None => notification_owner(session.proxy.connection()).await,
    };
    match owner {
        Some(owner) if rejected.as_ref() != Some(&owner) => notify_once(session, req, owner.as_str()).await,
        _ => NotifyOutcome::NotDelivered,
    }
}

async fn notify_once(session: &mut DbusSession, req: &NotificationRequest, fallback: &str) -> NotifyOutcome {
    // Even a handoff after negotiation must not send encoded text to a different daemon.
    let (dest, caps) =
        session.capabilities.as_ref().map_or((fallback, &[][..]), |(owner, caps)| (owner.as_str(), caps.as_slice()));
    let wants_actions = req.target.is_some() && caps.iter().any(|c| c == "actions");
    if wants_actions && session.signals.is_none() {
        session.signals = tokio::time::timeout(DBUS_TIMEOUT, notification_signals(session.proxy.connection()))
            .await
            .ok()
            .and_then(Result::ok);
    }
    let has_action = wants_actions && session.signals.is_some();
    let actions: &[&str] = if has_action { &["default", "Focus"] } else { &[] };
    let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
    hints.insert("desktop-entry", Variant::from(crate::DESKTOP_APP_ID));
    hints.insert("urgency", Variant::from(req.urgency as u8));
    hints.insert("suppress-sound", Variant::from(true));
    let caps = session.capabilities.as_ref().map(|(_, caps)| caps.as_slice());
    let summary = plain_text(caps, &req.summary);
    let body = plain_text(caps, &req.body);
    let payload =
        (crate::DESKTOP_APP_NAME, 0u32, "utilities-terminal", summary.as_ref(), body.as_ref(), actions, hints, -1i32);
    let call = session.proxy.connection().call_method(Some(dest), DBUS_PATH, Some(DBUS_IFACE), "Notify", &payload);
    // Also bound a stuck write; cancelling during a write can leave a partial message on the socket.
    match tokio::time::timeout(DBUS_TIMEOUT * 2, call).await {
        Ok(Ok(reply)) => match (reply.body().deserialize(), reply.header().sender()) {
            (Ok(id), Some(sender)) => {
                NotifyOutcome::Confirmed((id != 0 && has_action).then(|| (sender.to_owned(), id)))
            }
            _ => NotifyOutcome::ResetConnection,
        },
        Ok(Err(zbus::Error::InputOutput(error))) if error.kind() == std::io::ErrorKind::TimedOut => {
            NotifyOutcome::Unanswered
        }
        Ok(Err(zbus::Error::FDO(error))) => match *error {
            fdo::Error::ServiceUnknown(_)
            | fdo::Error::NameHasNoOwner(_)
            | fdo::Error::UnknownObject(_)
            | fdo::Error::UnknownInterface(_)
            | fdo::Error::UnknownMethod(_) => NotifyOutcome::NotDelivered,
            fdo::Error::NoReply(_) | fdo::Error::Timeout(_) | fdo::Error::TimedOut(_) => NotifyOutcome::Unanswered,
            _ => NotifyOutcome::ResetConnection,
        },
        _ => NotifyOutcome::ResetConnection,
    }
}

async fn run_notifier(
    mut rx: mpsc::UnboundedReceiver<NotificationRequest>,
    activated: mpsc::UnboundedSender<NotificationActivation>,
    connect: impl AsyncFn() -> Option<DbusSession>,
) {
    let mut session: Option<DbusSession> = None;
    loop {
        let req = if let Some(s) = session.as_mut() {
            tokio::select! {
                req = rx.recv() => req,
                msg = async { s.portal.as_mut()?.next_signal().await }, if s.portal.as_ref().is_some_and(portal::Portal::listening) => {
                    if let Some(msg) = msg {
                        if let Some(action) = s.portal.as_mut().and_then(|p| p.activate(msg)) {
                            let _ = activated.send(action);
                        }
                    } else {
                        s.portal = None;
                    }
                    continue;
                }
                msg = async { s.signals.as_mut()?.next().await }, if s.signals.is_some() => {
                    let Some(Ok(signal)) = msg else {
                        session = None;
                        continue;
                    };
                    if let Some(activation) = s.pending.handle_signal(signal) {
                        let _ = activated.send(activation);
                    }
                    continue;
                }
            }
        } else {
            rx.recv().await
        };
        let Some(req) = req else { break };
        // A known disconnect can be replaced before any attempt to deliver this alert.
        if session.as_ref().is_some_and(|s| s.proxy.connection().is_closed()) {
            session = None;
        }
        if session.is_none() {
            session = connect().await;
        }
        let Some(s) = session.as_mut() else { continue };
        let outcome = if s.sandboxed { NotifyOutcome::UsePortal } else { send_dbus_notify(s, &req).await };
        match outcome {
            NotifyOutcome::Confirmed(action) => {
                if let (Some(key), Some(target)) = (action, req.target) {
                    s.pending.insert(key, target);
                }
            }
            NotifyOutcome::UsePortal => {
                if s.portal.is_none() {
                    s.portal = portal::Portal::new(s.proxy.connection()).await.ok();
                }
                if let Some(portal) = s.portal.as_mut()
                    && !portal.send(req, s.sandboxed).await
                {
                    session = None;
                }
            }
            // GNOME groups alerts by sender, so an unanswered or undelivered alert must not
            // replace the connection or resend.
            NotifyOutcome::Unanswered | NotifyOutcome::NotDelivered => {}
            NotifyOutcome::ResetConnection => session = None,
        }
    }
}

#[cfg(test)]
static SOUND_PLAYS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn reset_test_sound_plays() {
    SOUND_PLAYS.store(0, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn test_sound_plays() -> usize {
    SOUND_PLAYS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests_bus;

#[cfg(test)]
mod tests;
