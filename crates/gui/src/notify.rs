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
mod tests {
    use std::{
        fs,
        sync::atomic::{AtomicBool, AtomicUsize},
    };

    use super::{ActivityFocus::*, *};

    fn terminal_workspace<'a>(window: u64, server: &'a str, shown_session: &'a str) -> TerminalWorkspace<'a> {
        TerminalWorkspace {
            window: WindowId::from(window),
            server,
            shown_session: Some(shown_session),
            control_current: true,
        }
    }

    #[test]
    fn terminal_desktop_owner_picks_one_window_for_the_same_session() {
        let live = [
            terminal_workspace(2, "unix:///lab/rex.sock", "session-a"),
            terminal_workspace(1, "/lab/rex.sock", "session-a"),
        ];
        assert_eq!(terminal_desktop_owner("/lab/rex.sock", "session-a", live), Some(WindowId::from(1)));
    }

    #[test]
    fn terminal_desktop_owner_prefers_windows_showing_the_session_on_its_host() {
        let live = [
            terminal_workspace(1, "host-b", "session-a"),
            terminal_workspace(2, "host-a", "session-b"),
            terminal_workspace(3, "host-a", "session-a"),
        ];
        assert_eq!(terminal_desktop_owner("host-a", "session-a", live), Some(WindowId::from(3)));
        assert_eq!(terminal_desktop_owner("host-a", "session-b", live), Some(WindowId::from(2)));
        assert_eq!(terminal_desktop_owner("host-b", "session-a", live), Some(WindowId::from(1)));
    }

    #[test]
    fn terminal_desktop_owner_falls_back_to_the_lowest_window_on_the_reporting_host() {
        let live = [
            terminal_workspace(1, "host-b", "unshown-on-a"),
            terminal_workspace(3, "host-a", "session-b"),
            terminal_workspace(2, "host-a", "session-a"),
        ];
        assert_eq!(terminal_desktop_owner("host-a", "unshown-on-a", live), Some(WindowId::from(2)));
        assert_eq!(terminal_desktop_owner("host-c", "session-a", live), None);
    }

    #[test]
    fn terminal_desktop_owner_skips_a_workspace_without_current_control() {
        let paused = TerminalWorkspace { control_current: false, ..terminal_workspace(1, "host-a", "session-a") };
        let other = [paused, terminal_workspace(2, "host-a", "session-a")];
        assert_eq!(terminal_desktop_owner("host-a", "session-a", other), Some(WindowId::from(2)));
        let fallback = [paused, terminal_workspace(2, "host-a", "session-b")];
        assert_eq!(terminal_desktop_owner("host-a", "session-a", fallback), Some(WindowId::from(2)));
        assert_eq!(terminal_desktop_owner("host-a", "session-a", [paused]), None);
    }

    #[test]
    fn terminal_desktop_owner_passes_to_the_survivor_when_the_owner_closes() {
        let first = terminal_workspace(1, "host-a", "session-a");
        let second = terminal_workspace(2, "host-a", "session-a");
        assert_eq!(terminal_desktop_owner("host-a", "session-a", [first, second]), Some(WindowId::from(1)));
        assert_eq!(terminal_desktop_owner("host-a", "session-a", [second]), Some(WindowId::from(2)));
    }

    #[test]
    fn activity_delivery_claims_are_scoped_to_the_reporting_record() {
        let key = ActivityDelivery {
            host: "host-a".into(),
            session: "session-a".into(),
            block: "block-a".into(),
            id: String::new(),
            state: State::Done,
            at: UNIX_EPOCH,
            inferred: false,
        };
        let mut reports = RecentReports::default();
        for report in [
            key.clone(),
            ActivityDelivery { host: "host-b".into(), ..key.clone() },
            ActivityDelivery { session: "session-b".into(), ..key.clone() },
            ActivityDelivery { block: "block-b".into(), ..key.clone() },
            ActivityDelivery { id: "build".into(), ..key.clone() },
            ActivityDelivery { state: State::Error, ..key.clone() },
            ActivityDelivery { at: UNIX_EPOCH + Duration::from_nanos(1), ..key.clone() },
            ActivityDelivery { inferred: true, ..key.clone() },
        ] {
            assert!(reports.claim(report.clone(), WindowId::from(1)));
            assert!(!reports.claim(report, WindowId::from(2)));
        }
        assert!(!reports.claim(key, WindowId::from(2)));
    }

    #[test]
    fn activity_delivery_allows_a_repeat_from_the_claiming_window() {
        let key = ActivityDelivery {
            host: "host".into(),
            session: "session".into(),
            block: "block".into(),
            id: String::new(),
            state: State::Done,
            at: UNIX_EPOCH,
            inferred: false,
        };
        let mut reports = RecentReports::default();
        assert!(reports.claim(key.clone(), WindowId::from(1)));
        assert!(!reports.claim(key.clone(), WindowId::from(2)));
        assert!(reports.claim(key.clone(), WindowId::from(1)));
        assert!(!reports.claim(key, WindowId::from(2)));
    }

    fn delivery(at_nanos: u64) -> ActivityDelivery {
        ActivityDelivery {
            host: "host-a".into(),
            session: "session-a".into(),
            block: "block-a".into(),
            id: String::new(),
            state: State::Done,
            at: UNIX_EPOCH + Duration::from_nanos(at_nanos),
            inferred: false,
        }
    }

    fn peer_reports(dir: &Path, pid: u32, channel: Channel) -> RecentReports {
        RecentReports::sharing(channel, SharedClaims::in_runtime_dir(dir, "unix:path=/lab/bus", pid).unwrap())
    }

    #[test]
    fn one_report_is_claimed_by_one_process() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let mut first = peer_reports(dir.path(), 1, Channel::Desktop);
        let mut second = peer_reports(dir.path(), 2, Channel::Desktop);
        assert!(first.claim(delivery(1), WindowId::from(1)));
        assert!(!second.claim(delivery(1), WindowId::from(1)));
        // The loser stays out for the same report, even from its own window.
        assert!(!second.claim(delivery(1), WindowId::from(1)));
        // A later event with the same text is another report.
        assert!(second.claim(delivery(2), WindowId::from(1)));
        assert!(!first.claim(delivery(2), WindowId::from(1)));
    }

    #[test]
    fn the_sound_and_the_notification_are_claimed_separately() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let mut quiet_process_sound = peer_reports(dir.path(), 1, Channel::Sound);
        let mut other_process_desktop = peer_reports(dir.path(), 2, Channel::Desktop);
        assert!(quiet_process_sound.claim(delivery(1), WindowId::from(1)));
        assert!(other_process_desktop.claim(delivery(1), WindowId::from(1)));
    }

    #[test]
    fn windows_in_one_process_play_a_report_once() {
        let mut sounds = RecentReports::default();
        assert!(sounds.claim(delivery(1), WindowId::from(1)));
        assert!(!sounds.claim(delivery(1), WindowId::from(2)));
        assert!(sounds.claim(delivery(2), WindowId::from(2)));
    }

    #[test]
    fn activity_delivery_history_is_bounded() {
        let mut reports = RecentReports::default();
        let key = ActivityDelivery {
            host: "host".into(),
            session: "session".into(),
            block: "block".into(),
            id: String::new(),
            state: State::Done,
            at: UNIX_EPOCH,
            inferred: false,
        };
        for nanos in 0..=MAX_RECENT_REPORTS as u64 {
            assert!(reports.claim(
                ActivityDelivery { at: UNIX_EPOCH + Duration::from_nanos(nanos), ..key.clone() },
                WindowId::from(1),
            ));
        }
        assert_eq!(reports.order.len(), MAX_RECENT_REPORTS);
        assert_eq!(reports.claimed.len(), MAX_RECENT_REPORTS);
        let latest =
            ActivityDelivery { at: UNIX_EPOCH + Duration::from_nanos(MAX_RECENT_REPORTS as u64), ..key.clone() };
        assert!(!reports.claim(latest, WindowId::from(2)));
        assert!(reports.claim(key, WindowId::from(2)));
    }

    #[test]
    fn activity_sends_desktop_notifications_only_outside_rex() {
        let s = Settings::default();
        let decide = |focus, in_view| decide_activity(&s, State::Done, focus, in_view);
        assert_eq!(decide(ReceivingWindow, true), AlertDecision::suppressed());
        for (focus, in_view, in_app_toast, desktop) in [
            (ReceivingWindow, false, true, false),
            (OtherRexWindow, true, false, false),
            (OtherRexWindow, false, false, false),
            (OutsideRex, true, false, true),
            (OutsideRex, false, false, true),
        ] {
            assert_eq!(
                decide(focus, in_view),
                AlertDecision { in_app_toast, desktop, sound: Some(SoundChoice::Success), urgency: Urgency::Normal }
            );
        }
    }

    #[test]
    fn desktop_activity_notifications_are_independent_of_tab_indicators() {
        let mut s = Settings::default();
        for (global, status, desktop) in [(true, true, true), (false, true, false), (true, false, false)] {
            s.show_system_notifications = global;
            s.blocked_rule.notifications = status;
            for (global_tabs, status_tabs) in [(true, true), (true, false), (false, true), (false, false)] {
                s.show_activity_in_tabs = global_tabs;
                s.blocked_rule.tabs = status_tabs;
                assert_eq!(tab_shows_state(&s, State::Blocked), global_tabs && status_tabs);
                let decision = decide_activity(&s, State::Blocked, OutsideRex, false);
                assert_eq!(decision.desktop, desktop);
                assert_eq!(for_tab(decision, true), AlertDecision::suppressed());
                assert_eq!(decide_activity(&s, State::Blocked, ReceivingWindow, true), AlertDecision::suppressed());
                assert_eq!(decide_activity(&s, State::Blocked, ReceivingWindow, false).in_app_toast, status);
            }
        }
    }

    #[test]
    fn activity_gating_respects_sound_settings_and_urgency() {
        let mut s = Settings::default();
        assert_eq!(
            decide_activity(&s, State::Working, OutsideRex, false),
            AlertDecision { in_app_toast: false, desktop: false, sound: None, urgency: Urgency::Low }
        );

        s.working_rule.notifications = true;
        s.working_rule.play_sound = true;
        s.working_rule.sound = SoundChoice::Subtle;
        assert_eq!(
            decide_activity(&s, State::Working, OutsideRex, false),
            AlertDecision {
                in_app_toast: false,
                desktop: true,
                sound: Some(SoundChoice::Subtle),
                urgency: Urgency::Low,
            }
        );

        s.play_sounds = false;
        assert_eq!(decide_activity(&s, State::Done, OutsideRex, false).sound, None);
        s.play_sounds = true;
        s.sound_volume = 0;
        assert_eq!(decide_activity(&s, State::Done, OutsideRex, false).sound, None);
    }

    #[test]
    fn every_status_master_masks_all_channels_without_changing_child_choices() {
        for (state, edit) in [
            (State::Working, (|s: &mut Settings| &mut s.working_rule) as fn(&mut Settings) -> &mut ActivityRule),
            (State::Blocked, |s: &mut Settings| &mut s.blocked_rule),
            (State::Error, |s: &mut Settings| &mut s.error_rule),
            (State::Done, |s: &mut Settings| &mut s.done_rule),
        ] {
            let mut s = Settings::default();
            let rule = edit(&mut s);
            rule.tabs = true;
            rule.notifications = true;
            rule.play_sound = true;
            let sound = rule.sound;
            assert!(tab_shows_state(&s, state));
            assert!(decide_activity(&s, state, ReceivingWindow, false).in_app_toast);
            assert!(decide_activity(&s, state, OutsideRex, false).desktop);
            assert_eq!(decide_activity(&s, state, ReceivingWindow, false).sound, Some(sound));
            assert_eq!(decide_activity(&s, state, ReceivingWindow, true), AlertDecision::suppressed());
            assert_eq!(for_tab(decide_activity(&s, state, OutsideRex, false), true), AlertDecision::suppressed());

            edit(&mut s).enabled = false;
            assert!(!activity_state_enabled(&s, state));
            assert!(!tab_shows_state(&s, state));
            assert_eq!(decide_activity(&s, state, ReceivingWindow, false), AlertDecision::suppressed());
            assert_eq!(decide_activity(&s, state, OutsideRex, false), AlertDecision::suppressed());

            edit(&mut s).enabled = true;
            assert_eq!(decide_activity(&s, state, ReceivingWindow, false).sound, Some(sound));
            assert!(decide_activity(&s, state, OutsideRex, false).desktop);
            assert!(tab_shows_state(&s, state));

            let rule = edit(&mut s);
            rule.tabs = false;
            rule.notifications = false;
            assert!(activity_state_enabled(&s, state));
            assert!(!tab_shows_state(&s, state));
            assert!(!decide_activity(&s, state, ReceivingWindow, false).in_app_toast);
            assert!(!decide_activity(&s, state, OutsideRex, false).desktop);
            assert_eq!(decide_activity(&s, state, OutsideRex, false).sound, Some(sound));
        }
        let s = Settings::default();
        assert!(activity_state_enabled(&s, State::Idle));
        assert!(!tab_shows_state(&s, State::Idle));
        assert_eq!(decide_activity(&s, State::Idle, OutsideRex, false), AlertDecision::suppressed());
    }

    /// Play sound is its own switch per status, over the master Play sounds
    /// and the volume.
    #[test]
    fn play_sound_gates_the_sound_alone() {
        let mut s = Settings::default();
        s.done_rule.play_sound = false;
        let decided = decide_activity(&s, State::Done, OutsideRex, false);
        assert_eq!(decided.sound, None);
        assert!(decided.desktop, "the notification still goes out");

        s.done_rule.play_sound = true;
        assert_eq!(decide_activity(&s, State::Done, OutsideRex, false).sound, Some(SoundChoice::Success));
    }

    #[test]
    fn terminal_notifications_respect_focus_and_toggle() {
        let mut s = Settings::default();
        assert_eq!(decide_terminal(&s, ReceivingWindow, true), AlertDecision::suppressed());
        for (focus, in_view, in_app_toast, desktop) in [
            (ReceivingWindow, false, true, false),
            (OtherRexWindow, true, true, false),
            (OtherRexWindow, false, true, false),
            (OutsideRex, true, false, true),
            (OutsideRex, false, false, true),
        ] {
            let decision = decide_terminal(&s, focus, in_view);
            assert_eq!(decision, AlertDecision { in_app_toast, desktop, sound: None, urgency: Urgency::Normal });
            assert_eq!(for_tab(decision, true), AlertDecision::suppressed());
        }
        s.terminal_notifications = false;
        for focus in [ReceivingWindow, OtherRexWindow, OutsideRex] {
            for in_view in [true, false] {
                assert_eq!(decide_terminal(&s, focus, in_view), AlertDecision::suppressed());
            }
        }
    }

    #[test]
    fn tab_shows_state_checks_master_and_per_rule_flags() {
        let mut s = Settings::default();
        assert!(tab_shows_state(&s, State::Working));
        assert!(tab_shows_state(&s, State::Blocked));
        assert!(tab_shows_state(&s, State::Done));
        assert!(tab_shows_state(&s, State::Error));
        assert!(!tab_shows_state(&s, State::Idle));

        s.working_rule.tabs = false;
        assert!(!tab_shows_state(&s, State::Working));
        assert!(tab_shows_state(&s, State::Done));

        s.show_activity_in_tabs = false;
        assert!(!tab_shows_state(&s, State::Done));
        assert!(!tab_shows_state(&s, State::Blocked));
    }

    #[test]
    fn format_notification_handles_osc9_osc777_and_place() {
        assert_eq!(format_notification("", "", "Tab 1"), None);
        assert_eq!(format_notification("", "hello", ""), Some(("hello".into(), "".into())));
        assert_eq!(format_notification("", "hello", "Tab 2"), Some(("hello".into(), "Tab 2".into())));
        assert_eq!(format_notification("Build", "", "Tab 1"), Some(("Build".into(), "Tab 1".into())));
        assert_eq!(
            format_notification("Build", "All tests pass", "main"),
            Some(("Build".into(), "All tests pass · main".into()))
        );
    }

    struct FakeNotifications {
        markup: bool,
        fail_lookup: usize,
        lookups: AtomicUsize,
        delivered: mpsc::UnboundedSender<(String, String, Vec<String>)>,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeNotifications {
        fn get_capabilities(&self) -> zbus::fdo::Result<Vec<&str>> {
            if self.lookups.fetch_add(1, Ordering::Relaxed) + 1 == self.fail_lookup {
                return Err(zbus::fdo::Error::Failed("capabilities unavailable".into()));
            }
            Ok(if self.markup { vec!["body", "actions", "body-markup"] } else { vec!["body", "actions"] })
        }

        #[allow(clippy::too_many_arguments)] // The notification service has a fixed wire signature.
        fn notify(
            &self,
            app_name: &str,
            _replaces_id: u32,
            _icon: &str,
            summary: &str,
            body: String,
            actions: Vec<String>,
            hints: HashMap<&str, Variant<'_>>,
            _expiry: i32,
        ) -> u32 {
            assert_eq!(app_name, "Rex Ox");
            assert_eq!(hints["desktop-entry"].downcast_ref::<&str>().unwrap(), "io.github.zzwong.RexOx");
            self.delivered.send((summary.to_owned(), body, actions)).unwrap();
            1
        }
    }

    #[tokio::test]
    async fn desktop_body_uses_the_current_daemons_markup_capability() {
        check_desktop_bodies(&[(true, 0, &[Some(true)]), (false, 1, &[None, Some(false)])]).await;
    }

    #[tokio::test]
    async fn desktop_body_recovers_markup_support_after_a_failed_lookup() {
        check_desktop_bodies(&[(true, 1, &[None, Some(true)])]).await;
    }

    #[tokio::test]
    async fn desktop_body_and_focus_survive_a_transient_capability_failure() {
        check_desktop_bodies(&[(true, 2, &[Some(true), Some(true)])]).await;
    }

    // Each delivery expects unknown capabilities (None) or known capabilities with or without markup.
    // Unknown capabilities count as markup, so those bodies arrive escaped too.
    async fn check_desktop_bodies(services: &[(bool, usize, &[Option<bool>])]) {
        use tokio::io::{AsyncBufReadExt, BufReader};

        // The test's scratch directory can be longer than a Unix socket path.
        static NEXT_BUS: AtomicU64 = AtomicU64::new(0);
        let suffix = NEXT_BUS.fetch_add(1, Ordering::Relaxed);
        let mut daemon = tokio::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .arg(format!("--address=unix:abstract=rex-ox-notify-{}-{suffix}", std::process::id()))
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("dbus-daemon is required for the notification wire test");
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
            assert!(!address.trim().is_empty(), "private notification bus exited without printing an address");
            let bus = || zbus::connection::Builder::address(address.trim());
            let client = bus().build().await.unwrap();
            let (deliver, requests) = mpsc::unbounded_channel();
            let (activated, _activations) = mpsc::unbounded_channel();
            let connected = AtomicBool::new(false);
            let notifier = tokio::spawn(run_notifier(requests, activated, async move || {
                assert!(!connected.swap(true, Ordering::Relaxed), "the notifier must keep its session");
                setup_dbus(&client).await
            }));
            let (delivered, mut received) = mpsc::unbounded_channel();
            let (summary, body) =
                format_notification("Build <b>now</b> & later", "A <b>note</b> & B &lt;", "<i>main</i>").unwrap();
            let literal = "A <b>note</b> & B &lt; · <i>main</i>";
            assert_eq!(body, literal);
            let target = NotificationTarget {
                source: WindowId::from(1),
                host: "/lab/server.sock".into(),
                session: "session".into(),
                block: Some("pane".into()),
            };
            let request = NotificationRequest { summary, body, urgency: Urgency::Normal, target: Some(target) };

            for &(markup, fail_lookup, expected) in services {
                let service = bus()
                    .serve_at(
                        DBUS_PATH,
                        FakeNotifications {
                            markup,
                            fail_lookup,
                            lookups: AtomicUsize::new(0),
                            delivered: delivered.clone(),
                        },
                    )
                    .name(DBUS_DEST)
                    .build()
                    .await
                    .unwrap();
                for &expected_markup in expected {
                    deliver.send(request.clone()).unwrap();
                    let (summary, body, actions) = received.recv().await.unwrap();
                    if expected_markup != Some(false) {
                        assert_eq!(summary, "Build &lt;b&gt;now&lt;/b&gt; &amp; later");
                        assert_eq!(body, "A &lt;b&gt;note&lt;/b&gt; &amp; B &amp;lt; · &lt;i&gt;main&lt;/i&gt;");
                        // Neither field carries markup: each parses as text only.
                        for (text, expected) in [(&summary, "Build <b>now</b> & later"), (&body, literal)] {
                            let markup = format!("<markup>{text}</markup>");
                            let parsed = roxmltree::Document::parse(&markup).unwrap();
                            let root = parsed.root_element();
                            assert!(root.children().all(|child| child.is_text()));
                            assert_eq!(root.text(), Some(expected));
                        }
                    } else {
                        assert_eq!(summary, "Build <b>now</b> & later");
                        assert_eq!(body, literal);
                    }
                    let expected_actions: &[&str] = if expected_markup.is_some() { &["default", "Focus"] } else { &[] };
                    assert_eq!(actions, expected_actions);
                }
                service.release_name(DBUS_DEST).await.unwrap();
            }
            drop(deliver);
            notifier.await.unwrap();
        })
        .await
        .expect("private-bus notification test timed out");
        daemon.kill().await.unwrap();
    }

    #[test]
    fn volume_conversions_and_sound_lookup() {
        assert!((volume_to_db(100) - 0.0).abs() < 0.01);
        assert!((volume_to_db(50) - (-6.02)).abs() < 0.1);
        assert!((volume_to_db(141) - 2.98).abs() < 0.05);
        assert!((volume_to_db(200) - 6.02).abs() < 0.01);
        assert!((volume_to_db(0) - (-40.0)).abs() < 0.01);
        assert!((volume_to_linear(80) - 0.8).abs() < 0.001);
        assert!((volume_to_linear(141) - 1.41).abs() < 0.001);
        assert!((volume_to_linear(200) - 2.0).abs() < 0.001);
        // Nothing past the Mac's ceiling, whatever the field holds.
        assert!((volume_to_linear(250) - 2.0).abs() < 0.001);
        assert!((volume_to_db(250) - 6.02).abs() < 0.01);

        let dir = std::env::temp_dir().join(format!("rex-sound-lookup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let stereo = dir.join("freedesktop/stereo");
        fs::create_dir_all(&stereo).unwrap();
        let bell = stereo.join("bell.oga");
        fs::write(&bell, b"stub").unwrap();
        let spec = sound_spec(ActivityKind::Done, SoundChoice::Default).unwrap();
        assert_eq!(find_sound_file(spec.file_stems, std::slice::from_ref(&dir)), Some(bell));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Each name the Sound popup offers names a freedesktop sound-theme event,
    /// and the names earlier versions offered keep playing what they played.
    #[test]
    fn every_offered_sound_maps_to_a_theme_event() {
        let expected = [
            (SoundChoice::Attention, "window-attention"),
            (SoundChoice::Warning, "dialog-warning"),
            (SoundChoice::Error, "dialog-error"),
            (SoundChoice::Success, "complete"),
            (SoundChoice::Ready, "message-new-instant"),
            (SoundChoice::Tap, "bell"),
        ];
        assert_eq!(SoundChoice::OFFERED.len(), expected.len());
        for (choice, event_id) in expected {
            assert!(SoundChoice::OFFERED.contains(&choice), "{} is not offered", choice.label());
            let spec = sound_spec(ActivityKind::Done, choice).unwrap();
            assert_eq!(spec.event_id, event_id);
            // Every event falls back to a bell rather than to silence.
            assert!(spec.file_stems.contains(&"bell"), "{} has no fallback", choice.label());
        }
        // Loading has no event for progress, so the popup does not offer it.
        assert!(!SoundChoice::ALL.iter().any(|c| c.label() == "Loading"));

        // Retired sound names stay playable and stay out of the popup.
        for choice in [SoundChoice::Default, SoundChoice::Subtle, SoundChoice::Chime, SoundChoice::Glass] {
            assert!(!SoundChoice::OFFERED.contains(&choice));
            assert!(sound_spec(ActivityKind::Done, choice).is_some());
        }
    }

    #[test]
    fn pending_actions_keep_daemons_and_hosts_separate_and_are_consumed_once() {
        let mut pending = PendingMap::new();
        let a = NotificationTarget {
            source: WindowId::from(1),
            host: "/lab/a.sock".into(),
            session: "same-session".into(),
            block: Some("same-block".into()),
        };
        let b = NotificationTarget { host: "/lab/b.sock".into(), ..a.clone() };
        let first = (UniqueName::try_from(":1.1").unwrap(), 1);
        let second = (UniqueName::try_from(":1.2").unwrap(), 1);
        pending.insert(first.clone(), a.clone());
        pending.insert(second.clone(), b.clone());
        pending.set_token(&first, "token-a".into());
        pending.set_token(&second, "token-b".into());
        let activated = pending.take(&second).unwrap();
        assert_eq!(activated.target, b);
        assert_eq!(activated.token.as_deref(), Some("token-b"));
        assert!(pending.take(&second).is_none());
        let activated = pending.take(&first).unwrap();
        assert_eq!(activated.target, a);
        assert_eq!(activated.token.as_deref(), Some("token-a"));
        assert!(pending.order.is_empty());
        assert!(pending.entries.is_empty());
    }

    #[test]
    fn tokens_do_not_outlive_the_notification_that_received_them() {
        let mut pending = PendingMap::new();
        let target = NotificationTarget {
            source: WindowId::from(1),
            host: "/lab/a.sock".into(),
            session: "session".into(),
            block: None,
        };
        let key = (UniqueName::try_from(":1.1").unwrap(), 1);
        pending.set_token(&key, "unknown".into());
        pending.insert(key.clone(), target.clone());
        assert!(pending.take(&key).unwrap().token.is_none());

        pending.insert(key.clone(), target.clone());
        pending.set_token(&key, "before-close".into());
        pending.take(&key);
        pending.set_token(&key, "after-close".into());
        pending.insert(key.clone(), target.clone());
        assert!(pending.take(&key).unwrap().token.is_none());

        pending.insert(key.clone(), target.clone());
        pending.set_token(&key, "before-replacement".into());
        pending.insert(key.clone(), target);
        pending.set_token(&key, String::new());
        assert!(pending.take(&key).unwrap().token.is_none());
    }

    #[test]
    fn pending_map_evicts_oldest_past_cap() {
        let mut p = PendingMap::new();
        let target = |i| NotificationTarget {
            source: WindowId::from(0),
            host: "host".into(),
            session: format!("s{i}"),
            block: Some(format!("b{i}")),
        };
        let key = |id| (UniqueName::try_from(":1.1").unwrap(), id);
        let last = MAX_PENDING_ACTIONS as u32 + 5;
        for i in 1..=last {
            p.insert(key(i), target(i));
        }
        assert_eq!(p.entries.len(), MAX_PENDING_ACTIONS);
        assert!(p.take(&key(1)).is_none());
        let activated = p.take(&key(last)).unwrap();
        assert_eq!(activated.target, target(last));
        assert!(activated.token.is_none());
    }
}
