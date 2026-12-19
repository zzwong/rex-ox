//! The Pair Device sheet's pairing-link session: one dedicated control
//! connection for the sheet's life, a status poll each second, and the
//! state that decides what the sheet shows.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use rex_core::{
    server,
    session::{self, DeviceId, PairingFailure, PairingLink, PairingRequest, PairingStatus, ServerStatus, display_name},
};
use serde_json::json;
use tokio::{
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    time::Instant,
};

use super::{
    Modal, SettingsWindow, can_open_pair,
    model::{Page, Section, ServerLiveLoad},
};
use crate::workspace::write_explicit_clipboard;

pub(super) const SENTENCE_TUNNEL: &str = "This link works through a tunnel operated by Superlogical.";
const POLL_INTERVAL: Duration = Duration::from_secs(1);

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChoiceAction {
    Approve,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SheetPhase {
    Tailscale,
    Opening,
    LinkReady,
    Waiting,
    Approved,
    Rejected,
    DeviceGaveUp,
    Expired,
    OpenUnconfirmed,
    OpenFailed,
    ChoiceChecking,
    LostContact,
    ServerChanged,
    ServerRestarted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SheetStart {
    PollOnly,
    OpenLink,
}

#[derive(Debug)]
enum SheetCommand {
    OpenLink,
    Approve(DeviceId),
    Reject(DeviceId),
    CheckAgain,
    Shutdown { close: bool },
}

#[derive(Clone, Debug)]
struct StatusSnapshot {
    instance_id: String,
    status: PairingStatus,
    expired: bool,
}

#[derive(Debug)]
enum OpenFailure {
    Unknown,
    CouldNotComeOnline { error: Option<String> },
    NotSupported,
}

#[derive(Debug)]
enum ChoiceOutcome {
    Ok(PairingStatus),
    AlreadyHandled(Option<StatusSnapshot>),
    Unconfirmed(Option<StatusSnapshot>),
    Failed,
}

enum SheetEvent {
    Status(StatusSnapshot),
    Opened { instance_id: String, link: PairingLink, status: PairingStatus },
    OpenFailed { failure: OpenFailure, status: Option<StatusSnapshot> },
    ChoiceChecking { action: ChoiceAction },
    ChoiceDone { action: ChoiceAction, outcome: ChoiceOutcome },
    LostContact,
}

struct SheetSession {
    id: u64,
    commands: UnboundedSender<SheetCommand>,
    shutting_down: Arc<AtomicBool>,
}

pub(crate) struct PairingSheet {
    pub(super) endpoint: String,
    pub(super) instance_id: Option<String>,
    pub(super) review: bool,
    pub(super) phase: SheetPhase,
    session: Option<SheetSession>,
    pub(super) link: Option<PairingLink>,
    pub(super) request: Option<PairingRequest>,
    pub(super) approved_name: Option<String>,
    pub(super) open_failed_error: Option<String>,
    pub(super) open_not_supported: bool,
    /// The `open_until` that our successful `server.pairing.open` returned.
    pub(super) our_open_until: Option<String>,
    /// The `open_until` of the latest status read, which another `open` can replace.
    latest_open_until: Option<String>,
    unconfirmed: HashMap<String, ChoiceAction>,
    pending_choice: Option<ChoiceAction>,
    pending_target: Option<DeviceId>,
    announced_request: Option<DeviceId>,
    lost_from: SheetPhase,
    pub(super) notice: Option<(&'static str, u64)>,
}

impl PairingSheet {
    fn new(endpoint: String, instance_id: Option<String>, review: bool, phase: SheetPhase) -> Self {
        Self {
            endpoint,
            instance_id,
            review,
            phase,
            session: None,
            link: None,
            request: None,
            approved_name: None,
            open_failed_error: None,
            open_not_supported: false,
            our_open_until: None,
            latest_open_until: None,
            unconfirmed: HashMap::new(),
            pending_choice: None,
            pending_target: None,
            announced_request: None,
            lost_from: phase,
            notice: None,
        }
    }

    fn owns_window(&self) -> bool {
        !self.review && self.our_open_until.is_some() && self.our_open_until == self.latest_open_until
    }

    pub(super) fn request_disabled(&self, id: &DeviceId) -> bool {
        self.unconfirmed.contains_key(id.as_str())
    }

    pub(super) fn unconfirmed_note(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| self.unconfirmed.get(request.device_id.as_str()) == Some(&ChoiceAction::Approve))
    }
}

pub(super) fn approved_copy(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("“{name}” is paired."),
        None => "The device is paired.".to_owned(),
    }
}

pub(super) fn link_expiry_note(open_until: Option<&str>, now: SystemTime) -> Option<String> {
    let at = crate::activity::parse_rfc3339(open_until?)?;
    let secs = at.duration_since(now).map_or(0, |left| left.as_secs());
    if secs < 60 {
        Some("The link works for one device and expires in less than a minute.".to_owned())
    } else {
        Some(format!("The link works for one device and expires in {} min.", secs.div_ceil(60)))
    }
}

fn parse_status_reply(reply: &serde_json::Value) -> anyhow::Result<(String, PairingStatus)> {
    let status = ServerStatus::parse(reply);
    anyhow::ensure!(
        reply["pid"].as_u64().is_some_and(|pid| pid > 0)
            && !status.instance_id.trim().is_empty()
            && reply["session_count"].is_u64(),
        "Invalid server.status reply."
    );
    let pairing = PairingStatus::parse(&reply["pairing"])
        .ok_or_else(|| anyhow::anyhow!("The Rex server didn't report pairing status."))?;
    Ok((status.instance_id, pairing))
}

fn parse_time(raw: Option<&str>) -> Option<SystemTime> {
    raw.and_then(crate::activity::parse_rfc3339)
}

struct Worker {
    endpoint: String,
    ctl: rex_core::control::Control,
    events: UnboundedSender<SheetEvent>,
    instance_id: Option<String>,
    tracked_open_until: Option<SystemTime>,
    polling: bool,
    next_tick: Instant,
    reconnect_until: Option<Instant>,
    shutting_down: Arc<AtomicBool>,
    window_closed_on_shutdown: bool,
}

impl Worker {
    async fn read_status(&self) -> anyhow::Result<(String, PairingStatus)> {
        let connection = self.ctl.connection();
        let reply = self.ctl.call_on_connection(connection, "server.status", json!({})).await?;
        parse_status_reply(&reply)
    }

    async fn read_fresh_status(&self) -> Option<StatusSnapshot> {
        read_status_once(&self.endpoint)
            .await
            .ok()
            .map(|(instance_id, status)| make_snapshot(instance_id, status, self.tracked_open_until))
    }

    fn snapshot(&self, instance_id: String, status: PairingStatus) -> StatusSnapshot {
        make_snapshot(instance_id, status, self.tracked_open_until)
    }

    fn remember_deadline(&mut self, status: &PairingStatus) {
        if let Some(until) = parse_time(status.open_until.as_deref()) {
            self.tracked_open_until = Some(until);
        }
    }

    fn set_polling_from_status(&mut self, status: &PairingStatus, expired: bool) {
        let window_open = parse_time(status.open_until.as_deref()).is_some_and(|until| until > SystemTime::now());
        self.polling = !expired && (status.request.is_some() || window_open);
        if self.polling {
            self.next_tick = Instant::now() + POLL_INTERVAL;
        }
    }

    async fn poll_once(&mut self) {
        let result = match self.read_status().await {
            Ok(result) => result,
            Err(_) => {
                self.polling = false;
                let _ = self.events.send(SheetEvent::LostContact);
                // A server restart drops the dedicated connection while the
                // supervisor backs off. While short-lived connections still
                // fail, watch for the restarted server; the first server that
                // answers either has a new instance or stays LostContact.
                if !self.ctl.is_up() {
                    self.reconnect_until = Some(Instant::now() + Duration::from_secs(6));
                }
                return;
            }
        };
        let (instance_id, status) = result;
        if self.instance_id.as_deref() != Some(instance_id.as_str()) {
            self.polling = false;
            let snapshot = self.snapshot(instance_id, status);
            let _ = self.events.send(SheetEvent::Status(snapshot));
            return;
        }
        self.remember_deadline(&status);
        let expired =
            status.request.is_none() && self.tracked_open_until.is_some_and(|until| SystemTime::now() >= until);
        if expired {
            self.polling = false;
        }
        let snapshot = self.snapshot(instance_id, status);
        let _ = self.events.send(SheetEvent::Status(snapshot));
    }

    async fn watch_reconnect(&mut self) {
        let Some(until) = self.reconnect_until else {
            return;
        };
        let read = if self.ctl.is_up() {
            tokio::time::timeout(Duration::from_millis(500), self.read_status()).await
        } else {
            tokio::time::timeout(Duration::from_millis(500), read_status_once(&self.endpoint)).await
        };
        match read {
            Ok(Ok((instance_id, status))) => {
                self.reconnect_until = None;
                if self.instance_id.as_deref() != Some(instance_id.as_str()) {
                    self.polling = false;
                    let snapshot = self.snapshot(instance_id, status);
                    let _ = self.events.send(SheetEvent::Status(snapshot));
                }
            }
            _ => {
                if Instant::now() >= until {
                    self.reconnect_until = None;
                }
            }
        }
    }

    async fn ensure_up(&self) {
        if !self.ctl.is_up() {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.ctl.wait_up()).await;
        }
    }

    async fn open_link(&mut self) {
        self.ensure_up().await;
        let connection = self.ctl.connection();
        match session::pairing_open(&self.ctl, connection, None).await {
            Ok((link, status)) => {
                if self.shutting_down.load(Ordering::Acquire) {
                    let connection = self.ctl.connection();
                    let _ = session::pairing_close(&self.ctl, connection).await;
                    self.tracked_open_until = None;
                    self.polling = false;
                    self.window_closed_on_shutdown = true;
                    return;
                }
                self.remember_deadline(&status);
                self.polling = true;
                self.next_tick = Instant::now() + POLL_INTERVAL;
                let instance_id = self.instance_id.clone().unwrap_or_default();
                let _ = self.events.send(SheetEvent::Opened { instance_id, link, status });
            }
            Err(err) => {
                let failure = PairingFailure::classify(&err);
                let (failure, status) = match failure {
                    PairingFailure::Unknown => {
                        let status = self.read_fresh_status().await;
                        (OpenFailure::Unknown, status)
                    }
                    PairingFailure::ServerTimeout | PairingFailure::Conflict => {
                        let status = self.read_fresh_status().await;
                        let error = status.as_ref().and_then(|snapshot| snapshot.status.error.clone());
                        (OpenFailure::CouldNotComeOnline { error }, status)
                    }
                    PairingFailure::NotSupported | PairingFailure::Unavailable => (OpenFailure::NotSupported, None),
                    _ => (OpenFailure::CouldNotComeOnline { error: None }, None),
                };
                self.polling = false;
                let _ = self.events.send(SheetEvent::OpenFailed { failure, status });
            }
        }
    }

    async fn choose(&mut self, action: ChoiceAction, id: DeviceId) {
        self.ensure_up().await;
        let connection = self.ctl.connection();
        let result = match action {
            ChoiceAction::Approve => session::pairing_confirm(&self.ctl, connection, &id).await,
            ChoiceAction::Reject => session::pairing_reject(&self.ctl, connection, &id).await,
        };
        match result {
            Ok(status) => {
                self.remember_deadline(&status);
                self.polling = action == ChoiceAction::Reject;
                if self.polling {
                    self.next_tick = Instant::now() + POLL_INTERVAL;
                }
                let _ = self.events.send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::Ok(status) });
            }
            Err(err) => match PairingFailure::classify(&err) {
                PairingFailure::Unknown => {
                    let _ = self.events.send(SheetEvent::ChoiceChecking { action });
                    // Let the sheet show that the choice wasn't confirmed before
                    // the one status read replaces it with the server's state.
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let status = self.read_fresh_status().await;
                    if let Some(snapshot) = &status {
                        self.tracked_open_until =
                            parse_time(snapshot.status.open_until.as_deref()).or(self.tracked_open_until);
                        self.set_polling_from_status(&snapshot.status, snapshot.expired);
                    } else {
                        self.polling = false;
                    }
                    let _ = self
                        .events
                        .send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::Unconfirmed(status) });
                }
                PairingFailure::NotFound => {
                    let status = self.read_fresh_status().await;
                    if let Some(snapshot) = &status {
                        self.tracked_open_until =
                            parse_time(snapshot.status.open_until.as_deref()).or(self.tracked_open_until);
                        self.set_polling_from_status(&snapshot.status, snapshot.expired);
                    } else {
                        self.polling = false;
                    }
                    let _ = self
                        .events
                        .send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::AlreadyHandled(status) });
                }
                _ => {
                    if self.polling {
                        self.next_tick = Instant::now() + POLL_INTERVAL;
                    }
                    let _ = self.events.send(SheetEvent::ChoiceDone { action, outcome: ChoiceOutcome::Failed });
                }
            },
        }
    }

    async fn check_again(&mut self) {
        self.ensure_up().await;
        let result = match self.read_status().await {
            Ok(result) => result,
            Err(_) => {
                let _ = self.events.send(SheetEvent::LostContact);
                return;
            }
        };
        let (instance_id, status) = result;
        if self.instance_id.as_deref() != Some(instance_id.as_str()) {
            self.polling = false;
            let snapshot = self.snapshot(instance_id, status);
            let _ = self.events.send(SheetEvent::Status(snapshot));
            return;
        }
        self.remember_deadline(&status);
        let expired =
            status.request.is_none() && self.tracked_open_until.is_some_and(|until| SystemTime::now() >= until);
        self.set_polling_from_status(&status, expired);
        let snapshot = self.snapshot(instance_id, status);
        let _ = self.events.send(SheetEvent::Status(snapshot));
    }
}

fn make_snapshot(instance_id: String, status: PairingStatus, tracked: Option<SystemTime>) -> StatusSnapshot {
    let deadline = parse_time(status.open_until.as_deref()).or(tracked);
    let expired = status.request.is_none() && deadline.is_some_and(|until| SystemTime::now() >= until);
    StatusSnapshot { instance_id, status, expired }
}

async fn read_status_once(endpoint: &str) -> anyhow::Result<(String, PairingStatus)> {
    let (ctl, _events) = rex_core::control::Control::connect_as(endpoint, "rex-gui").await?;
    let connection = ctl.connection();
    let result = match ctl.call_on_connection(connection, "server.status", json!({})).await {
        Ok(reply) => parse_status_reply(&reply),
        Err(err) => Err(err),
    };
    ctl.close();
    let _ = tokio::time::timeout(Duration::from_millis(140), ctl.wait_closed()).await;
    result
}

fn run_worker(
    endpoint: String,
    mut commands: UnboundedReceiver<SheetCommand>,
    events: UnboundedSender<SheetEvent>,
    start: SheetStart,
    shutting_down: Arc<AtomicBool>,
) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let Ok(rt) = rt else {
        let _ = events.send(SheetEvent::LostContact);
        return;
    };
    rt.block_on(async move {
        let (ctl, _events) = match rex_core::control::Control::connect_as(&endpoint, "rex-gui").await {
            Ok(value) => value,
            Err(_) => {
                let _ = events.send(SheetEvent::LostContact);
                return;
            }
        };
        let mut worker = Worker {
            endpoint,
            ctl,
            events,
            instance_id: None,
            tracked_open_until: None,
            polling: false,
            next_tick: Instant::now() + POLL_INTERVAL,
            reconnect_until: None,
            shutting_down,
            window_closed_on_shutdown: false,
        };
        let initial_ok = match worker.read_status().await {
            Ok((instance_id, status)) => {
                worker.instance_id = Some(instance_id.clone());
                worker.remember_deadline(&status);
                if matches!(start, SheetStart::PollOnly) {
                    let expired = status.request.is_none()
                        && worker.tracked_open_until.is_some_and(|until| SystemTime::now() >= until);
                    worker.polling = !expired;
                    worker.next_tick = Instant::now() + POLL_INTERVAL;
                    let snapshot = worker.snapshot(instance_id, status);
                    let _ = worker.events.send(SheetEvent::Status(snapshot));
                }
                true
            }
            Err(_) => {
                let _ = worker.events.send(SheetEvent::LostContact);
                false
            }
        };
        if matches!(start, SheetStart::OpenLink) && initial_ok {
            worker.open_link().await;
        }

        loop {
            tokio::select! {
                command = commands.recv() => {
                    match command {
                        Some(SheetCommand::OpenLink) => worker.open_link().await,
                        Some(SheetCommand::Approve(id)) => {
                            worker.choose(ChoiceAction::Approve, id).await;
                        }
                        Some(SheetCommand::Reject(id)) => {
                            worker.choose(ChoiceAction::Reject, id).await;
                        }
                        Some(SheetCommand::CheckAgain) => worker.check_again().await,
                        Some(SheetCommand::Shutdown { close }) => {
                            if close && !worker.window_closed_on_shutdown {
                                let connection = worker.ctl.connection();
                                let _ = session::pairing_close(&worker.ctl, connection).await;
                            }
                            worker.ctl.close();
                            let _ = tokio::time::timeout(Duration::from_millis(140), worker.ctl.wait_closed()).await;
                            break;
                        }
                        None => {
                            worker.ctl.close();
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(worker.next_tick), if worker.polling => {
                    worker.next_tick = Instant::now() + POLL_INTERVAL;
                    worker.poll_once().await;
                }
                _ = tokio::time::sleep(Duration::from_millis(150)), if worker.reconnect_until.is_some() => {
                    worker.watch_reconnect().await;
                }
            }
        }
    });
}

fn close_window_best_effort(endpoint: String) {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        rt.block_on(async move {
            let Ok((ctl, _events)) = rex_core::control::Control::connect_as(&endpoint, "rex-gui").await else {
                return;
            };
            let connection = ctl.connection();
            let _ = session::pairing_close(&ctl, connection).await;
            ctl.close();
            let _ = tokio::time::timeout(Duration::from_millis(140), ctl.wait_closed()).await;
        });
    });
}

impl SettingsWindow {
    pub(super) fn sync_pair_sheet_after_status(&mut self) {
        if self.modal != Some(Modal::Pair) || self.pair_sheet.is_some() {
            return;
        }
        if !server::is_local(&self.server.local_endpoint) {
            return;
        }
        let Some(info) = self.server_state.ready_info() else {
            return;
        };
        if info.pairing.is_none() {
            return;
        }
        let endpoint = self.server.local_endpoint.clone();
        let instance_id = Some(info.status.instance_id.clone()).filter(|id| !id.trim().is_empty());
        self.pair_sheet = Some(PairingSheet::new(endpoint, instance_id, false, SheetPhase::Tailscale));
    }

    pub(super) fn reset_pair_sheet_for_request(&mut self, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
        }
        self.pair_sheet = None;
    }

    pub(super) fn end_pair_sheet_on_modal_close(&mut self, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
            self.pair_sheet = None;
        }
    }

    pub(super) fn end_pair_sheet_on_window_release(&mut self, cx: &mut App) {
        if self.modal == Some(Modal::Pair) && self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
            self.pair_sheet = None;
        }
    }

    pub(super) fn end_pair_sheet_for_server_change(&mut self, cx: &mut Context<Self>) {
        if self.modal != Some(Modal::Pair) || self.pair_sheet.is_none() {
            return;
        }
        self.stop_sheet_session(true, true, cx);
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.phase = SheetPhase::ServerChanged;
            sheet.instance_id = None;
            sheet.our_open_until = None;
            sheet.latest_open_until = None;
            sheet.request = None;
            sheet.approved_name = None;
            sheet.open_failed_error = None;
            sheet.open_not_supported = false;
            sheet.pending_choice = None;
            sheet.pending_target = None;
            sheet.announced_request = None;
            sheet.notice = None;
        }
        cx.notify();
    }

    fn start_pair_sheet_session(&mut self, start: SheetStart, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        let endpoint = sheet.endpoint.clone();
        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let shutting_down = Arc::new(AtomicBool::new(false));
        sheet.session =
            Some(SheetSession { id: session_id, commands: command_tx, shutting_down: shutting_down.clone() });
        std::thread::spawn(move || run_worker(endpoint, command_rx, event_tx, start, shutting_down));
        cx.spawn(async move |this, cx| {
            while let Some(event) = event_rx.recv().await {
                let _ = this.update_in(cx, |sw, window, cx| {
                    sw.handle_sheet_event(session_id, event, window, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn stop_sheet_session(&mut self, close_if_owned: bool, drop_link: bool, cx: &mut App) {
        let owned = close_if_owned && self.sheet_owns_window();
        let mut close_endpoint = None;
        if let Some(sheet) = self.pair_sheet.as_mut() {
            if let Some(session) = sheet.session.take() {
                session.shutting_down.store(true, Ordering::Release);
                if session.commands.send(SheetCommand::Shutdown { close: owned }).is_err() {
                    close_endpoint = owned.then(|| sheet.endpoint.clone());
                }
            } else if owned {
                close_endpoint = Some(sheet.endpoint.clone());
            }
        }
        if let Some(endpoint) = close_endpoint {
            close_window_best_effort(endpoint);
        }
        if drop_link {
            self.drop_sheet_link_clearing_clipboard(cx);
        }
    }

    fn sheet_owns_window(&self) -> bool {
        self.pair_sheet.as_ref().is_some_and(PairingSheet::owns_window)
    }

    fn drop_sheet_link_clearing_clipboard(&mut self, cx: &mut App) {
        let Some(link) = self.pair_sheet.as_mut().and_then(|sheet| sheet.link.take()) else {
            return;
        };
        let text = link.as_str();
        if cx.read_from_clipboard().and_then(|item| item.text()).as_deref() == Some(text) {
            write_explicit_clipboard(String::new(), cx);
        }
    }

    fn sheet_session_matches(&self, session_id: u64) -> bool {
        self.pair_sheet
            .as_ref()
            .and_then(|sheet| sheet.session.as_ref())
            .is_some_and(|session| session.id == session_id)
    }

    fn sheet_announce(&mut self, message: &'static str) {
        if let Some(sheet) = self.pair_sheet.as_mut() {
            let seq = sheet.notice.map_or(0, |(_, seq)| seq) + 1;
            sheet.notice = Some((message, seq));
        }
    }

    fn apply_sheet_page_status(&mut self, endpoint: &str, status: &PairingStatus) {
        if self.server.local_endpoint != endpoint {
            return;
        }
        if let ServerLiveLoad::Ready(info) = &mut self.server_state.load {
            info.pairing = Some(status.clone());
        }
    }

    fn ensure_sheet_focus_if_lost(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && !self.modal_focus.contains_focused(window, cx) {
            self.modal_focus.focus(window, cx);
        }
    }

    pub(super) fn begin_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.review || sheet.phase != SheetPhase::Tailscale {
            return;
        }
        let has_session = sheet.session.is_some();
        let mut sent = false;
        if let Some(session) = &sheet.session {
            sent = session.commands.send(SheetCommand::OpenLink).is_ok();
        }
        sheet.phase = SheetPhase::Opening;
        sheet.link = None;
        sheet.request = None;
        sheet.approved_name = None;
        sheet.open_failed_error = None;
        sheet.open_not_supported = false;
        sheet.our_open_until = None;
        sheet.latest_open_until = None;
        sheet.pending_choice = None;
        sheet.pending_target = None;
        sheet.announced_request = None;
        if !has_session || !sent {
            sheet.session = None;
            self.start_pair_sheet_session(SheetStart::OpenLink, cx);
        }
        cx.notify();
    }

    pub(super) fn new_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.review
            || !matches!(
                sheet.phase,
                SheetPhase::Expired
                    | SheetPhase::OpenUnconfirmed
                    | SheetPhase::OpenFailed
                    | SheetPhase::ServerRestarted
            )
        {
            return;
        }
        let has_session = sheet.session.is_some();
        let mut sent = false;
        if let Some(session) = &sheet.session {
            sent = session.commands.send(SheetCommand::OpenLink).is_ok();
        }
        sheet.phase = SheetPhase::Opening;
        sheet.link = None;
        sheet.request = None;
        sheet.approved_name = None;
        sheet.open_failed_error = None;
        sheet.open_not_supported = false;
        sheet.our_open_until = None;
        sheet.latest_open_until = None;
        sheet.pending_choice = None;
        sheet.pending_target = None;
        sheet.announced_request = None;
        if !has_session || !sent {
            sheet.session = None;
            self.start_pair_sheet_session(SheetStart::OpenLink, cx);
        }
        cx.notify();
    }

    pub(super) fn use_tailscale_instead(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_ref() else {
            return;
        };
        if sheet.review || sheet.phase == SheetPhase::Tailscale {
            return;
        }
        self.stop_sheet_session(true, true, cx);
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        sheet.phase = SheetPhase::Tailscale;
        sheet.request = None;
        sheet.approved_name = None;
        sheet.open_failed_error = None;
        sheet.open_not_supported = false;
        sheet.our_open_until = None;
        sheet.latest_open_until = None;
        sheet.pending_choice = None;
        sheet.pending_target = None;
        sheet.announced_request = None;
        cx.notify();
    }

    pub(super) fn copy_pairing_link(&mut self, cx: &mut Context<Self>) {
        let Some(text) =
            self.pair_sheet.as_ref().and_then(|sheet| sheet.link.as_ref()).map(|link| link.as_str().to_owned())
        else {
            return;
        };
        write_explicit_clipboard(text, cx);
        self.toast("Copied pairing link", cx);
    }

    pub(super) fn check_pairing_contact(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.phase != SheetPhase::LostContact {
            return;
        }
        let sent =
            sheet.session.as_ref().is_some_and(|session| session.commands.send(SheetCommand::CheckAgain).is_ok());
        if !sent {
            let reopen = sheet.lost_from == SheetPhase::Opening;
            sheet.session = None;
            if reopen {
                sheet.phase = SheetPhase::Opening;
                self.start_pair_sheet_session(SheetStart::OpenLink, cx);
            } else {
                self.start_pair_sheet_session(SheetStart::PollOnly, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn pairing_choice(&mut self, action: ChoiceAction, cx: &mut Context<Self>) {
        let mut sent = false;
        let mut failed = false;
        let Some(sheet) = self.pair_sheet.as_mut() else {
            return;
        };
        if sheet.phase != SheetPhase::Waiting || sheet.pending_choice.is_some() {
            return;
        }
        let Some(request) = sheet.request.as_ref() else {
            return;
        };
        if sheet.request_disabled(&request.device_id) {
            return;
        }
        let id = request.device_id.clone();
        sheet.pending_choice = Some(action);
        sheet.pending_target = Some(id.clone());
        let command = match action {
            ChoiceAction::Approve => SheetCommand::Approve(id),
            ChoiceAction::Reject => SheetCommand::Reject(id),
        };
        if let Some(session) = &sheet.session {
            sent = session.commands.send(command).is_ok();
        }
        if !sent {
            sheet.pending_choice = None;
            sheet.pending_target = None;
            sheet.lost_from = SheetPhase::Waiting;
            sheet.phase = SheetPhase::LostContact;
            failed = true;
        }
        if failed {
            cx.notify();
        }
    }

    pub(super) fn request_review_pair(&mut self, request: PairingRequest, window: &mut Window, cx: &mut Context<Self>) {
        if !can_open_pair(self.modal.as_ref(), false, false) {
            self.toast("Close the open dialog first.", cx);
            return;
        }
        if !server::is_local(&self.server.local_endpoint) {
            return;
        }
        if self.nav.current() != Page::Section(Section::Server) {
            self.navigate(Page::Section(Section::Server), cx);
        }
        if self.searching() {
            self.clear_search(window, cx);
        }
        if self.pair_sheet.is_some() {
            self.stop_sheet_session(true, true, cx);
            self.pair_sheet = None;
        }
        self.open_modal(Modal::Pair, window, cx);
        let endpoint = self.server.local_endpoint.clone();
        let instance_id = self
            .server_state
            .ready_info()
            .map(|info| info.status.instance_id.clone())
            .filter(|id| !id.trim().is_empty());
        let mut sheet = PairingSheet::new(endpoint, instance_id, true, SheetPhase::Waiting);
        sheet.announced_request = Some(request.device_id.clone());
        sheet.request = Some(request);
        self.pair_sheet = Some(sheet);
        self.sheet_announce("A device is asking to pair");
        self.start_pair_sheet_session(SheetStart::PollOnly, cx);
        cx.notify();
    }

    fn handle_sheet_event(&mut self, session_id: u64, event: SheetEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        match event {
            SheetEvent::Status(snapshot) => self.apply_sheet_status(session_id, snapshot, cx),
            SheetEvent::Opened { instance_id, link, status } => {
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.instance_id = Some(instance_id);
                    sheet.phase = SheetPhase::LinkReady;
                    sheet.link = Some(link);
                    sheet.our_open_until = status.open_until.clone();
                    sheet.latest_open_until = status.open_until.clone();
                    sheet.request = None;
                    sheet.approved_name = None;
                    sheet.open_failed_error = None;
                    sheet.open_not_supported = false;
                    sheet.pending_choice = None;
                    sheet.pending_target = None;
                    sheet.announced_request = None;
                    sheet.unconfirmed.clear();
                }
                cx.notify();
            }
            SheetEvent::OpenFailed { failure, status } => {
                if let Some(snapshot) = &status {
                    self.apply_sheet_snapshot_page(snapshot);
                    if let Some(sheet) = self.pair_sheet.as_mut() {
                        sheet.latest_open_until = snapshot.status.open_until.clone();
                    }
                }
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.link = None;
                    sheet.our_open_until = None;
                    sheet.request = None;
                    sheet.approved_name = None;
                    sheet.pending_choice = None;
                    sheet.pending_target = None;
                    sheet.announced_request = None;
                    match failure {
                        OpenFailure::Unknown => {
                            sheet.phase = SheetPhase::OpenUnconfirmed;
                            sheet.open_not_supported = false;
                            sheet.open_failed_error = None;
                        }
                        OpenFailure::NotSupported => {
                            sheet.phase = SheetPhase::OpenFailed;
                            sheet.open_not_supported = true;
                            sheet.open_failed_error = None;
                        }
                        OpenFailure::CouldNotComeOnline { error } => {
                            sheet.phase = SheetPhase::OpenFailed;
                            sheet.open_not_supported = false;
                            sheet.open_failed_error = error;
                        }
                    }
                }
                cx.notify();
            }
            SheetEvent::ChoiceChecking { action } => {
                if let Some(sheet) = self.pair_sheet.as_mut()
                    && sheet.pending_choice == Some(action)
                {
                    sheet.phase = SheetPhase::ChoiceChecking;
                }
                self.sheet_announce("Rex didn't confirm that choice");
                cx.notify();
            }
            SheetEvent::ChoiceDone { action, outcome } => {
                self.apply_choice_done(session_id, action, outcome, cx);
            }
            SheetEvent::LostContact => {
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    if !matches!(
                        sheet.phase,
                        SheetPhase::Approved
                            | SheetPhase::Expired
                            | SheetPhase::ServerChanged
                            | SheetPhase::ServerRestarted
                            | SheetPhase::OpenUnconfirmed
                            | SheetPhase::OpenFailed
                    ) {
                        sheet.lost_from = sheet.phase;
                        sheet.phase = SheetPhase::LostContact;
                    }
                    sheet.pending_choice = None;
                    sheet.pending_target = None;
                }
                cx.notify();
            }
        }
        self.ensure_sheet_focus_if_lost(window, cx);
    }

    fn apply_sheet_snapshot_page(&mut self, snapshot: &StatusSnapshot) {
        let endpoint = self.pair_sheet.as_ref().map(|sheet| sheet.endpoint.clone());
        if let Some(endpoint) = endpoint {
            self.apply_sheet_page_status(&endpoint, &snapshot.status);
        }
    }

    fn apply_sheet_status(&mut self, session_id: u64, snapshot: StatusSnapshot, cx: &mut Context<Self>) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        let expected = self.pair_sheet.as_ref().and_then(|sheet| sheet.instance_id.clone());
        if let Some(expected) = expected {
            if expected != snapshot.instance_id {
                self.end_sheet_on_instance_change(session_id, snapshot, cx);
                return;
            }
        } else if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.instance_id = Some(snapshot.instance_id.clone());
        }
        let endpoint = match self.pair_sheet.as_ref() {
            Some(sheet) => sheet.endpoint.clone(),
            None => return,
        };
        self.apply_sheet_page_status(&endpoint, &snapshot.status);

        let mut announce = None;
        let mut drop_link = false;
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.latest_open_until = snapshot.status.open_until.clone();
            if sheet.phase == SheetPhase::LostContact {
                sheet.phase = sheet.lost_from;
            }
            match sheet.phase {
                SheetPhase::Opening
                | SheetPhase::ChoiceChecking
                | SheetPhase::Approved
                | SheetPhase::Expired
                | SheetPhase::OpenUnconfirmed
                | SheetPhase::OpenFailed
                | SheetPhase::ServerChanged
                | SheetPhase::ServerRestarted => {}
                SheetPhase::Tailscale => {}
                SheetPhase::LinkReady
                | SheetPhase::Waiting
                | SheetPhase::Rejected
                | SheetPhase::DeviceGaveUp
                | SheetPhase::LostContact => {
                    if snapshot.expired {
                        sheet.phase = SheetPhase::Expired;
                        sheet.request = None;
                        sheet.approved_name = None;
                        sheet.pending_choice = None;
                        sheet.pending_target = None;
                        drop_link = true;
                        announce = Some("The pairing link expired");
                    } else if let Some(request) = snapshot.status.request.clone() {
                        let is_new = sheet.announced_request.as_ref() != Some(&request.device_id);
                        sheet.phase = SheetPhase::Waiting;
                        sheet.request = Some(request.clone());
                        sheet.approved_name = None;
                        if is_new {
                            sheet.announced_request = Some(request.device_id.clone());
                            announce = Some("A device is asking to pair");
                        }
                    } else {
                        match sheet.phase {
                            SheetPhase::Waiting => {
                                sheet.phase = SheetPhase::DeviceGaveUp;
                                sheet.request = None;
                                announce = Some("The device stopped asking to pair");
                            }
                            SheetPhase::LostContact => {
                                sheet.phase = SheetPhase::LinkReady;
                                sheet.request = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if drop_link {
            self.drop_sheet_link_clearing_clipboard(cx);
        }
        if let Some(message) = announce {
            self.sheet_announce(message);
        }
        cx.notify();
    }

    fn end_sheet_on_instance_change(&mut self, session_id: u64, snapshot: StatusSnapshot, cx: &mut Context<Self>) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        self.stop_sheet_session(true, true, cx);
        self.apply_sheet_snapshot_page(&snapshot);
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.phase = SheetPhase::ServerRestarted;
            sheet.instance_id = None;
            sheet.our_open_until = None;
            sheet.latest_open_until = None;
            sheet.request = None;
            sheet.approved_name = None;
            sheet.open_failed_error = None;
            sheet.open_not_supported = false;
            sheet.pending_choice = None;
            sheet.pending_target = None;
            sheet.announced_request = None;
            sheet.notice = None;
        }
        cx.notify();
    }

    fn apply_choice_done(
        &mut self,
        session_id: u64,
        action: ChoiceAction,
        outcome: ChoiceOutcome,
        cx: &mut Context<Self>,
    ) {
        if !self.sheet_session_matches(session_id) {
            return;
        }
        let target = self.pair_sheet.as_ref().and_then(|sheet| sheet.pending_target.clone());
        let request = self.pair_sheet.as_ref().and_then(|sheet| sheet.request.clone());
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.pending_choice = None;
            sheet.pending_target = None;
        }
        match outcome {
            ChoiceOutcome::Ok(status) => {
                let mut announce = None;
                let mut toast = None;
                if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.latest_open_until = status.open_until.clone();
                    match action {
                        ChoiceAction::Approve => {
                            let name = request.as_ref().and_then(|request| display_name(request.name.as_deref()));
                            sheet.phase = SheetPhase::Approved;
                            sheet.approved_name = name;
                            sheet.request = None;
                            sheet.open_failed_error = None;
                            announce = Some("Device paired");
                            toast = Some("Device paired");
                        }
                        ChoiceAction::Reject => {
                            sheet.phase = SheetPhase::Rejected;
                            sheet.request = None;
                            announce = Some("Request rejected");
                        }
                    }
                }
                if let Some(message) = toast {
                    self.toast(message, cx);
                }
                if let Some(message) = announce {
                    self.sheet_announce(message);
                }
            }
            ChoiceOutcome::AlreadyHandled(status) => {
                self.apply_choice_status(action, target.as_ref(), request.as_ref(), status, cx);
            }
            ChoiceOutcome::Unconfirmed(status) => {
                if let Some(id) = target.clone()
                    && let Some(sheet) = self.pair_sheet.as_mut()
                {
                    sheet.unconfirmed.insert(id.as_str().to_owned(), action);
                }
                if status.is_some() {
                    self.apply_choice_status(action, target.as_ref(), request.as_ref(), status, cx);
                } else if let Some(sheet) = self.pair_sheet.as_mut() {
                    sheet.lost_from = SheetPhase::Waiting;
                    sheet.phase = SheetPhase::LostContact;
                }
            }
            ChoiceOutcome::Failed => {
                if let Some(sheet) = self.pair_sheet.as_mut()
                    && sheet.phase == SheetPhase::ChoiceChecking
                {
                    sheet.phase = SheetPhase::Waiting;
                }
            }
        }
        cx.notify();
    }

    fn apply_choice_status(
        &mut self,
        action: ChoiceAction,
        target: Option<&DeviceId>,
        request: Option<&PairingRequest>,
        snapshot: Option<StatusSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = snapshot else {
            if let Some(sheet) = self.pair_sheet.as_mut() {
                sheet.lost_from = SheetPhase::Waiting;
                sheet.phase = SheetPhase::LostContact;
            }
            return;
        };
        let endpoint = match self.pair_sheet.as_ref() {
            Some(sheet) => sheet.endpoint.clone(),
            None => return,
        };
        self.apply_sheet_page_status(&endpoint, &snapshot.status);

        let mut announce = None;
        let mut toast = None;
        let mut drop_link = false;
        if let Some(sheet) = self.pair_sheet.as_mut() {
            sheet.latest_open_until = snapshot.status.open_until.clone();
            if snapshot.expired {
                sheet.phase = SheetPhase::Expired;
                sheet.request = None;
                sheet.approved_name = None;
                drop_link = true;
                announce = Some("The pairing link expired");
            } else if let Some(waiting) = snapshot.status.request.clone() {
                let is_new = sheet.announced_request.as_ref() != Some(&waiting.device_id);
                sheet.phase = SheetPhase::Waiting;
                sheet.request = Some(waiting.clone());
                sheet.approved_name = None;
                if is_new {
                    sheet.announced_request = Some(waiting.device_id.clone());
                    announce = Some("A device is asking to pair");
                }
            } else if let Some(id) = target
                && let Some(device) = snapshot.status.devices.iter().find(|device| &device.id == id)
            {
                let name = request
                    .and_then(|request| display_name(request.name.as_deref()))
                    .or_else(|| display_name(device.name.as_deref()));
                sheet.phase = SheetPhase::Approved;
                sheet.approved_name = name;
                sheet.request = None;
                sheet.open_failed_error = None;
                announce = Some("Device paired");
                toast = Some("Device paired");
            } else if snapshot.status.open_until.is_some() {
                match action {
                    ChoiceAction::Reject => {
                        sheet.phase = SheetPhase::Rejected;
                        sheet.request = None;
                        announce = Some("Request rejected");
                    }
                    ChoiceAction::Approve => {
                        sheet.phase = SheetPhase::LinkReady;
                        sheet.request = None;
                    }
                }
            } else {
                sheet.phase =
                    if action == ChoiceAction::Reject { SheetPhase::Rejected } else { SheetPhase::DeviceGaveUp };
                sheet.request = None;
            }
        }
        if drop_link {
            self.drop_sheet_link_clearing_clipboard(cx);
        }
        if let Some(message) = toast {
            self.toast(message, cx);
        }
        if let Some(message) = announce {
            self.sheet_announce(message);
        }
    }
}

#[cfg(test)]
mod tests;
